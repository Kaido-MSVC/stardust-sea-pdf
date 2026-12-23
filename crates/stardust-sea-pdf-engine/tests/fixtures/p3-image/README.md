# P3 JPEG 測資來源

- half.jpg 由 scripts/p3-review/fixtures.py 產生。3001 × 8 的合成 4:2:2 彩色圖，原用於驗證 1/2 IDCT，邊長上限改為 4,096 後驗證不縮小。
- wide.jpg 由同一腳本產生。4097 × 8 的合成 4:2:2 彩色圖，驗證 1/2 IDCT。
- photo.jpg 來自 NASA Eileen Collins 照片的 [scikit-image 0.22.0 樣本](https://scikit-image.org/docs/0.22.x/api/skimage.data.html#skimage.data.astronaut)。原始照片屬公有領域。測資以 Pillow 13.0.0 轉為 RGB、quality=90、4:4:4、漸進式 JPEG。只作本專案的解碼回歸。

- half.jpg SHA-256 `76a58a8683313ba6b5360371e42d253d4d79f8b2aed7c773d02d8c700234895c`
- wide.jpg SHA-256 `777a066ade0bbced33278acf0e862bf41fbd75bffdb616a047e11d485c1b0331`
- photo.jpg SHA-256 `0077b30d0ec989b13618acb603694cafae826efe05610e028889a57e4ee722c8`
