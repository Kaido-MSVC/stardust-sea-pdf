# Stardust Sea PDF 開發進度

更新日期 2026-12-12。Rust 2024 workspace 在 Windows x64 MSVC 開發，預設 Rust 1.100.1，宣告 MSRV 1.85。保留既有 BeautifulRust 共用 lints、`clippy.toml` 與自有程式碼的 `forbid(unsafe_code)`。

## P1 最終判定

**NO-GO。P1 技術實作與規格 §07 的本機驗收已通過。依本次指定的完整稽核流程，官方驗證器尚有平台阻擋，整體驗收維持 NO-GO。** 開發停在 P1。實檔、兩套工具鏈及品質檢查的具體結果見 [BASELINE.md](BASELINE.md)。

## 已完成

| 規格 | 實作及模組 |
|---|---|
| SYN-01 | `syntax/object.rs` 解析註解、名稱跳脫、原始位元組字串、數字、布林、null、陣列、字典與間接參照。檢查間接物件標頭及 Length。 |
| SYN-02 | `syntax/xref.rs` 處理傳統表、XRef 串流的 W／Index／Size、同修訂補充串流及 Prev。從新到舊合併，釋放及未定義項目遮蔽舊記錄。 |
| SYN-03 | `syntax/resolver.rs` 延遲讀取有效物件，核對編號、世代、ObjStm 的 N／First 及索引，分別追蹤解析中、解碼中及已完成的物件。 |
| FIL-01 | `filters.rs` 依 Filter 順序對應 DecodeParms，支援 Flate、TIFF 與 PNG 預測器、ASCIIHex、ASCII85 及 RunLength。檢查 zlib 結尾、校驗值、預測器列配置與解碼預算。 |
| DOC-01 | `document.rs` 走訪 Catalog／Pages／Kids，核對 Parent 和 Count，解析繼承的 MediaBox、CropBox、Rotate、Resources 與頁面 UserUnit。提供逐頁、有序的 Contents 片段，供單一內容讀取狀態消費。 |
| CLI 與契約 | `src/bin/pdfword-cli.rs` 沿用 `--inspect <PDF 路徑>`、版本與 startxref 首行及離開碼，新增頁數第二行。保留舊 `syntax::inspect` API。錯誤附階段和代碼，在可取得時附頁碼、物件及位移。 |
| 驗收 | `tests/p1.rs` 含 15 項合成整合測例。詞法與濾鏡新增 9 項單元測試。原有 10 項均通過，總計 34 項。六份基準實檔共 10 頁均符合。 |

## 規格釐清與限制

- 兩份房屋稅 PDF 的混合修訂主表含 `0 0`，補充串流的物件編號等於該串流的 Size，且仍落在主表的 Size 內。混合表支援這種配置，獨立串流仍按其 Size 驗證。兩份遺產稅 PDF 的物件索引指向標頭前的換行。接受單一 LF、CR 或 CRLF，仍需核對緊接的物件編號與世代。
- DOC-01 的 Contents 陣列在本階段已完成連續供應、順序與濾鏡驗證。依同一規格的 OPS-01，運算子、跨串流圖形狀態的實際執行及 Form 留在 P2。現有 Engine／Document／Page 轉換契約保留，P1 結構入口為 `PdfDocument`。
- 預設來源 128 MiB、最多 4,096 頁以及參照深度 64。交叉引用表項、語法值與頁面內容參照各最多 100 萬筆，最多走訪 1,024 個交叉引用表或串流。檢查長度、算術與解碼區塊取消。ObjStm 的解碼快取最多 64 MiB，濾鏡單段輸出最多 64 MiB，累計最多 512 MiB。編碼資料也以 512 MiB 累計計量，涵蓋可能沒有輸出的處理工作。這些上限分別管理特定資源，程序工作集尚未量測。
- 診斷已提供階段、錯誤碼與可取得的頁面、物件和位移。完整 Diagnostic 欄位及 GUI 映射依 P4 整合。規格 §07 把雙路 CI 列在 P0，現階段無獨立 P1 CI 條件。P0 的參考 CLI 缺 DLL 路徑、雙路 CI、每頁診斷與內容摘要維持待辦。
- 新增唯一直接第三方依賴 `flate2 =1.1.10`，僅啟用 Rust 後端，支援分塊 zlib 解壓與結尾檢查。傳遞依賴由 Cargo.lock 固定。以 `cargo tree` 的 features 和 normal,build 檢視、`cargo metadata --locked`、本機套件來源與建置輸出核對。無 Cargo `links`。唯一傳遞 build.rs 來自 crc32fast，查詢 Rust 版本並輸出 cfg，無原生連結指令。檢視 flate2 的原生後端 feature 條件及依賴 SIMD 使用的 CPU feature 分派。未執行傳遞套件全面記憶體安全稽核。著作權與授權條文見 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)。

## 指定的 Quick 稽核

Cloudflare Security Audit Skill 的 Full Audit Mode 採 `quick`，範圍為 P1 CLI、引擎及相依，來源提交 `02845ec`。完成四項唯讀來源盤點。兩支官方驗證器均回報 `OS no-follow and nonblocking input protection is unavailable`，離開碼均為 1。Windows Node.js 缺少 `O_NOFOLLOW` 和 `O_NONBLOCK`，覆蓋帳本驗證前不得開始挖掘。8 項規劃覆蓋單元延後，漏洞挖掘 0 輪，最終覆蓋檢查 0 次。沒有已確認漏洞紀錄，也沒有已完成的漏洞驗證。稽核動態驗證所需的 OS 隔離亦未證實。稽核資料在 `C:\Users\max00\security-audit-skill\stardust-sea-pdf\run-1`。

## 接續位置

先在可執行官方驗證器且符合稽核隔離要求的環境完成 Quick 的一輪挖掘與一次最終覆蓋檢查，依證據重新判定 GO／NO-GO。P1 核准後，從 `PdfDocument::visit_page_contents` 逐頁接入 OPS-01，在第一份空白書表上驗證跨 Contents 的圖形狀態，再接續 TXT-01、基本表格線、表單與相容 DOCX。
