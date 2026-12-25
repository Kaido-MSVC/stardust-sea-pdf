# 加密測資

由 `scripts/encryption/fixtures.py` 以 qpdf 12.4.2 產生，內容全部為合成資料。擁有者密碼為 `owner`，使用者密碼為空，`password-` 開頭的檔案為 `user`。

| 檔案 | 加密方式 |
|---|---|
| plain | 未加密的原始檔 |
| rc4-40、rc4-128、rc4-128-v4 | V1 R2、V2 R3、V4 R4（V2 濾鏡） |
| rc4-64、rc4-104、rc4-crypt | V2 R3 的其他金鑰長度，以及 V4 的 `Crypt` 濾鏡。由腳本以 Python 標準函式庫加密，並以 `qpdf --check` 驗證 |
| aes-128、aes-128-objects、aes-128-metadata | V4 R4（AESV2）。後兩份另含物件串流，或不加密中繼資料 |
| aes-256 | V5 R6，尚不支援 |
| password-rc4、password-aes | 需要密碼 |
| text、text-no-copy、text-no-copy-40 | 沿用 `p3-font/vertical.pdf`。後兩份禁止複製內容 |
