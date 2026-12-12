# pdfword 自研引擎開發基準

## v1.0.0 參考版本

2026-12-12 從本機 `D:\projects\pdfword` 唯讀查核。標籤 `v1.0.0` 指向 `b7f8a55b179f7f59e67211d2ffc89e226b4a373b`。參考封裝 `dist/pdfword-1.0.0-portable-x64.zip` 的 SHA-256 為 `35ff47b708dd5b53fe88a714a2804c66c524d1b3fe7660fc7583cd75f523a150`。

六份輸入位於參考專案的 `pdf-test`。頁數是規格所載的 v1.0.0 基準。本輪實際執行新 CLI 六次，獨立驗證六個回報位移均指向傳統 `xref` 關鍵字。這項檢查的範圍是 PDF 標頭與最後一段交叉引用的起點。

| 檔名 | 基準頁數 | 標頭版本 | `startxref` 位移 | 輸入 SHA-256 |
|---|---:|---|---:|---|
| 填表範例(贈與稅).pdf | 1 | 1.6 | 52,298 | `147e140b5ec346b29c44f54c60c6e1abf737b4e61543181d6d22be65096b803d` |
| 減免房屋稅申報書(填寫範例).pdf | 2 | 1.7 | 122,218 | `78524863243fbb977b2db94927bb8b6412de2f09bfe01688ba10e8facd17d7a2` |
| 減免房屋稅申報書(空白書表).pdf | 2 | 1.7 | 128,670 | `0b3350ef52de22eebcbf52506f3a761a7ec2c6d3bdb9adbc7600ec0d01d764ac` |
| 空白書表(中英並列).pdf | 1 | 1.6 | 92,490 | `f39dace8b48cdf0685d207d064e03e2cd44241717c63c1a80dbc88dfb7385618` |
| 遺產稅延期申報申請書(中英文併列).pdf | 3 | 1.7 | 13,788,344 | `f6a0cc9d98d563f6eed54cf3326cffb60b40af7712df80248a161e0e07e74d9e` |
| 遺產稅案件委任書(中英併列).pdf | 1 | 1.7 | 237,799 | `be7811f15eb523abfebae1973c301d3ee8a6414c0a6dcdaa244d3528d67264b2` |

## 本輪檢查

```powershell
cargo fmt --all --check
cargo clippy --workspace --offline --locked --all-targets --all-features -- -D warnings
cargo test --workspace --offline --locked
cargo run --offline --locked --bin pdfword-cli -- --inspect 'D:\projects\pdfword\pdf-test\填表範例(贈與稅).pdf'
```

引擎共執行 10 項單元測試，涵蓋契約中的座標、字碼索引、預算，以及新入口的標頭、增量更新位移、截斷、取消及超限。測試使用 Rust 1.100.1、Windows x64 MSVC。檔案結構實作依據為 ISO 32000-1 §7.5.2、§7.5.5 與 §7.5.8。[PDF 32000-1:2008](https://opensource.adobe.com/dc-acrobat-sdk-docs/pdfstandards/PDF32000_2008.pdf#page=47)

P0 尚缺參考 CLI 實跑與缺 DLL 驗證、雙路 CI、每頁診斷及內容摘要。P1 尚需解析交叉引用表與串流、修訂鏈、物件、濾鏡及頁樹。P2 的 DOCX 轉換驗收尚未開始。
