"""獨立整格真值與顯式臨界線的分片下界。只使用匯出來源與有理數。"""

import sys
from fractions import Fraction as F
from functools import lru_cache
from itertools import pairwise, product
from math import comb
from pathlib import Path

from offset import add, derivative, mul, read, require, union_controls


def crossing():
    # B=(t²,t³-t)，在兩個參數區間逐一證明四角法向足異號及整段距離。
    delta = F(1, 1024)
    for sign in (-1, 1):
        lo, hi = sign - 2 * delta, sign + 2 * delta
        for x, y in product((1 - delta, 1 + delta), (-delta, delta)):

            def g(t):
                return (x - t * t) * 2 * t + (y - t**3 + t) * (3 * t * t - 1)

            require(g(lo) > 0 > g(hi))
        # 各座標皆單調，距離用兩軸最大絕對值的平方和。
        dx = max(abs(t * t - 1) for t in (lo, hi)) + delta
        dy = max(abs(t**3 - t) for t in (lo, hi)) + delta
        require(dx**2 + dy**2 < F(1, 256))
    # 拋物線外部測例整格的垂直距離已超過半徑。
    require(3 - delta - F(9, 16) > 1)
    # 每個事件量化一次。半透明藍色只套用一次，不能按根數累加。
    blue = F(255, 2)
    red = (1 - blue / 255) * 128
    quantized = [(value + F(1, 2)) // 1 for value in (red, 0, blue, red + blue)]
    require(quantized == [64, 0, 128, 192])
    print("crossing=255 outside=0 area_width=0 folded_mode2=[64,0,128,192]")


def partition(coeffs, depth=0):
    # Bernstein 係數同號即可證明整個開區間。混號且未收斂的格不指定方向。
    if min(coeffs) >= 0 and max(coeffs) > 0:
        return [1]
    if max(coeffs) <= 0:
        return [-1]
    if depth == 24:
        return [0]
    left, right = [], []
    while coeffs:
        left.append(coeffs[0])
        right.append(coeffs[-1])
        coeffs = [(a + b) / 2 for a, b in pairwise(coeffs)]
    return partition(left, depth + 1) + partition(right[::-1], depth + 1)


def arcs(points, radius):
    x, y = (derivative(axis, 0, 1) for axis in zip(*points, strict=True))
    det = add(mul(x, [y[1], 2 * y[2]]), mul(y, [x[1], 2 * x[2]]), -1)
    speed = add(mul(x, x), mul(y, y))
    if not any(speed):
        return 0, 0
    p = add([v * radius**2 for v in mul(det, det)], mul(mul(speed, speed), speed), -1)
    n = len(p) - 1
    bern = [
        sum(p[k] * F(comb(i, k), comb(n, k)) for k in range(i + 1))
        for i in range(n + 1)
    ]
    signs = partition(bern)
    # 中間若未證明存在嚴格負值，就算同一段。這只能給出下界。
    known = [-1, *(v for v in signs if v)]
    return sum(a < b for a, b in pairwise(known)), signs.count(0)


@lru_cache(maxsize=4)
def count(source):
    radius = F(float(source[0].split()[1]))
    counts = [
        arcs(read(line.split(" ", 2)[2]), radius)
        for line in source
        if line.startswith("C ")
    ]
    return sum(a for a, _ in counts), sum(b for _, b in counts)


def main(root):
    union_controls()
    crossing()
    for index in (1, 2, 3, 5):
        for size in (128, 512, 2048, 4096):
            folder = root / f"{index}-{size}"
            lines = (folder / "offset.txt").read_text(encoding="ascii").splitlines()
            source = (lines[0].split("[")[0], *(s for s in lines if s.startswith("C ")))
            minimum, uncertain = count(source)
            edges = 2 * sum(s.startswith(("P ", "L ")) for s in lines)
            print(
                folder.name,
                "critical_arcs_min",
                minimum,
                "mixed",
                uncertain,
                "offset_emitted",
                edges,
                "combined_min",
                edges + minimum,
            )


if __name__ == "__main__":
    main(Path(sys.argv[1]))
