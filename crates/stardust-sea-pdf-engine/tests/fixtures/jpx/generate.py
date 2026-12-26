"""產生 JPEG 2000 測試樣本。影像全部由公式合成。

用法：python generate.py <JasPer 執行檔>
需要 numpy、Pillow（內含 OpenJPEG 編碼器）、pypdfium2 與 JasPer 命令列工具。

編碼器不支援的結構（PPM、PPT、POC、RGN、COC、QCC、多個圖磚部分、成分縮減取樣）由本檔改寫：
JasPer 以 SOP 與 EPH 標出每個封包，依此切開後重新排列。5/3 的預期值是編碼前的影像，
9/7 的預期值取自 PDFium。manifest.txt 的每一列是：檔名、預期影像、容許誤差、要求的色彩。
"""

import io
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np
from PIL import Image

HERE = Path(__file__).resolve().parent
JASPER = sys.argv[1] if len(sys.argv) > 1 else "jasper"
manifest: list[str] = []


# ---------------------------------------------------------------- 影像

def scene(width: int, height: int, seed: int = 1) -> np.ndarray:
    """漸層、圓形、細線與雜訊，0 至 1 的三個色版。"""
    y, x = np.mgrid[0:height, 0:width].astype(float)
    rng = np.random.default_rng(seed)
    red = x / width
    green = 0.5 + 0.5 * np.sin(x / 7 + y / 11)
    blue = y / height
    circle = (x - width * 0.6) ** 2 + (y - height * 0.4) ** 2 < (height * 0.25) ** 2
    red[circle], green[circle], blue[circle] = 0.9, 0.1, 0.2
    lines = (x.astype(int) % 16 == 3) & (y > height * 0.7)
    for plane in (red, green, blue):
        plane[lines] = 0.0
        plane[int(height * 0.1):int(height * 0.2), int(width * 0.1):int(width * 0.4)] = 1.0
    image = np.stack([red, green, blue], axis=2)
    image[:, : width // 4] += rng.normal(0, 0.05, (height, width // 4, 3))
    return image.clip(0, 1)


def levels(image: np.ndarray, depth: int) -> np.ndarray:
    return np.round(image * (2**depth - 1)).astype(np.int64)


RGB = levels(scene(131, 97), 8)
GRAY = RGB[:, :, 1]
SMALL = levels(scene(67, 49, 2), 8)


def pnm(image: np.ndarray, depth: int) -> bytes:
    kind = b"P5" if image.ndim == 2 else b"P6"
    data = image.astype(">u2" if depth > 8 else "u1").tobytes()
    return b"%s\n%d %d\n%d\n" % (kind, image.shape[1], image.shape[0], 2**depth - 1) + data


# ---------------------------------------------------------------- 編碼

def jasper(image: np.ndarray, *options: str, depth: int = 8) -> bytes:
    if "mode=real" in options and not any(option.startswith("rate=") for option in options):
        options = (*options, "rate=0.99")  # JasPer 的不可逆模式一定要指定大小
    with tempfile.TemporaryDirectory() as folder:
        source, target = Path(folder) / "in.pnm", Path(folder) / "out.jpc"
        source.write_bytes(pnm(image, depth))
        command = [JASPER, "--input", str(source), "--output", str(target), "--output-format", "jpc"]
        for option in options:
            command += ["-O", option]
        done = subprocess.run(command, capture_output=True, text=True, check=False)
        if done.returncode or not target.exists():
            raise RuntimeError(f"{options}: {done.stderr}")
        return target.read_bytes()


def pillow(image: np.ndarray, mode: str | None = None, **options: object) -> bytes:
    """no_jp2 為真時輸出原始位元流。"""
    output = io.BytesIO()
    picture = Image.fromarray(image.astype(np.uint16 if mode == "I;16" else np.uint8))
    picture.save(output, "JPEG2000", **options)
    return output.getvalue()


# ---------------------------------------------------------------- 改寫位元流

def marker(code: int, data: bytes) -> bytes:
    return struct.pack(">HH", code, len(data) + 2) + data


class Stream:
    """拆開的位元流。只處理一般的主標頭與圖磚部分。"""

    def __init__(self, data: bytes) -> None:
        at = 2
        self.main: list[tuple[int, bytes]] = []
        self.tiles: list[tuple[int, list[tuple[int, bytes]], bytes]] = []
        while True:
            code, length = struct.unpack_from(">HH", data, at)
            if code == 0xFF90:
                break
            self.main.append((code, data[at + 4 : at + 2 + length]))
            at += 2 + length
        while data[at : at + 2] == b"\xff\x90":
            start = at
            tile, size = struct.unpack_from(">HI", data, at + 4)
            end = start + size if size else len(data) - 2
            at += 12
            header = []
            while data[at : at + 2] != b"\xff\x93":
                code, length = struct.unpack_from(">HH", data, at)
                header.append((code, data[at + 4 : at + 2 + length]))
                at += 2 + length
            self.tiles.append((tile, header, data[at + 2 : end]))
            at = end

    def get(self, code: int) -> bytes:
        return next(data for found, data in self.main if found == code)

    def put(self, code: int, data: bytes) -> None:
        self.main = [(found, data if found == code else old) for found, old in self.main]

    def dump(self) -> bytes:
        output = b"\xff\x4f" + b"".join(marker(code, data) for code, data in self.main)
        total: dict[int, int] = {}
        for tile, _, _ in self.tiles:
            total[tile] = total.get(tile, 0) + 1
        seen: dict[int, int] = {}
        for tile, header, body in self.tiles:
            head = b"".join(marker(code, data) for code, data in header) + b"\xff\x93"
            size = 12 + len(head) + len(body)
            output += marker(0xFF90, struct.pack(">HIBB", tile, size, seen.get(tile, 0), total[tile]))
            output += head + body
            seen[tile] = seen.get(tile, 0) + 1
        return output + b"\xff\xd9"


def packets(body: bytes) -> list[tuple[bytes, bytes]]:
    """以 SOP 與 EPH 切開，回傳含 EPH 的標頭與資料。"""
    output = []
    for part in body.split(b"\xff\x91\x00\x04")[1:]:
        header, data = part[2:].split(b"\xff\x92", 1)
        output.append((header + b"\xff\x92", data))
    return output


def joined(parts: list[tuple[bytes, bytes]], sop: bool = True) -> bytes:
    mark = lambda at: b"\xff\x91\x00\x04" + struct.pack(">H", at % 65536) if sop else b""
    return b"".join(mark(at) + header + data for at, (header, data) in enumerate(parts))


SPLIT = ("mode=int", "sop", "eph", "numrlvls=4", "ilyrrates=0.05,0.2")
"""三層、四個解析度層級，每個層級一個分區。"""


def reordered(image: np.ndarray, key, order: int, *options: str) -> Stream:
    """依 key(層, 層級, 成分) 重新排列 LRCP 的封包。"""
    stream = Stream(jasper(image, *SPLIT, *options))
    count = 1 if image.ndim == 2 else image.shape[2]
    tiles = []
    for tile, header, body in stream.tiles:
        parts = packets(body)
        places = [(l, r, c) for l in range(3) for r in range(4) for c in range(count)]
        assert len(parts) == len(places), (len(parts), len(places))
        both = sorted(zip(places, parts), key=lambda item: key(*item[0]))
        tiles.append((tile, header, joined([part for _, part in both])))
    stream.tiles = tiles
    cod = bytearray(stream.get(0xFF52))
    cod[1] = order
    stream.put(0xFF52, bytes(cod))
    return stream


def merged(planes: list[tuple[np.ndarray, int, tuple[int, int], str]], size: tuple[int, int]) -> bytes:
    """各成分分別編碼後合併。每項是影像、位元數、取樣間隔與小波。封包順序為 LRCP。"""
    streams = []
    for plane, depth, _, mode in planes:
        options = ["sop", "eph", "numrlvls=4", f"mode={mode}", "numgbits=2"]
        streams.append(Stream(jasper(plane, *options, depth=depth)))
    first = streams[0]
    siz = struct.pack(">HIIIIIIIIH", 0, *size, 0, 0, *size, 0, 0, len(planes))
    for _, depth, (across, down), _ in planes:
        siz += bytes([depth - 1, across, down])
    output = Stream(first.dump())
    output.main = [(0xFF51, siz), (0xFF52, first.get(0xFF52)), (0xFF5C, first.get(0xFF5C))]
    for number, stream in enumerate(streams[1:], 1):
        cod = stream.get(0xFF52)
        output.main.append((0xFF53, bytes([number, cod[0] & 1]) + cod[5:]))
        output.main.append((0xFF5D, bytes([number]) + stream.get(0xFF5C)))
    parts = [packets(stream.tiles[0][2]) for stream in streams]
    order = [part for level in zip(*parts) for part in level]
    output.tiles = [(0, [], joined(order))]
    return output.dump()


# ---------------------------------------------------------------- JP2 外框

def box(kind: bytes, data: bytes) -> bytes:
    return struct.pack(">I", len(data) + 8) + kind + data


def jp2(stream: bytes, color: bytes, *boxes: bytes, components: int = 3, depth: int = 8) -> bytes:
    size = Stream(stream).get(0xFF51)
    x1, y1, x0, y0 = struct.unpack_from(">IIII", size, 2)
    head = box(b"ihdr", struct.pack(">IIHBBBB", y1 - y0, x1 - x0, components, depth - 1, 7, 0, 0))
    return (
        box(b"jP  ", b"\r\n\x87\n")
        + box(b"ftyp", b"jp2 \0\0\0\0jp2 ")
        + box(b"jp2h", head + color + b"".join(boxes))
        + box(b"jp2c", stream)
    )


def enumerated(code: int) -> bytes:
    return box(b"colr", struct.pack(">BBBI", 1, 0, 0, code))


def roles(*items: tuple[int, int, int]) -> bytes:
    return box(b"cdef", struct.pack(">H", len(items)) + b"".join(struct.pack(">HHH", *i) for i in items))


# ---------------------------------------------------------------- 輸出

written: dict[str, bytes] = {}


def save(name: str, data: bytes, expected: str | None, tolerance: int = 0, wanted: str = "file") -> None:
    """expected 為 None 時，以 PDFium 的結果為預期值。"""
    if expected is None:
        expected = name.rsplit(".", 1)[0]
        image = pdfium(data)
        reference(expected, image, 8)
    (HERE / name).write_bytes(data)
    manifest.append(f"{name} {expected} {tolerance} {wanted}")


def reference(name: str, image: np.ndarray, depth: int) -> None:
    (HERE / f"{name}.pnm").write_bytes(pnm(image, depth))


def wrap(data: bytes, entries: bytes = b"/ColorSpace /DeviceRGB") -> bytes:
    """只有一張圖片的 PDF。"""
    # PDFium 以字典的尺寸為準，因此填入檔內的尺寸。
    x1, y1, x0, y0 = struct.unpack_from(">IIII", data, data.index(b"\xff\x4f\xff\x51") + 8)
    bodies = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R "
        b"/Resources << /XObject << /X 5 0 R >> >> >>",
        b"<< /Length 24 >>\nstream\n100 0 0 100 0 0 cm /X Do\nendstream",
        b"<< /Type /XObject /Subtype /Image /Width %d /Height %d /BitsPerComponent 8 %s "
        b"/Filter /JPXDecode /Length %d >>\nstream\n" % (x1 - x0, y1 - y0, entries, len(data)) + data + b"\nendstream",
    ]
    pdf, offsets = bytearray(b"%PDF-1.7\n"), []
    for number, body in enumerate(bodies, 1):
        offsets.append(len(pdf))
        pdf += b"%d 0 obj\n%s\nendobj\n" % (number, body)
    start = len(pdf)
    pdf += b"xref\n0 6\n0000000000 65535 f \n" + b"".join(b"%010d 00000 n \n" % at for at in offsets)
    pdf += b"trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % start
    return bytes(pdf)


def pdfium(data: bytes, entries: bytes = b"") -> np.ndarray:
    import pypdfium2

    document = pypdfium2.PdfDocument(wrap(data, entries))
    image = next(iter(document[0].get_objects()))
    bitmap = image.get_bitmap()
    pixels = np.array(bitmap.to_numpy())
    if pixels.ndim == 3 and pixels.shape[2] == 1:
        pixels = pixels[:, :, 0]
    return pixels if pixels.ndim == 2 else pixels[:, :, 2::-1]


def main() -> None:
    for old in (*HERE.glob("*.j*"), *HERE.glob("*.pnm")):
        old.unlink()
    reference("rgb", RGB, 8)
    reference("gray", GRAY, 8)

    # 容器、層級與小波。
    save("plain.jp2", pillow(RGB), "rgb")
    save("plain.j2k", pillow(RGB, no_jp2=True), "rgb")
    save("gray.jp2", pillow(GRAY), "gray")
    for count in (1, 2, 9):
        save(f"levels-{count}.j2k", jasper(GRAY, "mode=int", f"numrlvls={count}"), "gray")
    save("no-color-transform.j2k", jasper(RGB, "mode=int", "nomct"), "rgb")
    save("block-1024x4.j2k", jasper(GRAY, "mode=int", "cblkwidth=1024", "cblkheight=4"), "gray")
    save("block-4x4.j2k", jasper(GRAY, "mode=int", "cblkwidth=4", "cblkheight=4"), "gray")

    # 影像與圖磚的原點不在零，邊界落在奇數位置。
    save("offset.j2k", jasper(RGB, "mode=int", "imgareatlx=13", "imgareatly=7"), "rgb")
    offsets = ("imgareatlx=21", "imgareatly=17", "tilegrdtlx=5", "tilegrdtly=11")
    save("offset-tiles.j2k", jasper(RGB, "mode=int", *offsets, "tilewidth=37", "tileheight=29"), "rgb")
    save("tiles.jp2", pillow(RGB, tile_size=(50, 40)), "rgb")
    save("tiny-tiles.j2k", jasper(GRAY, "mode=int", "tilewidth=9", "tileheight=7"), "gray")

    # 漸進順序、分區與多層。
    for order in ("lrcp", "rlcp", "rpcl", "pcrl", "cprl"):
        options = ["mode=int", f"prg={order}", "prcwidths=32", "prcheights=16", "numrlvls=4"]
        options += ["cblkwidth=16", "cblkheight=8", "ilyrrates=0.02,0.1,0.3"]
        save(f"order-{order}.j2k", jasper(RGB, *options), "rgb")
        save(f"order-{order}-tiles.j2k", jasper(RGB, *options, *offsets, "tilewidth=61", "tileheight=53"), "rgb")
    save("precincts.jp2", pillow(RGB, precinct_size=(64, 32), codeblock_size=(16, 16), progression="RPCL"), "rgb")

    # 碼塊旗標。
    flags = ("lazy", "resetprob", "termall", "vcausal", "pterm", "segsym")
    for flag in flags:
        save(f"flag-{flag}.j2k", jasper(RGB, "mode=int", flag, "ilyrrates=0.1,0.3"), "rgb")
    save("flag-lazy-termall.j2k", jasper(RGB, "mode=int", "lazy", "termall", "ilyrrates=0.1"), "rgb")
    save("flag-all.j2k", jasper(RGB, "mode=int", *flags, "ilyrrates=0.1,0.3"), "rgb")
    save("markers.j2k", jasper(RGB, "mode=int", "sop", "eph", "ilyrrates=0.1,0.3"), "rgb")

    # 位元數。
    for depth in (1, 2, 4, 5, 10, 12, 16):
        image = levels(scene(67, 49, 3), depth)
        reference(f"depth-{depth}", image, depth)
        save(f"depth-{depth}.j2k", jasper(image, "mode=int", depth=depth), f"depth-{depth}")
    deep = levels(scene(67, 49, 3), 16)[:, :, 1]
    reference("gray-16", deep, 16)
    save("gray-16.jp2", pillow(deep, "I;16"), "gray-16")

    # 有號樣本以零為中心，還原後與無號的影像相同。
    signed = Stream(jasper(RGB, "mode=int"))
    size = bytearray(signed.get(0xFF51))
    for number in range(3):
        size[36 + 3 * number] |= 0x80
    signed.put(0xFF51, bytes(size))
    save("signed.j2k", signed.dump(), "rgb")

    # 改寫的結構。
    save("reordered-rlcp.j2k", reordered(RGB, lambda l, r, c: (r, l, c), 1).dump(), "rgb")
    save("reordered-cprl.j2k", reordered(RGB, lambda l, r, c: (c, r, l), 4).dump(), "rgb")
    # 先讀前兩個層級的所有層，再依成分讀第一層，最後讀剩下的部分。
    change = reordered(
        RGB,
        lambda l, r, c: (0, r, l, c) if r < 2 else ((1, c, r, l) if l == 0 else (2, l, r, c)),
        0,
    )
    volumes = struct.pack(">BBHBBB", 0, 0, 3, 2, 3, 1) + struct.pack(">BBHBBB", 2, 0, 1, 4, 3, 4)
    volumes += struct.pack(">BBHBBB", 0, 0, 3, 33, 3, 0)
    change.main.append((0xFF5F, volumes))
    save("order-change.j2k", change.dump(), "rgb")
    change.main.pop()
    tile, _, body = change.tiles[0]
    change.tiles = [(tile, [(0xFF5F, volumes)], body)]
    save("order-change-tile.j2k", change.dump(), "rgb")

    tiled = Stream(jasper(RGB, *SPLIT, "tilewidth=70", "tileheight=60"))
    split = [(tile, packets(body)) for tile, _, body in tiled.tiles]
    halves = [(tile, [], joined(parts[:11])) for tile, parts in split]
    halves += [(tile, [], joined(parts[11:])) for tile, parts in reversed(split)]
    tiled.tiles = halves
    save("tile-parts.j2k", tiled.dump(), "rgb")
    # 封包標頭移到圖磚標頭，分成兩個標記區段。
    separate = Stream(tiled.dump())
    separate.tiles = []
    for tile, parts in split:
        # 編號在整個圖磚內連續。PDFium 不接受每個圖磚部分重新編號。
        for number, half in ((0, parts[:11]), (2, parts[11:])):
            headers = b"".join(header for header, _ in half)
            middle = len(headers) // 2
            head = [(0xFF61, bytes([number]) + headers[:middle]), (0xFF61, bytes([number + 1]) + headers[middle:])]
            separate.tiles.append((tile, head, joined([(b"", data) for _, data in half], sop=False)))
    save("packed-tile.j2k", separate.dump(), "rgb")
    packed = b""
    for tile, head, _ in separate.tiles:
        headers = head[0][1][1:] + head[1][1][1:]
        packed += struct.pack(">I", len(headers)) + headers
    separate.tiles = [(tile, [], body) for tile, _, body in separate.tiles]
    third = len(packed) // 3
    separate.main += [(0xFF60, b"\0" + packed[:third]), (0xFF60, b"\1" + packed[third:])]
    save("packed-main.j2k", separate.dump(), "rgb")

    # 所有係數都屬於最大位移法的關注區，結果與原圖相同。
    region = Stream(jasper(GRAY, "mode=int"))
    region.main.append((0xFF5E, bytes([0, 0, 13])))
    save("region.j2k", region.dump(), "gray")
    # 主標頭的參數由圖磚標頭取代。
    override = Stream(jasper(GRAY, "mode=int", "cblkwidth=16"))
    right = [(0xFF52, override.get(0xFF52)), (0xFF5C, override.get(0xFF5C))]
    other = Stream(jasper(GRAY, "mode=real", "cblkwidth=64"))
    override.put(0xFF52, other.get(0xFF52))
    override.put(0xFF5C, other.get(0xFF5C))
    override.tiles = [(tile, right, body) for tile, _, body in override.tiles]
    save("tile-settings.j2k", override.dump(), "gray")

    # 不可逆小波。
    for name, options in {
        "real": ["mode=real"],
        "real-lossy": ["mode=real", "rate=0.15"],
        "real-tiles": ["mode=real", "rate=0.3", "tilewidth=30", "tileheight=21", "imgareatlx=3", "imgareatly=5", "tilegrdtlx=1"],
        "real-flags": ["mode=real", "rate=0.2", *flags],
        "real-layers": ["mode=real", "ilyrrates=0.03,0.1", "rate=0.2"],
        "int-lossy": ["mode=int", "rate=0.15"],
    }.items():
        save(f"{name}.j2k", jasper(SMALL, *options), None, 2)
    save("real-gray.j2k", jasper(SMALL[:, :, 0], "mode=real", "rate=0.2"), None, 2)
    save("real-pillow.jp2", pillow(SMALL, irreversible=True, quality_mode="rates", quality_layers=[40, 20, 10]), None, 2)

    # 色彩。
    three = jasper(RGB, "mode=int", "nomct")
    save("rgb-icc.jp2", jp2(three, box(b"colr", b"\2\0\0" + bytes(16) + b"RGB " + bytes(108))), "rgb")
    swapped = jasper(RGB[:, :, ::-1], "mode=int", "nomct")
    save("roles.jp2", jp2(swapped, enumerated(16), roles((0, 0, 3), (1, 0, 2), (2, 0, 1))), "rgb")
    cmyk = np.stack([255 - RGB[:, :, 0], 255 - RGB[:, :, 1], 255 - RGB[:, :, 2], np.full(GRAY.shape, 0)], axis=2)
    size = (131, 97)
    four = merged([(cmyk[:, :, at], 8, (1, 1), "int") for at in range(4)], size)
    save("cmyk.jp2", jp2(four, enumerated(12), components=4), "rgb", 0, "cmyk")
    table = np.array([[255, 0, 0], [0, 160, 0], [20, 30, 200], [250, 240, 10]])
    picks = GRAY // 64
    reference("palette", table[picks], 8)
    reference("picks", picks, 8)
    entries = box(b"pclr", struct.pack(">HB", 4, 3) + b"\7\7\7" + table.astype(np.uint8).tobytes())
    mapping = box(b"cmap", b"".join(struct.pack(">HBB", 0, 1, column) for column in range(3)))
    indexed = jp2(jasper(picks, "mode=int"), enumerated(16), entries, mapping, components=1)
    save("palette.jp2", indexed, "palette")
    save("palette-kept.jp2", indexed, "picks", 0, "indexed")

    # sYCC 與縮減取樣。
    y, x = np.mgrid[0:49, 0:67]
    luma = SMALL[:, :, 1]
    chroma = lambda down, across, phase: (128 + 60 * np.sin(np.mgrid[0:-(-49 // down), 0:-(-67 // across)][1] * across / 13 + phase)).astype(int)
    for name, (across, down) in {"444": (1, 1), "422": (2, 1), "420": (2, 2)}.items():
        planes = [(luma, 8, (1, 1), "int")] + [(chroma(down, across, p), 8, (across, down), "int") for p in (0, 2)]
        stream = merged(planes, (67, 49))
        save(f"ycc-{name}.jp2", jp2(stream, enumerated(18)), None, 2)
    # 成分使用不同的小波與位元數。
    mixed = merged([(SMALL[:, :, 0], 8, (1, 1), "int"), (SMALL[:, :, 1], 8, (1, 1), "real"), (SMALL[:, :, 2], 8, (1, 1), "int")], (67, 49))
    save("mixed-wavelets.j2k", mixed, None, 2)

    # 透明度。
    alpha = (np.mgrid[0:97, 0:131][1] * 255 // 130).astype(np.uint8)
    opaque = np.dstack([RGB, alpha])
    reference("alpha", alpha, 8)
    save("opacity.jp2", pillow(opaque), "rgb", 0, "opacity:alpha")
    before = (RGB * alpha[:, :, None] + 127) // 255
    save("opacity-premultiplied.jp2", pillow(np.dstack([before, alpha])), "rgb", 255, "premultiplied:alpha")

    # 16x16 的小圖，供 PDF 層級的測試。左上、右上、左下、右下為紅、綠、藍、黑。
    corners = np.array([[[255, 0, 0], [0, 255, 0]], [[0, 0, 255], [0, 0, 0]]])
    quarters = np.kron(corners, np.ones((8, 8, 1), dtype=int))
    half = np.kron([[255, 0]], np.ones((16, 8), dtype=int))
    index = np.kron([[0, 1], [2, 3]], np.ones((8, 8), dtype=int))
    (HERE / "page-rgb.jp2").write_bytes(pillow(quarters))
    (HERE / "page-opacity.jp2").write_bytes(pillow(np.dstack([quarters, half])))
    (HERE / "page-half.jp2").write_bytes(pillow(half))
    (HERE / "page-index.j2k").write_bytes(jasper(index, "mode=int", depth=2))

    (HERE / "manifest.txt").write_text("\n".join(manifest) + "\n", encoding="utf-8", newline="\n")
    print(len(manifest), "份樣本")


if __name__ == "__main__":
    main()
