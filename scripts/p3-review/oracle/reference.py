"""ADR-007 的有理數真值。限固定測例，不依賴產品或渲染器。"""
from fractions import Fraction as F
from time import perf_counter


def cross(a, b, p):
    return (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])


def intersect(subject, clip):
    """逆時針凸多邊形裁切。輸入點以 Fraction 表示。"""
    for a, b in zip(clip, clip[1:] + clip[:1]):
        result = []
        for p, q in zip(subject, subject[1:] + subject[:1]):
            d, e = cross(a, b, p), cross(a, b, q)
            if d >= 0:
                result.append(p)
            if (d < 0 < e) or (e < 0 < d):
                t = d / (d - e)
                result.append(tuple(u + t * (v - u) for u, v in zip(p, q)))
        subject = result
    return subject


def area(points):
    return abs(sum((cross((0, 0), p, q)
                    for p, q in zip(points, points[1:] + points[:1])), F(0))) / 2


def split(controls):
    left, right = [], []
    while controls:
        left.append(controls[0])
        right.append(controls[-1])
        controls = tuple((a + b) / 2 for a, b in zip(controls, controls[1:]))
    return tuple(left), tuple(reversed(right))


def bound_graph(controls, depth):
    """在單位方格積分 clamp(y,0,1)。x=t、y 為 Bernstein 多項式。"""
    low, high = min(controls), max(controls)
    if low >= 0 and high <= 1:
        exact = sum(controls) / len(controls)
        return exact, exact, 1
    if high <= 0 or low >= 1:
        exact = F(low >= 1)
        return exact, exact, 1
    if depth == 0:
        return max(F(0), low), min(F(1), high), 1
    a, b = split(controls)
    al, au, na = bound_graph(a, depth - 1)
    bl, bu, nb = bound_graph(b, depth - 1)
    return (al + bl) / 2, (au + bu) / 2, 1 + na + nb


def chord_bound(controls, depth):
    """x=t 時，對應 x 位置的垂直偏差也給出雙向距離上界。"""
    if depth == 0:
        n = len(controls) - 1
        return max(abs(y - ((n - i) * controls[0] + i * controls[-1]) / n)
                   for i, y in enumerate(controls))
    a, b = split(controls)
    return max(chord_bound(a, depth - 1), chord_bound(b, depth - 1))


def affine_coverage(start, end):
    """精確積分 clamp(a+(b-a)x,0,1)，切開兩條裁切線的交點。"""
    slope = end - start
    breaks = [F(0), F(1)]
    if slope:
        breaks.extend(t for bound in (0, 1)
                      if 0 < (t := (bound - start) / slope) < 1)
    breaks.sort()

    def height(t):
        return min(F(1), max(F(0), start + slope * t))

    return sum(((height(left) + height(right)) * (right - left) / 2
                for left, right in zip(breaks, breaks[1:])), F(0))


def graph_intersection(a, b, depth):
    """以冪次多項式包住兩條高度圖的交集面積，兩圖高度均在 [0, 1]。"""
    difference = tuple(p - q for p, q in zip(a, b, strict=True))

    def integrate(coefficients, left, right):
        return sum((c * (right ** i - left ** i) / i
                    for i, c in enumerate(coefficients, start=1)), F(0))

    def bound(left, right, remaining):
        low = high = F(0)
        for i, c in enumerate(difference):
            start, end = c * left ** i, c * right ** i
            low += min(start, end)
            high += max(start, end)
        if high <= 0:
            exact = integrate(a, left, right)
            return exact, exact, 1
        if low >= 0:
            exact = integrate(b, left, right)
            return exact, exact, 1
        if remaining == 0:
            integral_a = integrate(a, left, right)
            integral_b = integrate(b, left, right)
            width = right - left
            return (max(integral_a - width * high, integral_b + width * low),
                    min(integral_a, integral_b), 1)
        mid = (left + right) / 2
        lo_a, hi_a, nodes_a = bound(left, mid, remaining - 1)
        lo_b, hi_b, nodes_b = bound(mid, right, remaining - 1)
        return lo_a + lo_b, hi_a + hi_b, 1 + nodes_a + nodes_b

    return bound(F(0), F(1), depth)


def q8(value):
    return int(255 * max(F(0), min(F(1), value)) + F(1, 2))


def blend(s, b, u, v, multiply=False):
    mixed = b * s if multiply else s
    return u * (1 - v) * s + v * (1 - u) * b + u * v * mixed, u + v - u * v


def polygon(*points):
    return [tuple(map(F, p)) for p in points]


def main():
    pixel = polygon((0, 0), (1, 0), (1, 1), (0, 1))
    triangle = polygon((0, 0), (1, 0), (0, 1))
    other = polygon((0, 0), (1, 0), (1, 1))
    clipped = intersect(intersect(pixel, triangle), other)
    assert area(clipped) == F(1, 4)
    assert area(intersect(clipped, triangle)) == F(1, 4)
    assert q8(area(triangle)) == 128 and q8(F(28, 64)) == 112

    spans = [(F(k), F(k) + F(1, 2)) for k in range(8)]
    assert sum((b - a) * 2 for a, b in spans) == 8
    assert sum(q8(b - a) * 2 for a, b in spans) == 2048
    assert all(a - previous == F(1, 2)
               for previous, (a, _) in zip((b for _, b in spans), spans[1:]))
    for mul, expected in [(False, F(1, 4)), (True, F(7, 32))]:
        assert blend(F(1, 4), F(1, 2), F(1, 2), F(1, 2), mul) == (expected, F(3, 4))
    assert q8(F(7, 32)) == 56 and q8(F(3, 4)) == 191

    # y=2x-1/2，夾住後積分恰為 1/2。這也落在量化分界。
    for depth in (2, 4, 8, 12):
        lo, hi, nodes = bound_graph((F(-1, 2), F(3, 2)), depth)
        assert lo <= F(1, 2) <= hi
        print(f"line depth={depth} width={hi-lo} nodes={nodes} q={q8(lo)}..{q8(hi)}")
    # 非二進位交點 x=1/3。解析積分為 5/6，剖分區間跨量化分界。
    lo, hi, nodes = bound_graph((F(0), F(3)), 12)
    assert lo <= F(5, 6) <= hi and hi - lo <= F(1, 4096)
    print(f"crossing width={hi-lo} nodes={nodes} q={q8(lo)}..{q8(hi)}")
    # 精確值在量化分界時，繼續收斂未必能使區間落在同一階。
    exact = affine_coverage(F(0), F(3))
    assert exact == F(5, 6) and q8(exact) == 213
    # 與獨立的凸多邊形裁切及鞋帶公式交叉比對多種斜率、截距及正反方向。
    comparisons = 0
    unit = polygon((0, 0), (1, 0), (1, 1), (0, 1))
    for a in range(-9, 10):
        for b in range(-9, 10):
            left, right = F(a, 3), F(b, 3)
            under = polygon((0, -4), (1, -4), (1, right), (0, left))
            assert affine_coverage(left, right) == area(intersect(unit, under))
            comparisons += 1
    print(f"exact affine area={exact} q={q8(exact)} polygon_comparisons={comparisons}")
    # y=4x(1-x)，解析積分 2/3，葉片偏差隨剖分每級縮成 1/4。
    controls = (F(0), F(2), F(0))
    lo, hi, _ = bound_graph(controls, 8)
    assert lo == hi == F(2, 3)
    for depth in (4, 5, 6):
        start = perf_counter()
        upper = chord_bound(controls, depth)
        assert upper == F(2, 4**depth)
        print(f"quadratic depth={depth} leaves={2**depth} bound={upper} "
              f"elapsed_ms={(perf_counter()-start)*1000:.3f}")
    # A=4x(1−x)。分別在 x=3/4、x=1/5 交換較低的邊界。
    for name, other, exact, alpha in [
        ("curve-line", (0, 1, 0), F(37, 96), 98),
        ("curve-curve", (1, -2, 1), F(6, 25), 61),
    ]:
        previous_width = F(1)
        for depth in (4, 8, 12):
            start = perf_counter()
            lo, hi, nodes = graph_intersection((0, 4, -4), other, depth)
            width = hi - lo
            assert lo <= exact <= hi and width <= previous_width
            previous_width = width
            print(f"{name} depth={depth} width={width} nodes={nodes} "
                  f"q={q8(lo)}..{q8(hi)} elapsed_ms={(perf_counter()-start)*1000:.3f}")
        assert width <= F(1, 4096) and q8(lo) == alpha == q8(hi)
    # 兩條三次曲線 x³、(1−x)³ 在 x=1/2 相交。
    lo, hi, nodes = graph_intersection((0, 0, 0, 1), (1, -3, 3, -1), 12)
    assert lo <= F(1, 32) <= hi and hi - lo <= F(1, 4096)
    assert q8(lo) == q8(hi) == 8
    print(f"cubic-curve depth=12 width={hi-lo} nodes={nodes} q=8..8")
    # 直接比較閾值是不充分的。區間跨過量化分界仍需裁決。
    low, high = F(1, 2) - F(1, 16384), F(1, 2) + F(1, 16384)
    assert high - low < F(1, 4096) and (q8(low), q8(high)) == (127, 128)
    print("PASS analytic coverage, nested convex clip, dash, Normal, Multiply, ties")


if __name__ == "__main__":
    main()
