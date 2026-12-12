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

基準建立時，P0 尚缺參考 CLI 實跑與缺 DLL 驗證、雙路 CI、每頁診斷及內容摘要。P1 當時僅完成標頭與交叉引用起點探查。P2 的 DOCX 轉換驗收尚未開始。


## P1 實檔驗收（2026-12-12）

輸入沿用上表的六份原檔。先核對每份 SHA-256，再使用新建置的 CLI 執行 `--inspect`。探查從 Catalog 走訪頁樹，以實際 Page 葉節點計數並核對各分支的 Count。CLI 對各頁的 Contents 依陣列順序解碼，全部成功後才輸出頁數。

| 依規格順序 | 基準頁數 | 實測頁數 | 實測版本 | 實測 startxref | SHA-256 | 離開碼 |
|---|---:|---:|---|---:|---|---:|
| 填表範例(贈與稅).pdf | 1 | 1 | 1.6 | 52,298 | 相符 | 0 |
| 減免房屋稅申報書(填寫範例).pdf | 2 | 2 | 1.7 | 122,218 | 相符 | 0 |
| 減免房屋稅申報書(空白書表).pdf | 2 | 2 | 1.7 | 128,670 | 相符 | 0 |
| 空白書表(中英並列).pdf | 1 | 1 | 1.6 | 92,490 | 相符 | 0 |
| 遺產稅延期申報申請書(中英文併列).pdf | 3 | 3 | 1.7 | 13,788,344 | 相符 | 0 |
| 遺產稅案件委任書(中英併列).pdf | 1 | 1 | 1.7 | 237,799 | 相符 | 0 |
| 合計 | 10 | 10 | 6/6 相符 | 6/6 相符 | 6/6 相符 | 六次成功 |

兩份房屋稅表單走訪了較舊的混合修訂。純交叉引用串流、ObjStm 命中及衝突優先權另以合成整合測例驗證。六份實檔的頁數基準沿用正式 v1.0.0 紀錄。本輪重新核對該版標籤與 Portable ZIP 的 SHA-256。

```powershell
cargo build --workspace
.\scripts\verify-p1.ps1 -FixtureRoot 'D:\projects\pdfword\pdf-test'
```

實測的 `target/debug/pdfword-cli.exe` 為 652,288 位元組，SHA-256 為 `a9e022703d79ecd1b30ce4cf7ba95f7fda038917db8ec5ef76b911ef0bc1a10e`。執行檔目錄查無 PDFium DLL，LLVM 的 PE 匯入檢查僅列出 Windows 與 MSVC 執行環境。

## P1 品質檢查

| 檢查 | 實際結果 |
|---|---|
| `cargo fmt --all -- --check` | 通過 |
| `cargo check --workspace --all-targets` | 通過 |
| `cargo test --workspace` | 19 項單元測試與 15 項整合測試全部通過。原有 10 項均執行且通過。 |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | 通過 |
| `cargo build --workspace` | 通過 |
| `cargo doc --workspace --no-deps` | 通過 |
| `cargo +1.85.0 check --workspace --all-targets --locked --offline` | Rust 1.85.0 Windows x64 MSVC 實際編譯通過 |
| `cargo +1.85.0 test --workspace --locked --offline` | Rust 1.85.0 實際執行 34 項，全部通過 |
| `zhtw-guard check --strictness default` | 本次原始碼、測試、驗收腳本及更新的文件範圍通過。兩份未修改的歷史規格文件初掃有 9 項既有報告。 |
| CLI 錯誤契約 | 非 PDF 輸入離開碼 1，缺少參數離開碼 2。 |
| CI | 規格 §07 的 P1 無獨立 CI 條件。P0 雙路 CI 與參考 CLI 缺 DLL 驗收仍待另行完成。 |

預設工具鏈為 Rust 1.100.1 Windows x64 MSVC。T01 的混合優先權、增量修訂、世代及釋放項已測。T02 的 P1 部分包含修訂／頁樹／長度循環、畸形及截斷串流、超額及取消。Form 循環隨內容運算子實作驗收。以合成測例核對頁框、旋轉、資源繼承及 UserUnit。P2 的文字、向量圖表、Form 執行和 DOCX 基準尚未驗收。

## 已知限制及稽核

- 以 PDF 結構與屬性可達性為驗收範圍。對頁面內容提供順序片段，保留呼叫端跨片段共用同一讀取狀態的入口。資源字典的子物件、內容運算子及文字的語意留待後續階段。
- 加密檔回傳 Password。外部檔案串流及未支援的必要濾鏡回傳 Unsupported。對已讀取的物件驗證長度和索引，採嚴格模式處理畸形結構。
- Cloudflare Security Audit Skill 的 Full Audit Mode、`quick` profile 已完成四項唯讀來源盤點。官方 coverage 與 findings 驗證器在 Windows Node.js 缺少檔案安全開啟旗標，均離開 1。實際漏洞挖掘 0 輪，最終覆蓋檢查 0 次，稽核未完成。其結果不計入開發測試或安全通過證據。詳見 `C:\Users\max00\security-audit-skill\stardust-sea-pdf\run-1\REPORT.md`。
