"""從 4096² 來源建立筆內點見證，估計即使精確剔除空格仍需處理的段格對數。"""

from fractions import Fraction as F
from hashlib import sha256
from itertools import pairwise, product
from math import isqrt
from pathlib import Path
import sys

from ink import check_curve, evaluate
from offset import read, require, union_controls


def witnesses(points, radius, matrix):
    # 每個 t 的筆內點 B + h rot(v)，h² |v|² < r² 且 det != 0。
    # 整數平方根取上界，只挑見證，不從取樣推論完整覆蓋。
    a, b, c, d, e, f = matrix
    require(a * d and b == c == 0)
    axes = list(zip(*points, strict=True))
    vel = [[(len(p) - 1) * (y - x) for x, y in pairwise(p)] for p in axes]
    acc = [[2 * (y - x) for x, y in pairwise(v)] or [F(0)] for v in vel]
    cells = {}
    for i in range(1, 128):
        t = F(i, 128)
        x, y = (evaluate(p, t) for p in axes)
        u, v = (evaluate(p, t) for p in vel)
        speed2 = u * u + v * v
        if not speed2:
            continue
        ax, ay = (evaluate(p, t) for p in acc)
        step = radius * (1 << 40) / (4 * (1 + isqrt(int(speed2 * (1 << 80)))))
        require((4 * step) ** 2 * speed2 < radius**2)
        for j in range(-4, 5):
            h = j * step
            if speed2 == h * (u * ay - v * ax):
                continue
            px, py = (x - h * v) * a + e, (y + h * u) * d + f
            if (
                0 < px < 4096
                and 0 < py < 4096
                and px.denominator > 1
                and py.denominator > 1
            ):
                cells.setdefault((int(px), int(py)), t)
    return cells


def overlap(curves, hits, radius, matrix):
    a, _, _, d, e, f = matrix
    for (x, y), sources in sorted(hits.items()):
        if len(sources) < 2:
            continue
        for i, j in product(range(16), repeat=2):
            corners = [
                ((F(x) + F(i + dx, 16) - e) / a, (F(y) + F(j + dy, 16) - f) / d)
                for dx, dy in product(range(2), repeat=2)
            ]
            good = []
            for index, t in sources:
                try:
                    check_curve(curves[index], (F(0), F(1)), t, corners, radius)
                except ValueError:
                    continue
                good.append((index, t))
            if len(good) >= 2:
                print("double_coverage", x, y, i, j, good, "area_min=1/256")
                return
    raise ValueError("找不到重疊見證")


def verify(root, file, gid):
    data = (root / f"{file}-4096" / "ink.txt").read_bytes()
    digest = sha256(data).hexdigest().upper()
    baseline = Path(__file__).resolve().parents[1] / "adr010" / "bounds.txt"
    require(f"file={file} ink_sha256={digest}" in baseline.read_text(encoding="ascii"))
    header, *lines = data.decode("ascii").splitlines()
    _, r, m = header.split(" ", 2)
    radius, matrix = F(float(r)), read(m)
    hits = {}
    curves = {}
    for line in lines:
        tag, index, p = line.split(" ", 2)
        if tag not in ("L", "C"):
            continue
        points = read(p)
        if tag == "L":
            points = [points[0], points[-1]]
        curves[index] = points
        for cell, t in witnesses(points, radius, matrix).items():
            hits.setdefault(cell, []).append((index, t))
    pairs = sum(map(len, hits.values()))
    print(
        "gid",
        gid,
        "distinct",
        len(hits),
        "source_pairs",
        pairs,
        "six_per_pair",
        6 * pairs,
    )
    if gid == 41:
        overlap(curves, hits, radius, matrix)


if __name__ == "__main__":
    union_controls()
    for file, gid in [(1, 41), (3, 1), (5, 5290)]:
        verify(Path(sys.argv[1]), file, gid)
