"""C3 內部見證。用精確有理數檢查所有子格，沒有證明的部分一律保留未知。"""

import sys
from fractions import Fraction as F
from itertools import pairwise, product
from pathlib import Path

from offset import read, require

GRID = 128


def evaluate(values, t):
    while len(values) > 1:
        values = [(1 - t) * a + t * b for a, b in pairwise(values)]
    return values[0]


def check_curve(points, limits, t, corners, radius):
    axes = list(zip(*points, strict=True))
    low, high = limits
    require(0 <= low <= t <= high <= 1 and low < high)
    speeds = [[(len(axis) - 1) * (b - a) for a, b in pairwise(axis)] for axis in axes]
    # 將二次速度在子區間重新表示成 Bernstein 係數，至少一軸嚴格同號。
    regular = False
    for speed in speeds:
        left, right = (evaluate(speed, s) for s in limits)
        mid = 2 * evaluate(speed, (low + high) / 2) - (left + right) / 2
        regular |= min(left, mid, right) > 0 or max(left, mid, right) < 0
    require(regular, "速度可能為零")
    for p in corners:
        # 端點導數條件對 p 仿射，平方距離為凸函數，四角涵蓋整個子格。
        for s, sign in ((low, 1), (high, -1)):
            g = sum(
                (v - evaluate(axis, s)) * evaluate(speed, s)
                for v, axis, speed in zip(p, axes, speeds, strict=True)
            )
            require(g * sign > 0, "缺少內部最小值證明")
        require(
            sum((v - evaluate(axis, t)) ** 2 for v, axis in zip(p, axes, strict=True))
            <= radius**2,
            "超出筆寬",
        )


def verify(lines, size, clip):
    _, radius, device = lines[0].split(" ", 2)
    radius = F(float(radius))
    a, b, c, d, e, f = read(device)
    require(radius > 0 and a * d and not b and not c)
    curves = {}
    marked = set()
    pixel = None
    for line in lines[1:]:
        tag, index, data = line.split(" ", 2)
        if tag in ("L", "C"):
            points = read(data)
            require(index not in curves and pixel is None)
            curves[index] = [points[0], points[-1]] if tag == "L" else points
        elif tag == "P":
            require(pixel is None)
            x, y, count = map(int, line[2:].split())
            require(0 <= x < size and 0 <= y < size)
            require(
                all(
                    min(u, v) <= p and p + 1 <= max(u, v)
                    for p, u, v in zip((x, y), clip[:2], clip[2:], strict=True)
                )
            )
            pixel = (x, y, count)
        else:
            require(tag == "W" and pixel is not None)
            x, y, _ = pixel
            cell, low, high, t = data.rsplit(" ", 3)
            left, top, side = map(int, cell.strip("[]").split(","))
            require(0 < side <= GRID)
            require(
                x * GRID <= left
                and left + side <= (x + 1) * GRID
                and y * GRID <= top
                and top + side <= (y + 1) * GRID
            )
            cells = set(product(range(left, left + side), range(top, top + side)))
            require(marked.isdisjoint(cells), "重複計算覆蓋")
            marked.update(cells)
            xs = [(F(u, GRID) - e) / a for u in (left, left + side)]
            ys = [(F(v, GRID) - f) / d for v in (top, top + side)]
            check_curve(curves[index], (F(low), F(high)), F(t), product(xs, ys), radius)
    require(pixel is not None and len(marked) == pixel[2])
    coverage = F(len(marked), GRID**2)
    byte = (coverage * 255 + F(1, 2)) // 1
    require(byte > 0)
    return pixel[:2], coverage, byte


def check(root):
    for file, size in product((1, 2, 3, 5), (128, 512, 2048, 4096)):
        folder = root / f"{file}-{size}"
        lines = (folder / "ink.txt").read_text(encoding="ascii").splitlines()
        rect = (
            (folder / "glyph.path").read_text(encoding="ascii").splitlines()[1].split()
        )
        require(rect[0] == "R")
        clip = [F(float(x)) for x in rect[1:]]
        pixel, amount, byte = verify(lines, size, clip)
        print(
            folder.name,
            pixel,
            "area_min",
            amount,
            "A8",
            byte if amount == 1 else f"[{byte},255]",
        )
        if amount == 1:
            # 重複最後一塊不能增加覆蓋或被視為有效證明。
            try:
                verify([*lines, lines[-1]], size, clip)
            except ValueError as error:
                require(str(error) == "重複計算覆蓋")
            else:
                raise ValueError("重複子格未拒絕")


if __name__ == "__main__":
    check(Path(sys.argv[1]))
