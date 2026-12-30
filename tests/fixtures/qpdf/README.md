# qpdf 產生的測試檔

由 `scripts/info/fixtures.py` 以 qpdf 12.4.2 產生，內容全部為合成資料。8 頁空白頁，含 4 個附件與 6 段頁面標籤。

| 檔案 | 內容 |
|---|---|
| plain.pdf | 沒有加密，使用物件串流 |
| aes-256.pdf | 相同內容，以 AES-256（R6）加密。使用者密碼為 `user`，擁有者密碼為 `owner` |
