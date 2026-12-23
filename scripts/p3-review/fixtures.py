"""製作本機原型用的合成影像和最小字型表。"""
from pathlib import Path
from struct import pack
import sys
from PIL import Image

root = Path(sys.argv[1])
root.mkdir(exist_ok=True, parents=True)
for name, width, height, mode, sampling, progressive in [
    ("gray", 32, 16, "L", 0, False),
    ("rgb", 64, 32, "RGB", 0, False),
    ("half", 3001, 8, "RGB", 1, False),
    ("wide", 4097, 8, "RGB", 1, False),
    ("progressive", 4096, 2048, "RGB", 2, True),
    ("large", 6000, 6000, "RGB", 2, False),
]:
    color = 96 if mode == "L" else (200, 100, 50)
    Image.new(mode, (width, height), color).save(
        root / (name + ".jpg"), subsampling=sampling, progressive=progressive
    )


def index(*items):
    offsets = [1]
    for item in items:
        offsets.append(offsets[-1] + len(item))
    return pack(">HB", len(items), 1) + bytes(offsets) + b"".join(items)


def number(value):
    return pack(">Bh", 28, value)


glyph = number(500) + bytes([139, 139, 21, 239, 139, 139, 239, 5, 14])
strings = index(b"Adobe", b"Identity")
chars = index(bytes([14]), glyph)
header = bytes([1, 0, 4, 4]) + index(b"A")


def cid_prefix(offset):
    ros = number(391) + number(392) + number(0) + bytes([12, 30])
    top = ros + number(offset) + bytes([15]) + number(offset + 3) + bytes([12, 37])
    top += number(offset + 6) + bytes([12, 36])
    top += number(offset + 6 + len(fd)) + bytes([17])
    return header + index(top) + strings + bytes(2)


fd = index(number(0) + number(0) + bytes([18]))
cid = cid_prefix(len(cid_prefix(0))) + bytes([0, 0, 42, 0, 0, 0]) + fd + chars
(root / "cid.cff").write_bytes(cid)
cff = header + index(number(23) + bytes([17])) + bytes(4) + chars
(root / "simple.cff").write_bytes(cff)


def sfnt(signature, tables):
    directory = pack(">4sHHHH", signature, len(tables), 64, 2, 16 * len(tables) - 64)
    payload = b""
    for tag, data in sorted(tables.items()):
        offset = 12 + 16 * len(tables) + len(payload)
        directory += pack(">4sIII", tag, 0, offset, len(data))
        payload += data + bytes(-len(data) % 4)
    return directory + payload


tables = {
    b"head": bytes(18) + pack(">H", 1000) + bytes(34),
    b"hhea": bytes(34) + pack(">H", 2),
    b"hmtx": pack(">4H", 500, 0, 540, 0),
    b"maxp": pack(">IH", 0x5000, 2),
}
(root / "test.otf").write_bytes(sfnt(b"OTTO", {**tables, b"CFF ": cff}))
glyf = pack(">6H", 1, 0, 0, 100, 100, 2) + bytes([0, 0, 49, 51, 53, 100, 100, 0])
tables.update({b"glyf": glyf, b"loca": pack(">3H", 0, 0, len(glyf)//2),
               b"maxp": pack(">IH", 65536, 2) + bytes(26)})
(root / "test.ttf").write_bytes(sfnt(bytes([0, 1, 0, 0]), tables))
