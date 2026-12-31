"""漸層類型 1 至 7 與 PDFium 的並排比較（左為本專案，右為 PDFium）。

用法：python shadings.py <stardust-sea-pdf 執行檔> <輸出資料夾>
"""

import math
import sys
import tempfile
from pathlib import Path

from common import difference, ours, pdf, pdfium, sheet, stream

SIDE = 160
RGB = b"/ColorSpace /DeviceRGB"
RAMP = b"/Function << /FunctionType 2 /Domain [0 1] /C0 [1 .9 0] /C1 [0 .2 .8] /N 1 >>"
DECODE = b"/Decode [0 160 0 160 0 1 0 1 0 1]"


class Bits:
    def __init__(self) -> None:
        self.text = ""

    def put(self, ratio: float, count: int) -> None:
        self.text += format(round(ratio * (2**count - 1)), f"0{count}b")

    def raw(self, value: int, count: int) -> None:
        self.text += format(value, f"0{count}b")

    def align(self) -> None:
        self.text += "0" * (-len(self.text) % 8)

    def bytes(self) -> bytes:
        self.align()
        return int("1" + self.text, 2).to_bytes(len(self.text) // 8 + 1, "big")[1:]


def mesh(kind: int, items, coordinate=16, component=8, flag=8, extra=b"", space=RGB, decode=DECODE, pad=True) -> bytes:
    """`items` 的每一項為（旗標、座標清單、顏色清單）。"""
    bits = Bits()
    for edge, points, colors in items:
        if edge is not None:
            bits.raw(edge, flag)
        for x, y in points:
            bits.put(x / SIDE, coordinate)
            bits.put(y / SIDE, coordinate)
        for color in colors:
            for level in color:
                bits.put(level, component)
        if pad:
            bits.align()
    head = b"/ShadingType %d %s %s /BitsPerCoordinate %d /BitsPerComponent %d" % (kind, space, decode, coordinate, component)
    if kind != 5:
        head += b" /BitsPerFlag %d" % flag
    return stream(head + b" " + extra, bits.bytes())


R, G, B, Y, W, K = (1, 0, 0), (0, 0.7, 0), (0, 0, 1), (1, 1, 0), (1, 1, 1), (0, 0, 0)
COONS = [(20, 20), (5, 60), (50, 100), (20, 140), (60, 155), (100, 120), (140, 140), (155, 100), (120, 60), (140, 20), (100, 5), (60, 45)]
NEXT = [(150, 110), (158, 130), (158, 90), (158, 60), (158, 40), (150, 10), (148, 14), (144, 18)]


def cases() -> list[tuple[str, bytes]]:
    free = [(0, [(10, 10)], [R]), (0, [(150, 20)], [G]), (0, [(80, 90)], [B]), (1, [(150, 150)], [Y]), (2, [(20, 150)], [W])]
    lattice = [(None, [(10 + 35 * i + 8 * math.sin(j), 10 + 45 * j + 8 * math.cos(2 * i))], [((i + j) % 2, i / 4, j / 3)]) for j in range(4) for i in range(5)]
    tensor = COONS + [(60, 60), (60, 100), (100, 100), (100, 60)]
    one = b"/Decode [0 160 0 160 0 1]"
    coons = [(0, COONS, [R, G, B, Y])]
    spot = b"/ColorSpace [/Separation /Spot /DeviceCMYK << /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 .8 .9 .1] /N 1 >>]"
    cmyk = b"/ColorSpace /DeviceCMYK"
    inks = [(1, 0, 0, 0), (0, 1, 0, 0), (0, 0, 1, 0), (0, 0, 0, 1)]
    lab = b"/ColorSpace [/Lab << /WhitePoint [.95 1 1.09] /Range [-100 100 -100 100] >>]"
    return [
        ("1 function + matrix", b"<< /ShadingType 1 %s /Domain [0 1 0 1] /Matrix [120 30 -20 110 30 10] /Function 10 0 R >>" % RGB),
        ("2 axial", b"<< /ShadingType 2 %s /Coords [20 20 140 120] /Extend [true false] %s >>" % (RGB, RAMP)),
        ("3 radial", b"<< /ShadingType 3 %s /Coords [60 60 10 90 90 60] /Extend [true false] %s >>" % (RGB, RAMP)),
        ("4 free-form", mesh(4, free)),
        ("4 free-form 12/4/2 bits", mesh(4, free, 12, 4, 2)),
        ("4 free-form 32/16/4 bits", mesh(4, free, 32, 16, 4)),
        ("4 function", mesh(4, [(f, p, [(c,)]) for (f, p, _), c in zip(free, (0, 1, 0.5, 0.2, 0.9))], extra=RAMP, decode=one)),
        ("5 lattice", mesh(5, lattice, extra=b"/VerticesPerRow 5")),
        ("5 lattice separation", mesh(5, [(f, p, [(c[1],)]) for f, p, [c] in lattice], extra=b"/VerticesPerRow 5", space=spot, decode=one)),
        ("6 coons", mesh(6, coons)),
        ("6 coons joined", mesh(6, coons + [(2, [(150, 30), (158, 50), (150, 80), (130, 90), (120, 80), (110, 70), (100, 30), (120, 25)], [K, W])])),
        # 規格的來源要求補足到整數位元組，PDFium 不略過填補，因此第一項會有明顯差異（ADR-035 第 2 節）。
        ("6 coons 2-bit flags, padded", mesh(6, coons + [(1, NEXT, [K, W])], 12, 4, 2)),
        ("6 coons 2-bit flags, tight", mesh(6, coons + [(1, NEXT, [K, W])], 12, 4, 2, pad=False)),
        ("6 coons function", mesh(6, [(0, COONS, [(0,), (1,), (0.2,), (0.7,)])], extra=RAMP, decode=one)),
        ("6 coons CMYK", mesh(6, [(0, COONS, inks)], space=cmyk, decode=b"/Decode [0 160 0 160 0 1 0 1 0 1 0 1]")),
        ("6 coons Lab", mesh(6, [(0, COONS, [(0.5, 1, 0.5), (0.8, 0, 0.8), (0.3, 0.5, 0), (0.9, 0.5, 1)])], space=lab, decode=b"/Decode [0 160 0 160 0 100 -100 100 -100 100]")),
        ("7 tensor", mesh(7, [(0, tensor, [R, G, B, Y])])),
        ("7 tensor folded", mesh(7, [(0, COONS + [(140, 140), (20, 20), (20, 40), (120, 130)], [R, G, B, Y])])),
        ("7 background + bbox", mesh(7, [(0, tensor, [R, G, B, Y])], extra=b"/Background [.8 .9 1] /BBox [10 10 150 130]")),
    ]


def main() -> None:
    program, output = Path(sys.argv[1]), Path(sys.argv[2])
    listed = cases()
    objects = [stream(b"/FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1]", b"{ 2 copy mul 3 1 roll 360 mul sin 2 div .5 add exch }")]
    pages = []
    for _, shading in listed:
        number = 10 + len(objects)
        objects += [shading, b"<< /PatternType 2 /Shading %d 0 R >>" % number]
        resources = b"/Shading << /S %d 0 R >> /Pattern << /P %d 0 R >>" % (number, number + 1)
        pages.append((b"/S sh", resources, b""))
        pages.append((b"/Pattern cs /P scn 80 5 m 155 80 l 80 155 l 5 80 l h f", resources, b""))
    with tempfile.TemporaryDirectory() as name:
        source = Path(name) / "shadings.pdf"
        source.write_bytes(pdf(pages, (SIDE, SIDE), objects))
        mine, log = ours(program, source, Path(name) / "out", 144)
        theirs = pdfium(source, 144)
    print(log.strip()[-1500:])
    rows = []
    for index, (title, _) in enumerate(listed):
        fill, pattern = 2 * index, 2 * index + 1
        a, b = difference(mine[fill], theirs[fill]), difference(mine[pattern], theirs[pattern])
        text = f"{title}   sh {a[0]:.2f} / {a[1]:.2%}   pattern {b[0]:.2f} / {b[1]:.2%}"
        print(text)
        rows.append((text, [mine[fill], theirs[fill], mine[pattern], theirs[pattern]]))
    sheet(rows, output / "shadings.png")


if __name__ == "__main__":
    main()
