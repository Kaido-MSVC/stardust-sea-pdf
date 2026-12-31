"""合成斜體與 PDFium、Word 的並排比較。需要本機的標楷體、新細明體與微軟正黑體。

用法：python italic.py <stardust-sea-pdf 執行檔> <輸出資料夾> [Word 匯出的 PDF]
由左至右為本專案、PDFium，文件由本程式產生，字型都沒有嵌入。最後列出與一般字型
最吻合的水平剪切量。提供 Word 匯出的 PDF 時，另以 PDFium 繪製其第一頁供對照。
"""

import sys
import tempfile
from pathlib import Path

import numpy as np
from common import difference, ours, pdf, pdfium, sheet
from PIL import Image

NAMES = {"標楷體": "Kai", "新細明體": "PMingLiU", "微軟正黑體": "JhengHei"}
STYLES = (b"", b",Italic", b",Bold", b",BoldItalic")
SIZE = (380, 120)


def font(name: bytes) -> bytes:
    escaped = b"".join(b"#%02X" % byte for byte in name)
    return (
        b"<< /Type /Font /Subtype /Type0 /BaseFont /%s /Encoding /ETen-B5-H /DescendantFonts [<< "
        b"/Type /Font /Subtype /CIDFontType2 /BaseFont /%s /DW 1000 /CIDSystemInfo << /Registry "
        b"(Adobe) /Ordering (CNS1) /Supplement 0 >> /FontDescriptor << /Type /FontDescriptor "
        b"/FontName /%s /Flags 6 /Ascent 800 /Descent -200 /CapHeight 700 /ItalicAngle 0 /StemV 80 "
        b"/FontBBox [0 -200 1000 800] >> >>] >>" % (escaped, escaped, escaped)
    )


def skew(upright: Image.Image, slanted: Image.Image, baseline: float, scale: float) -> float:
    a, b = (255 - np.asarray(image.convert("L"), float) for image in (upright, slanted))
    best = (np.inf, 0.0)
    for k in np.arange(0, 0.45, 0.005):
        moved = np.empty_like(a)
        for y in range(len(a)):
            moved[y] = np.roll(a[y], round(((len(a) - 1 - y) / scale - baseline) * k * scale))
        best = min(best, (float(np.abs(moved - b).mean()), float(k)))
    return best[1]


def main() -> None:
    program, output = Path(sys.argv[1]), Path(sys.argv[2])
    objects, pages, titles = [], [], []
    for name, short in NAMES.items():
        for style in STYLES:
            # 微軟正黑體的名稱以 UTF-8 寫入，其餘用舊版 Windows 的 Big5。
            encoded = name.encode("utf-8" if short == "JhengHei" else "big5")
            number = 10 + len(objects)
            objects.append(font(encoded + style))
            text = "永鬱國體驗龜".encode("big5").hex()
            line = f"BT /F 40 Tf 20 60 Td <{text}> Tj /F 14 Tf 0 -36 Td <{text}{text}> Tj ET"
            # 橫線標示基線，直線標示第一個字的左緣。
            guide = ".8 .3 .3 RG .3 w 0 60 m 380 60 l 20 0 m 20 120 l S"
            for content in (line, f"{line} {guide}"):
                pages.append((content.encode(), b"/Font << /F %d 0 R >>" % number, b""))
            titles.append(f"{short}{style.decode()}")
    with tempfile.TemporaryDirectory() as folder:
        source = Path(folder) / "italic.pdf"
        source.write_bytes(pdf(pages, SIZE, objects))
        mine, log = ours(program, source, Path(folder) / "out", 144, "--system-fonts")
        theirs = pdfium(source, 144)
    print("\n".join(dict.fromkeys(line.split("：", 1)[-1] for line in log.splitlines() if "替代字型" in line)))
    rows = []
    for index, title in enumerate(titles):
        plain, guided = 2 * index, 2 * index + 1
        gap = difference(mine[plain], theirs[plain])
        text = f"{title}   {gap[0]:.2f} / {gap[1]:.2%}"
        if index % 2:
            angles = [skew(images[plain - 2], images[plain], 60, 2) for images in (mine, theirs)]
            text += f"   skew {angles[0]:.3f} / {angles[1]:.3f}"
        print(text)
        rows.append((text, [mine[guided], theirs[guided]]))
    if len(sys.argv) > 3:
        rows.append(("Word export, embedded fonts, drawn by PDFium", [pdfium(Path(sys.argv[3]), 100)[0]]))
    sheet(rows, output / "italic.png")


if __name__ == "__main__":
    main()
