"""合成粗體與 PDFium 的並排比較。只供本機使用，需要本機的標楷體、新細明體與細明體。

用法：python compare.py <stardust-sea-pdf 執行檔> <輸出資料夾>
需要 numpy、Pillow 與 pypdfium2。文件由本程式產生，字型都沒有嵌入。

輸出每種 DPI 的並排圖（上為本專案，下為 PDFium），並列出相對於一般字型增加的墨色，
換算為筆畫每側增加的寬度，單位為字級的千分之一。
"""

import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np
import pypdfium2
from PIL import Image

NAMES = {"標楷體": "Kai", "新細明體": "PMing", "細明體": "Ming"}
SAMPLES = ("鬱國體驗龜龍", "一永中文字型", "書畫會議聯繫")
SIZES = (9, 12, 16, 28)
WIDTH, HEIGHT = 420, 250


def font(name: bytes) -> bytes:
    escaped = b"".join(b"#%02X" % byte for byte in name)
    return (
        b"<< /Type /Font /Subtype /Type0 /BaseFont /%s /Encoding /ETen-B5-H /DescendantFonts [<< "
        b"/Type /Font /Subtype /CIDFontType2 /BaseFont /%s /DW 1000 /CIDSystemInfo << /Registry "
        b"(Adobe) /Ordering (CNS1) /Supplement 0 >> /FontDescriptor << /Type /FontDescriptor "
        b"/FontName /%s /Flags 6 /Ascent 800 /Descent -200 /CapHeight 700 /ItalicAngle 0 /StemV 80 "
        b"/FontBBox [0 -200 1000 800] >> >>] >>" % (escaped, escaped, escaped)
    )


def document(name: str, *, bold: bool) -> bytes:
    suffix = b",Bold" if bold else b""
    lines, y = [], HEIGHT
    for size in SIZES:
        for index, text in enumerate(SAMPLES):
            x = 10 + index * (6 * size + 8) if size < 20 else 10 + index * 135
            text = text if size < 20 else text[:4]
            if index == 0:
                y -= size * 1.6
            lines.append(f"1 0 0 1 {x} {y:.2f} Tm /F {size} Tf <{text.encode('big5').hex()}> Tj")
    # 半透明、描邊、裁切與漸層共用加粗後的輪廓。
    y -= 48
    lines += [
        f"/H gs 1 0 0 1 10 {y} Tm /F 36 Tf <{'鬱'.encode('big5').hex()}> Tj /N gs",
        f"1 0 0 RG .5 w 1 Tr 1 0 0 1 60 {y} Tm <{'鬱'.encode('big5').hex()}> Tj 0 Tr",
        f"/Pattern cs /P scn 1 0 0 1 110 {y} Tm <{'漸層'.encode('big5').hex()}> Tj 0 g",
        f"7 Tr 1 0 0 1 200 {y} Tm <{'裁切'.encode('big5').hex()}> Tj ET",
        "".join(f"0 .3 .8 rg 200 {y - 10 + 6 * k} 80 3 re f " for k in range(9)),
    ]
    content = ("BT " + "\n".join(lines)).encode()
    shading = (
        b"<< /PatternType 2 /Shading << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [110 0 180 0] "
        b"/Extend [true true] /Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >> >> >>"
    )
    bodies = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 %d %d] /Contents 4 0 R /Resources << /Font << /F 5 0 R >> "
        b"/ExtGState << /H << /ca .5 >> /N << /ca 1 >> >> /Pattern << /P 6 0 R >> >> >>" % (WIDTH, HEIGHT),
        b"<< /Length %d >>\nstream\n%s\nendstream" % (len(content), content),
        font(name.encode("big5") + suffix),
        shading,
    ]
    out, offsets = b"%PDF-1.7\n", []
    for number, body in enumerate(bodies, 1):
        offsets.append(len(out))
        out += b"%d 0 obj\n%s\nendobj\n" % (number, body)
    table = b"".join(b"%010d 00000 n \n" % offset for offset in offsets)
    end = b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n"
    count = len(bodies) + 1
    return out + b"xref\n0 %d\n0000000000 65535 f \n" % count + table + end % (count, len(out))


def ours(program: Path, pdf: Path, folder: Path, dpi: int) -> Image.Image:
    target = folder / f"{pdf.stem}-{dpi}"
    target.mkdir()
    subprocess.run(
        [str(program), "--jpg", str(pdf), str(target), "--dpi", str(dpi), "--quality", "95", "--system-fonts"],
        check=True,
        capture_output=True,
    )
    return Image.open(next(target.glob("*.jpg"))).convert("RGB")


def pdfium(pdf: Path, dpi: int) -> Image.Image:
    return pypdfium2.PdfDocument(pdf)[0].render(scale=dpi / 72).to_pil().convert("RGB")


def ink(image: Image.Image) -> tuple[float, float]:
    """28 pt 範例的墨色面積與輪廓長度，單位為像素。"""
    scale = image.width / WIDTH
    top = round(1.6 * sum(SIZES[:3]) * scale)
    rows = np.asarray(image.convert("L"), float)[top : round((1.6 * sum(SIZES) + 6) * scale)]
    cover = 1 - rows / 255
    edges = np.abs(np.diff(cover, axis=0))[:, :-1], np.abs(np.diff(cover, axis=1))[:-1]
    return cover.sum(), np.hypot(*edges).sum()


def main() -> None:
    program, output = Path(sys.argv[1]).resolve(), Path(sys.argv[2])
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as folder:
        compare(program, output, Path(folder))


def compare(program: Path, output: Path, folder: Path) -> None:
    for name, short in NAMES.items():
        for dpi in (144, 300):
            rows = []
            for bold in (False, True):
                pdf = folder / f"{short}-{'bold' if bold else 'regular'}.pdf"
                pdf.write_bytes(document(name, bold=bold))
                rows.append((ours(program, pdf, folder, dpi), pdfium(pdf, dpi)))
            size = rows[0][0].size
            sheet = Image.new("RGB", (2 * size[0] + 4, 2 * size[1] + 4), "red")
            for column, pair in enumerate(rows):
                for row, image in enumerate(pair):
                    sheet.paste(image.resize(size), (column * (size[0] + 4), row * (size[1] + 4)))
            sheet.save(output / f"{short}-{dpi}.png")
            for label, column in (("本專案", 0), ("PDFium", 1)):
                (area, edge), (bolder, _) = ink(rows[0][column]), ink(rows[1][column])
                grown = 1000 * (bolder - area) / edge / (28 * dpi / 72)
                print(f"{name}\t{dpi} DPI\t{label}\t墨色 +{100 * (bolder / area - 1):.1f}%\t每側約 {grown:.1f}/1000")


if __name__ == "__main__":
    main()
