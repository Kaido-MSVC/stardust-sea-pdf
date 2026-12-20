"""核對兩個原型在額度耗盡前判定的透明格。與產品無執行期連結。"""

import re
import sys
from fractions import Fraction as F
from itertools import pairwise, product
from math import ceil, floor
from pathlib import Path

from offset import read, require
from reference import split


def outside(curve, box, radius, depth):
    # 各軸控制點凸包至格子的最小距離。
    distance = sum(
        max(0, min(axis) - hi, lo - max(axis)) ** 2
        for axis, (lo, hi) in zip(curve, box, strict=True)
    )
    if distance > radius**2:
        return True
    # (p-B) 與切向量均是凸組合，所有控制向量配對同號即可排除法向足。
    x, y = curve
    signs = set()
    for u, v in product(*box):
        for a, b in zip(x, y, strict=True):
            for (x0, x1), (y0, y1) in zip(pairwise(x), pairwise(y), strict=True):
                g = (u - a) * (x1 - x0) + (v - b) * (y1 - y0)
                signs.add((g > 0) - (g < 0))
    if signs in ({1}, {-1}):
        return True
    if depth == 0:
        return False
    return all(
        outside(half, box, radius, depth - 1)
        for half in zip(split(x), split(y), strict=True)
    )


def verify(folder, size, count):
    curves = []
    lines = (folder / "offset.txt").read_text(encoding="ascii").splitlines()
    radius = F(float(lines[0].split()[1]))
    a, b, c, d, e, f = read(lines[0].split(" ", 2)[2])
    require(a * d and not b and not c)
    for line in lines[1:]:
        tag, _, data = line.split(" ", 2)
        if tag in ("L", "C"):
            points = read(data)
            if tag == "L":
                points = [points[0], points[-1]]
            curves.append(tuple(zip(*points, strict=True)))
    ranges = []
    for i, scale, offset in ((0, a, e), (1, d, f)):
        values = [v for curve in curves for v in curve[i]]
        ends = sorted(
            v * scale + offset for v in (min(values) - radius, max(values) + radius)
        )
        # 三次向外取界。每次含捨入至多 2 ulp，依下列量級上限，
        # 最終誤差小於 2⁻³⁵。若可能多出一格就拒絕套用此參考範圍。
        require(max(map(abs, values)) + radius < 1024)
        require(abs(scale) < 8 and abs(offset) < 8192)
        require(all(abs(x - round(x)) > F(1, 2**35) for x in ends))
        ranges.append(range(max(0, floor(ends[0])), min(size, ceil(ends[1]))))
    require(count <= len(ranges[0]) * len(ranges[1]))
    for i in range(count):
        row, col = divmod(i, len(ranges[0]))
        box = [
            sorted((v - offset) / scale for v in (n, n + 1))
            for n, scale, offset in ((ranges[0][col], a, e), (ranges[1][row], d, f))
        ]
        for curve in curves:
            if any(len(set(axis)) > 1 for axis in curve):
                require(outside(curve, box, radius, 16), (folder.name, row, col))
    print(
        folder.name,
        "certified_empty_per_method",
        count,
        "area_error=0" if count else "no_pixels",
    )


def check(root, log):
    entries = log.read_text(encoding="utf-8").splitlines()
    seen = set()
    for pos, line in enumerate(entries):
        if match := re.match(r"file=(\d+) event=\d+ size=(\d+) ", line):
            file, size = map(int, match.groups())
            require((file, size) not in seen)
            seen.add((file, size))
            counts = []
            for i, method in enumerate(("Jacobian", "Distance"), 1):
                fields = dict(item.split("=") for item in entries[pos + i].split())
                require(fields["method"] == method and fields["body"] == "Err(Limit)")
                require(fields["nonzero"] == "0" and fields["work"] == "196608")
                counts.append(int(fields["pixels"]))
            require(counts[0] == counts[1])
            verify(root / f"{file}-{size}", size, counts[0])
    require(seen == set(product((1, 2, 3, 5), (128, 512, 2048, 4096))))


if __name__ == "__main__":
    check(Path(sys.argv[1]), Path(sys.argv[2]))
