"""獨立證明 ADR-011 重疊格的整格聯集與 A8。只讀本機驗收檔。"""

import sys
from fractions import Fraction as F
from hashlib import sha256
from itertools import product
from pathlib import Path

from ink import check_curve, evaluate
from offset import read, require, union_controls


def verify(folder):
    data = (folder / "ink.txt").read_bytes()
    digest = sha256(data).hexdigest().upper()
    root = Path(__file__).resolve().parents[1]
    baseline = (root / "adr010/bounds.txt").read_text(encoding="ascii")
    require(f"file=1 ink_sha256={digest}" in baseline)
    header, *lines = data.decode("ascii").splitlines()
    _, r, m = header.split(" ", 2)
    radius = F(float(r))
    a, b, c, d, e, f = read(m)
    require(a * d and b == c == 0)
    curves = {}
    for line in lines:
        kind, index, points = line.split(" ", 2)
        if kind == "C":
            curves[int(index)] = read(points)
    clip = (folder / "glyph.path").read_bytes()
    size, rect = clip.decode("ascii").splitlines()[:2]
    require(size == "4096 4096" and rect.startswith("R "))
    left, bottom, right, top = (F(float(v)) for v in rect.split()[1:])
    x, y = 2427, 933
    require(left <= x and x + 1 <= right and top <= y and y + 1 <= bottom)
    print("clip_source_sha256", sha256(clip).hexdigest())

    def user(u, v):
        return ((x + u - e) / a, (y + v - f) / d)

    def corners(i, j, n):
        return [
            user(F(i + dx, n), F(j + dy, n)) for dx, dy in product(range(2), repeat=2)
        ]

    for source, t in [(2, F(33, 128)), (13, F(89, 128))]:
        check_curve(curves[source], (F(0), F(1)), t, corners(11, 15, 16), radius)
    print("intersection_min=1/256 sources=2,13")

    # 在每個閉子矩形上證明最近點位於曲線內部。樣點只選參數，不決定接受。
    arc = curves[13]
    axes = list(zip(*arc, strict=True))
    candidates = [
        (F(k, 256), [evaluate(axis, F(k, 256)) for axis in axes]) for k in range(257)
    ]
    n = 4
    for i, j in product(range(n), repeat=2):
        u, v = user(F(2 * i + 1, 2 * n), F(2 * j + 1, 2 * n))
        t, _ = min(
            candidates, key=lambda item: (u - item[1][0]) ** 2 + (v - item[1][1]) ** 2
        )
        check_curve(arc, (F(0), F(1)), t, corners(i, j, n), radius)
        print(f"tile={i},{j} t={t}")
    print("gid=41 pixel=2427,933 source=13 verified=16/16 area=[1,1] A8=255")


if __name__ == "__main__":
    union_controls()
    verify(Path(sys.argv[1]))
