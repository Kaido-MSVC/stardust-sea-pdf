"""以 FreeType（Pillow 內建）獨立核對引擎解碼後的字形輪廓。

每個字形以「每字型單位一像素」點陣化。FreeType 自行解譯字型指令，引擎輪廓則由本腳本填色，
兩者只允許在輪廓線一像素內不同。另以自寫的 glyf 解析器產生未執行指令的輪廓作反向對照，
證明此比對能發現缺筆。FreeType 只供本機驗證，不是產品相依。

用法：python glyph_check.py <P3_OUTLINE_DIR 匯出目錄>
"""

from concurrent.futures import ProcessPoolExecutor
from io import BytesIO
from pathlib import Path
import json
import re
import struct
import sys

import numpy as np
from PIL import ImageFont

BASE = 0xF0000
STEPS = 8
CHUNK = 30


def tables(data):
    count = struct.unpack(">H", data[4:6])[0]
    found = {}
    for i in range(count):
        tag, _, offset, length = struct.unpack(
            ">4sIII", data[12 + 16 * i : 28 + 16 * i]
        )
        found[tag] = data[offset : offset + length]
    return found


def with_cmap(found, glyphs):
    """加入以字形編號查詢的 cmap，其餘表格不變。"""
    group = struct.pack(">III", BASE, BASE + glyphs - 1, 0)
    table = struct.pack(">HHIII", 12, 0, 16 + len(group), 0, 1) + group
    found = {**found, b"cmap": struct.pack(">HHHHI", 0, 1, 3, 10, 12) + table}
    header = b"\0\1\0\0" + struct.pack(">HHHH", len(found), 128, 3, 16)
    body = b""
    for tag, data in sorted(found.items()):
        padded = data + bytes(-len(data) % 4)
        total = sum(struct.unpack(f">{len(padded) // 4}I", padded)) & 0xFFFFFFFF
        offset = 12 + 16 * len(found) + len(body)
        header += struct.pack(">4sIII", tag, total, offset, len(data))
        body += padded
    return header + body


def raw(found, gid, depth=0):
    """未執行指令的輪廓，各輪廓為 (x, y, 線上) 清單。"""
    wide = struct.unpack(">h", found[b"head"][50:52])[0]
    size, form = (4, ">2I") if wide else (2, ">2H")
    start, end = struct.unpack(form, found[b"loca"][gid * size : (gid + 2) * size])
    data = found[b"glyf"][start * (1 if wide else 2) : end * (1 if wide else 2)]
    if not data or depth > 8:
        return []
    count = struct.unpack(">h", data[:2])[0]
    at = 10
    if count < 0:
        result = []
        while True:
            flags, part = struct.unpack(">HH", data[at : at + 4])
            at += 4
            dx, dy = struct.unpack(
                ">hh" if flags & 1 else ">bb", data[at : at + (4 if flags & 1 else 2)]
            )
            at += 4 if flags & 1 else 2
            m = [1.0, 0.0, 0.0, 1.0]
            size = 1 if flags & 8 else 2 if flags & 0x40 else 4 if flags & 0x80 else 0
            values = [
                v / 16384 for v in struct.unpack(f">{size}h", data[at : at + 2 * size])
            ]
            at += 2 * size
            if size:
                m = {
                    1: values * 1 + [0, 0] + values,
                    2: [values[0], 0, 0, values[-1]],
                    4: values,
                }[size]
            for contour in raw(found, part, depth + 1):
                result.append(
                    [
                        (m[0] * x + m[2] * y + dx, m[1] * x + m[3] * y + dy, on)
                        for x, y, on in contour
                    ]
                )
            if not flags & 0x20:
                return result
    ends = struct.unpack(f">{count}H", data[at : at + 2 * count])
    at += 2 * count
    at += 2 + struct.unpack(">H", data[at : at + 2])[0]
    flags = []
    while len(flags) <= ends[-1]:
        flag = data[at]
        at += 1
        repeat = 1
        if flag & 8:
            repeat += data[at]
            at += 1
        flags += [flag] * repeat
    axes = []
    for short, same in ((2, 16), (4, 32)):
        value, axis = 0, []
        for flag in flags:
            if flag & short:
                value += data[at] if flag & same else -data[at]
                at += 1
            elif not flag & same:
                value += struct.unpack(">h", data[at : at + 2])[0]
                at += 2
            axis.append(value)
        axes.append(axis)
    points = [(x, y, bool(f & 1)) for x, y, f in zip(*axes, flags, strict=True)]
    return [
        points[a:b]
        for a, b in zip(
            [0, *(e + 1 for e in ends)], [e + 1 for e in ends], strict=False
        )
    ]


def flatten(contours):
    """二次曲線輪廓轉為折線。"""
    lines = []
    for points in contours:
        full = []
        for i, (x, y, on) in enumerate(points):
            px, py, before = points[i - 1]
            if not on and not before:
                full.append(((x + px) / 2, (y + py) / 2, True))
            full.append((x, y, on))
        first = next((i for i, p in enumerate(full) if p[2]), None)
        if first is None:
            continue
        full = full[first:] + full[: first + 1]
        line, i = [full[0][:2]], 1
        while i < len(full):
            if full[i][2]:
                line.append(full[i][:2])
                i += 1
            else:
                a, b, c = line[-1], full[i], full[i + 1]
                for n in range(1, STEPS + 1):
                    t = n / STEPS
                    line.append(
                        tuple(
                            (1 - t) ** 2 * a[k] + 2 * t * (1 - t) * b[k] + t * t * c[k]
                            for k in (0, 1)
                        )
                    )
                i += 2
        lines.append(line)
    return lines


def engine(path):
    """引擎輸出的線段與三次曲線。"""
    lines = []
    for kind, body in re.findall(
        r"(Move|Line|Cubic|Close)(?:\((\[.*?\])\))?(?:, |\]$)", path
    ):
        if kind == "Close":
            continue
        value = json.loads(body)
        if kind == "Move":
            lines.append([tuple(value)])
        elif kind == "Line":
            lines[-1].append(tuple(value))
        else:
            a, (b, c, d) = lines[-1][-1], value
            for n in range(1, STEPS + 1):
                t, u = n / STEPS, 1 - n / STEPS
                weights = (u**3, 3 * u * u * t, 3 * u * t * t, t**3)
                lines[-1].append(
                    tuple(
                        sum(
                            w * p[k] for w, p in zip(weights, (a, b, c, d), strict=True)
                        )
                        for k in (0, 1)
                    )
                )
    return lines


def fill(lines, origin, shape):
    """非零規則，以像素中心取樣。列由上而下。"""
    height, width = shape
    turn = np.zeros((height, width + 1), dtype=np.int32)
    left, top = origin
    for line in lines:
        p = np.array([*line, line[0]], dtype=float)
        x, y = p[:, 0] - left, top - p[:, 1]
        for x0, y0, x1, y1 in zip(x, y, x[1:], y[1:], strict=False):
            if y0 == y1:
                continue
            sign, (x0, y0, x1, y1) = (
                (1, (x0, y0, x1, y1)) if y0 < y1 else (-1, (x1, y1, x0, y0))
            )
            rows = np.arange(
                max(int(np.ceil(y0 - 0.5)), 0), min(int(np.ceil(y1 - 0.5)), height)
            )
            cross = x0 + (rows + 0.5 - y0) * (x1 - x0) / (y1 - y0)
            turn[rows, np.clip(np.ceil(cross - 0.5), 0, width).astype(int)] += sign
    return np.cumsum(turn, axis=1)[:, :width] != 0


def border(lines, origin, shape):
    """輪廓線經過的像素及其相鄰像素。單像素以下的細處可能由 FreeType 補點。"""
    marks = np.zeros((shape[0] + 2, shape[1] + 2), dtype=bool)
    left, top = origin
    for line in lines:
        p = np.array([*line, line[0]], dtype=float)
        steps = np.maximum(
            np.ceil(np.abs(np.diff(p, axis=0)).max(axis=1) * 2), 1
        ).astype(int)
        index = np.repeat(np.arange(len(steps)), steps)
        t = (
            np.arange(steps.sum()) - np.repeat(np.cumsum(steps) - steps, steps)
        ) / steps[index]
        q = p[index] + (p[index + 1] - p[index]) * t[:, None]
        x = np.floor(q[:, 0] - left).astype(int) + 1
        y = np.floor(top - q[:, 1]).astype(int) + 1
        for dx in (-1, 0, 1):
            for dy in (-1, 0, 1):
                marks[
                    np.clip(y + dy, 0, shape[0] + 1), np.clip(x + dx, 0, shape[1] + 1)
                ] = True
    return marks[1:-1, 1:-1]


def compare(truth, lines, origin):
    """遠離輪廓線的相異像素數，以及全部相異像素數。"""
    other = truth != fill(lines, origin, truth.shape)
    return int(np.count_nonzero(other & ~border(lines, origin, truth.shape))), int(
        other.sum()
    )


def check(job):
    path, part = job
    program = path.with_suffix(".ttf").read_bytes()
    found = tables(program)
    if b"glyf" not in found:
        return path.stem, None
    units = struct.unpack(">H", found[b"head"][18:20])[0]
    glyphs = struct.unpack(">H", found[b"maxp"][4:6])[0]
    font = ImageFont.truetype(
        BytesIO(with_cmap(found, glyphs)), units, layout_engine=ImageFont.Layout.BASIC
    )
    rows = []
    for line in part:
        gid, relies, error, digest, outline = line.split(" ", 4)
        mask, (left, top) = font.getmask2(chr(BASE + int(gid)), mode="1", anchor="ls")
        width, height = mask.size
        ours, plain = engine(outline), flatten(raw(found, int(gid)))
        if not width or not height:
            rows.append((gid, relies, 0, 0, 0, 0, int(bool(ours))))
            continue
        # 留邊讓超出 FreeType 範圍的筆畫也計入。
        pad = max(units // 4, 8)
        truth = np.zeros((height + 2 * pad, width + 2 * pad), dtype=bool)
        truth[pad:-pad, pad:-pad] = (
            np.frombuffer(bytes(mask), dtype=np.uint8).reshape(height, width) != 0
        )
        origin = (left - pad, -top + pad)
        wrong, loose = compare(truth, ours, origin)
        control, _ = compare(truth, plain, origin)
        rows.append((gid, relies, int(truth.sum()), wrong, loose, control, 0))
    return path.stem, (units, rows)


def main():
    jobs, fonts = [], {}
    for path in sorted(Path(sys.argv[1]).glob("*.txt")):
        # 重複取用的字形只核對一次。
        lines = sorted(set(path.read_text(encoding="utf8").splitlines()))
        jobs += [(path, lines[i : i + CHUNK]) for i in range(0, len(lines), CHUNK)]
    with ProcessPoolExecutor(6) as pool:
        for name, result in pool.map(check, jobs):
            units, rows = result or (None, [])
            fonts.setdefault(name, (units, []))[1].extend(rows)
    print(
        "font,units,relies,glyphs,wrong_glyphs,ink,border,raw_wrong_glyphs,raw_wrong_pixels"
    )
    bad = 0
    for name, (units, rows) in fonts.items():
        if units is None:
            print(f"{name},,CFF 未核對,,,,,,")
            continue
        wrong = [r for r in rows if r[3] or r[6]]
        bad += len(wrong)
        print(
            f"{name},{units},{rows[0][1]},{len(rows)},{len(wrong)},{sum(r[2] for r in rows)},"
            f"{sum(r[4] for r in rows)},{sum(r[5] > 0 for r in rows)},{sum(r[5] for r in rows)}"
        )
        for r in wrong:
            print("  wrong", r)
    print(f"total={sum(len(rows) for _, rows in fonts.values())} wrong={bad}")
    sys.exit(bad != 0)


if __name__ == "__main__":
    main()
