"""產生合成 PDF，供整頁比對與圖片類型盤點。內容全由程式產生，不含任何文件資料。

用法：python synthetic.py <輸出資料夾>（需要 numpy、Pillow）

<輸出>/pages  整頁測試：描邊、虛線、文字模式、圖片、遮罩、滿版大圖
<輸出>/types  每種圖片類型一份，用來確認支援或明確拒絕
"""

import io
import math
from pathlib import Path
import sys
import zlib

import numpy as np
from PIL import Image

FONT = Path(__file__).parents[2] / "crates/stardust-sea-pdf-engine/tests/fixtures/p3-font/test.ttf"


def stream(entries, data):
    return f"<< {entries} /Length {len(data)} >>\nstream\n".encode() + data + b"\nendstream"


def image(size, space, data, extra="", bits=8, compress=True):
    if compress:
        data, extra = zlib.compress(data, 6), extra + " /Filter /FlateDecode"
    space = f"/ColorSpace {space}" if space else ""
    return stream(
        f"/Type /XObject /Subtype /Image /Width {size[0]} /Height {size[1]} "
        f"/BitsPerComponent {bits} {space} {extra}",
        data,
    )


def pdf(content, size, objects=(), names=None):
    """`objects` 由物件 8 起編號。`names` 是資源名稱到物件編號。"""
    names = names or {f"X{i}": i + 8 for i in range(len(objects))}
    xobjects = " ".join(f"/{name} {number} 0 R" for name, number in names.items())
    bodies = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        (
            f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {size[0]} {size[1]}] /Contents 4 0 R "
            f"/Resources << /Font << /F 5 0 R >> /XObject << {xobjects} >> /ExtGState << "
            "/H << /ca .5 /CA .5 >> /M << /BM /Multiply >> >> >> >>"
        ).encode(),
        stream("", content.encode("latin-1")),
        b"<< /Type /Font /Subtype /Type0 /BaseFont /Synthetic /Encoding /Identity-H "
        b"/DescendantFonts [6 0 R] >>",
        b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Synthetic /CIDToGIDMap /Identity "
        b"/CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> "
        b"/FontDescriptor << /Type /FontDescriptor /FontName /Synthetic /Flags 4 "
        b"/FontBBox [0 0 1000 1000] /ItalicAngle 0 /Ascent 800 /Descent 0 /CapHeight 800 "
        b"/StemV 80 /FontFile2 7 0 R >> >>",
        stream("", FONT.read_bytes()),
        *objects,
    ]
    out, offsets = bytearray(b"%PDF-1.7\n"), []
    for number, body in enumerate(bodies, 1):
        offsets.append(len(out))
        out += f"{number} 0 obj\n".encode() + body + b"\nendobj\n"
    start = len(out)
    out += f"xref\n0 {len(bodies) + 1}\n0000000000 65535 f \n".encode()
    out += "".join(f"{offset:010} 00000 n \n" for offset in offsets).encode()
    out += f"trailer\n<< /Size {len(bodies) + 1} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n".encode()
    return bytes(out)


def picture(width, height):
    """漸層、同心圓與細線，容易看出錯位、鏡射、鋸齒與摩爾紋。"""
    y, x = np.mgrid[0:height, 0:width]
    u, v = x / width, y / height
    out = np.stack([255 * u, 255 * v, 255 * (1 - u)], axis=-1)
    radius = np.hypot(u - 0.5, (v - 0.5) * height / width)
    rings = radius < 0.3
    wave = 127.5 + 127.5 * np.cos(60 * math.pi * radius**2 / 0.09)
    out[rings] = wave[rings][:, None]
    lines = (v > 0.9) & (x % 4 < 2)
    out[lines] = 0
    out[(u < 0.12) & (v < 0.12)] = [255, 0, 0]
    return out.round().astype(np.uint8)


def jpeg(pixels, mode="RGB", **options):
    target = io.BytesIO()
    Image.fromarray(pixels, mode).save(target, "JPEG", quality=92, **options)
    return target.getvalue()


def soft(width, height):
    y, x = np.mgrid[0:height, 0:width]
    r = np.hypot((x + 0.5) / width - 0.5, (y + 0.5) / height - 0.5)
    return (255 * np.clip((0.48 - r) / 0.12, 0, 1)).round().astype(np.uint8)


def at(matrix, name, before=""):
    return f"q {before} {' '.join(str(v) for v in matrix)} cm /{name} Do Q"


def strokes():
    out = []
    shapes = [
        "0 0 m 40 0 l 40 30 l S",
        "0 0 m 20 30 l 40 0 l s",
        "0 0 m 10 45 30 -20 40 30 c S",
        "0 0 m 40 30 l 5 25 l S",
        "0 15 m 0 35 40 35 40 15 c 40 -5 0 -5 0 15 c h S",
        "20 15 m 20 15 l S",
    ]
    for row, shape in enumerate(shapes):
        for column, (cap, join) in enumerate([(0, 0), (1, 1), (2, 2), (0, 1), (1, 0)]):
            width = [8, 6, 3, 1, 0][column]
            out.append(
                f"q 1 0 0 1 {25 + column * 75} {340 - row * 62} cm "
                f"{width} w {cap} J {join} j {shape} Q"
            )
    # 不等比例的座標系使筆變成橢圓。
    out.append("q .1 .4 .8 RG 2 .3 -.4 .7 40 380 cm 6 w 1 J 1 j 0 0 m 40 0 l 60 25 l S Q")
    out.append("q /H gs 1 0 0 RG 12 w 200 385 m 370 395 l 230 410 l S Q")
    return pdf("\n".join(out), (400, 430))


def dashes():
    out = []
    patterns = ["[12 6] 0", "[12 6] 9", "[10] 0", "[1 5 9] 4", "[0 9] 0", "[14 4 0 4] 0"]
    for row, dash in enumerate(patterns):
        for column, cap in enumerate([0, 1, 2]):
            x, y = 20 + column * 130, 350 - row * 60
            out.append(f"q 1 0 0 1 {x} {y} cm {cap} J 1 j 4 w {dash} d")
            out.append("0 0 45 30 re S 60 0 m 70 50 100 -30 110 30 c S Q")
    out.append("q 0 w [6 3] 0 d 20 20 m 380 28 l S .5 w [.5 .5] 0 d 20 12 m 380 12 l S Q")
    return pdf("\n".join(out), (400, 400))


def text():
    out = []
    for mode in range(8):
        x, y = 20 + mode % 4 * 95, 110 - mode // 4 * 95
        out.append(
            f"q 1 .6 .1 rg 0 .2 .7 RG 3 w {mode % 3} j BT /F 700 Tf {mode} Tr "
            f"{x} {y} Td <0001> Tj ET "
            f"0 .7 .3 rg {x} {y + 20} 80 14 re f Q"
        )
    return pdf("\n".join(out), (400, 210))


def images():
    rgb = picture(300, 200)
    small = picture(12, 8)
    objects = [
        image((300, 200), "/DeviceRGB", rgb.tobytes()),
        image((12, 8), "/DeviceRGB", small.tobytes()),
        image((12, 8), "/DeviceRGB", small.tobytes(), "/Interpolate true"),
        stream(
            "/Type /XObject /Subtype /Image /Width 300 /Height 200 /BitsPerComponent 8 "
            "/ColorSpace /DeviceRGB /Filter /DCTDecode",
            jpeg(rgb),
        ),
    ]
    c, s = 90 * math.cos(0.4), 90 * math.sin(0.4)
    out = [
        at((120, 0, 0, 80, 20, 300), "X0"),
        at((-120, 0, 0, 80, 270, 300), "X0"),
        at((120, 0, 0, -80, 280, 380), "X0"),
        at((0, 90, -60, 0, 80, 195), "X0"),
        at((c, s, -s * 0.66, c * 0.66, 130, 195), "X0"),
        at((90, 0, 40, 60, 225, 200), "X0"),
        at((33.3, 0, 0, 22.2, 360.2, 210.7), "X0"),
        at((120, 0, 0, 80, 20, 100), "X1"),
        at((120, 0, 0, 80, 150, 100), "X2"),
        at((120, 0, 0, 80, 280, 100), "X3"),
        at((120, 0, 0, 80, 20, 10), "X0", "/H gs"),
        "1 .9 .3 rg 150 10 120 80 re f",
        at((100, 0, 0, 60, 160, 20), "X0", "/M gs"),
        at((120, 0, 0, 80, 280, 10), "X0", "340 90 m 400 10 l 280 10 l h W n"),
    ]
    return pdf("\n".join(out), (410, 390), objects)


def masks():
    rgb = picture(300, 200)
    # 透明處的顏色是黑色，錯誤的平均會在邊緣留下黑邊。
    alpha = soft(300, 200)
    dark = np.where(alpha[..., None] > 0, np.uint8([250, 200, 40]), np.uint8(0)).astype(np.uint8)
    coarse = soft(20, 14)
    y, x = np.mgrid[0:120, 0:160]
    bits = ((x // 20 + y // 20) % 2).astype(np.uint8)
    packed = np.packbits(bits, axis=1).tobytes()
    keyed = rgb.copy()
    keyed[60:140, 100:200] = [255, 0, 255]
    objects = [
        image((300, 200), "/DeviceRGB", dark.tobytes(), "/SMask 9 0 R"),
        image((300, 200), "/DeviceGray", alpha.tobytes()),
        image((300, 200), "/DeviceRGB", rgb.tobytes(), "/SMask 11 0 R"),
        image((20, 14), "/DeviceGray", coarse.tobytes(), "/Interpolate true"),
        image((300, 200), "/DeviceRGB", rgb.tobytes(), "/Mask 13 0 R"),
        image((160, 120), "", packed, "/ImageMask true", bits=1),
        image((300, 200), "/DeviceRGB", keyed.tobytes(), "/Mask [255 255 0 0 255 255]"),
    ]
    names = {"A": 8, "B": 10, "C": 12, "S": 13, "K": 14}
    c, s = 100 * math.cos(-0.3), 100 * math.sin(-0.3)
    out = [
        at((120, 0, 0, 80, 20, 200), "A"),
        at((40, 0, 0, 26, 150, 215), "A"),
        at((c, s, -s * 0.66, c * 0.66, 210, 220), "A"),
        ".3 .8 .9 rg 10 100 390 90 re f",
        at((120, 0, 0, 80, 20, 105), "B"),
        at((120, 0, 0, 80, 150, 105), "C"),
        at((120, 0, 0, 80, 280, 105), "K"),
        at((100, 0, 0, 75, 20, 15), "S", ".8 .1 .1 rg"),
        at((60, 20, -20, 45, 170, 15), "S", ".1 .5 .1 rg /H gs"),
        at((120, 0, 0, 80, 270, 12), "A", "/M gs"),
    ]
    return pdf("\n".join(out), (410, 290), objects, names)


def inks(width, height):
    """`picture` 換成 CMYK 樣本：三色互補，黑版由左至右加深。"""
    black = np.broadcast_to(np.linspace(0, 90, width).round().astype(np.uint8), (height, width))
    return np.dstack([255 - picture(width, height), black])


def cmyk_jpeg(ink, inverted):
    """Adobe 標記的 CMYK JPEG。Pillow 寫入時反相，`inverted` 為假時先反一次抵銷。"""
    return jpeg(ink if inverted else 255 - ink, "CMYK", subsampling=0)


INVERT = "/Decode [1 0 1 0 1 0 1 0]"


def spaces():
    """新支援的色彩類型。每張 300×200，等寬排列。"""
    rgb, ink = picture(300, 200), inks(300, 200)
    size, dct = (300, 200), "/Filter /DCTDecode "
    palette = bytes(range(0, 48))
    index = np.tile(np.arange(300) * 12 // 300, (200, 1)).astype(np.uint8)
    objects = [
        image(size, "[/ICCBased 16 0 R]", rgb.tobytes()),
        image(size, "[/ICCBased 17 0 R]", rgb[..., 0].tobytes()),
        image(size, "[/ICCBased 18 0 R]", ink.tobytes()),
        image(size, "/DeviceCMYK", ink.tobytes()),
        image(size, "/DeviceCMYK", cmyk_jpeg(ink, False), dct, compress=False),
        image(size, "/DeviceCMYK", cmyk_jpeg(ink, True), dct + INVERT, compress=False),
        image(size, "[/ICCBased 16 0 R]", jpeg(rgb), dct, compress=False),
        image(size, f"[/Indexed /DeviceCMYK 11 <{palette.hex()}>]", index.tobytes()),
        stream("/N 3 /Alternate /DeviceRGB", b"\0" * 128),
        stream("/N 1 /Alternate /DeviceGray", b"\0" * 128),
        stream("/N 4 /Alternate /DeviceCMYK", b"\0" * 128),
    ]
    names = {f"X{i}": i + 8 for i in range(8)}
    content = [at((90, 0, 0, 60, 10 + 100 * (i % 4), 80 - 70 * (i // 4)), f"X{i}") for i in range(8)]
    return pdf("\n".join(content), (410, 150), objects, names)


def strips():
    """同一張圖切成 10 條橫條與 10 條直條，接縫都不在整數像素上。最右是全黑橫條。"""
    rgb = picture(300, 200)
    rows = [image((300, 20), "/DeviceRGB", rgb[i * 20:i * 20 + 20].tobytes()) for i in range(10)]
    columns = [image((30, 200), "/DeviceRGB", rgb[:, i * 30:i * 30 + 30].tobytes()) for i in range(10)]
    black = [image((30, 20), "/DeviceGray", bytes(600))]
    out = [at((120, 0, 0, 7.3, 10.3, 83.1 - 7.3 * (i + 1)), f"X{i}") for i in range(10)]
    out += [at((11.7, 0, 0, 73, 140.2 + 11.7 * i, 10.1), f"X{i + 10}") for i in range(10)]
    out += [at((60, 0, 0, 7.3, 270.4, 83.1 - 7.3 * (i + 1)), "X20") for i in range(10)]
    return pdf("\n".join(out), (340, 95), rows + columns + black)


def scan(turn=0.0, mask=False, kind="flate", size=(2100, 2970)):
    """A4 滿版圖片，量測時間與記憶體。"""
    w, h = (2480, 3508) if kind == "jpeg" else size
    rgb = picture(w, h)
    if kind == "cmyk-jpeg":
        w, h = size
        ink = inks(w, h)
        objects = [
            image((w, h), "/DeviceCMYK", cmyk_jpeg(ink, False), "/Filter /DCTDecode", compress=False)
        ]
    elif kind == "jpeg":
        objects = [
            stream(
                f"/Type /XObject /Subtype /Image /Width {w} /Height {h} /BitsPerComponent 8 "
                "/ColorSpace /DeviceRGB /Filter /DCTDecode",
                jpeg(rgb),
            )
        ]
    else:
        extra = "/SMask 9 0 R" if mask else ""
        objects = [image((w, h), "/DeviceRGB", rgb.tobytes(), extra)]
        if mask:
            objects.append(image((w, h), "/DeviceGray", soft(w, h).tobytes()))
    c, s = math.cos(turn), math.sin(turn)
    matrix = (595 * c, 595 * s, -842 * s, 842 * c, 0, 0)
    return pdf(at(matrix, "X0"), (595, 842), objects, {"X0": 8})


def types():
    rgb = picture(48, 32)
    gray = rgb[..., 0]
    cmyk = 255 - np.concatenate([rgb, np.full((32, 48, 1), 230, np.uint8)], axis=-1)
    palette = bytes(range(0, 48)) * 1
    index = (np.arange(48 * 32) % 16).astype(np.uint8).tobytes()
    bits = np.packbits(gray > 127, axis=1).tobytes()
    icc = stream("/N 3 /Alternate /DeviceRGB", b"\0" * 128)
    dct = "/Filter /DCTDecode"
    size = (48, 32)
    raw = lambda space, data, extra="", bpc=8: [image(size, space, data, extra, bpc, False)]
    deep = (gray.astype(">u2") * 257).tobytes()
    mask = image(size, "/DeviceGray", soft(48, 32).tobytes())
    matte = image(size, "/DeviceGray", soft(48, 32).tobytes(), "/Matte [0 0 0]")
    lab = "[/Lab << /WhitePoint [.95 1 1.09] >>]"
    calibrated = "[/CalRGB << /WhitePoint [.95 1 1.09] >>]"
    jpx = io.BytesIO()
    Image.fromarray(rgb).save(jpx, "JPEG2000")
    cases = {
        "gray-1": raw("/DeviceGray", bits, "", 1),
        "gray-8": raw("/DeviceGray", gray.tobytes()),
        "gray-16": raw("/DeviceGray", deep, "", 16),
        "rgb-8": raw("/DeviceRGB", rgb.tobytes()),
        "rgb-flate": [image(size, "/DeviceRGB", rgb.tobytes())],
        "indexed": raw(f"[/Indexed /DeviceRGB 15 <{palette.hex()}>]", index),
        "cmyk-8": raw("/DeviceCMYK", cmyk.tobytes()),
        "indexed-cmyk": raw(f"[/Indexed /DeviceCMYK 11 <{palette.hex()}>]", index),
        "icc-rgb": raw("[/ICCBased 9 0 R]", rgb.tobytes()) + [icc],
        "calrgb": raw(calibrated, rgb.tobytes()),
        "lab": raw(lab, rgb.tobytes()),
        "separation": raw(
            "[/Separation /Spot /DeviceGray << /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >>]",
            gray.tobytes(),
        ),
        "jpeg-rgb": raw("/DeviceRGB", jpeg(rgb), dct),
        "jpeg-progressive": raw("/DeviceRGB", jpeg(rgb, progressive=True), dct),
        "jpeg-gray": raw("/DeviceGray", jpeg(gray, "L"), dct),
        "jpeg-cmyk": raw("/DeviceCMYK", jpeg(cmyk, "CMYK"), dct),
        "icc-lab-alternate": raw("[/ICCBased 9 0 R]", rgb.tobytes())
        + [stream(f"/N 3 /Alternate {lab}", b"\0" * 128)],
        "icc-mismatch": raw("[/ICCBased 9 0 R]", rgb.tobytes())
        + [stream("/N 3 /Alternate /DeviceCMYK", b"\0" * 128)],
        "icc-two": raw("[/ICCBased 9 0 R]", rgb.tobytes()) + [stream("/N 2", b"\0" * 128)],
        "jpeg-icc": raw("[/ICCBased 9 0 R]", jpeg(rgb), dct) + [icc],
        "image-mask": raw("", bits, "/ImageMask true", 1),
        "explicit-mask": raw("/DeviceRGB", rgb.tobytes(), "/Mask 9 0 R")
        + raw("", bits, "/ImageMask true", 1),
        "color-key": raw("/DeviceRGB", rgb.tobytes(), "/Mask [200 255 0 60 0 60]"),
        "smask": raw("/DeviceRGB", rgb.tobytes(), "/SMask 9 0 R") + [mask],
        "smask-matte": raw("/DeviceRGB", rgb.tobytes(), "/SMask 9 0 R") + [matte],
        "jpeg-smask": raw("/DeviceRGB", jpeg(rgb), dct + " /SMask 9 0 R") + [mask],
        "decode-invert": raw("/DeviceGray", gray.tobytes(), "/Decode [1 0]"),
        "jpx": raw("/DeviceRGB", jpx.getvalue(), "/Filter /JPXDecode"),
        "jbig2": raw("/DeviceGray", b"\0" * 32, "/Filter /JBIG2Decode", 1),
        "ccitt": raw("/DeviceGray", b"\0" * 32, "/Filter /CCITTFaxDecode", 1),
        "flate-a4-300": [image((2480, 3508), "/DeviceGray", bytes(2480 * 3508))],
        "ccitt-size-1bit": [image((2480, 3508), "/DeviceGray", bytes(310 * 3508), "", 1)],
        "jpeg-a4-300": raw_jpeg_page(),
    }
    out = {name: pdf(at((90, 0, 0, 60, 5, 5), "X0"), (100, 70), objects, {"X0": 8})
           for name, objects in cases.items()}
    head = "q 90 0 0 60 5 5 cm BI /W 48 /H 32 /BPC 8 /CS /RGB"
    plain = rgb.tobytes().decode("latin-1")
    packed = zlib.compress(rgb.tobytes()).decode("latin-1")
    photo = jpeg(rgb).decode("latin-1")
    out["inline-raw"] = pdf(f"{head} ID {plain}\nEI Q", (100, 70))
    out["inline-flate"] = pdf(f"{head} /F /Fl ID {packed}\nEI Q", (100, 70))
    out["inline-jpeg"] = pdf(f"{head} /F /DCT ID {photo}\nEI Q", (100, 70))
    out["inline-hex"] = pdf(f"{head} /F /AHx ID {rgb.tobytes().hex()}>\nEI Q", (100, 70))
    return out


def raw_jpeg_page():
    return [
        stream(
            "/Type /XObject /Subtype /Image /Width 2480 /Height 3508 /BitsPerComponent 8 "
            "/ColorSpace /DeviceGray /Filter /DCTDecode",
            jpeg(np.zeros((3508, 2480), np.uint8), "L"),
        )
    ]


def main():
    root = Path(sys.argv[1])
    pages = {
        "0-strokes": strokes(),
        "1-dashes": dashes(),
        "2-text": text(),
        "3-images": images(),
        "4-masks": masks(),
        "5-scan-flate": scan(),
        "6-scan-jpeg": scan(kind="jpeg"),
        "7-scan-mask": scan(mask=True),
        "8-scan-turned": scan(turn=0.05),
        "9-scan-largest": scan(turn=0.05, mask=True, size=(3000, 3000)),
        "a-spaces": spaces(),
        "b-strips": strips(),
        # 上限：邊長 4096，每頁連同遮罩 2400 萬像素。
        "c-limit-mask": scan(turn=0.05, mask=True, size=(3460, 3460)),
        "d-limit-edge": scan(turn=0.05, size=(4096, 4096)),
        "e-limit-cmyk-jpeg": scan(kind="cmyk-jpeg", size=(4096, 4096)),
    }
    for folder, files in (("pages", pages), ("types", types())):
        target = root / folder
        target.mkdir(parents=True, exist_ok=True)
        for name, data in files.items():
            (target / f"{name}.pdf").write_bytes(data)


if __name__ == "__main__":
    main()
