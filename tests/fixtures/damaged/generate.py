"""產生容錯測試用的瑕疵 PDF。內容全部合成，字型為自製的方塊字形。

用法：python generate.py <輸出資料夾>（需要 Pillow，只用來壓縮 JPEG 與 JPEG 2000）
"""

import io
import struct
import sys
import zlib
from pathlib import Path

from PIL import Image

HELLO = b"BT /F1 12 Tf 72 700 Td (Hello text) Tj ET\n"
AFTER = b"BT /F1 12 Tf 72 600 Td (After words) Tj ET\n"
PLACE = b"q 100 0 0 50 72 640 cm /I1 Do Q\n"
MEDIA = b"/MediaBox [0 0 300 792]"


def number(value):
    return b"\x1c" + struct.pack(">h", value)


def index(items):
    if not items:
        return b"\0\0"
    offsets, total = [1], 1
    for item in items:
        total += len(item)
        offsets.append(total)
    head = struct.pack(">HB", len(items), 2)
    return head + b"".join(struct.pack(">H", o) for o in offsets) + b"".join(items)


def box_font():
    """可列印 ASCII 各一個方塊的非 CID CFF，高度隨字元改變。字寬 600。"""
    glyphs = [b"\x0e", b"\x0e"]
    for code in range(33, 127):
        height = 300 + (code * 7) % 400
        glyphs.append(
            number(50) + number(0) + b"\x15" + number(500) + b"\x06" + number(height)
            + b"\x07" + number(-500) + b"\x06" + b"\x0e"
        )
    names, strings = index([b"BoxSans"]), index([])
    subroutines = index([])
    charset = b"\0" + b"".join(struct.pack(">H", sid) for sid in range(1, 96))
    chars = index(glyphs)
    private = number(600) + b"\x14"
    header = b"\x01\0\x04\x02"

    def wide(value):
        return b"\x1d" + struct.pack(">i", value)

    def top(at_charset, at_chars, at_private):
        return (
            wide(at_charset) + b"\x0f" + wide(at_chars) + b"\x11"
            + wide(len(private)) + wide(at_private) + b"\x12"
        )

    top_size = len(index([top(0, 0, 0)]))
    at = len(header) + len(names) + top_size + len(strings) + len(subroutines)
    data = top(at, at + len(charset), at + len(charset) + len(chars))
    return (
        header + names + index([data]) + strings + subroutines + charset + chars + private
    )


def stream(entries, data, length=None):
    size = len(data) if length is None else length
    return b"<< %s /Length %d >>\nstream\n%s\nendstream" % (entries, size, data)


def assemble(objects, prefix=b"", relative=True):
    """`relative` 為真時，位移從 %PDF 標頭起算。"""
    out = bytearray(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
    shift = 0 if relative else len(prefix)
    offsets = []
    for i, body in enumerate(objects, 1):
        offsets.append(len(out) + shift)
        out += b"%d 0 obj\n%s\nendobj\n" % (i, body)
    start = len(out) + shift
    out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objects) + 1)
    for offset in offsets:
        out += b"%010d 00000 n \n" % offset
    out += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (
        len(objects) + 1, start)
    return prefix + bytes(out)


def fonts():
    widths = b"[" + b"600 " * 95 + b"]"
    return [
        b"<< /Type /Font /Subtype /Type1 /BaseFont /BoxSans /FirstChar 32 /LastChar 126"
        b" /Widths %s /Encoding /WinAnsiEncoding /FontDescriptor 5 0 R >>" % widths,
        b"<< /Type /FontDescriptor /FontName /BoxSans /Flags 32 /FontBBox [0 0 600 700]"
        b" /ItalicAngle 0 /Ascent 700 /Descent 0 /CapHeight 700 /StemV 80 /FontFile3 6 0 R >>",
        stream(b"/Subtype /Type1C", box_font()),
    ]


def document(contents, resources=b"", extra=(), page=MEDIA,
             fonts_used=b"/F1 4 0 R", tree=b"/Kids [%s] /Count %d", **options):
    """`contents` 為各頁的內容：位元組，或已寫成物件的 `(物件,)`。額外物件從 7 號起。"""
    if not isinstance(contents, list):
        contents = [contents]
    first = 7 + len(extra)
    kids = b" ".join(b"%d 0 R" % (first + 2 * i) for i in range(len(contents)))
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages " + tree % (kids, len(contents)) + b" >>",
        b"<< /Font << %s >> %s >>" % (fonts_used, resources),
        *fonts(),
        *extra,
    ]
    for i, content in enumerate(contents):
        objects.append(
            b"<< /Type /Page /Parent 2 0 R %s /Resources 3 0 R /Contents %d 0 R >>"
            % (page, first + 2 * i + 1))
        objects.append(content[0] if isinstance(content, tuple) else stream(b"", content))
    return assemble(objects, **options)


def with_image(entries, data, more=(), **options):
    return document(HELLO + PLACE + AFTER, b"/XObject << /I1 7 0 R >>",
                    [stream(b"/Type /XObject /Subtype /Image " + entries, data), *more], **options)


def mapped(cmap):
    """第二個字型另有 `ToUnicode`。"""
    font = fonts()[0].replace(b"/Encoding", b"/ToUnicode 8 0 R /Encoding")
    return document(HELLO + b"BT /F2 12 Tf 72 650 Td (Mapped) Tj ET\n" + AFTER,
                    extra=[font, stream(b"", cmap)], fonts_used=b"/F1 4 0 R /F2 7 0 R")


def around(middle):
    return document(HELLO + middle + b"\n" + AFTER)


def picture():
    image = Image.new("RGB", (32, 16))
    image.putdata([(x * 8, y * 16, 128) for y in range(16) for x in range(32)])
    return image


def saved(kind, **options):
    out = io.BytesIO()
    picture().save(out, kind, **options)
    return out.getvalue()


def jbig2():
    """區段標頭缺少頁面編號，無法解讀。"""
    info = struct.pack(">IBBI", 0, 0x30, 1, 19) + struct.pack(">IIIIBH", 32, 16, 0, 0, 0, 0)
    region = struct.pack(">IBBI", 1, 0x26, 1, 28) + struct.pack(">IIIIB", 32, 16, 0, 0, 0)
    return info + region + b"\0" + bytes([3, 255, 253, 255, 2, 254, 254, 254]) + b"\0\0"


def cases():
    yield "normal", document(HELLO + AFTER)

    # 內容串流
    yield "content_missing_restore", around(b"q 0.5 g 1 0 0 1 5 0 cm q")
    circle = b"72 640 m 172 640 172 690 122 690 c 72 690 l h W n\n"
    many = HELLO + AFTER + (b"q " + circle + b"72 640 50 25 re f\n") * 1000
    yield "content_many_missing_restore", document(
        (stream(b"/Filter /FlateDecode", zlib.compress(many)),))
    yield "content_extra_restore", around(b"Q Q q Q Q")
    yield "content_missing_end_text", document(
        HELLO + b"BT /F1 12 Tf 72 650 Td (Open) Tj\n72 640 50 5 re f\n" + AFTER[:-3])
    yield "content_unknown_operator", around(b"12 /Name foo 72 640 50 5 re f")
    yield "content_extra_operands", around(
        b"9 9 1 0 0 rg 7 72 640 50 5 re f 0 g BT /F1 12 Tf 3 72 620 Td (Extra) Tj ET")
    yield "content_missing_operands", around(
        b"1 0 rg 640 50 5 re f w BT /F1 12 Tf 72 620 Td Tj (Fewer) Tj ET")
    yield "content_bad_numbers", around(
        b"1.2.3 w 72 640 50 --5 re f BT /F1 12 Tf 72.5.1 620 Td (Numbers) Tj ET")

    # 資源
    yield "missing_font", around(b"BT /Nope 12 Tf 72 650 Td (Lost font) Tj ET")
    yield "missing_image", around(b"q 50 0 0 50 72 640 cm /Nope Do Q")
    yield "missing_ext_state", around(b"/Nope gs 72 640 50 5 re f")

    # 圖片
    rgb = b"/Width 32 /Height 16 /ColorSpace /DeviceRGB /BitsPerComponent 8 "
    jpeg = saved("JPEG", quality=90)
    dct = rgb + b"/Filter /DCTDecode"
    yield "jpeg_trailing_nul", with_image(dct, jpeg + b"\0\0\0")
    yield "jpeg_trailing_newline", with_image(dct, jpeg + b"\r\n")
    yield "jpeg_missing_end", with_image(dct, jpeg[:-2])
    yield "jpeg_truncated", with_image(dct, jpeg[: len(jpeg) - 60])
    pixels = picture().tobytes()
    yield "pixels_short", with_image(rgb, pixels[:-200])
    yield "pixels_long", with_image(rgb, pixels + b"\0" * 50)

    yield "jpeg_larger_than_declared", with_image(
        dct.replace(b"32", b"20").replace(b"16", b"9"), jpeg)
    yield "jpeg_smaller_than_declared", with_image(
        dct.replace(b"32", b"99999").replace(b"16", b"77777"), jpeg)
    gray = b"/Type /XObject /Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 "
    missing = b"/SMask 99 0 R "
    yield "soft_mask_missing", with_image(rgb + missing, pixels)
    yield "soft_mask_null", with_image(rgb + b"/SMask 8 0 R ", pixels, [b"null"])
    yield "soft_mask_damaged", with_image(
        rgb + b"/SMask 8 0 R ", pixels, [stream(gray + b"/ColorSpace /DeviceGray /Filter /Nope", b"")])
    yield "mask_missing", with_image(rgb + b"/Mask 99 0 R ", pixels)
    yield "mask_damaged", with_image(rgb + b"/Mask [0 (x) 1] ", pixels)

    # Flate
    flate = b"/Filter /FlateDecode"
    packed = zlib.compress(HELLO + AFTER)
    wrong = bytes([packed[-1] ^ 0x55])
    yield "flate_content_no_checksum", document((stream(flate, packed[:-4]),))
    yield "flate_content_bad_checksum", document((stream(flate, packed[:-1] + wrong),))
    many = HELLO + AFTER + b"".join(b"%d 0 0 rg 72 %d 9 1 re f\n" % (i % 2, 100 + i)
                                   for i in range(400))
    yield "flate_content_truncated", document((stream(flate, zlib.compress(many)[:-200]),))
    packed = zlib.compress(pixels)
    wrong = bytes([packed[-1] ^ 0x55])
    yield "flate_image_no_checksum", with_image(rgb + flate, packed[:-4])
    yield "flate_image_bad_checksum", with_image(rgb + flate, packed[:-1] + wrong)
    yield "flate_image_truncated", with_image(rgb + flate, packed[: len(packed) // 2])

    # 檔案結構
    body = HELLO + AFTER
    yield "length_too_small", document((stream(b"", body, 20),))
    yield "length_too_large", document((stream(b"", body, len(body) + 300),))
    yield "length_past_end", document((stream(b"", body, 999999),))
    yield "leading_bytes", document(body, prefix=b"\r\n\0garbage\n")
    yield "leading_bytes_absolute", document(body, prefix=b"\r\n\0garbage\n", relative=False)
    yield "leading_bytes_jpeg", with_image(dct, jpeg, prefix=b"\r\n\0garbage\n")
    yield "missing_media_box", document(body, page=b"")
    yield "odd_rotation", document(body, page=MEDIA + b" /Rotate 45")

    yield "carriage_return_after_stream", document(body).replace(b"stream\nBT", b"stream\rBT")
    yield "bad_version", document(body).replace(b"%PDF-1.7", b"%PDF-1.a")
    yield "missing_kids", document([HELLO, AFTER], tree=b"/Kids [null %s 99 0 R] /Count %d")
    yield "count_too_large", document(body, tree=b"/Kids [%s] /Count 9999%d")

    # 字型
    yield "to_unicode_garbage", mapped(b"beginbfchar <41> <<< endbf garbage")
    yield "to_unicode_bad_entries", mapped(
        b"999999 beginbfchar <4D> <zz> <61> <0041> <<< endbf\n1 beginbfchar <70> <0050> endbfchar")
    cid = [
        b"<< /Type /Font /Subtype /Type0 /BaseFont /BoxSans /Encoding /Identity-H"
        b" /DescendantFonts [8 0 R] /ToUnicode 9 0 R >>",
        b"<< /Type /Font /Subtype /CIDFontType0 /BaseFont /BoxSans /DW 600 /FontDescriptor 10 0 R"
        b" /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> >>",
        stream(b"", b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n"
               b"/CMapName /X def /CMapType 2 def\n1 begincodespacerange <0000> <FFFF>"
               b" endcodespacerange\n1 beginbfrange <0001> <005F> <0020> endbfrange\n"
               b"endcmap end end"),
        b"<< /Type /FontDescriptor /FontName /BoxSans /Flags 4 /FontBBox [0 0 600 700]"
        b" /ItalicAngle 0 /Ascent 700 /Descent 0 /CapHeight 700 /StemV 80 /FontFile3 11 0 R >>",
        stream(b"/Subtype /CIDFontType0C", box_font()),
    ]
    codes = b"<" + b"".join(b"%04X" % (c - 31) for c in b"Wrapped font") + b">"
    text = HELLO + b"BT /F2 12 Tf 72 650 Td " + codes + b" Tj ET\n" + AFTER
    yield "cid_font_plain_cff", document(text, extra=cid, fonts_used=b"/F1 4 0 R /F2 7 0 R")

    # Lab
    lab = b"[/Lab << /WhitePoint [0.9505 1 1.089] /Range [-100 100 -100 100] >>]"
    yield "lab_fill", document(
        HELLO + b"/L cs 54 80 67 sc 72 640 50 20 re f 0 g\n" + AFTER,
        b"/ColorSpace << /L %s >>" % lab)
    shades = bytes(v for y in range(16) for x in range(32) for v in (x * 8, y * 16, 200))
    yield "lab_image", with_image(
        b"/Width 32 /Height 16 /BitsPerComponent 8 /ColorSpace " + lab, shades)
    yield "lab_indexed", with_image(
        b"/Width 32 /Height 16 /BitsPerComponent 8 /ColorSpace [/Indexed %s 1 <8AE0D5 FF8080>]"
        % lab, bytes((x // 4) % 2 for _ in range(16) for x in range(32)))

    # JPEG 2000。圖磚各自獨立，截斷後保留前面的圖磚
    yield "jpeg2000", with_image(
        b"/Width 32 /Height 16 /Filter /JPXDecode", saved("JPEG2000"))
    tiled = saved("JPEG2000", tile_size=(8, 8))
    yield "jpeg2000_truncated", with_image(
        b"/Width 32 /Height 16 /Filter /JPXDecode", tiled[: len(tiled) // 2])
    yield "jpeg2000_damaged", with_image(
        b"/Width 32 /Height 16 /Filter /JPXDecode", tiled[:90])
    bits = b"/ColorSpace /DeviceGray /BitsPerComponent 1 /Filter /JBIG2Decode"
    yield "jbig2", with_image(b"/Width 32 /Height 16 " + bits, jbig2())
    samples = Path(__file__).parents[3] / "crates/stardust-sea-pdf-engine/tests/fixtures/jbig2"
    whole = (samples / "generic-t0.jb2").read_bytes()
    yield "jbig2_whole", with_image(b"/Width 77 /Height 53 " + bits, whole)
    yield "jbig2_truncated", with_image(b"/Width 77 /Height 53 " + bits, whole[: len(whole) // 2])
    yield "jbig2_damaged", with_image(b"/Width 77 /Height 53 " + bits, whole[:20] + b"?" * 40)

    # 循環或無效的數值不是資源不足
    yield "endless_color_space", document(
        HELLO + b"/L cs 1 sc 72 640 50 20 re f 0 g\n" + AFTER,
        b"/ColorSpace << /L 7 0 R >>", [b"[/Indexed 7 0 R 1 <0001>]"])
    yield "empty_fax", with_image(
        b"/Width 32 /Height 16 /ColorSpace /DeviceGray /BitsPerComponent 1"
        b" /Filter /CCITTFaxDecode /DecodeParms << /K -1 /Columns 0 >>", b"\0")
    yield "endless_string", document(HELLO + AFTER + b"(" + b"x" * 40)

    # 頁面
    broken = (b"<< /Not /AStream >>",)
    yield "one_broken_page", document([HELLO, broken, AFTER])
    yield "all_pages_broken", document([broken, broken])


if __name__ == "__main__":
    target = Path(sys.argv[1])
    for name, data in cases():
        (target / f"{name}.pdf").write_bytes(data)
