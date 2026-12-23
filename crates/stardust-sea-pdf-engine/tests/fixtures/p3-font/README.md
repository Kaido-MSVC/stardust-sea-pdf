# P3 合成字型測資

`test.ttf`、`test.otf`、`simple.cff` 和 `cid.cff` 沿用專案內 `scripts/p3-review/fixtures.py` 的合成輸出。這些檔案只含測試表與以數值指定的輪廓，未取用第三方字型資料。

`multi-fd.cff` 沿用相同的合成 Type 2 charstring，給 CID 42、43 各自配置一個 FDArray 項目。FDSelect 格式 0 依 GID 0、1、2 指向 FD 0、0、1。第二個 Font DICT 的 FontMatrix 含 0.025 em 的 X 平移。兩個輪廓的前進量均為 500 字型單位。
