"""僅處理本機測試輸出。從 ADR-010 中心線建立圓盤聯集參考，另驗證實際合成。"""

import hashlib
import json
import math
from fractions import Fraction as F
import subprocess
import sys
from pathlib import Path

WITNESS = sys.argv[1:2] == ["--witness"]
BANDS, SOLO, EVENT, REF = map(Path, sys.argv[2:] if WITNESS else sys.argv[1:])
BOUNDS = (Path(__file__).parent.parent / "adr010/bounds.txt").read_text(encoding="utf8")
if not __debug__:
    raise RuntimeError("驗證需要啟用 assert")


def source(file, w):
    if WITNESS:
        assert (file, w) == (3, 1191)
        doc = (SOLO / "ink.txt").read_bytes()
        assert hashlib.sha256(doc).hexdigest() == (
            "119943076704d30b997634eecb48f8b3ee938d146bfeaa2718ea7f53500d3b92"
        )
        header, *lines = doc.decode().splitlines()
    else:
        path = BANDS / f"{file}-{4096 if w == 1191 else w}/ink.txt"
        doc = path.read_bytes()
        header, *lines = doc.decode().splitlines()
        proof, formal = BOUNDS.split(f"file={file} ink_sha256=")[1].splitlines()[:2]
        if w in (1191, 4096):
            assert hashlib.sha256(doc).hexdigest().upper() == proof
        if w == 1191:
            header = formal
    _, radius, matrix = header.split(" ", 2)
    a, b, c, d, e, f = json.loads(matrix)
    assert b == c == 0
    r = F(float(radius))
    curves = []
    starts = {}
    ends = {}
    origin = None

    def sub(p, q):
        return p[0] - q[0], p[1] - q[1]

    def unit(v):
        sq = v[0] ** 2 + v[1] ** 2
        assert sq > F(1, 1 << 48)
        norm = F(math.isqrt(int(sq * (1 << 256))), 1 << 128)
        return v[0] / norm, v[1] / norm

    for item in lines:
        _, _, control = item.split(" ", 2)
        points = [(F(x) / r, F(y) / r) for x, y in json.loads(control)]
        if len(set(points)) == 1:
            continue
        if origin is None:
            origin = points[0]
        points = [sub(v, origin) for v in points]
        p, *_, q = points
        assert p not in starts and q not in ends
        starts[p] = next(sub(v, p) for v in points if v != p)
        ends[q] = next(sub(q, v) for v in reversed(points) if v != q)
        curves.append([complex(*pt) for pt in points])
    assert starts.keys() == ends.keys()
    joins = []
    for p, u in ends.items():
        v = starts[p]
        turn = u[0] * v[1] - u[1] * v[0]
        ux, uy = unit(u)
        vx, vy = unit(v)
        denom = 1 + ux * vx + uy * vy
        assert denom > F(1, 10)
        if not turn:
            continue
        side = -1 if turn > 0 else 1
        normals = [
            (0, 0),
            (-uy, ux),
            (-(uy + vy) / denom, (ux + vx) / denom),
            (-vy, vx),
        ]
        quad = [complex(p[0] + side * x, p[1] + side * y) for x, y in normals]
        joins.append(quad if turn > 0 else quad[::-1])
    a, d = F(a) * r, F(d) * r
    e, f = F(e) + origin[0] * a, F(f) + origin[1] * d
    assert max(abs(z) for q in curves + joins for z in q) < 300
    return curves, joins, (a, d, e, f)


def composite(prefix, mask):
    def read(tag):
        header, *lines = (EVENT / f"{prefix}-{tag}.txt").read_text().splitlines()
        assert header == "Normal [0.0, 0.0, 0.0] 1 [0.0, 0.0, 0.0] 1"
        pixels = {}
        for line in lines:
            x, y, k, *rgba = map(int, line.split())
            assert (x, y) not in pixels and 0 < k <= 255 and len(rgba) == 4
            pixels[x, y] = k, rgba
        return pixels

    result = {}
    counts = []
    for phase in ("f", "s"):
        before, after = read(phase + "b"), read(phase + "a")
        assert before.keys() == after.keys()
        if phase == "s":
            assert mask == {p: k for p, (k, _) in before.items()}
        for p, (k, rgba) in before.items():
            assert rgba == result.get(p, rgba)
            out = [(v * (255 - k) + 127) // 255 for v in rgba]
            out[3] += k
            assert after[p] == (k, out)
            result[p] = out
        counts.append(len(before))
    return counts


def check(file, gid, w):
    prefix = f"{gid}-{w}"
    raw = (SOLO / f"{prefix}.a8").read_bytes()
    assert raw == (EVENT / f"{prefix}.a8").read_bytes()
    header, data = raw.split(b"\n", 1)
    width, h, left, t, right, bottom = map(int, header.split())
    assert width == w and h == (1684 if w == 1191 else w)
    assert len(data) == (right - left) * (bottom - t)
    assert 0 <= left < right <= w and 0 <= t < bottom <= h
    mask = {
        (left + i % (right - left), t + i // (right - left)): v
        for i, v in enumerate(data)
        if v
    }
    if prefix == "41-4096":
        assert mask[2427, 933] == 255
    counts = composite(prefix, mask)
    curves, joins, (a, d, e, f) = source(file, w)
    pts = [z for q in curves for z in q]
    xs = [z.real * a + e for z in pts]
    ys = [z.imag * d + f for z in pts]
    # miter limit 10，完整外框之外覆蓋必為零
    x0 = max(0, math.floor(min(xs) - 10 * abs(a)) - 1)
    x1 = min(w, math.ceil(max(xs) + 10 * abs(a)) + 1)
    y0 = max(0, math.floor(min(ys) - 10 * abs(d)) - 1)
    y1 = min(h, math.ceil(max(ys) + 10 * abs(d)) + 1)
    assert all(x0 <= x < x1 and y0 <= y < y1 for x, y in mask)
    rows = [
        f"{len(curves)} {len(joins)} {float(1 / (2 * abs(a)))} {float(1 / (2 * abs(d)))}"
    ]
    rows.extend(" ".join(f"{z.real} {z.imag}" for z in q) for q in curves + joins)
    for y in range(y0, y1):
        for x in range(x0, x1):
            rows.append(
                f"{float((x + F(1, 2) - e) / a)} {float((y + F(1, 2) - f) / d)} {mask.get((x, y), 0)} {x} {y}"
            )
    # REF 由本機 rustc 建置，僅執行命令列指定的可信參考程式。
    report = subprocess.run(  # noqa: S603
        [str(REF.resolve())],
        input="\n".join(rows),
        text=True,
        capture_output=True,
        timeout=190,
        check=False,
    )
    if report.returncode:
        raise RuntimeError(prefix + report.stderr)
    print(
        prefix,
        "mask=" + hashlib.sha256(raw).hexdigest(),
        f"fill={counts[0]} stroke={counts[1]}",
        f"box={(x1 - x0) * (y1 - y0)}",
        report.stdout.strip(),
        flush=True,
    )


if WITNESS:
    check(3, 59, 1191)
    sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "oracle"))
    from indexed import raster

    first, *items = (SOLO / "ink.txt").read_text().splitlines()
    a, b, c, d, e, f = map(F, json.loads(first.split(" ", 2)[2]))
    assert b == c == 0
    curves = []
    for item in items:
        kind, _, control = item.split(" ", 2)
        pts = [(F(x) * a + e, F(y) * d + f) for x, y in json.loads(control)]
        curves.append(pts if kind == "C" else [pts[0], pts[-1]])
    expected, bound = raster(1191, 1684, curves)
    fill = bytearray(1191 * 1684)
    for row in (EVENT / "59-1191-fb.txt").read_text().splitlines()[1:]:
        x, y, k, *_ = map(int, row.split())
        assert 0 <= x < 1191 and 0 <= y < 1684 and not fill[y * 1191 + x] and k
        fill[y * 1191 + x] = k
    assert fill == expected
    print("fill", hashlib.sha256(fill).hexdigest(), bound)
else:
    for size in [1191, 128, 512, 2048, 4096]:
        for index, glyph in [(1, 41), (3, 1), (5, 5290)]:
            check(index, glyph, size)
