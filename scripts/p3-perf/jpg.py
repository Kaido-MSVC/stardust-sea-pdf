"""JPG 的壓縮誤差：與同一頁、同一 DPI 的 PNG 疊白底後比較。渲染誤差另由 truth.py 計算。

用法：python jpg.py <PNG 資料夾> <JPG 資料夾>

兩個資料夾都是 run.py 的 <輸出資料夾>/<DPI>/<輪>。檔案只以索引代稱。
"""

from pathlib import Path
import sys

import numpy as np
from PIL import Image

png, jpg = map(Path, sys.argv[1:])
for folder in sorted(png.iterdir(), key=lambda p: int(p.name)):
    photos = sorted((jpg / folder.name).glob("*.jpg"))
    pages = sorted(folder.glob("page-*.png"))
    assert len(photos) == len(pages), folder.name
    for number, (page, photo) in enumerate(zip(pages, photos), 1):
        page = Image.open(page).convert("RGBA")
        paper = Image.new("RGBA", page.size, "white")
        wanted = np.asarray(Image.alpha_composite(paper, page).convert("RGB"), np.int16)
        actual = np.asarray(Image.open(photo).convert("RGB"), np.int16)
        gap = np.abs(actual - wanted)
        print(
            f"檔 {folder.name} 頁 {number}：平均差 {gap.mean():.3f}，"
            f"差 > 16 佔 {(gap.max(axis=2) > 16).mean():.3%}，"
            f"最大 {gap.max()}，{photo.stat().st_size / 1024:.0f} KiB"
        )
