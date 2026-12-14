# Stardust Sea PDF P2 架構分析與驗收紀錄

2026-12-15，**架構 GO，P2 實作 GO，P2 功能 NO-GO。** [ADR-001](ADR-001.md) 取代 e99bc0c 的待複審判定。 [複審報告](P2-ARCHITECTURE.md) · [建置明細](P2-BUILD-MATRIX.md)

## 後續 Codex 實作順序

P2-3 相容版面以 `cargo run --offline --locked --example verify_layout -- D:/projects/pdfword/pdf-test` 通過 6/6、10 頁，表格數符合歷史基準。原版版面合成測例覆蓋欄位、格位、表格合併與閱讀次序，另驗證兩種座標及來源群組。完整人工關鍵欄位與 Word／Writer 編輯驗收仍屬 P2-5。

P2-2 Windows 基準解譯通過。新增跨串流 TJ、非 BMP、連字、來源、路徑順序與 Form 配額、循環及狀態恢復整合測試。Rust 1.85.0 離線測試 51 項通過，嚴格 Clippy 通過。`cargo run --offline --locked -p pdfword-engine --example verify_scene -- D:/projects/pdfword/pdf-test` 實際解譯 6/6、10 頁。各頁文字群組依序為 457、797、746、750、746、1,221、946、1,740、713、1,136，無缺映射及缺字框。此結果只涵蓋基準 Scene 和合成測例。非矩形裁切、垂直書寫、未支援的預定義 CMap 及進階字型仍由解譯器明確回報；差異字名支援常用與 Unicode 命名。P2-3 尚需驗證閱讀順序、可見性及表格。

P2-1 Windows 回歸通過。49 項含既有 46 項及共用串流、前瞻計數、可失敗走訪三項新測試。兩個工具鏈均使用 `cargo test --workspace --offline --locked`（MSRV 以 `cargo +1.85.0` 執行）。`cargo clippy --workspace --all-targets --all-features --offline --locked -- -D warnings` 通過。P1 CLI 讀取證據以 `scripts/verify-p1.ps1` 核對六份實檔的雜湊、版本、startxref 及共 10 頁。P2-5 的 Ubuntu 及 DOCX 驗收待執行。

每步各自提交，保留正常入口與既有 46 項回歸。依下列順序完成，遇到必要能力跨階段時記錄阻塞。

1. **計數與入口。** 先為共用串流和失敗前瞻建立回歸，再修正計數。可對已知多次使用的內容參照保留受管解碼快取，最後一次消費後釋放。實際重新解碼仍受工作量上限約束。保留 visit_page_contents，抽出共用的可失敗走訪，提供物件識別、位移、取消和單一文件預算。以跨片段運算元、字串與 q/Q 測試。
2. **Scene 與表單解譯。** 依下表 1–5 實作。先合成測例再唯讀檢查空白書表。Form 深度 32、圖形堆疊 256、每頁 200 萬指令和 50 萬事件，展開不重置。每 1,024 個運算子及原解碼區塊查取消。記錄每頁必要能力，遇到未支援內容明確失敗。
3. **應用轉接及版面。** 按複審報告的最小清單移植。以 T03 驗證兩投影，匹配基線 P95 ≤ 0.5 pt，超過 1 pt 逐筆查核，列出未匹配數。以 T04 查字形與來源。先凍結六檔人工欄位清單，逐頁標註欄名、值、格位、合併及閱讀順序，私人正文留在本機。
4. **寫出與提交。** 根套件接入 ADR 首選，核對鎖定圖、授權、建置腳本、unsafe、原生連結與 notices。把合成測例改為從 PageLayout 動態寫出，加入樣式、字型、分節、相鄰表格、空段、特殊字元與同名輸出失敗測例。驗證 CRC、關聯、XML、可編輯性及取消清理。先跑通一份空白書表，再擴至其餘五份。
5. **候選驗收。** 固定候選提交，依規格 §07 十項逐項記錄。Windows 執行 fmt、全目標 check、嚴格 Clippy、test、doc、Release、1.85.0 check/test 及 audit，對新增解析路徑執行 cargo-fuzz 與 ASan。Windows 和 Ubuntu x64 都執行 cargo test --workspace --locked --offline。驗證無 PDFium、6/6 共 10 頁、關鍵欄位零錯漏及可編輯性，記錄版本、日誌與未覆蓋範圍。任何必要項未驗證均維持功能 NO-GO。

## P1 交接查核

- 啟動時 `main` 的 HEAD 為 `93906dda3ca9608f5905b6f8a9329d83a1a24f10`，工作樹乾淨，沒有設定 Git 遠端。與 P1 候選版 `b924744` 相比，僅三份驗收文件有差異。產品程式、測試、相依鎖定及驗收腳本與候選版相同。
- P1 最終為 PASS／GO。舊 NO-GO 指向 2026-12-12 當時未完成的正式 Quick 或候選版跨平台驗收。依 12 月 12 日生效的專案政策，正式 Quick 為選用項目。12 月 13 日在候選版補齊 Ubuntu 離線回歸，原始日誌列出 25 項單元、21 項整合及 `P1_UBUNTU_EXIT=0`。日誌 SHA-256 為 `692a7ccb24f99bfa97d1d3ba8432dfca1ae2130c35d9e5da32412c213cdbfe29`，與交接報告一致。 [最終驗收](BASELINE.md) · [P1 交接報告](../Stardust%20Sea%20PDF%20-%20P1%20交接/P1%20清理與階段交接報告.md)
- 現有 workspace 使用 Rust 2024 Edition，MSRV 1.85.0。Windows x64 MSVC 目前預設 Rust 1.100.1，已安裝 1.85.0、cargo-audit 0.22.2 及 cargo-fuzz 0.13.2。唯一直接第三方產品相依為純 Rust 後端的 `flate2 1.1.10`，根套件只依賴本機引擎。兩個自有入口均宣告 `forbid(unsafe_code)`。

## e99bc0c 的歷史阻塞與提案

規格 §02、§04 與 §08 指定在根套件保留應用模組，由自研引擎提供頁面事件，經既有 `RawPage → compatibility::project → layout → writer` 完成可編輯 DOCX。在 P1 放行提交的 Git 樹，根套件的 `src/` 只有 `bin/pdfword-cli.rs`，唯一功能是 `--inspect`。`RawPage`、相容投影、版面分析、writer 與輸出提交機制在唯讀參考專案的 v1.0.0（`b7f8a55`）。這些是 P2 需要新增的應用層能力。

參考版 `src/writer.rs` 使用 `docx-rs 0.4.22`。該版本的套件清單直接依賴 `zip 8.6.0`，而 `zip 8.6.0` 要求 Rust 1.88。相容投影與 `RawPage` 直接使用 `image::DynamicImage`，參考版固定的 `image 0.25.10` 也要求 Rust 1.88。相容投影和版面原始碼另有 let-chain 語法，移植時須改寫為 Rust 1.85 可編譯的寫法。Context7 的 `docx-rs` 索引只回傳 0.4.21，0.4.22 的相依版本改以本機 registry 發行清單核對。 [zip 8.6.0 發行清單](https://docs.rs/crate/zip/8.6.0/source/Cargo.toml) · [image 0.25.10 發行清單](https://docs.rs/crate/image/0.25.10/source/Cargo.toml) · [Rust 1.88 語法](https://blog.rust-lang.org/2025/06/26/Rust-1.88.0/)

複審建議優先保留參考版的 RawPage 契約、相容投影與表格判定，將寫出器及封裝相依留在應用層。先驗證一條符合 Rust 1.85.0 的 DOCX 相依路徑，核對授權後，以第一份空白書表確認欄名、編輯性、表格合併、閱讀順序與單次提交。若舊 writer API 無法在合格版本下保留，複審範圍應包含以現有 `PageLayout` 為入口的寫出器改接及等效驗收。此輪未選定相依版本或新增寫出器。

規格 §03 把圖片和點陣重放分配至 P3／P4，P2 同時要求六份實檔完整通過。P2 實作應查明各頁實際使用的資源與運算子。若必需的可見內容需要 P3 能力，應記錄頁碼、物件及所需能力，交由複審釐清階段邊界。現有 P1 探查與歷史 DOCX 表格數都無法證明此條件已滿足。

## P2 實作與驗收清單

| 順序與依據 | 實作與通過條件 | 狀態 |
|---|---|---|
| 1 · §03 OPS-01 | 由 `PdfDocument::visit_page_contents` 的既有解碼次序接入解譯，跨片段保留圖形狀態；保留物件來源及位移。未知且影響可見內容的運算子回報 `Unsupported`。 | 待實作。現有回呼只提供位元組片段，未執行運算子。 |
| 2 · §03、§04.1 圖形與文字狀態 | 驗證 `q/Q/cm`、文字與行矩陣組合、`UserUnit`、非零裁切框、四向旋轉、四角轉換及有限值檢查。依 T03 比對 Original 與 Compatibility 座標。 | 待實作與驗證。 |
| 3 · §03 TXT-01、TXT-02、§04.2 | 支援指定文字運算子及 Simple Font、Type0/CID 橫排、簡單字型及 CID 字寬、編碼差異、Identity-H、ToUnicode。驗證 CMap 的 codespace、bfchar、bfrange、代理對、連字與循環／深度，記錄其餘 TXT-02 能力的適用階段。對繁中、組合字、非 BMP、空白及缺映射驗證來源與字寬守恆。 | 待實作與驗證。 |
| 4 · §03 OPS-01 基本路徑 | 支援規格列出的路徑建構、描邊、填色、色彩和路徑結束；`W/W*` 在結束路徑時生效。測試表格線、曲線、填色規則和裁切。 | 待實作與驗證。 |
| 5 · §03 OPS-01 Form | 驗證局部矩陣、BBox、資源範圍及父狀態恢復。覆蓋巢狀 Form、循環、共用 Form 多次放置、深度與頁面共用預算。 | 待實作與驗證。 |
| 6 · §02、§04 RawPage | 同一份 Scene 保留繪製順序。兩種座標投影共用可追溯字形來源，RawGlyph 索引等於向量下標，連字群組對應總位移。引擎維持 PDF 與外層輸出相依方向。 | 架構已放行，待產品實作。 |
| 7 · §07、§08 相容 DOCX | 用第一份空白書表跑通後擴至其餘五份。逐頁核對 6/6、10 頁，人工查核欄名、日期、金額、格位、合併、閱讀順序及可編輯性。先固定核對資料，表格數作輔助。錯誤或取消保留原目標，並檢查無殘檔。 | 架構已放行，待產品實作。 |
| 8 · §05、P1 遺留計數 | 測試同一內容物件共用於多頁及重複讀取。避免重複扣除文件解碼配額，同時維持處理工作及存活緩衝區的界限。語法前瞻須驗證成功參照、失敗回溯、註解、數字陣列與取消。 | 待實作與驗證。 |
| 9 · P1 預測器追蹤 | 依現有量測與 P2 實際負載決定。P1 的最差單條 64 MiB 量測約 1.9 秒，且可取消。 | 依既有證據暫留原實作，P2 熱點待實測。 |

## e99bc0c 開發前基線與剩餘風險

| 項目 | 結果 |
|---|---|
| Windows 開發前建置 | `cargo build --workspace --locked --offline` 通過，來源為 `93906dd`。 |
| 六份 PDF 開發前讀取 | `scripts/verify-p1.ps1` 以本機 CLI 唯讀通過 6/6、10 頁。SHA-256、版本、`startxref`、頁數全部相符，六次離開碼均為 0。頁數依序為 1、2、2、1、3、1。 |
| P1 回歸 | 既有 Windows、Ubuntu、MSRV、Clippy、產品相依掃描與 ASan 證據依 P1 放行提交保留。 |
| P2 防禦性審查、Clippy、cargo-audit、MSRV、cargo-fuzz 與 ASan | 待 P2 候選版。新解譯器須驗證指令、圖形堆疊、事件、字元展開、Form 遞迴與受管緩衝區上限，以及異常輸入、取消與錯誤。 |
| P2 跨平台離線回歸 | Windows x64 MSVC 與 Ubuntu x64 待候選版。現機未安裝 WSL 發行版。以 P1 已採用的本機隔離方式評估 Ubuntu，交付須有客體測試輸出及離開碼。 |
| Cloudflare Full Audit `quick` | 要求的 profile 為 `quick`。本次沒有 P2 稽核候選，尚未啟動正式流程。歷史 P1 正式 Quick 未完成。P2 漏洞挖掘 0 輪，最終覆蓋檢查 0 次，P2 解譯器與應用層尚無覆蓋或確認漏洞紀錄。 |
| 關鍵欄位與 DOCX | 轉換 0/6，10 頁關鍵欄位均待核對。真實 PDF 讀取結果只用於 P1 入口基線。 |

尚未驗證的主要風險包括參考版表格格位與閱讀順序能否保留、必要可見資源是否落在 P2 範圍、寫出相依的 MSRV 與授權、以及大頁面的資源上限。此次只新增架構分析、實作清單及驗收紀錄，未產生 P2 產品候選。
