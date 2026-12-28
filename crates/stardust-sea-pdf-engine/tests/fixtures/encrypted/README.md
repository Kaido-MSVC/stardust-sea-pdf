# 加密測資

由 `scripts/encryption/fixtures.py` 以 qpdf 12.4.2 產生，內容全部為合成資料。擁有者密碼為 `owner`，使用者密碼為空，`password-` 與 `locked-` 開頭的檔案為 `user`，其他例外見下表。只補產生部分檔案時，把檔名列在 qpdf 路徑之後，既有的 AES-256 檔案才不會改變。

| 檔案 | 加密方式 |
|---|---|
| plain | 未加密的原始檔 |
| rc4-40、rc4-128、rc4-128-v4 | V1 R2、V2 R3、V4 R4（V2 濾鏡） |
| rc4-64、rc4-104、rc4-crypt | V2 R3 的其他金鑰長度，以及 V4 的 `Crypt` 濾鏡。由腳本以 Python 標準函式庫加密，並以 `qpdf --check` 驗證 |
| aes-128、aes-128-objects、aes-128-metadata | V4 R4（AESV2）。後兩份另含物件串流，或不加密中繼資料 |
| aes-256、aes-256-objects、aes-256-metadata | V5 R6（AESV3）。後兩份另含物件串流，或不加密中繼資料 |
| aes-256-r5、aes-256-r5-objects、aes-256-r5-metadata | V5 R5，內容同上 |
| aes-256-owner、aes-256-r5-owner | 使用者密碼為 `user`，擁有者密碼為空 |
| password-rc4-40、password-rc4、password-aes、password-aes-256、password-aes-256-r5 | 需要密碼 |
| chinese-* | 五種加密方式，使用者密碼為 `這是一個用來測試的使用者密碼`，擁有者密碼為 `擁有者密碼`，以 UTF-8 編碼 |
| latin-aes | 使用者密碼 `café`，擁有者密碼 `propriété`，以 Latin-1 編碼 |
| long-aes-256、long-aes-256-r5 | 使用者密碼為 `長密碼` 重複 20 次，擁有者密碼為 `擁有者` 重複 20 次，各 180 位元組 |
| text、text-256 | 沿用 `p3-font/vertical.pdf`，分別為 V4 R4 與 V5 R6 |
| text-no-copy、text-no-copy-40、text-no-copy-256、text-no-copy-256-r5 | 同一份內容，禁止複製 |
| locked-* | 同一份內容，五種加密方式，需要密碼而且禁止複製 |
| same-* | 同上，使用者與擁有者密碼都是 `same` |
| rich、rich-rc4、rich-attachments | 附件、書籤、表單、中文字串、簽章、特殊的值與增量更新。依序為未加密、V4 的 RC4，以及只加密附件（`EFF`）。由腳本自行加密 |
| rich-aes、rich-aes-256-r5、rich-aes-256 | 同一份內容，含物件串流，使用者密碼為 `user` |
