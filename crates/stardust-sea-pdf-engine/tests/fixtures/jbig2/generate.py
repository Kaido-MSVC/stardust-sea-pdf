"""產生 JBIG2 測試樣本。依 ITU-T T.88 編碼，內容全部合成。

用法：python generate.py <輸出資料夾>（需要 Pillow，只用來產生 MMR 資料）

每個樣本有 `<名稱>.jb2`（PDF 內嵌格式）與 `<名稱>.pbm`（預期影像，1 為黑），
使用共用區段時另有 `<名稱>.globals`。
"""

import io
import random
import struct
import sys
from pathlib import Path

from PIL import Image

OR, AND, XOR, XNOR, REPLACE = range(5)

# ---- 點陣圖：每列一個 0/1 清單 ----


def blank(width, height, value=0):
    return [[value] * width for _ in range(height)]


def pixel(bitmap, x, y):
    if 0 <= y < len(bitmap) and 0 <= x < len(bitmap[0]):
        return bitmap[y][x]
    return 0


def combine(target, source, left, top, operator):
    for y, row in enumerate(source):
        for x, new in enumerate(row):
            if 0 <= top + y < len(target) and 0 <= left + x < len(target[0]):
                old = target[top + y][left + x]
                target[top + y][left + x] = [
                    old | new, old & new, old ^ new, 1 - (old ^ new), new][operator]


def packed(bitmap):
    out = bytearray()
    for row in bitmap:
        for at in range(0, len(row), 8):
            bits = row[at:at + 8]
            bits += [0] * (8 - len(bits))
            out.append(int("".join(map(str, bits)), 2))
    return bytes(out)


def picture(width, height, seed=1):
    """有線條、實心區塊、重複列與雜點的影像。"""
    noise = random.Random(seed)
    out = blank(width, height)
    for y in range(height):
        for x in range(width):
            ring = (x - width / 2) ** 2 + (y - height / 2) ** 2
            value = height * 2 < ring < height * 5 or (x // 5 + y // 7) % 4 == 0
            if y % 9 < 3:
                value = 4 < x < width - 9
            elif noise.random() < 0.03:
                value = not value
            out[y][x] = int(value)
    return out


def changed(bitmap, seed, chance=0.04):
    noise = random.Random(seed)
    return [[p ^ (noise.random() < chance) for p in row] for row in bitmap]


# ---- 算術編碼（附錄 E.2、附錄 A）----

STATES = [
    (0x5601, 1, 1, 1), (0x3401, 2, 6, 0), (0x1801, 3, 9, 0), (0x0AC1, 4, 12, 0),
    (0x0521, 5, 29, 0), (0x0221, 38, 33, 0), (0x5601, 7, 6, 1), (0x5401, 8, 14, 0),
    (0x4801, 9, 14, 0), (0x3801, 10, 14, 0), (0x3001, 11, 17, 0), (0x2401, 12, 18, 0),
    (0x1C01, 13, 20, 0), (0x1601, 29, 21, 0), (0x5601, 15, 14, 1), (0x5401, 16, 14, 0),
    (0x5101, 17, 15, 0), (0x4801, 18, 16, 0), (0x3801, 19, 17, 0), (0x3401, 20, 18, 0),
    (0x3001, 21, 19, 0), (0x2801, 22, 19, 0), (0x2401, 23, 20, 0), (0x2201, 24, 21, 0),
    (0x1C01, 25, 22, 0), (0x1801, 26, 23, 0), (0x1601, 27, 24, 0), (0x1401, 28, 25, 0),
    (0x1201, 29, 26, 0), (0x1101, 30, 27, 0), (0x0AC1, 31, 28, 0), (0x09C1, 32, 29, 0),
    (0x08A1, 33, 30, 0), (0x0521, 34, 31, 0), (0x0441, 35, 32, 0), (0x02A1, 36, 33, 0),
    (0x0221, 37, 34, 0), (0x0141, 38, 35, 0), (0x0111, 39, 36, 0), (0x0085, 40, 37, 0),
    (0x0049, 41, 38, 0), (0x0025, 42, 39, 0), (0x0015, 43, 40, 0), (0x0009, 44, 41, 0),
    (0x0005, 45, 42, 0), (0x0001, 45, 43, 0), (0x5601, 46, 46, 0),
]


class Arith:
    def __init__(self):
        self.interval, self.code, self.count = 0x8000, 0, 12
        self.out = bytearray(1)

    def encode(self, stats, context, bit):
        state, likely = stats.get(context, (0, 0))
        estimate, after, lower, switch = STATES[state]
        self.interval -= estimate
        if bit == likely:
            if self.interval & 0x8000:
                self.code += estimate
                return
            if self.interval < estimate:
                self.interval = estimate
            else:
                self.code += estimate
            stats[context] = (after, likely)
        else:
            if self.interval < estimate:
                self.code += estimate
            else:
                self.interval = estimate
            stats[context] = (lower, likely ^ switch)
        while not self.interval & 0x8000:
            self.interval <<= 1
            self.code <<= 1
            self.count -= 1
            if self.count == 0:
                self.byte()

    def byte(self):
        if self.out[-1] != 0xFF and self.code >= 0x8000000:
            self.out[-1] += 1
            self.code &= 0x7FFFFFF
        if self.out[-1] == 0xFF:
            self.out.append(self.code >> 20)
            self.code &= 0xFFFFF
            self.count = 7
        else:
            self.out.append(self.code >> 19)
            self.code &= 0x7FFFF
            self.count = 8

    def finish(self):
        top = self.code + self.interval
        self.code |= 0xFFFF
        if self.code >= top:
            self.code -= 0x8000
        for _ in range(2):
            self.code <<= self.count
            self.byte()
        if self.out[-1] != 0xFF:
            self.out.append(0xFF)
        self.out.append(0xAC)
        return bytes(self.out[1:])


class Numbers:
    """整數編碼程序。每個名稱使用獨立的統計。"""

    RANGES = [(0, 4, "0", 2), (4, 20, "10", 4), (20, 84, "110", 6), (84, 340, "1110", 8),
              (340, 4436, "11110", 12), (4436, 1 << 32, "11111", 32)]

    def __init__(self, arith, symbol_bits=0):
        self.arith, self.symbol_bits, self.stats = arith, symbol_bits, {}

    def write(self, name, value):
        if value is None:
            bits = "1000"
        else:
            size = abs(value)
            low, _, prefix, count = next(r for r in self.RANGES if r[0] <= size < r[1])
            bits = str(int(value < 0)) + prefix + format(size - low, f"0{count}b")
        stats, context = self.stats.setdefault(name, {}), 1
        for bit in map(int, bits):
            self.arith.encode(stats, context, bit)
            context = context << 1 | bit
            if context >= 512:
                context = context & 511 | 256

    def symbol(self, value):
        stats, context = self.stats.setdefault("ID", {}), 1
        for bit in map(int, format(value, f"0{self.symbol_bits}b") if self.symbol_bits else ""):
            self.arith.encode(stats, context, bit)
            context = context << 1 | bit


# ---- 一般區域與精修（6.2、6.3）----

# 依閱讀順序的範本；字串是 AT 像素。
TEMPLATES = [
    ["A4", (-1, -2), (0, -2), (1, -2), "A3", "A2", (-2, -1), (-1, -1), (0, -1), (1, -1),
     (2, -1), "A1", (-4, 0), (-3, 0), (-2, 0), (-1, 0)],
    [(-1, -2), (0, -2), (1, -2), (2, -2), (-2, -1), (-1, -1), (0, -1), (1, -1), (2, -1),
     "A1", (-3, 0), (-2, 0), (-1, 0)],
    [(-1, -2), (0, -2), (1, -2), (-2, -1), (-1, -1), (0, -1), (1, -1), "A1", (-2, 0), (-1, 0)],
    [(-3, -1), (-2, -1), (-1, -1), (0, -1), (1, -1), "A1", (-4, 0), (-3, 0), (-2, 0), (-1, 0)],
]
NOMINAL = [[(3, -1), (-3, -1), (2, -2), (-2, -2)], [(3, -1)], [(2, -1)], [(2, -1)]]
TYPICAL = ["1001101100100101", "0011110010101", "0011100101", "0110010101"]


def generic(arith, stats, bitmap, template=0, at=None, typical=False, skip=None):
    at = at or NOMINAL[template]
    cells = [at[int(c[1]) - 1] if isinstance(c, str) else c for c in TEMPLATES[template]]
    same, above = 0, [0] * len(bitmap[0])
    for y, row in enumerate(bitmap):
        if typical:
            now = int(row == above)
            arith.encode(stats, int(TYPICAL[template], 2), now ^ same)
            same, above = now, row
            if same:
                continue
        for x, value in enumerate(row):
            if skip and skip[y][x]:
                assert value == 0
                continue
            context = 0
            for dx, dy in cells:
                context = context << 1 | pixel(bitmap, x + dx, y + dy)
            arith.encode(stats, context, value)


def refine(arith, stats, bitmap, reference, offset=(0, 0), template=0,
           at=((-1, -1), (-1, -1)), typical=False):
    decoded = [(-1, -1), (0, -1), (1, -1), (-1, 0)]
    around = [(0, -1), (-1, 0), (0, 0), (1, 0), (0, 1), (1, 1)]
    if template == 0:
        decoded[0] = at[0]
        around = [at[1], (0, -1), (1, -1), (-1, 0), (0, 0), (1, 0), (-1, 1), (0, 1), (1, 1)]
    predicted = 0
    for y, row in enumerate(bitmap):
        def old(x, dx, dy):
            return pixel(reference, x - offset[0] + dx, y - offset[1] + dy)

        def uniform(x):
            near = {old(x, dx, dy) for dx in (-1, 0, 1) for dy in (-1, 0, 1)}
            return near.pop() if len(near) == 1 else None

        if typical:
            now = int(all(uniform(x) in (None, value) for x, value in enumerate(row)))
            arith.encode(stats, 0x10 if template == 0 else 0x08, now ^ predicted)
            predicted = now
        for x, value in enumerate(row):
            if predicted and uniform(x) is not None:
                continue
            context = 0
            for dx, dy in decoded:
                context = context << 1 | pixel(bitmap, x + dx, y + dy)
            for dx, dy in around:
                context = context << 1 | old(x, dx, dy)
            arith.encode(stats, context, value)


def bare(data):
    """去除 Group 4 的結束標記。長度已知時可以省略。"""
    text = "".join(format(byte, "08b") for byte in data)
    text = text[: text.rindex("000000000001" * 2)]
    text += "0" * (-len(text) % 8)
    return bytes(int(text[i:i + 8], 2) for i in range(0, len(text), 8))


def mmr(bitmap):
    """Pillow（libtiff）的 Group 4 資料，含結束標記。"""
    image = Image.new("1", (len(bitmap[0]), len(bitmap)), 1)
    image.putdata([255 * (1 - p) for row in bitmap for p in row])
    out = io.BytesIO()
    image.save(out, "TIFF", compression="group4", tiffinfo={278: len(bitmap), 262: 0})
    with Image.open(io.BytesIO(out.getvalue())) as tiff:
        [start], [size] = tiff.tag_v2[273], tiff.tag_v2[279]
        assert tiff.tag_v2.get(266, 1) == 1 and tiff.tag_v2[262] == 0
    return out.getvalue()[start:start + size]


# ---- 霍夫曼編碼（附錄 B）----


class Bits:
    def __init__(self):
        self.text = []

    def write(self, value, count):
        if count:
            self.text.append(format(value, f"0{count}b"))

    def raw(self, text):
        self.text.append(text)

    def align(self):
        text = "".join(self.text)
        self.text = [text + "0" * (-len(text) % 8)]

    def take(self):
        self.align()
        text = self.text[0]
        return bytes(int(text[i:i + 8], 2) for i in range(0, len(text), 8))

    def bytes(self, data):
        self.align()
        self.raw("".join(format(b, "08b") for b in data))


def assign(lengths):
    """B.3：由前置碼長度指定編碼。"""
    codes, code = {}, 0
    for length in range(1, max(lengths) + 1):
        code <<= 1
        for index, have in enumerate(lengths):
            if have == length:
                codes[index] = format(code, f"0{length}b")
                code += 1
    return codes


class Table:
    """`lines` 為（起始值、前置碼長度、位移的位元數）。"""

    def __init__(self, lines, down=(0, 0), up=(0, 0), oob=0):
        self.lines, self.down, self.up, self.oob = lines, down, up, oob
        self.codes = assign([line[1] for line in lines] + [down[1], up[1], oob])

    def write(self, bits, value):
        count = len(self.lines)
        if value is None:
            bits.raw(self.codes[count + 2])
            return
        for index, (low, prefix, size) in enumerate(self.lines):
            if prefix and low <= value < low + (1 << size):
                bits.raw(self.codes[index])
                bits.write(value - low, size)
                return
        if self.down[1] and value <= self.down[0]:
            bits.raw(self.codes[count])
            bits.write(self.down[0] - value, 32)
        else:
            assert self.up[1] and value >= self.up[0], value
            bits.raw(self.codes[count + 1])
            bits.write(value - self.up[0], 32)

    def segment(self):
        """自訂表格區段。"""
        low = self.lines[0][0]
        high = self.lines[-1][0] + (1 << self.lines[-1][2])
        assert (not self.down[1] or self.down[0] == low - 1) and (
            not self.up[1] or self.up[0] == high)
        bits = Bits()
        for _, prefix, size in self.lines:
            bits.write(prefix, 4)
            bits.write(size, 5)
        bits.write(self.down[1], 4)
        bits.write(self.up[1], 4)
        if self.oob:
            bits.write(self.oob, 4)
        flags = int(self.oob > 0) | 3 << 1 | 4 << 4
        return struct.pack(">Bii", flags, low, high) + bits.take()


# 表 B.1 至 B.15。
B = [
    None,
    Table(
        [(0, 1, 4), (16, 2, 8), (272, 3, 16)],
        (0, 0), (65808, 3), 0),
    Table(
        [(0, 1, 0), (1, 2, 0), (2, 3, 0), (3, 4, 3), (11, 5, 6)],
        (0, 0), (75, 6), 6),
    Table(
        [(-256, 8, 8), (0, 1, 0), (1, 2, 0), (2, 3, 0), (3, 4, 3), (11, 5, 6)],
        (-257, 8), (75, 7), 6),
    Table(
        [(1, 1, 0), (2, 2, 0), (3, 3, 0), (4, 4, 3), (12, 5, 6)],
        (0, 0), (76, 5), 0),
    Table(
        [(-255, 7, 8), (1, 1, 0), (2, 2, 0), (3, 3, 0), (4, 4, 3), (12, 5, 6)],
        (-256, 7), (76, 6), 0),
    Table(
        [(-2048, 5, 10), (-1024, 4, 9), (-512, 4, 8), (-256, 4, 7), (-128, 5, 6),
         (-64, 5, 5), (-32, 4, 5), (0, 2, 7), (128, 3, 7), (256, 3, 8), (512, 4, 9),
         (1024, 4, 10)],
        (-2049, 6), (2048, 6), 0),
    Table(
        [(-1024, 4, 9), (-512, 3, 8), (-256, 4, 7), (-128, 5, 6), (-64, 5, 5), (-32, 4, 5),
         (0, 4, 5), (32, 5, 5), (64, 5, 6), (128, 4, 7), (256, 3, 8), (512, 3, 9),
         (1024, 3, 10)],
        (-1025, 5), (2048, 5), 0),
    Table(
        [(-15, 8, 3), (-7, 9, 1), (-5, 8, 1), (-3, 9, 0), (-2, 7, 0), (-1, 4, 0), (0, 2, 1),
         (2, 5, 0), (3, 6, 0), (4, 3, 4), (20, 6, 1), (22, 4, 4), (38, 4, 5), (70, 5, 6),
         (134, 5, 7), (262, 6, 7), (390, 7, 8), (646, 6, 10)],
        (-16, 9), (1670, 9), 2),
    Table(
        [(-31, 8, 4), (-15, 9, 2), (-11, 8, 2), (-7, 9, 1), (-5, 7, 1), (-3, 4, 1),
         (-1, 3, 1), (1, 3, 1), (3, 5, 1), (5, 6, 1), (7, 3, 5), (39, 6, 2), (43, 4, 5),
         (75, 4, 6), (139, 5, 7), (267, 5, 8), (523, 6, 8), (779, 7, 9), (1291, 6, 11)],
        (-32, 9), (3339, 9), 2),
    Table(
        [(-21, 7, 4), (-5, 8, 0), (-4, 7, 0), (-3, 5, 0), (-2, 2, 2), (2, 5, 0), (3, 6, 0),
         (4, 7, 0), (5, 8, 0), (6, 2, 6), (70, 5, 5), (102, 6, 5), (134, 6, 6), (198, 6, 7),
         (326, 6, 8), (582, 6, 9), (1094, 6, 10), (2118, 7, 11)],
        (-22, 8), (4166, 8), 2),
    Table(
        [(1, 1, 0), (2, 2, 1), (4, 4, 0), (5, 4, 1), (7, 5, 1), (9, 5, 2), (13, 6, 2),
         (17, 7, 2), (21, 7, 3), (29, 7, 4), (45, 7, 5), (77, 7, 6)],
        (0, 0), (141, 7), 0),
    Table(
        [(1, 1, 0), (2, 2, 0), (3, 3, 1), (5, 5, 0), (6, 5, 1), (8, 6, 1), (10, 7, 0),
         (11, 7, 1), (13, 7, 2), (17, 7, 3), (25, 7, 4), (41, 8, 5)],
        (0, 0), (73, 8), 0),
    Table(
        [(1, 1, 0), (2, 3, 0), (3, 4, 0), (4, 5, 0), (5, 4, 1), (7, 3, 3), (15, 6, 1),
         (17, 6, 2), (21, 6, 3), (29, 6, 4), (45, 6, 5), (77, 7, 6)],
        (0, 0), (141, 7), 0),
    Table(
        [(-2, 3, 0), (-1, 3, 0), (0, 1, 0), (1, 3, 0), (2, 3, 0)],
        (0, 0), (0, 0), 0),
    Table(
        [(-24, 7, 4), (-8, 6, 2), (-4, 5, 1), (-2, 4, 0), (-1, 3, 0), (0, 1, 0), (1, 3, 0),
         (2, 4, 0), (3, 5, 1), (5, 6, 2), (9, 7, 4)],
        (-25, 7), (25, 7), 0),
]

# ---- 區段 ----


class Stream:
    def __init__(self):
        self.data = b""
        self.number = 0

    def add(self, kind, data, refers=(), page=1, length=None, number=None):
        if number is not None:
            self.number = number
        number = self.number
        size = 1 if number <= 256 else 2 if number <= 65536 else 4
        head = struct.pack(">IB", number, kind | (0x40 if page > 255 else 0))
        if len(refers) <= 4:
            head += bytes([len(refers) << 5])
        else:
            head += struct.pack(">I", 7 << 29 | len(refers)) + bytes(len(refers) // 8 + 1)
        head += b"".join(r.to_bytes(size, "big") for r in refers)
        head += struct.pack(">I", page) if page > 255 else bytes([page])
        self.data += head + struct.pack(">I", len(data) if length is None else length) + data
        self.number += 1
        return number

    def page(self, width, height, flags=0, stripe=0):
        height = 0xFFFFFFFF if height is None else height
        self.add(48, struct.pack(">IIIIBH", width, height, 0, 0, flags, stripe))


def area(bitmap, x=0, y=0, operator=OR):
    return struct.pack(">IIIIB", len(bitmap[0]), len(bitmap), x, y, operator)


def positions(at):
    return b"".join(struct.pack("bb", *p) for p in at)


def generic_data(bitmap, x=0, y=0, operator=OR, template=0, at=None, typical=False, coding="arith"):
    head = area(bitmap, x, y, operator)
    if coding == "mmr":
        return head + b"\x01" + mmr(bitmap)
    arith = Arith()
    generic(arith, {}, bitmap, template, at, typical)
    flags = template << 1 | typical << 3
    return head + bytes([flags]) + positions(at or NOMINAL[template]) + arith.finish()


def bits_for(count):
    return (count - 1).bit_length() if count > 1 else 0


class ArithCoder:
    huffman = False

    def __init__(self, arith, symbol_bits):
        self.arith, self.numbers = arith, Numbers(arith, symbol_bits)

    def number(self, name, value):
        self.numbers.write(name, value)

    def symbol(self, value):
        self.numbers.symbol(value)

    def offset(self, value, strip_bits):
        if strip_bits:
            self.number("IT", value)

    def refined(self, value):
        self.number("RI", value)

    def refine(self, stats, bitmap, reference, offset, template, at):
        refine(self.arith, stats, bitmap, reference, offset, template, at)


class HuffmanCoder:
    huffman = True

    def __init__(self, bits, tables, codes):
        """`tables` 為各數值名稱對應的表格，`codes` 為符號編號的編碼。"""
        self.bits, self.tables, self.codes = bits, tables, codes

    def number(self, name, value):
        self.tables[name].write(self.bits, value)

    def symbol(self, value):
        self.bits.raw(self.codes[value])

    def offset(self, value, strip_bits):
        self.bits.write(value, strip_bits)

    def refined(self, value):
        self.bits.write(value, 1)

    def refine(self, stats, bitmap, reference, offset, template, at):
        arith = Arith()
        refine(arith, stats, bitmap, reference, offset, template, at)
        data = arith.finish()
        self.number("RSIZE", len(data))
        self.bits.bytes(data)


def place(coder, stats, out, strips, symbols, strip_bits=0, corner=1, transposed=False,
          operator=OR, spacing=0, refining=False, template=0, at=((-1, -1), (-1, -1))):
    """6.4.5：同時編碼並畫出文字區域。

    `strips` 為 (T, [(S, 條帶內位移, 符號, 精修)])；精修為 None 或 (點陣圖, RDX, RDY)。
    S 由前一個符號結束的位置起算。
    """
    size = 1 << strip_bits
    # 表 B.11 至 B.13 的最小值是 1，因此由 -1 個條帶開始。
    coder.number("DT", 1)
    before, first = -size, 0
    for top, items in strips:
        coder.number("DT", (top - before) // size)
        before = top
        for index, (step, inner, name, fresh) in enumerate(items):
            if index == 0:
                coder.number("FS", step - first)
                first = s = step
            else:
                coder.number("DS", step - spacing)
                s += step
            coder.offset(inner, strip_bits)
            coder.symbol(name)
            bitmap = symbols[name]
            if refining:
                coder.refined(int(fresh is not None))
                if fresh is not None:
                    bitmap, dx, dy = fresh
                    old = symbols[name]
                    grow = [len(bitmap[0]) - len(old[0]), len(bitmap) - len(old)]
                    for key, value in zip(("RDW", "RDH", "RDX", "RDY"), [*grow, dx, dy]):
                        coder.number(key, value)
                    offset = ((grow[0] >> 1) + dx, (grow[1] >> 1) + dy)
                    coder.refine(stats, bitmap, old, offset, template, at)
            width, height = len(bitmap[0]), len(bitmap)
            right, bottom = corner >= 2, corner % 2 == 0
            length = height if transposed else width
            if bottom if transposed else right:
                s += length - 1
            x, y = (top + inner, s) if transposed else (s, top + inner)
            left = x - width + 1 if right else x
            upper = y - height + 1 if bottom else y
            combine(out, bitmap, left, upper, operator)
            if not (bottom if transposed else right):
                s += length - 1
        coder.number("DS", None)


def text_data(size, strips, symbols, x=0, y=0, page_operator=OR, strip_bits=0, corner=1,
              transposed=False, operator=OR, default=0, spacing=0, refining=False, template=0,
              at=((-1, -1), (-1, -1)), choices=None, tables=None):
    """回傳區段資料與區域的影像。`choices` 不為 None 時使用霍夫曼編碼。"""
    out = blank(*size, default)
    huffman = choices is not None
    flags = (huffman | refining << 1 | strip_bits << 2 | corner << 4 | transposed << 6
             | operator << 7 | default << 9 | (spacing & 31) << 10 | template << 15)
    head = area(out, x, y, page_operator) + struct.pack(">H", flags)
    if huffman:
        head += struct.pack(">H", choices)
    if refining and template == 0:
        head += positions(at)
    count = sum(len(items) for _, items in strips)
    head += struct.pack(">I", count)
    if huffman:
        bits = Bits()
        codes = symbol_codes(bits, strips, len(symbols))
        coder = HuffmanCoder(bits, tables, codes)
    else:
        coder = ArithCoder(Arith(), bits_for(len(symbols)))
    place(coder, {}, out, strips, symbols, strip_bits, corner, transposed, operator, spacing,
          refining, template, at)
    return head + (bits.take() if huffman else coder.arith.finish()), out


def symbol_codes(bits, strips, count):
    """7.4.3.1.7。使用的符號長度相同，其餘為 0，並用到全部三種重複碼。"""
    used = sorted({item[2] for _, items in strips for item in items})
    size = max(1, bits_for(len(used)))
    lengths = [size if i in used else 0 for i in range(count)]
    runs, at = [], 0
    while at < count:
        value, end = lengths[at], at
        while end < count and lengths[end] == value:
            end += 1
        run = end - at
        if value == 0 and run >= 11:
            run = min(run, 138)
            runs.append((34, run - 11, 7))
        elif value == 0 and run >= 3:
            runs.append((33, run - 3, 3))
        elif value and at and lengths[at - 1] == value and run >= 3:
            run = min(run, 6)
            runs.append((32, run - 3, 2))
        else:
            run = 1
            runs.append((value, 0, 0))
        at += run
    present = sorted({run[0] for run in runs})
    width = max(1, bits_for(len(present)))
    sizes = [width if i in present else 0 for i in range(35)]
    for value in sizes:
        bits.write(value, 4)
    names = assign(sizes)
    for name, extra, extra_bits in runs:
        bits.raw(names[name])
        bits.write(extra, extra_bits)
    bits.align()
    return assign(lengths)


def dictionary(added, inputs=(), exported=None, template=0, at=None, refining=False,
               refine_template=0, refine_at=((-1, -1), (-1, -1)), choices=None, tables=None,
               coding="bare", kept=None, keep=False):
    """符號字典區段的資料與匯出的符號。

    `added` 為依高度分組的新符號；`refining` 時每項為 (點陣圖, 組成)，組成為
    單一 (符號, RDX, RDY) 或交給 `place` 的條帶。`kept` 為沿用的統計。
    """
    huffman = choices is not None
    symbols = [*inputs]
    total = len(inputs) + sum(len(group) for group in added)
    flags = (huffman | refining << 1 | (choices or 0) | (kept is not None) << 8 | keep << 9
             | template << 10 | refine_template << 12)
    head = struct.pack(">H", flags)
    if not huffman:
        head += positions(at or NOMINAL[template])
    if refining and refine_template == 0:
        head += positions(refine_at)
    generic_stats, refine_stats = kept or ({}, {})
    if huffman:
        bits = Bits()
        size = max(1, bits_for(total))
        coder = HuffmanCoder(bits, tables, [format(i, f"0{size}b") for i in range(total)])
    else:
        coder = ArithCoder(Arith(), bits_for(total))
    tall = 0
    for group in added:
        plain = [item[0] if refining else item for item in group]
        coder.number("DH", len(plain[0]) - tall)
        tall, wide = len(plain[0]), 0
        for bitmap, item in zip(plain, group):
            coder.number("DW", len(bitmap[0]) - wide)
            wide = len(bitmap[0])
            if refining:
                parts = item[1]
                if isinstance(parts, tuple):
                    coder.number("AI", 1)
                    name, dx, dy = parts
                    coder.symbol(name)
                    coder.number("RDX", dx)
                    coder.number("RDY", dy)
                    coder.refine(refine_stats, bitmap, symbols[name], (dx, dy),
                                 refine_template, refine_at)
                else:
                    coder.number("AI", sum(len(items) for _, items in parts))
                    made = blank(len(bitmap[0]), len(bitmap))
                    place(coder, refine_stats, made, parts, symbols, refining=True,
                          template=refine_template, at=refine_at)
                    assert made == bitmap
                symbols.append(bitmap)
            elif not huffman:
                generic(coder.arith, generic_stats, bitmap, template, at)
                symbols.append(bitmap)
        coder.number("DW", None)
        if huffman and not refining:
            joined = [sum((bitmap[y] for bitmap in plain), []) for y in range(tall)]
            data = packed(joined) if coding == "raw" else mmr(joined)
            data = bare(data) if coding == "bare" else data
            coder.number("BMSIZE", 0 if coding == "raw" else len(data))
            bits.bytes(data)
            symbols += plain
    exported = [*range(len(inputs), total)] if exported is None else exported
    state, run = 0, 0
    for index in range(total + 1):
        now = int(index in exported) if index < total else None
        if now == state:
            run += 1
        else:
            coder.number("EX", run)
            state, run = 1 - state, 1
    head += struct.pack(">II", len(exported), total - len(inputs))
    data = bits.take() if huffman else coder.arith.finish()
    return head + data, [symbols[i] for i in exported], (generic_stats, refine_stats)


def patterns_data(patterns, template=0, coding="arith"):
    width, height = len(patterns[0][0]), len(patterns[0])
    joined = [sum((p[y] for p in patterns), []) for y in range(height)]
    head = struct.pack(">BBBI", (coding == "mmr") | template << 1, width, height, len(patterns) - 1)
    if coding == "mmr":
        return head + mmr(joined)
    arith = Arith()
    at = [(-width, 0), (-3, -1), (2, -2), (-2, -2)][:len(NOMINAL[template])]
    generic(arith, {}, joined, template, at)
    return head + arith.finish()


def halftone_data(size, values, patterns, origin, vector, x=0, y=0, page_operator=OR, template=0,
                  operator=OR, default=0, skipping=False, coding="arith"):
    out = blank(*size, default)
    columns, rows = len(values[0]), len(values)
    wide, tall = len(patterns[0][0]), len(patterns[0])
    (hx, hy), (rx, ry) = origin, vector
    skip = blank(columns, rows)
    for m in range(rows):
        for n in range(columns):
            left = (hx + m * ry + n * rx) >> 8
            top = (hy + m * rx - n * ry) >> 8
            if skipping and (left + wide <= 0 or left >= size[0]
                             or top + tall <= 0 or top >= size[1]):
                skip[m][n] = 1
                values[m][n] = 0
            combine(out, patterns[values[m][n]], left, top, operator)
    head = area(out, x, y, page_operator)
    head += bytes([(coding == "mmr") | template << 1 | skipping << 3 | operator << 4 | default << 7])
    head += struct.pack(">IIiiHH", columns, rows, hx, hy, rx, ry)
    arith, stats, data = Arith(), {}, b""
    count = bits_for(len(patterns))
    for plane in reversed(range(count)):
        bitmap = [[(v >> plane ^ (v >> plane + 1 if plane + 1 < count else 0)) & 1 for v in row]
                  for row in values]
        if coding == "mmr":
            data += mmr(bitmap)
        else:
            generic(arith, stats, bitmap, template, skip=skip if skipping else None)
    return head + (data if coding == "mmr" else arith.finish()), out


# ---- 樣本 ----

WIDTH, HEIGHT = 77, 53


def single(kind, data, expected, size=(WIDTH, HEIGHT)):
    """只有一個區域的頁面。"""
    stream = Stream()
    stream.page(*size)
    stream.add(kind, data)
    return stream.data, expected, b""


def glyph(width, height, seed):
    noise = random.Random(seed)
    out = blank(width, height)
    for y in range(height):
        for x in range(width):
            edge = x in (0, width - 1) or y in (0, height - 1)
            out[y][x] = int(edge or (x * seed + y * 3) % 5 == 0 or noise.random() < 0.1)
    return out


def generic_cases():
    source = picture(WIDTH, HEIGHT)
    moved = [[(-7, 0), (5, -3), (-90, -2), (2, -40)], [(-9, 0)], [(6, -5)], [(-5, -1)]]
    for t in range(4):
        yield f"generic-t{t}", single(38, generic_data(source, template=t), source)
        yield f"generic-t{t}-typical", single(
            38, generic_data(source, template=t, typical=True), source)
        yield f"generic-t{t}-moved", single(
            38, generic_data(source, template=t, at=moved[t], typical=t % 2 == 0), source)
    yield "generic-mmr", single(38, generic_data(source, coding="mmr"), source)
    tiny = [[1], [0], [1]]
    yield "generic-one-column", single(39, generic_data(tiny), tiny, (1, 3))
    for coding, declared in (("arith", 40), ("arith", HEIGHT), ("mmr", 40), ("mmr", HEIGHT)):
        # 宣告的高度可以比實際列數大。
        stream = Stream()
        stream.page(WIDTH, HEIGHT)
        data = generic_data(source[:40], coding=coding)
        data = data[:4] + struct.pack(">I", declared) + data[8:]
        if coding == "mmr":
            data += b"\0\0"
        stream.add(38, data + struct.pack(">I", 40), length=0xFFFFFFFF)
        band = [[0] * 5 + [1] * 60 + [0] * 12 for _ in range(4)]
        stream.add(38, generic_data(band, 0, 45))
        expected = source[:40] + blank(WIDTH, 5) + band + blank(WIDTH, 4)
        yield f"generic-{coding}-unknown-length{'-short' * (declared > 40)}", (stream.data, expected, b"")


def page_cases():
    source, other = picture(WIDTH, HEIGHT), picture(40, 30, 7)
    for operator, name in enumerate(["or", "and", "xor", "xnor", "replace"]):
        stream, expected = Stream(), blank(WIDTH, HEIGHT, 1)
        stream.page(WIDTH, HEIGHT, 4 | 0x40)
        stream.add(38, generic_data(source, operator=AND))
        combine(expected, source, 0, 0, AND)
        for x, y in [(3, 5), (50, 33), (8, 0)]:
            stream.add(38, generic_data(other, x, y, operator))
            combine(expected, other, x, y, operator)
        stream.add(49, b"")
        yield f"page-{name}", (stream.data, expected, b"")
    stream, expected = Stream(), []
    stream.page(WIDTH, None, 4, 0x8000 | 20)
    for top in range(0, HEIGHT, 20):
        band = source[top:top + 20]
        stream.add(38, generic_data(band, 0, top, REPLACE, template=2))
        stream.add(50, struct.pack(">I", top + len(band) - 1))
        expected += band
    # 最後一個條紋沒有內容，保留預設像素。
    stream.add(50, struct.pack(">I", HEIGHT + 6))
    stream.add(49, b"")
    yield "page-stripes", (stream.data, expected + blank(WIDTH, 7, 1), b"")


def words(symbols, strip_bits=0, transposed=False, refining=False, seed=3, resized=True):
    """數條帶的文字，隨機選用符號。"""
    noise = random.Random(seed)
    size = 1 << strip_bits
    strips = []
    for top in (8, 24, 40):
        items = [(noise.randrange(2, 8), noise.randrange(size), noise.randrange(len(symbols)), None)]
        for _ in range(5):
            step = noise.randrange(1, 6)
            items.append((step, noise.randrange(size), noise.randrange(len(symbols)), None))
        if refining:
            for index in (1, 3, 4):
                step, inner, name, _ = items[index]
                old = symbols[name]
                wide, tall = len(old[0]), len(old)
                if resized:
                    wide, tall = wide + index - 2, tall + 3 - index
                fresh = [[pixel(old, x, y) for x in range(wide)] for y in range(tall)]
                items[index] = (step, inner, name,
                                (changed(fresh, index), noise.randrange(-1, 2), index - 2))
        strips.append((top, items))
    return strips


def letters():
    return [[glyph(5, 7, 1), glyph(6, 7, 2), glyph(9, 7, 3)], [glyph(4, 9, 4), glyph(7, 9, 5)],
            [glyph(8, 12, 6)]]


def text_cases():
    size = (70, 60)
    for t in range(4):
        data, symbols, _ = dictionary(letters(), template=t)
        shared = Stream()
        shared.add(0, data, page=0)
        stream = Stream()
        stream.page(*size)
        text, out = text_data(size, words(symbols, t), symbols, strip_bits=t)
        stream.add(6, text, [0], number=1)
        yield f"text-t{t}", (stream.data, out, shared.data)
    shared, stream = Stream(), Stream()
    data, symbols, _ = dictionary([[glyph(5, 9, 1), glyph(6, 9, 2)]])
    shared.add(0, data, page=0)
    stream.page(16, 16)
    text, out = text_data((16, 16), [(4, [(2, 0, 1, None), (2, 0, 0, None)])], symbols)
    stream.add(6, text, [0], number=1)
    yield "text-small", (stream.data, out, shared.data)
    data, symbols, _ = dictionary(letters(), at=[(-4, 0), (3, -2), (2, -3), (-6, -1)])
    for corner in range(4):
        for transposed in (False, True):
            stream = Stream()
            name = stream.add(0, data)
            stream.page(80, 90)
            text, out = text_data((80, 90), words(symbols, 1), symbols, strip_bits=1,
                                  corner=corner, transposed=transposed, spacing=corner - 2)
            stream.add(7, text, [name])
            yield f"text-corner{corner}{'-transposed' * transposed}", (stream.data, out, b"")
    for operator, name in enumerate(["or", "and", "xor", "xnor"]):
        stream = Stream()
        stream.page(*size)
        at = stream.add(0, data)
        crowded = [(top, [(s - 4, *rest) for s, *rest in items]) for top, items in words(symbols)]
        text, out = text_data(size, crowded, symbols, operator=operator, default=operator % 2,
                              spacing=-3)
        stream.add(6, text, [at])
        yield f"text-{name}", (stream.data, out, b"")
    for t in range(2):
        stream = Stream()
        stream.page(*size)
        at = stream.add(0, data)
        spots = ((-3, -1), (4, -5)) if t == 0 else ((-1, -1), (-1, -1))
        text, out = text_data(size, words(symbols, refining=True), symbols, refining=True,
                              template=t, at=spots)
        stream.add(6, text, [at])
        yield f"text-refined-t{t}", (stream.data, out, b"")


def derived(symbols):
    """由前一字典的符號精修與彙整而成的新符號。"""
    old = symbols[2]
    single = changed([[pixel(old, x - 1, y) for x in range(11)] for y in range(9)], 5)
    joined = blank(16, 9)
    fresh = changed([[pixel(symbols[1], x, y) for x in range(7)] for y in range(8)], 9)
    parts = [(0, [(0, 0, 0, None), (3, 0, 1, (fresh, 0, 1))])]
    place(ArithCoder(Arith(), 4), {}, joined, parts, symbols, refining=True)
    # 引用同一字典中剛解出的符號。
    again = changed([[pixel(single, x, y) for x in range(10)] for y in range(12)], 6)
    return [[(single, (2, 1, 0)), (joined, parts)], [(again, (len(symbols), 0, 0))]]


def dictionary_cases():
    size = (90, 60)
    first, base, _ = dictionary(letters())
    for t in range(2):
        stream = Stream()
        stream.page(*size)
        one = stream.add(0, first)
        chosen = [1, 3, 4, 6, 7, 8]
        spots = ((-2, -3), (1, 1)) if t == 0 else ((-1, -1), (-1, -1))
        data, symbols, _ = dictionary(derived(base), base, chosen, refining=True,
                                      refine_template=t, refine_at=spots)
        two = stream.add(0, data, [one])
        text, out = text_data(size, words(base + symbols), base + symbols)
        stream.add(6, text, [one, two])
        yield f"dictionary-aggregate-t{t}", (stream.data, out, b"")
    yield "dictionary-many", many_dictionaries(size)


def many_dictionaries(size):
    """六個字典，各沿用前一個的統計，文字區域引用全部（長式引用欄位）。"""
    stream = Stream()
    stream.page(*size)
    data, symbols, stats = dictionary(letters(), keep=True)
    names, everything = [stream.add(0, data)], [*symbols]
    for seed in range(5):
        added = [[glyph(8, 8, 11 + seed), glyph(3, 8, 21 + seed)]]
        count = len(symbols)
        data, symbols, stats = dictionary(added, symbols, [count, count + 1], kept=stats, keep=True)
        names.append(stream.add(0, data, names[-1:], number=300 if seed == 3 else None))
        everything += symbols
    text, out = text_data(size, words(everything), everything)
    stream.add(6, text, names)
    return stream.data, out, b""


CUSTOM_S = Table([(-40, 4, 3), (-32, 3, 5), (0, 2, 3), (8, 2, 4), (24, 4, 3)], (-41, 5), (32, 5), 3)
CUSTOM_T = Table([(-4, 3, 2), (0, 1, 3), (8, 2, 5)], (0, 0), (40, 3))


def huffman_cases():
    size = (90, 60)
    plain = {"DH": B[4], "DW": B[2], "BMSIZE": B[1], "AI": B[1], "EX": B[1]}
    other = {**plain, "DH": B[5], "DW": B[3]}
    texts = [
        (0x0000, {"FS": B[6], "DS": B[8], "DT": B[11]}),
        (0x0001 | 1 << 2 | 1 << 4, {"FS": B[7], "DS": B[9], "DT": B[12]}),
        (2 << 2 | 2 << 4, {"FS": B[6], "DS": B[10], "DT": B[13]}),
    ]
    for index, (choices, tables) in enumerate(texts):
        stream = Stream()
        stream.page(*size)
        coding = ["bare", "raw", "mmr"][index]
        data, symbols, _ = dictionary(letters(), choices=index % 2 * 0x14,
                                      tables=other if index % 2 else plain, coding=coding)
        name = stream.add(0, data)
        text, out = text_data(size, words(symbols, index, seed=index), symbols, strip_bits=index,
                              choices=choices, tables=tables)
        stream.add(6, text, [name])
        yield f"huffman-{index}", (stream.data, out, b"")
    offsets = {"RDW": B[14], "RDH": B[14], "RDX": B[14], "RDY": B[14], "RSIZE": B[1]}
    wide = {"RDW": B[15], "RDH": B[15], "RDX": B[15], "RDY": B[15], "RSIZE": B[1]}
    even = [[glyph(8, 7, 1), glyph(16, 7, 2)], [glyph(8, 9, 4), glyph(8, 9, 5)]]
    for index, (choices, extra) in enumerate([(0, offsets), (0x1540, wide)]):
        stream = Stream()
        stream.page(*size)
        data, symbols, _ = dictionary([letters(), even][index], choices=0, tables=plain)
        name = stream.add(0, data)
        strips = words(symbols, refining=True, resized=index == 0)
        text, out = text_data(size, strips, symbols, refining=True, template=index, choices=choices,
                              tables={**texts[0][1], **extra})
        stream.add(6, text, [name])
        yield f"huffman-refined-{index}", (stream.data, out, b"")
    stream = Stream()
    stream.page(*size)
    data, base, _ = dictionary(letters(), choices=0, tables=plain)
    one = stream.add(0, data)
    inside = {**plain, **texts[0][1], **wide}
    data, symbols, _ = dictionary(derived(base), base, refining=True, choices=0, tables=inside)
    two = stream.add(0, data, [one])
    text, out = text_data(size, words(base + symbols), base + symbols, choices=0,
                          tables=texts[0][1])
    stream.add(6, text, [one, two])
    yield "huffman-aggregate", (stream.data, out, b"")
    # 自訂表格，依使用的順序引用。
    stream = Stream()
    stream.page(*size)
    s, t = stream.add(53, CUSTOM_S.segment()), stream.add(53, CUSTOM_T.segment())
    data, symbols, _ = dictionary(
        letters(), choices=3 << 2 | 3 << 4 | 1 << 6,
        tables={"DH": CUSTOM_T, "DW": CUSTOM_S, "BMSIZE": CUSTOM_T, "EX": B[1]})
    name = stream.add(0, data, [t, s, t])
    text, out = text_data(
        size, words(symbols, refining=True), symbols, refining=True, choices=0x7FFF,
        tables={"FS": CUSTOM_S, "DS": CUSTOM_S, "DT": CUSTOM_T, "RDW": CUSTOM_S, "RDH": CUSTOM_S,
                "RDX": CUSTOM_S, "RDY": CUSTOM_S, "RSIZE": CUSTOM_T})
    stream.add(6, text, [name, s, s, t, s, s, s, s, t])
    yield "huffman-custom", (stream.data, out, b"")


def refinement_cases():
    source = picture(WIDTH, HEIGHT)
    target = changed(source, 4, 0.02)
    for t in range(2):
        for typical in (False, True):
            spots = ((-2, -1), (3, 2)) if t == 0 and typical else ((-1, -1), (-1, -1))
            arith = Arith()
            refine(arith, {}, target, source, template=t, at=spots, typical=typical)
            data = bytes([t | typical << 1]) + (positions(spots) if t == 0 else b"")
            data += arith.finish()
            stream = Stream()
            stream.page(WIDTH, HEIGHT)
            if typical:
                # 參考中間區域。
                name = stream.add(36, generic_data(source))
                stream.add(42, area(target) + data, [name])
            else:
                # 參考頁面上的同一區域。
                stream.add(38, generic_data(source))
                stream.add(42, area(target, operator=REPLACE) + data)
            yield f"refinement-t{t}{'-typical' * typical}", (stream.data, target, b"")
    stream, expected = Stream(), [row[:] for row in source]
    stream.page(WIDTH, HEIGHT)
    stream.add(38, generic_data(source))
    part = changed([row[10:50] for row in source[6:40]], 8)
    arith = Arith()
    refine(arith, {}, part, [row[10:50] for row in source[6:40]])
    stream.add(43, area(part, 10, 6, REPLACE) + b"\0" + positions([(-1, -1)] * 2) + arith.finish())
    combine(expected, part, 10, 6, REPLACE)
    yield "refinement-part", (stream.data, expected, b"")


def halftone_cases():
    order = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5]
    patterns = [[[int(order[y * 4 + x] < level) for x in range(4)] for y in range(4)]
                for level in range(17)]
    noise = random.Random(2)

    def shades(columns, rows):
        return [[min(16, (x + y) // 2 + noise.randrange(3)) for x in range(columns)]
                for y in range(rows)]

    straight, tilted = ((0, 0), (1024, 0)), ((-2000, 5000), (900, 420))
    for t in range(4):
        stream = Stream()
        stream.page(64, 48)
        name = stream.add(16, patterns_data(patterns, t))
        grid = tilted if t % 2 else straight
        data, out = halftone_data((64, 48), shades(20, 18), patterns, *grid, template=t,
                                  skipping=t > 1, operator=[OR, XOR, REPLACE, AND][t],
                                  default=int(t == 3))
        stream.add(22, data, [name])
        yield f"halftone-t{t}", (stream.data, out, b"")
    stream = Stream()
    stream.page(64, 48)
    name = stream.add(16, patterns_data(patterns, coding="mmr"))
    data, out = halftone_data((64, 48), shades(20, 18), patterns, *tilted, coding="mmr",
                              operator=XNOR)
    stream.add(23, data, [name])
    yield "halftone-mmr", (stream.data, out, b"")


def main(target):
    groups = [generic_cases, page_cases, text_cases, dictionary_cases, huffman_cases,
              refinement_cases, halftone_cases]
    for group in groups:
        for name, (data, expected, shared) in group():
            (target / f"{name}.jb2").write_bytes(data)
            head = b"P4\n%d %d\n" % (len(expected[0]), len(expected))
            (target / f"{name}.pbm").write_bytes(head + packed(expected))
            if shared:
                (target / f"{name}.globals").write_bytes(shared)


if __name__ == "__main__":
    main(Path(sys.argv[1]))
