"""以完整橫截線證明法向帶聯集的四分樹工作量下界。只供離線驗收。"""

import sys
from fractions import Fraction as F
from pathlib import Path

from glyph import flatten
from ink import check_curve, evaluate
from offset import read, require


def outside(points, segment, radius, depth):
    # Bézier 位於控制點外框內。以外框至截線的最短距離排除整段。
    distance = sum(
        max(min(axis) - max(line), min(line) - max(axis), 0) ** 2
        for axis, line in zip(
            zip(*points, strict=True), zip(*segment, strict=True), strict=True
        )
    )
    if distance > radius**2:
        return True
    if not depth or len(points) == 2:
        return False
    return all(
        outside(child, segment, radius, depth - 1) for child in flatten(points, 1)
    )


def prove(curves, matrix, radius, source, axis, start, row):
    # 對每個橫截位置各找一個帶內點與一個帶外點，兩者都在同一像素內。
    def user(u, v):
        return tuple(
            (n - offset) / scale
            for n, (scale, offset) in zip(
                (u, v) if axis == 0 else (v, u), matrix, strict=True
            )
        )

    curve = curves[source]
    axes = list(zip(*curve, strict=True))
    samples = [(F(i, 64), [evaluate(a, F(i, 64)) for a in axes]) for i in range(1, 64)]
    for i in range(8):
        a = F(start) + F(i, 8)
        ends = (a, a + F(1, 8))
        mid = user(a + F(1, 16), F(row))
        t, point = min(samples, key=lambda entry: abs(entry[1][axis] - mid[axis]))
        scale, offset = matrix[1 - axis]
        near = max(row, min(row + 1, point[1 - axis] * scale + offset))
        corners = [user(u, F(near)) for u in ends]
        try:
            check_curve(curve, (F(0), F(1)), t, corners, radius * F(999999, 1000000))
        except ValueError:
            return False
        for far in (row, row + 1):
            segment = [user(u, F(far)) for u in ends]
            if all(outside(points, segment, radius, 7) for points in curves.values()):
                break
        else:
            return False
    return True


def witnesses(path, product):
    header, *body = path.read_text(encoding="ascii").splitlines()
    tag, value, transform = header.split(" ", 2)
    require(tag == "R" and path.parent.name.endswith("-4096"))
    if product:
        tag, other_radius, transform = product.read_text(encoding="ascii").split(" ", 2)
        require(tag == "R" and value == other_radius)
    radius = F(float(value))
    a, b, c, d, e, f = read(transform)
    require(a and d and not b and not c and radius > 0)
    matrix = [(a, e), (d, f)]
    curves = {}
    for line in body:
        kind, source, raw = line.split(" ", 2)
        require(kind in ("L", "C") and source not in curves)
        control = read(raw)
        require(len(control) == 4 and all(len(point) == 2 for point in control))
        curves[source] = control if kind == "C" else [control[0], control[-1]]
    seen = set()
    for source, points in curves.items():
        for axis in (0, 1):
            projected = [
                [n * scale + offset for n in coords]
                for coords, (scale, offset) in zip(
                    zip(*points, strict=True), matrix, strict=True
                )
            ]
            for start in range(
                min(projected[axis]).__ceil__(), max(projected[axis]).__floor__()
            ):
                for row in range(
                    min(projected[1 - axis]).__floor__(),
                    max(projected[1 - axis]).__ceil__(),
                ):
                    x, y = (start, row) if axis == 0 else (row, start)
                    width, height = (1191, 1684) if product else (4096, 4096)
                    if (x, y) in seen or not (0 <= x < width and 0 <= y < height):
                        continue
                    if prove(curves, matrix, radius, source, axis, start, row):
                        seen.add((x, y))
                        print(
                            path.parent.name,
                            width,
                            height,
                            source,
                            axis,
                            x,
                            y,
                            flush=True,
                        )
                        if len(seen) == 7:
                            return len(seen)
    return len(seen)


if __name__ == "__main__":
    count = witnesses(
        Path(sys.argv[1]), Path(sys.argv[2]) if len(sys.argv) > 2 else None
    )
    # 第 0 至 11 層每一條帶至少一個未決子格。每格產生四個子格，
    # 各至少一次排入及一次分類。未計根節點、求根和其他費用。
    minimum = count * 8 * sum(2**depth for depth in range(12))
    print("certified", count, "work_min", minimum)
    require(minimum > 196608, "尚不足以證明超額")
