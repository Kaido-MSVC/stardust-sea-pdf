"""比較兩組逐頁輸出，先合成到白底，取 RGB 最大絕對差。

用法：python -I compare.py <受測資料夾> <參考資料夾> [PDF 資料夾]

資料夾底下為 <檔案索引>/page-*.png。需要 numpy 與 Pillow。
提供 PDF 資料夾時另以 pypdfium2 取得路徑物件的外框，把墨色分成線條區與文字區。
線條區是細長路徑，以及較大路徑的四邊，各向外擴 2 像素。其餘墨色都算文字區。
"""

from pathlib import Path
import sys

import numpy as np
from PIL import Image


def load(path):
    image = np.asarray(Image.open(path).convert("RGBA"), dtype=np.float64)
    alpha = image[..., 3:] / 255
    return np.floor(image[..., :3] * alpha + 255 * (1 - alpha) + 0.5)


def lines(page, shape):
    """路徑物件的邊緣像素。頁面旋轉或含巢狀表單時不適用。"""
    import pypdfium2.raw as raw

    height, width = shape
    left, bottom, right, top = page.get_cropbox()
    sx, sy = width / (right - left), height / (top - bottom)
    mask = np.zeros(shape, dtype=bool)

    def mark(x0, y0, x1, y1):
        low = [max(0, int(np.floor(v)) - 2) for v in (x0, y0)]
        high = [max(0, int(np.ceil(v)) + 2) for v in (x1, y1)]
        mask[low[1]:high[1], low[0]:high[0]] = True

    for item in page.get_objects(filter=[raw.FPDF_PAGEOBJ_PATH]):
        l, b, r, t = item.get_bounds()
        x0, x1 = (l - left) * sx, (r - left) * sx
        y0, y1 = (top - t) * sy, (top - b) * sy
        thin = 6 * sx / 2
        if min(x1 - x0, y1 - y0) <= thin:
            mark(x0, y0, x1, y1)
        else:
            for box in ((x0, y0, x1, y0), (x0, y1, x1, y1), (x0, y0, x0, y1), (x1, y0, x1, y1)):
                mark(*box)
    return mask


def main():
    ours, reference = Path(sys.argv[1]), Path(sys.argv[2])
    documents = None
    if len(sys.argv) > 3:
        import pypdfium2 as pdfium

        files = sorted(p for p in Path(sys.argv[3]).iterdir() if p.suffix.lower() == ".pdf")
        documents = [pdfium.PdfDocument(p) for p in files]
    worst, pages = 0, 0
    for path in sorted(ours.glob("*/page-*.png")):
        other = reference / path.relative_to(ours)
        name = f"檔 {path.parent.name} 頁 {int(path.stem[5:])}"
        if not other.exists():
            print(f"{name}：缺少參考圖")
            continue
        a, b = load(path), load(other)
        if a.shape != b.shape:
            print(f"{name}：尺寸不同 {a.shape} {b.shape}")
            continue
        gap = np.abs(a - b).max(axis=2)
        ink = (a.min(axis=2) < 255) | (b.min(axis=2) < 255)
        pages, worst = pages + 1, max(worst, int(gap.max()))
        text = (f"{name}：最大 {int(gap.max())}，差>2 有 {int((gap > 2).sum())} 像素，"
                f"差>16 佔 {(gap > 16).mean():.3%}，墨色平均 {gap[ink].mean():.2f}")
        if documents:
            line = lines(documents[int(path.parent.name)][int(path.stem[5:]) - 1], gap.shape)
            for label, area in (("文字區", ink & ~line), ("線條區", ink & line)):
                mean = f"{gap[area].mean():.2f}" if area.any() else "無"
                text += f"，{label} {mean}（{int(area.sum())} 像素）"
        print(text)
    print(f"合計 {pages} 頁，最大差 {worst}")


main()
