"""PDFium 超取樣參考圖，只供本機比對，不是產品依賴。

用法：python -I reference.py <PDF 資料夾> <現有輸出資料夾> <參考圖資料夾> <倍率>

需要 numpy、Pillow 與 pypdfium2。尺寸取自現有輸出 <檔案索引>/page-*.png，
放大渲染後做方框平均，避免頁寬進位造成位移。
"""

from pathlib import Path
import sys

import numpy as np
from PIL import Image
import pypdfium2 as pdfium
import pypdfium2.raw as raw

source, sizes, target = map(Path, sys.argv[1:4])
factor = int(sys.argv[4])
ROWS = 128
files = sorted(p for p in source.iterdir() if p.suffix.lower() == ".pdf")
for index, path in enumerate(files):
    folder = target / str(index)
    folder.mkdir(parents=True, exist_ok=True)
    document = pdfium.PdfDocument(path)
    for existing in sorted((sizes / str(index)).glob("page-*.png")):
        with Image.open(existing) as image:
            width, height = image.size
        w, h = width * factor, height * factor
        page = document[int(existing.stem[5:]) - 1]
        mean = np.zeros((height, width, 3), dtype=np.uint8)
        # 分條渲染，高倍率時也不需要整頁的放大點陣圖。
        for top in range(0, height, ROWS):
            rows = min(ROWS, height - top)
            bitmap = pdfium.PdfBitmap.new_native(w, rows * factor, raw.FPDFBitmap_BGRx)
            raw.FPDFBitmap_FillRect(bitmap, 0, 0, w, rows * factor, 0xFFFFFFFF)
            raw.FPDF_RenderPageBitmap(
                bitmap, page, 0, -top * factor, w, h, 0, raw.FPDF_REVERSE_BYTE_ORDER
            )
            data = bitmap.to_numpy()[..., :3]
            total = np.zeros((rows, width, 3), dtype=np.uint32)
            for y in range(factor):
                for x in range(factor):
                    total += data[y::factor, x::factor]
            mean[top:top + rows] = (total * 2 + factor**2) // (2 * factor**2)
            del data, bitmap
        Image.fromarray(mean).save(folder / existing.name)
