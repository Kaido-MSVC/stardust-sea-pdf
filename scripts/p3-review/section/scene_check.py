"""以獨立幾何真值核對斜邊、曲線、裁切堆疊、圖形狀態還原及透明度合成。

多邊形以 Fraction 逐像素裁切。含曲線的區域改以細分弦逼近並附誤差上界，
落在上界內的半階像素不判定，另行計數。合成公式依 ISO 32000 重寫，不讀取引擎程式。
"""

from fractions import Fraction as Q
from multiprocessing import Pool
from pathlib import Path
import sys
import tempfile

import source_check as base

rng = base.rng
rng.seed(20261223)
CASES = 480
SIZES = [(9, 7), (16, 12)]
PAGE = (12, 9)
PIECES = 2048
EXTRA = base.EXTRA.replace(
    "out.extend(row.chunks_exact(4).map(|p| p[3]));", "out.extend_from_slice(row);"
).replace("[(4, 4), (7, 5)]", repr(SIZES))


def text(value):
    """有限小數的完整字面值。"""
    digits = 0
    while (value * 10**digits).denominator != 1:
        digits += 1
    whole = f"{abs(int(value * 10**digits)):0{digits + 1}}"
    body = f"{whole[: len(whole) - digits]}.{whole[len(whole) - digits :]}"
    return ("-" if value < 0 else "") + body


def pick(low, high, digits=2):
    value = Q(rng.randint(low * 10**digits, high * 10**digits), 10**digits)
    if rng.random() < 0.03:
        # 超過 binary64 精度的尾數。
        value += Q(rng.randint(1, 9), 10**17)
    return value


def apply(m, p):
    a, b, c, d, e, f = m
    return a * p[0] + c * p[1] + e, b * p[0] + d * p[1] + f


def cross(o, a, b):
    return (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])


def frame(unit):
    """將單位形狀放到頁面附近，仍為有限小數。"""
    while True:
        m = (pick(-6, 6), pick(-6, 6), pick(-6, 6), pick(-6, 6), pick(1, 10), pick(1, 8))
        if abs(m[0] * m[3] - m[1] * m[2]) >= 4:
            return [apply(m, p) for p in unit]


def shape(curved):
    """回傳路徑字串、頂點及曲線旗標。曲線在單位座標中單調，因此不會自交。"""
    if curved:
        a = Q(rng.randint(0, 10), 10)
        b = Q(rng.randint(int(a * 10), 10), 10)
        k = [Q(rng.randint(-4, 12), 10) for _ in "ab"]
        unit = [(0, 0), (a, k[0]), (b, k[1]), (1, 0), (Q(11, 10), Q(-6, 10)), (Q(-1, 10), Q(-6, 10))]
        p = frame(unit)
        s = [f"{text(x)} {text(y)}" for x, y in p]
        return f"{s[0]} m {s[1]} {s[2]} {s[3]} c {s[4]} l {s[5]} l h", p, True
    if rng.random() < 0.3:
        x, y, w, h = pick(0, 6), pick(0, 5), pick(1, 8), pick(1, 6)
        box = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)]
        return " ".join(map(text, (x, y, w, h))) + " re", box, False
    p = frame([(0, 0), (1, 0), (Q(3, 10), 1)])
    s = [f"{text(x)} {text(y)}" for x, y in p]
    return f"{s[0]} m {s[1]} l {s[2]} l h", p, False


def content():
    """隨機圖形狀態與填色。每個事件記下當時的矩陣、裁切及參數。"""
    out, events = [], []
    state = {"m": (1, 0, 0, 1, 0, 0), "clips": [], "color": (0, 0, 0), "a": Q(1), "mul": False}
    stack = []
    while len(events) < 4:
        step = rng.random()
        if step < 0.15 and len(stack) < 4:
            stack.append({**state, "clips": list(state["clips"])})
            out.append("q")
        elif step < 0.3 and stack:
            state = stack.pop()
            out.append("Q")
        elif step < 0.4:
            m = (pick(1, 2, 1), pick(-1, 1, 1), pick(-1, 1, 1), pick(1, 2, 1), pick(-1, 1), pick(-1, 1))
            if m[0] * m[3] - m[1] * m[2] >= Q(1, 2) and state["m"] == (1, 0, 0, 1, 0, 0):
                state["m"] = m
                out.append(" ".join(map(text, m)) + " cm")
        elif step < 0.55 and len(state["clips"]) < 3:
            bent = not any(c for _, c in state["clips"]) and rng.random() < 0.3
            path, points, curved = shape(bent)
            state["clips"].append(([apply(state["m"], p) for p in points], curved))
            out.append(f"{path} {rng.choice(['W', 'W*'])} n")
        elif step < 0.7:
            state["a"], state["mul"] = Q(rng.randint(1, 4), 4), rng.random() < 0.5
            out.append(f"/G{int(state['a'] * 4)}{int(state['mul'])} gs")
        else:
            state["color"] = tuple(Q(rng.randint(0, 4), 4) for _ in "rgb")
            out.append(" ".join(map(text, state["color"])) + " rg")
            bent = not any(c for _, c in state["clips"]) and rng.random() < 0.4
            path, points, curved = shape(bent)
            layers = [*state["clips"], ([apply(state["m"], p) for p in points], curved)]
            events.append((layers, state["color"], state["a"], state["mul"]))
            out.append(f"{path} {rng.choice(['f', 'f*'])}")
    out.extend("Q" for _ in stack)
    return "\n".join(out), events


def pdf(body):
    states = " ".join(
        f"/G{a}{m} << /ca {a / 4} /BM /{'Multiply' if m else 'Normal'} >>"
        for a in range(1, 5)
        for m in range(2)
    )
    return base.build_pdf(
        [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {PAGE[0]} {PAGE[1]}] "
            f"/Contents 4 0 R /Resources << /ExtGState << {states} >> >> >>",
            base.stream(body),
        ]
    )


def cut(poly, side):
    """保留 side(p) >= 0 的部分。"""
    out = []
    for p, q in zip(poly, poly[1:] + poly[:1], strict=True):
        u, v = side(p), side(q)
        if u >= 0:
            out.append(p)
        if (u > 0 > v) or (u < 0 < v):
            t = u / (u - v)
            out.append((p[0] + t * (q[0] - p[0]), p[1] + t * (q[1] - p[1])))
    return out


def area(poly):
    if not poly:
        return 0
    o = poly[0]
    return abs(sum(cross(o, p, q) for p, q in zip(poly, poly[1:] + poly[:1], strict=True))) / 2


def cover(layers, w, h):
    """每個像素的覆蓋面積，以及面積誤差上界。"""

    def place(p):
        return p[0] * Q(w, PAGE[0]), (PAGE[1] - p[1]) * Q(h, PAGE[1])

    layers = [([place(p) for p in points], curved) for points, curved in layers]
    bent = next((i for i, (_, curved) in enumerate(layers) if curved), None)
    error = 0.0
    if bent is None:
        subject = layers.pop()[0]
    else:
        p = [(float(x), float(y)) for x, y in layers.pop(bent)[0]]
        turn = max(
            abs(p[i][k] - 2 * p[i + 1][k] + p[i + 2][k]) for i in range(2) for k in range(2)
        )
        # 弦偏差至多 max|B''|/(8n²)。像素內曲線長度取 6，另加浮點誤差。
        error = 6 * (6 * 2**0.5 * turn / (8 * PIECES**2)) + 1e-9
        subject = []
        for n in range(PIECES + 1):
            t = n / PIECES
            u = 1 - t
            weights = (u * u * u, 3 * u * u * t, 3 * u * t * t, t * t * t)
            subject.append(
                tuple(sum(c * p[i][k] for i, c in enumerate(weights)) for k in range(2))
            )
        subject += p[4:]
        layers = [([(float(x), float(y)) for x, y in q], c) for q, c in layers]
    for points, _ in layers:
        turn = 1 if cross(*points[:3]) > 0 else -1
        for a, b in zip(points, points[1:] + points[:1], strict=True):
            subject = cut(subject, lambda p, a=a, b=b: turn * cross(a, b, p))
    result = []
    for y in range(h):
        row = cut(cut(subject, lambda p, y=y: p[1] - y), lambda p, y=y: y + 1 - p[1])
        for x in range(w):
            cell = cut(cut(row, lambda p, x=x: p[0] - x), lambda p, x=x: x + 1 - p[0])
            result.append(area(cell))
    return result, error


def level(value):
    return int(255 * value + Q(1, 2))


def paint(events, w, h):
    """回傳直通 RGBA。無法由弦逼近決定的像素為 None。"""
    canvas = [[0, 0, 0, 0] for _ in range(w * h)]
    for layers, color, alpha, multiply in events:
        areas, error = cover(list(layers), w, h)
        for i, value in enumerate(areas):
            if canvas[i] is None:
                continue
            low, high = (max(Q(0), Q(value) - Q(error)), Q(value) + Q(error)) if error else (value,) * 2
            if level(low) != level(high):
                canvas[i] = None
                continue
            scale = Q(level(low), 255) * alpha
            back = [Q(v, 255) for v in canvas[i]]
            mixed = []
            for c, b in zip(color, back[:3], strict=True):
                s = c * scale
                if multiply:
                    mixed.append(s * (1 - back[3]) + b * (1 - scale) + s * b)
                else:
                    mixed.append(s + b * (1 - scale))
            mixed.append(scale + back[3] * (1 - scale))
            canvas[i] = [level(v) for v in mixed]
    out = []
    for pixel in canvas:
        if pixel is None:
            out.append(None)
        elif pixel[3] == 0:
            out.append([0] * 4)
        else:
            out.append([level(Q(v, pixel[3])) for v in pixel[:3]] + [pixel[3]])
    return out


def main():
    cases = [content() for _ in range(CASES)]
    with tempfile.TemporaryDirectory(dir=base.root / "target") as tmp:
        for index, (body, _) in enumerate(cases):
            (Path(tmp) / f"{index}.pdf").write_bytes(pdf(body))
        log = base.run("source_cases", {"P3_SOURCE_CASES": tmp}, EXTRA)
    refused, pixels, skipped, bad = {}, 0, 0, []
    jobs, outputs = [], []
    for line in log.splitlines():
        if "case " not in line:
            continue
        index, w, h, result = line.split("case ", 1)[1].split(" ", 3)
        index, w, h = int(index), int(w), int(h)
        if not result.startswith("["):
            refused[result] = refused.get(result, 0) + 1
            continue
        jobs.append((cases[index][1], w, h))
        outputs.append((index, w, [int(v) for v in result.strip("[]").split(",")]))
    done = len(jobs)
    with Pool(4) as pool:
        truths = pool.starmap(paint, jobs, chunksize=16)
    for (index, w, raw), want in zip(outputs, truths, strict=True):
        for i, truth in enumerate(want):
            if truth is None:
                skipped += 1
                continue
            pixels += 1
            got = raw[4 * i : 4 * i + 4]
            if got != truth:
                bad.append((index, w, i % w, i // w, got, truth))
    print(f"scenes={done} refused={refused} pixels={pixels} undetermined={skipped} wrong={len(bad)}")
    for row in bad[:8]:
        print(row)
    if bad:
        print(cases[bad[0][0]][0])
    if bad or done + sum(refused.values()) != CASES * len(SIZES):
        sys.exit(1)


if __name__ == "__main__":
    main()
