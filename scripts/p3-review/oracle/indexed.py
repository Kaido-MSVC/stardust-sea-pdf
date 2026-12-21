"""逐格以有理數線段掃描求真值。凸包外的曲線可換成弦而不改變該格繞數。"""

import hashlib
import sys
from fractions import Fraction as F
from itertools import pairwise
from pathlib import Path

from glyph import (
    SCALE,
    area,
    flatten,
    hull,
    integrate_spans,
    outward,
    q8,
    read_geometry,
)
from local import expand
from offset import require


def pieces(edge, depth):
    if len(edge) == 2:
        yield edge, 0
        return
    xs, ys = zip(*edge, strict=True)
    if max(xs) <= 0 or min(xs) >= 1 or max(ys) <= 0 or min(ys) >= 1:
        yield (edge[0], edge[-1]), 0
    elif not depth:
        poly = hull(edge)
        yield (edge[0], edge[-1]), area(poly) if len(poly) > 2 else 0
    else:
        for child in flatten(edge, 1):
            yield from pieces(child, depth - 1)


def pixel(edges):
    for depth in range(2, 17, 2):
        vertices = {F(0): [], F(1): []}
        error = F(0)
        for edge in edges:
            for ((x, y), (u, v)), bound in pieces(edge, depth):
                error += bound
                low, high = max(0, min(y, v)), min(1, max(y, v))
                if low >= high:
                    continue
                slope = (x - u) / (y - v)
                line = slope, x - slope * y, 1 if y < v else -1
                vertices.setdefault(low, []).append((True, line))
                vertices.setdefault(high, []).append((False, line))
        active, result = [], {}
        for a, b in pairwise(sorted(vertices)):
            for add, line in vertices[a]:
                if add:
                    active.append(line)
                else:
                    active.remove(line)
            if active:
                integrate_spans(active, a, b, result, 1)
        lo, hi = result.get(0, (0, 0))
        pad = outward(error)[1]
        lo = F(max(0, lo - pad), SCALE)
        hi = F(min(SCALE, hi + pad), SCALE)
        if hi - lo <= F(1, 4096) and q8(lo) == q8(hi):
            return q8(lo), hi - lo
    raise ValueError("格內面積界尚未收斂")


def oracle(path):
    w, h, curves = read_geometry(path)
    require(w == h)
    return raster(w, h, curves)


def raster(w, h, curves):
    result = bytearray(w * h)
    rows = {}
    widest = F(0)
    for curve in curves:
        xs, ys = zip(*curve, strict=True)
        for y in range(min(ys).__floor__(), max(ys).__ceil__()):
            rows.setdefault(y, []).append(
                (min(xs), max(xs), [(a, b - y) for a, b in curve])
            )
    for y, row in rows.items():
        for x in range(
            min(a for a, _, _ in row).__floor__(), max(b for _, b, _ in row).__ceil__()
        ):
            edges = []
            for lo, hi, curve in row:
                if lo >= x + 1 or hi <= x:
                    # 同一側的端點可用垂直弦代替。
                    side = F(int(lo >= x + 1))
                    edges.append(((side, curve[0][1]), (side, curve[-1][1])))
                else:
                    edges.append([(a - x, b) for a, b in curve])
            value, width = pixel(edges)
            result[y * w + x] = value
            widest = max(width, widest)
    return result, float(widest)


def check(root):
    cache = {}
    for size in (128, 512, 2048, 4096):
        for file in (1, 2, 3, 5):
            folder = root / f"{file}-{size}"
            source = folder / "glyph.path"
            key = hashlib.sha256(source.read_bytes()).digest()
            if key not in cache:
                cache[key] = oracle(source)
            expected, bound = cache[key]
            header, data = (folder / "local.a8").read_bytes().split(b"\n", 1)
            actual = expand(size, *map(int, header.split()), data)
            require(actual == expected, folder.name)
            print(
                folder.name,
                len(actual),
                bound,
                hashlib.sha256(actual).hexdigest(),
                flush=True,
            )


if __name__ == "__main__":
    check(Path(sys.argv[1]))
