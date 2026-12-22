"""以有理數驗證 ADR-016 圓弧三次曲線的半徑恆等式與誤差上界。

令 T=tan(θ/4)。兩側乘以 (1+T²)⁴ 後，都是 t 的 6 次以下、T 的 16 次以下多項式。
在 7×17 個以上的相異有理點完全相等，即可確定恆等。
"""

from fractions import Fraction as Q

if not __debug__:
    raise RuntimeError("驗證需要啟用 assert")


def radius(tangent, t):
    """單位圓弧的 PDF 三次曲線在參數 t 的半徑平方。"""
    k = Q(4, 3) * tangent
    # 半角公式套用兩次，得到 θ=4h 的有理正弦與餘弦。
    c2, s2 = (1 - tangent**2) / (1 + tangent**2), 2 * tangent / (1 + tangent**2)
    c, s = c2 * c2 - s2 * s2, 2 * s2 * c2
    points = [(Q(1), Q(0)), (Q(1), k), (c + k * s, s - k * c), (c, s)]
    weight = [(1 - t) ** 3, 3 * t * (1 - t) ** 2, 3 * t * t * (1 - t), t**3]
    x, y = (sum(w * p[i] for w, p in zip(weight, points, strict=True)) for i in (0, 1))
    return x * x + y * y


checked = 0
for i in range(1, 21):
    tangent = Q(i, 47)
    factor = tangent**6 / (1 + tangent**2) ** 2
    for j in range(13):
        t = Q(j, 12)
        excess = radius(tangent, t) - 1
        assert excess == 16 * factor * (t * (1 - t) * (1 - 2 * t)) ** 2
        # ρ≥1，且 ρ−1 ≤ (ρ²−1)/2 ≤ (2/27)·sin⁶h/cos²h。
        assert 0 <= excess <= Q(4, 27) * factor
        checked += 1

# s²(1−4s) 在 [0,1/4] 的導數 2s(1−6s) 只在 0 與 1/6 為零，最大值為 1/108。
s = Q(1, 6)
assert s * s * (1 - 4 * s) == Q(1, 108) and 16 * Q(1, 108) == Q(4, 27)
print(f"identity points={checked} bound=2/27")
