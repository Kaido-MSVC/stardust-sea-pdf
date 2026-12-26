# JPEG 2000 測試樣本

影像全部由 `generate.py` 以公式合成，沒有第三方內容，與專案採用相同的授權。

- `*.jp2`、`*.j2k`：樣本，由 JasPer 4.2.9 與 OpenJPEG 2.5.4（Pillow 13.0.0 內含）編碼。
- `*.pnm`：預期影像。5/3 無失真的樣本是編碼前的影像，9/7、有失真與 sYCC 的樣本取自 PDFium 156.0.8076.0。
- `manifest.txt`：每列為樣本、預期影像、容許誤差與要求的色彩。
- `page-*`：16×16 的小圖，供 PDF 層級的測試使用。

兩種編碼器不支援的結構由 `generate.py` 改寫位元流產生：`POC`、`PPM`、`PPT`、`RGN`、`COC`、`QCC`、多個圖磚部分、成分縮減取樣與有號樣本。

重新產生：`python generate.py <JasPer 執行檔>`。需要 numpy、Pillow、pypdfium2 與 JasPer，版本不同時樣本的位元組可能改變。

與 PDFium 比較整條 PDF 流程時使用 `scripts/jpx/compare.py`。
