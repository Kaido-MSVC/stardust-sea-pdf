"""以 Fraction 核對 glyph.path 的非零填色與完整 A8 遮罩。"""
import hashlib
import sys
from fractions import Fraction as F
from itertools import pairwise
from pathlib import Path
from time import perf_counter

from reference import affine_coverage, area, cross, intersect, polygon, q8, split


SCALE = 1 << 80


def read_geometry(path):
    lines = path.read_text(encoding="ascii").splitlines()
    width, height = map(int, lines[0].split())
    paths, contour, origin, current, rect = [], [], None, None, None
    for line in lines[1:]:
        operation, *data = line.split()
        values = [F.from_float(float(value)) for value in data]
        points = list(zip(values[::2], values[1::2], strict=True))
        if operation == "R":
            rect = points
        elif operation in ("M", "Z"):
            if contour:
                contour.append((current, origin))
                paths.extend(contour)
                contour = []
            if operation == "M":
                origin = current = points[0]
            else:
                current = origin
        else:
            assert operation in ("C", "L") and current is not None
            contour.append((current, *points))
            current = points[-1]
    if contour:
        paths.extend([*contour, (current, origin)])
    coordinates = list(zip(*(point for edge in paths for point in edge), strict=True))
    low, high = [min(axis) for axis in coordinates], [max(axis) for axis in coordinates]
    if rect is not None:
        for axis, ends in enumerate(zip(*rect, strict=True)):
            assert min(ends) <= low[axis] <= high[axis] <= max(ends), "需要裁切參考"
    assert 0 <= low[0] <= high[0] <= width and 0 <= low[1] <= high[1] <= height
    return width, height, paths


def hull(points):
    unique = sorted(set(points))
    sides = []
    for sequence in (unique, reversed(unique)):
        side = []
        for point in sequence:
            while len(side) >= 2 and cross(side[-2], side[-1], point) <= 0:
                side.pop()
            side.append(point)
        sides.extend(side[:-1])
    return sides


def flatten(points, depth):
    if depth == 0 or len(points) == 2:
        yield points
        return
    halves = zip(*(split(tuple(axis)) for axis in zip(*points, strict=True)), strict=True)
    for x, y in halves:
        yield from flatten(tuple(zip(x, y, strict=True)), depth - 1)


def outward(value):
    value *= SCALE
    return value.numerator // value.denominator, -(-value.numerator // value.denominator)


def integrate_spans(active, start, end, pixels, widths):
    while start < end:
        # 恰在事件層級相遇的邊，右側次序由斜率決定。
        active.sort(key=lambda edge: (edge[0] * start + edge[1], edge[0]))
        boundary = end
        for (m, b, _), (n, c, _) in pairwise(active):
            if m > n:
                crossing = (c - b) / (m - n)
                if start < crossing < boundary:
                    boundary = crossing
        winding = 0
        for line in active:
            previous, winding = winding, winding + line[2]
            if previous == 0 and winding != 0:
                left = line
            if previous != 0 and winding == 0:
                l0, l1 = (left[0] * y + left[1] for y in (start, boundary))
                r0, r1 = (line[0] * y + line[1] for y in (start, boundary))
                for pixel in range(max(0, min(l0, l1).__floor__()),
                                   min(widths, max(r0, r1).__ceil__())):
                    covered = affine_coverage(r0 - pixel, r1 - pixel)
                    covered -= affine_coverage(l0 - pixel, l1 - pixel)
                    lower, upper = outward(covered * (boundary - start))
                    lo, hi = pixels.get(pixel, (0, 0))
                    pixels[pixel] = (lo + lower, hi + upper)
        assert winding == 0
        start = boundary


def reference(width, height, paths, depth):
    vertices, errors, count = {}, {}, 0
    for edge in paths:
        for piece in flatten(edge, depth):
            count += 1
            a, b = piece[0], piece[-1]
            if a[1] != b[1]:
                slope = (b[0] - a[0]) / (b[1] - a[1])
                line = slope, a[0] - slope * a[1], 1 if b[1] > a[1] else -1
                lo, hi = sorted([a[1], b[1]])
                vertices.setdefault(lo, []).append((True, line))
                vertices.setdefault(hi, []).append((False, line))
            boundary = hull(piece)
            if len(boundary) < 3:
                continue
            x, y = list(zip(*boundary, strict=True))
            for row in range(min(y).__floor__(), max(y).__ceil__()):
                for col in range(min(x).__floor__(), max(x).__ceil__()):
                    pixel = polygon((col, row), (col+1, row), (col+1, row+1), (col, row+1))
                    _, error = outward(area(intersect(boundary, pixel)))
                    key = row, col
                    errors[key] = errors.get(key, 0) + error

    levels = sorted(set(vertices) | set(map(F, range(height + 1))))
    active, rows = [], {}
    for start, end in pairwise(levels):
        for entering, line in vertices.get(start, []):
            if entering:
                active.append(line)
            else:
                active.remove(line)
        if active:
            row = start.__floor__()
            integrate_spans(active, start, end, rows.setdefault(row, {}), width)

    ambiguous, result = 0, bytearray(width * height)
    max_width = 0
    for y in range(height):
        for x in range(width):
            low, high = rows.get(y, {}).get(x, (0, 0))
            error = errors.get((y, x), 0)
            lo, hi = max(0, low - error), min(SCALE, high + error)
            max_width = max(max_width, hi - lo)
            first, last = q8(F(lo, SCALE)), q8(F(hi, SCALE))
            if first != last:
                ambiguous += 1
            result[y * width + x] = first
    return result, count, ambiguous, float(F(max_width, SCALE))


def main(directory):
    width, height, paths = read_geometry(directory / "glyph.path")
    candidate = (directory / "glyph.a8").read_bytes()
    for depth in (1, 2, 3, 4, 5, 6):
        start = perf_counter()
        result, edges, ambiguous, uncertainty = reference(width, height, paths, depth)
        print(f"depth={depth} edges={edges} ambiguous={ambiguous} width_max={uncertainty:.9g} "
              f"elapsed_ms={(perf_counter() - start) * 1000:.1f}", flush=True)
        if ambiguous == 0:
            assert result == candidate, "遮罩與獨立參考不同"
            print(f"PASS pixels={width * height} nonzero={sum(bool(x) for x in result)} "
                  f"sha256={hashlib.sha256(result).hexdigest()}")
            return
    raise SystemExit("獨立區間仍跨量化階")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
