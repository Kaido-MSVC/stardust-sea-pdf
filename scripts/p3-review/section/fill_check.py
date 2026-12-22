"""以獨立掃描核對任意輪廓的填色：兩種規則、反向、孔洞、自交、重疊、共邊、退化及多層裁切。

純多邊形全程使用 Fraction，結果精確。含曲線時改用密弦與浮點數，逐像素累計弦偏差上界，
落在上界內的半階像素不判定，另行計數。內外判定逐層計算繞數，不讀取引擎程式。
"""

from fractions import Fraction as Q
from math import hypot
from multiprocessing import Pool
from pathlib import Path
import sys
import tempfile

import scene_check as scene
import source_check as base

rng = base.rng
rng.seed(20261224)
CASES = 260
SIZES = [(9, 7), (16, 12)]
PIECES = 384
EXTRA = base.EXTRA.replace("[(4, 4), (7, 5)]", repr(SIZES))
text = scene.text


def pick(low, high):
    return Q(rng.randint(low * 100, high * 100), 100)


def ring(points):
    """直線輪廓，每段只含終點。"""
    return points[0], [(p,) for p in points[1:]]


def turned(contour):
    """相同輪廓的反方向。"""
    start, parts = contour
    nodes = [start, *(part[-1] for part in parts)]
    back = [(*part[-2::-1], nodes[i]) for i, part in enumerate(parts)]
    return nodes[-1], back[::-1]


def polygon():
    return ring([(pick(0, 12), pick(0, 9)) for _ in range(rng.randint(3, 7))])


def blob():
    """隨機三次曲線組成的封閉輪廓，可自交、打結或形成尖點。"""
    nodes = [(pick(0, 12), pick(0, 9)) for _ in range(rng.randint(2, 4))]
    parts = [
        ((pick(-2, 14), pick(-2, 11)), (pick(-2, 14), pick(-2, 11)), node)
        if rng.random() < 0.7
        else (node,)
        for node in [*nodes[1:], nodes[0]]
    ]
    return nodes[0], parts


def oval(cx, cy, rx, ry):
    k = Q(11, 20)
    e, n, w, s = (cx + rx, cy), (cx, cy + ry), (cx - rx, cy), (cx, cy - ry)
    return e, [
        ((cx + rx, cy + k * ry), (cx + k * rx, cy + ry), n),
        ((cx - k * rx, cy + ry), (cx - rx, cy + k * ry), w),
        ((cx - rx, cy - k * ry), (cx - k * rx, cy - ry), s),
        ((cx + k * rx, cy - ry), (cx + rx, cy - k * ry), e),
    ]


def box(x, y, w, h):
    return ring([(x, y), (x + w, y), (x + w, y + h), (x, y + h)])


def contours(kind):
    maybe = lambda c: turned(c) if rng.random() < 0.5 else c  # noqa: E731
    if kind == "polygons":
        return [polygon() for _ in range(rng.randint(1, 3))]
    if kind == "curves":
        return [blob() for _ in range(rng.randint(1, 3))]
    if kind == "holes":
        x, y, r = pick(4, 8), pick(3, 6), pick(2, 5)
        shape = (
            oval
            if rng.random() < 0.5
            else lambda a, b, u, v: box(a - u, b - v, 2 * u, 2 * v)
        )
        return [maybe(shape(x, y, r * k / 4, r * k / 5)) for k in range(4, 0, -1)]
    if kind == "strokes":
        # 筆畫由互相重疊的部件組成，方向可能不同。
        bars = [
            box(
                pick(0, 9),
                pick(0, 7),
                *rng.choice([(pick(3, 8), Q(4, 5)), (Q(7, 10), pick(3, 7))]),
            )
            for _ in range(5)
        ]
        return [maybe(b) for b in bars]
    if kind == "shared":
        x, y, w, h = pick(1, 4), pick(1, 3), pick(2, 4), pick(2, 5)
        left, right = box(x, y, w, h), box(x + w, y, w, h)
        curve = oval(x + w, y + h / 2, w, h / 2)
        return [left, maybe(right), curve, maybe(curve), maybe(left)][
            rng.randint(0, 2) :
        ]
    # 退化：零長度段、共線控制點、零面積輪廓、端點相同的迴圈。
    a, b = (pick(0, 12), pick(0, 9)), (pick(0, 12), pick(0, 9))
    third = lambda p, q, t: tuple(p[k] + (q[k] - p[k]) * t for k in range(2))  # noqa: E731
    line = (a, [(third(a, b, Q(1, 4)), third(a, b, Q(3, 4)), b), (b,), (a,)])
    loop = (a, [((pick(-2, 14), pick(-2, 11)), (pick(-2, 14), pick(-2, 11)), a)])
    return [line, loop, ring([b, b, b]), polygon()]


def draw(shape):
    out = []
    for start, parts in shape:
        out.append(f"{text(start[0])} {text(start[1])} m")
        for part in parts:
            out.append(
                " ".join(text(v) for p in part for v in p)
                + (" c" if len(part) == 3 else " l")
            )
        out.append("h")
    return " ".join(out)


KINDS = ["polygons", "curves", "holes", "strokes", "shared", "degenerate"]


def content(index):
    layers, out = [], []
    for _ in range(rng.choice([0, 0, 1, 1, 2, 3])):
        shape, even = (
            contours(rng.choice(["polygons", "holes", "strokes"])),
            rng.random() < 0.5,
        )
        out.append(f"{draw(shape)} {'W*' if even else 'W'} n")
        layers.append((shape, even))
    shape, even = contours(KINDS[index % len(KINDS)]), rng.random() < 0.5
    out.append(f"{draw(shape)} {'f*' if even else 'f'}")
    return "\n".join(out), [*layers, (shape, even)]


def flatten(layers, w, h):
    """裝置座標的有向邊，以及逐像素的弦偏差。"""
    curved = any(
        len(part) == 3 for shape, _ in layers for _, parts in shape for part in parts
    )
    number = float if curved else Q
    error = [0.0] * (w * h)

    def place(p):
        return number(p[0] * Q(w, 12)), number((9 - p[1]) * Q(h, 9))

    def charge(points, amount):
        lo = [int(max(min(p[k] for p in points) - 1e-6, 0)) for k in range(2)]
        hi = [
            min(int(max(p[k] for p in points) + 1e-6) + 1, (w, h)[k]) for k in range(2)
        ]
        for y in range(lo[1], hi[1]):
            for x in range(lo[0], hi[0]):
                error[y * w + x] += amount

    edges = []
    for layer, (shape, _) in enumerate(layers):
        for start, parts in shape:
            last = place(start)
            nodes = []
            for part in parts:
                if len(part) == 1:
                    nodes.append(place(part[0]))
                else:
                    p = [last, *map(place, part)]
                    bend = (
                        max(
                            hypot(
                                *(
                                    p[i][k] - 2 * p[i + 1][k] + p[i + 2][k]
                                    for k in range(2)
                                )
                            )
                            for i in range(2)
                        )
                        / PIECES**2
                    )
                    prior = last
                    for n in range(1, PIECES + 1):
                        t, u = n / PIECES, 1 - n / PIECES
                        c = (u * u * u, 3 * u * u * t, 3 * u * t * t, t * t * t)
                        here = (
                            p[3]
                            if n == PIECES
                            else tuple(
                                sum(c[i] * p[i][k] for i in range(4)) for k in range(2)
                            )
                        )
                        length = hypot(here[0] - prior[0], here[1] - prior[1])
                        # 弧長至多為弦長加兩倍彎曲量。
                        reach = [
                            (q[0] + s * bend, q[1] + s * bend)
                            for q in (prior, here)
                            for s in (-1, 1)
                        ]
                        charge(reach, bend * (length + 2 * bend))
                        nodes.append(here)
                        prior = here
                last = nodes[-1]
            first = place(start)
            for a, b in zip([first, *nodes], [*nodes, first], strict=True):
                if a[1] < b[1]:
                    edges.append((*a, *b, 1, layer))
                elif a[1] > b[1]:
                    edges.append((*b, *a, -1, layer))
    return edges, error, number


def cover(layers, w, h):
    edges, error, number = flatten(layers, w, h)
    # 逐像素的直立格線也視為邊，每個間隔因此只落在一個像素。
    walls = [(number(x), number(0), number(x), number(h), 0, 0) for x in range(w + 1)]
    levels = sorted(
        {number(y) for y in range(h + 1)}
        | {v for e in edges for v in (e[1], e[3]) if 0 < v < h}
    )
    edges.sort(key=lambda e: e[1])
    area = [number(0)] * (w * h)
    active, following = [], 0
    for low, high in zip(levels, levels[1:], strict=False):
        active = [e for e in active if e[3] > low]
        while following < len(edges) and edges[following][1] <= low:
            if edges[following][3] > low:
                active.append(edges[following])
            following += 1

        def at(e, y):
            return e[0] + (e[2] - e[0]) * (y - e[1]) / (e[3] - e[1])

        rows = sorted((at(e, low), at(e, high), e) for e in active + walls)
        cuts = {low, high}
        if any(a[1] > b[1] for a, b in zip(rows, rows[1:], strict=False)):
            for i, a in enumerate(rows):
                for b in rows[i + 1 :]:
                    if a[1] > b[1]:
                        gap = b[0] - a[0]
                        cuts.add(low + (high - low) * gap / (gap + a[1] - b[1]))
        cuts = sorted(cuts)
        for bottom, top in zip(cuts, cuts[1:], strict=False):
            middle = (bottom + top) / 2
            order = sorted((at(e, middle), e[4], e[5]) for e in active + walls)
            winding = [0] * len(layers)
            y = min(int(middle), h - 1)
            for (x, turn, layer), (following_x, *_) in zip(
                order, order[1:], strict=False
            ):
                winding[layer] += turn
                if (
                    x >= 0
                    and following_x <= w
                    and all(
                        n % 2 if even else n
                        for n, (_, even) in zip(winding, layers, strict=True)
                    )
                ):
                    column = min(int((x + following_x) / 2), w - 1)
                    area[y * w + column] += (following_x - x) * (top - bottom)
    slack = 1e-9 if number is float else 0
    return [(a, e + slack) for a, e in zip(area, error, strict=True)]


def truth(layers, w, h):
    result = []
    for area, error in cover(layers, w, h):
        if error == 0:
            result.append(scene.level(area))
        else:
            low, high = (scene.level(min(max(area + s * error, 0), 1)) for s in (-1, 1))
            result.append(low if low == high else None)
    return result


def main():
    cases = [content(i) for i in range(CASES)]
    with tempfile.TemporaryDirectory(dir=base.root / "target") as tmp:
        for index, (body, _) in enumerate(cases):
            (Path(tmp) / f"{index}.pdf").write_bytes(scene.pdf(body))
        log = base.run(
            "source_cases", {"P3_SOURCE_CASES": tmp, "P3_FILL_TRACE": "1"}, EXTRA
        )
    refused, jobs, outputs = {}, [], []
    section = log.count("fill pass=1 ")
    for line in log.splitlines():
        if "case " not in line:
            continue
        index, w, h, result = line.split("case ", 1)[1].split(" ", 3)
        index, w, h = int(index), int(w), int(h)
        kind = KINDS[index % len(KINDS)]
        if result.startswith("["):
            jobs.append((cases[index][1], w, h))
            outputs.append((index, w, [int(v) for v in result.strip("[]").split(",")]))
        else:
            refused[kind, result] = refused.get((kind, result), 0) + 1
    with Pool(6) as pool:
        truths = pool.starmap(truth, jobs, chunksize=4)
    pixels, partial, skipped, bad = 0, 0, 0, []
    for (index, w, got), want in zip(outputs, truths, strict=True):
        for i, (a, b) in enumerate(zip(got, want, strict=True)):
            if b is None:
                skipped += 1
                continue
            pixels += 1
            partial += 0 < b < 255
            if a != b:
                bad.append((index, KINDS[index % len(KINDS)], w, i % w, i // w, a, b))
    print(
        f"cases={len(jobs)} section={section} refused={refused} pixels={pixels} "
        f"partial={partial} undetermined={skipped} wrong={len(bad)}"
    )
    for row in bad[:8]:
        print(row)
    if bad:
        print(cases[bad[0][0]][0])
    if bad or len(jobs) + sum(refused.values()) != CASES * len(SIZES):
        sys.exit(1)


if __name__ == "__main__":
    main()
