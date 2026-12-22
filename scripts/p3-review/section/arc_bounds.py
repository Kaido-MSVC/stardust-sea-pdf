"""獨立驗證三次 Bézier 弧長與虛線相位。僅接受固定的有理數測試資料。"""

from fractions import Fraction as Q
from math import isqrt

if not __debug__:
    raise RuntimeError("驗證必須啟用 assert")

SCALE = 1 << 80


def distance(a, b, upper):
    square = sum((x - y) ** 2 for x, y in zip(a, b, strict=True))
    units = square * SCALE**2
    n = isqrt(int(units))
    return Q(n + (upper and n * n < units), SCALE)


def bounds(curve):
    low = distance(curve[0], curve[-1], False)
    high = sum(distance(a, b, True) for a, b in zip(curve, curve[1:]))
    return low, high


def split(curve):
    left, right = [], []
    while curve:
        left.append(curve[0])
        right.append(curve[-1])
        curve = [
            tuple((x + y) / 2 for x, y in zip(a, b, strict=True))
            for a, b in zip(curve, curve[1:])
        ]
    return left, right[::-1]


def enclose(curve, goals):
    # 全段先精化到 11 層。只有無法排除目標弧長的節點再向下展開。
    stack = [(curve, Q(0), Q(1), 0)]
    found = [[] for _ in goals]
    low = high = visits = 0
    while stack:
        visits += 1
        if visits > 20000:
            raise ArithmeticError("弧長預算不足")
        part, a, b, level = stack.pop()
        lower, upper = bounds(part)
        hits = [i for i, (x, y) in enumerate(goals) if low <= y and high + upper >= x]
        if level < 11 or (hits and level < 24):
            first, last = split(part)
            mid = (a + b) / 2
            stack.extend([(last, mid, b, level + 1), (first, a, mid, level + 1)])
        else:
            for i in hits:
                found[i].append((a, b))
            low += lower
            high += upper
    return (low, high), [(row[0][0], row[-1][1]) for row in found], visits


# x=3t-t³、y=3t²，速度 3(1+t²)，故 s=3t+t³。兩段接續，跨段保留相位。
curve = [(Q(x), Q(y)) for x, y in [(0, 0), (1, 0), (2, 1), (2, 3)]]
phase = Q("0.375")
pattern = [Q(1), Q(1)]
period = sum(pattern)
goals = [k - phase for k in range(1, 9)]
prefix = (Q(0), Q(0))
for index in range(2):
    local = [(g - prefix[1], g - prefix[0]) for g in goals[4 * index : 4 * index + 4]]
    total, boxes, nodes = enclose(curve, local)
    assert total[0] <= 4 <= total[1]
    prefix = (prefix[0] + total[0], prefix[1] + total[1])
    assert (phase + prefix[0]) // period == (phase + prefix[1]) // period
    for n, (a, b) in enumerate(boxes):
        target = n + 1 - phase
        assert 3 * a + a**3 <= target <= 3 * b + b**3
        assert 6 * (b - a) <= Q(1, 65536)
        print(index, target, a, b, "position_error<=", 6 * (b - a))
    print("nodes", nodes, "phase_error<=", float(prefix[1] - prefix[0]))

# 退化折返 x=3t(1-t)，中間導數為零。前後方向相反，弧長不能用端點距離代替。
fold = [(Q(x), Q(0)) for x in [0, 1, 1, 0]]
total, boxes, nodes = enclose(fold, [(Q(3, 4), Q(3, 4))])
assert total == (Q(3, 2), Q(3, 2))
assert boxes[0][0] <= Q(1, 2) <= boxes[0][1]
print("fold", total[0], *boxes[0], "nodes", nodes)
