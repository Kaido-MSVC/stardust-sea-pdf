"""用有理數 Bernstein 係數隔離法向帶折返臨界點。輸入為已映射的 binary64 中心線。"""

from fractions import Fraction as Q
from math import comb
from pathlib import Path
import hashlib
import json
import sys

if not __debug__:
    raise RuntimeError("驗證需要啟用 assert")


def plus(p, q, scale=1):
    assert len(p) == len(q)
    return [a + scale * b for a, b in zip(p, q, strict=True)]


def times(p, q):
    m, n = len(p) - 1, len(q) - 1
    c = [Q(0)] * (m + n + 1)
    for i, a in enumerate(p):
        for j, b in enumerate(q):
            c[i + j] += a * b * comb(m, i) * comb(n, j) / comb(m + n, i + j)
    return c


def diff(p):
    return [(len(p) - 1) * (b - a) for a, b in zip(p, p[1:])]


def split(p):
    left, right = [], []
    while p:
        left.append(p[0])
        right.append(p[-1])
        p = [(a + b) / 2 for a, b in zip(p, p[1:])]
    return left, right[::-1]


def positive(p, depth=0):
    if min(p) > 0:
        return
    assert p[0] > 0 and p[-1] > 0 and depth < 24
    for half in split(p):
        positive(half, depth + 1)


def isolate(p, depth=0, index=0):
    # 只列開區間內的根。二分點的根由父節點精確登記一次。
    signs = [a > 0 for a in p if a]
    assert signs
    variations = sum(a != b for a, b in zip(signs, signs[1:]))
    if not variations:
        return []
    if variations == 1 and depth >= 24 and p[0] and p[-1]:
        return [(index, index + 1)]
    assert depth < 24
    a, b = split(p)
    middle = (2 * index + 1) << (23 - depth)
    roots = [] if a[-1] else [(middle, middle)]
    return (
        isolate(a, depth + 1, 2 * index) + roots + isolate(b, depth + 1, 2 * index + 1)
    )


def analyze(points, r):
    u, v = [diff(p) for p in zip(*points, strict=True)]
    lam = [Q(1)]
    if points[0] == points[1] and points[2] == points[3]:
        return None
    if points[0] == points[1]:
        u, v = ([2 * p[1], p[2]] for p in (u, v))
        lam = [Q(0), Q(1)]
    elif points[2] == points[3]:
        u, v = ([p[0], 2 * p[1]] for p in (u, v))
        lam = [Q(1), Q(0)]
    sq = plus(times(u, u), times(v, v))
    positive(sq)
    k = plus(times(u, diff(v)), times(v, diff(u)), -1)
    a = times(times(lam, lam), times(times(sq, sq), sq))
    b = times(k, k)
    b = times(b, [Q(1)] * (len(a) - len(b) + 1))
    f = plus(a, b, -r * r)
    return f, isolate(f)


def check(file, gid):
    root = Path(sys.argv[1])
    raw = (root / f"{file}-4096/ink.txt").read_bytes()
    digest = hashlib.sha256(raw).hexdigest().upper()
    evidence = (Path(__file__).parent.parent / "adr010/bounds.txt").read_text(
        encoding="utf8"
    )
    assert f"file={file} ink_sha256={digest}" in evidence
    header, *lines = raw.decode().splitlines()
    for size in [128, 512, 2048]:
        other, *rest = (root / f"{file}-{size}/ink.txt").read_text().splitlines()
        assert other.split()[1] == header.split()[1] and rest == lines
    r = Q(float(header.split()[1]))
    folds = regular = constant = ends = 0
    all_roots = []
    for line in lines:
        kind, number, data = line.split(" ", 2)
        points = [tuple(map(Q, pt)) for pt in json.loads(data)]
        if len(set(points)) == 1:
            constant += 1
            continue
        if kind == "L":
            assert points[0] != points[-1]
            continue
        assert kind == "C"
        result = analyze(points, r)
        if result is None:
            continue
        regular += 1
        f, roots = result
        ends += int(f[0] == 0) + int(f[-1] == 0)
        if min(f[0], f[-1]) < 0 or any(left != right for left, right in roots):
            folds += 1
        all_roots.extend((int(number), left, right) for left, right in roots)
    print(
        f"gid={gid} regular_after_factoring={regular} constant={constant} fold_witnesses={folds} endpoint_zeros={ends} interior_roots={len(all_roots)}"
    )
    for number, left, right in all_roots:
        print(number, left, right)


for index, glyph in [(1, 41), (3, 1), (5, 5290)]:
    check(index, glyph)
