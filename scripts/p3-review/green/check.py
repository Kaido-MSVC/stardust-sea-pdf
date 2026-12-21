"""以整數區間在來源參數平面積分。完全獨立於候選曲線與 Green 公式。"""

import re
import sys
from fractions import Fraction as F
from math import isqrt
from pathlib import Path

N = 1 << 19
S = 1 << 48
R = S // 8


def require(ok):
    if not ok:
        raise ValueError("區間、遮罩或工作對帳失敗")


def cut(i, c, a, b):
    # x <= c/2 + 1/2 等價於 s >= (3-c/(2t))*sqrt(1+t²)。
    # c=1,3,5。第一片即使取最右法向點也在第一條分界左邊。
    if i == 0:
        return -R, -R
    low = 6 * i - c * N
    high = low + 6
    lower = low * (a if low >= 0 else b) // (2 * i)
    upper = -((-high * (b if high >= 0 else a)) // (2 * i + 2))
    return min(R, max(-R, lower)), min(R, max(-R, upper))


def reference():
    # B=(3t,3t²/2)，Jacobian=(3 sqrt(1+t²)-s/(1+t²))/4 > 0。
    # 裝置 y 落在 [1.21875,1.65625]，其他列全透明。
    sums = [[0, 0] for _ in range(4)]
    n2 = N * N
    for i in range(N):
        den = n2 + i * i
        end = den + 2 * i + 1
        a = isqrt(den * (S // N) ** 2)
        b = isqrt(end * (S // N) ** 2) + 1
        left = (R, R)
        for j, c in enumerate((1, 3, 5, None)):
            right = cut(i, c, a, b) if c else (-R, -R)
            # 內含區間給下界，外包區間給上界。對 s 的一次式精確積分。
            for k, (lower, upper) in enumerate(
                ((right[1], left[0]), (right[0], left[1]))
            ):
                if upper <= lower:
                    continue
                num = (lower + upper) * n2
                if k == 0:
                    term = 6 * a + (-num) // (den if num >= 0 else end)
                else:
                    term = 6 * b - num // (end if num >= 0 else den)
                sums[j][k] += (upper - lower) * term
            left = right
    return [[F(v, 8 * N * S * S) for v in pair] for pair in sums]


def check_curve(path):
    log = path.read_text(encoding="ascii")
    pixels = re.findall(r"curve x=(\d+) y=1 lo=(\S+) hi=(\S+) alpha=Some\((\d+)\)", log)
    require(len(pixels) == 4)
    mask = [[0] * 6 for _ in range(3)]
    for j, (low, high) in enumerate(reference()):
        x, lo, hi, q = pixels[j]
        require(int(x) == j and F(float(lo)) <= low <= high <= F(float(hi)))
        require(F(float(hi)) - F(float(lo)) <= F(1, 4096))
        alpha = int(low * 255 + F(1, 2))
        require(alpha == int(high * 255 + F(1, 2)) == int(q))
        mask[1][j] = alpha
        print(f"x={j} ref=[{low},{high}] A8={alpha}")
    require(f"mask={mask} " in log)
    print("parabola=18/18")


def check_events(path):
    rows = path.read_text(encoding="ascii").splitlines()
    require(len(rows) == 30)
    replay = (Path(__file__).resolve().parents[1] / "adr010" / "replay.txt").read_text(
        encoding="utf-8"
    )
    fills = {
        (int(f), int(size)): int(used)
        for f, size, used in re.findall(
            r"file=(\d+) event=\d+ size=(\d+) .*?integrated=(\d+)", replay
        )
    }
    matched = 0
    cases = [
        (g, d)
        for g in (41, 1, 5290)
        for d in ("128x128", "512x512", "1191x1684", "2048x2048", "4096x4096")
    ]
    for n, line in enumerate(rows):
        fields = dict(pair.split("=") for pair in line.split()[1:])
        gid, dim = cases[n // 2]
        require(int(fields["gid"]) == gid and fields["dim"] == dim)
        cost = {k: int(v) for k, v in fields.items() if v.isdecimal()}
        require(
            cost["used"]
            == sum(cost[k] for k in ("build", "integral", "refine", "other"))
        )
        require(cost["used"] <= cost["budget"] <= 196608)
        require(cost["patches"] * 4 <= 4096 and cost["peak"] <= 256 * 1024**2)
        if n % 2 == 0:
            require(cost["budget"] == 196608)
            standalone = cost
            continue
        require(
            all(
                cost[k] == standalone[k]
                for k in ("build", "patches", "pairs", "uncertain")
            )
        )
        require(cost["budget"] < 196608)
        width, height = map(int, dim.split("x"))
        if width == height:
            file = {41: 1, 1: 3, 5290: 5}[gid]
            require(fills[file, width] + cost["budget"] == 196608)
            matched += 1
        floor = cost["build"] + 6 * cost["pairs"]
        if floor > cost["budget"]:
            print(gid, dim, "floor", floor, "budget", cost["budget"])
            require(fields["bands"] == "Err(Limit)")
        if gid == 5290 and dim == "4096x4096":
            require(cost["budget"] == 21033 and floor > 21033)
    require(matched == 12)
    print("accounting=30/30 square_fill_match=12/12")


if __name__ == "__main__":
    root = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parent
    check_events(root / "events.txt")
    check_curve(root / "synthetic.txt")
