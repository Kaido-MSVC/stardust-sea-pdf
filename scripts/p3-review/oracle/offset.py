"""以整數多項式驗證偏移包絡。只讀取測試探針匯出的資料。"""

import json
import sys
from fractions import Fraction as F
from itertools import zip_longest
from math import comb, factorial
from pathlib import Path


def require(condition, detail="獨立參考驗證失敗"):
    if not condition:
        raise ValueError(detail)


def add(a, b, sign=1):
    return [x + sign * y for x, y in zip_longest(a, b, fillvalue=0)]


def mul(a, b):
    out = [0] * (len(a) + len(b) - 1)
    for i, x in enumerate(a):
        for j, y in enumerate(b):
            out[i + j] += x * y
    return out


def power(p):
    a, b, c, d = p
    return [a, 3 * (b - a), 3 * (a - 2 * b + c), d - 3 * c + 3 * b - a]


def integers(x, y):
    # 來源及參數都是二進有理數。
    scale = max(q.denominator for q in x + y)
    require(all(scale % q.denominator == 0 for q in x + y))
    return [int(q * scale) for q in x], [int(q * scale) for q in y], scale


def derivative(coords, lo, hi):
    _, a, b, c = power(coords)
    return [
        a + 2 * b * lo + 3 * c * lo * lo,
        (hi - lo) * (2 * b + 6 * c * lo),
        3 * c * (hi - lo) ** 2,
    ]


def positive(p):
    # k 次冪 u^k 在 n 次基底的第 i 個係數為 C(i,k)/C(n,k)。
    # 乘 n! 清除分母。全非負且非恆零，則開區間嚴格為正。
    n = len(p) - 1
    q = [v * factorial(k) * factorial(n - k) for k, v in enumerate(p)]
    return any(q) and all(
        sum(comb(i, k) * q[k] for k in range(i + 1)) >= 0 for i in range(n + 1)
    )


def prove(points, limits, normal, eps):
    # 直接驗證 |P - rot(D)/|D||² ≤ eps²。
    dx, dy, _ = integers(*(derivative(axis, *limits) for axis in zip(*points)))
    x, y, s = integers(*(power(axis) for axis in zip(*normal)))
    cross = add(mul(dx, y), mul(dy, x), -1)
    require(positive(cross))
    speed2 = add(mul(dx, dx), mul(dy, dy))
    size2 = add(mul(x, x), mul(y, y))
    num, den = eps.numerator**2, eps.denominator**2
    r = [v * den for v in size2]
    r[0] += s * s * (den - num)
    diff = add(
        [4 * s * s * den * den * v for v in mul(cross, cross)],
        mul(mul(r, r), speed2),
        -1,
    )
    require(positive(diff), limits)


def folds(points, radius):
    x, y = (derivative(axis, 0, 1) for axis in zip(*points))
    for i in range(1, 16):
        t = F(i, 16)
        vx, vy = (a + b * t + c * t * t for a, b, c in (x, y))
        ax, ay = (b + 2 * c * t for _, b, c in (x, y))
        if (radius * (vx * ay - vy * ax)) ** 2 > (vx * vx + vy * vy) ** 3:
            return i
    return None


def read(value):
    return json.loads(value, parse_float=lambda n: F(float(n)), parse_int=F)


def union_controls():
    """有理數整格反例，避免只取像素中心推論整體覆蓋。"""
    # B=(t,t²)，r=1，平端，t∈[-1/4,3/4]。求 (p-B)·B'=0。
    # 固定 t 時此式對像素座標為仿射，檢查四角即涵蓋整格。
    delta = F(1, 1024)
    ys = [F(3, 4) - delta, F(3, 4) + delta]
    for left, right, sign in [(-9, -7, 1), (-1, 1, -1), (7, 9, 1)]:
        lo, hi = F(left, 16), F(right, 16)
        for x in [-delta, delta]:
            for y in ys:

                def g(t):
                    return x + (2 * y - 1) * t - 2 * t**3

                require(sign * g(lo) > 0 > sign * g(hi))
        # 三次方程恰有三個相異根。負側第一個根不在參數域內。
        smallest = 0 if lo <= 0 <= hi else min(lo**2, hi**2)
        largest = max(lo**2, hi**2)
        require(ys[0] > largest)
        require((ys[1] - smallest) ** 2 * (1 + 4 * largest) < 1)
        # Jacobian 符號與 -g' 相同。
        if sign == 1:
            require(1 - 2 * ys[1] + 6 * smallest > 0)
        else:
            require(1 - 2 * ys[0] + 6 * largest < 0)

    # 自交 B=(t²,t³-t)。兩個參數對應同一點，方向不平行。
    def loop(t):
        return (t * t, t**3 - t)

    require(loop(-1) == loop(1) and (-2) * 2 - 2 * 2 != 0)
    # p=(1,0)，法向足方程為 t(1-t²)(1+3t²)=0，僅有三個實根。
    # 半徑 1/16 時 t=0 距離過大，另兩根皆位於筆內且同向。
    covered = []
    for t in (-1, 0, 1):
        x, y = loop(t)
        if (x - 1) ** 2 + y * y <= F(1, 16) ** 2:
            covered.append(1 + 6 * t * t - 15 * t**4 < 0)
    require(covered == [True, True])
    # 尖點 B=(3u²,u³) 在 u=0 的左右單位切向相反。
    require(derivative([3, -1, -1, 3], F(1, 2), 1)[0] == 0)
    require(derivative([-1, 1, -1, 1], F(1, 2), 1)[0] == 0)
    # 兩條垂直相交的半格寬筆畫，裁切至左半格。
    area = (F(1, 2) * 2 - F(1, 4)) / 2
    mask = round(255 * area)
    require(mask == 96)
    blue = F(mask, 2)
    red = 128 * (1 - blue / 255)
    require([round(red), 0, round(blue), round(red + blue)] == [104, 0, 48, 152])
    print(
        "fold_pixel union=255 signed_winding=0; crossing_clip=96 mode2=[104,0,48,152]"
    )


def check(path):
    curves, ends, zeros = {}, {}, set()
    count, worst = 0, 0.0
    for line in path.read_text(encoding="ascii").splitlines():
        tag, index, data = line.split(" ", 2)
        if tag == "R":
            radius = F(float(index))
            a, b, c, d, _, _ = read(data)
            scale = radius * max(
                abs(a) + abs(b), abs(c) + abs(d), abs(a) + abs(c), abs(b) + abs(d)
            )
            require(scale > 0)
        elif tag == "C":
            curves[index] = read(data)
        elif tag == "Z":
            require(all(p == read(data) for p in curves[index]))
            zeros.add(index)
        elif tag == "P":
            error, rest = data.split(" ", 1)
            bounds, poly = rest.split("] ", 1)
            limits = read(bounds + "]")
            require(ends.get(index, 0) == limits[0] < limits[1] <= 1)
            ends[index] = limits[1]
            error = F(float(error))
            require(0 < error <= F(1, 65536))
            prove(curves[index], limits, read(poly), error / scale)
            count += 1
            worst = max(worst, float(error))
        else:
            require(tag == "L")
    complete = (
        bool(curves)
        and all(t == 1 for t in ends.values())
        and not zeros.intersection(ends)
        and set(curves) == zeros.union(ends)
    )
    witnesses = [(i, t) for i, p in curves.items() if (t := folds(p, radius))]
    print(
        f"{path.parent.name} complete={complete} certified={count} zero={len(zeros)} max_px={worst:.10g} "
        f"fold_segments_at_least={len(witnesses)} first={witnesses[:1]}",
        flush=True,
    )
    return complete


if __name__ == "__main__":
    union_controls()
    incomplete = []
    for file in (1, 2, 3, 5):
        for size in (128, 512, 2048, 4096):
            if not check(Path(sys.argv[1]) / f"{file}-{size}" / "offset.txt"):
                incomplete.append((file, size))
    if incomplete:
        raise SystemExit(f"未完整產生偏移包絡 {incomplete}")
