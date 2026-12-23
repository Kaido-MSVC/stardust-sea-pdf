# P2 架構複審報告

2026-12-15。對象為 e99bc0c 的 pdfword-engine 函式庫與根應用程式。參考來源固定為 pdfword v1.0.0（b7f8a55），以 Git 物件唯讀取用。當前參考工作樹 HEAD 為 55da999，src 與標籤比對無差異。兩套專案採 Rust 2024，Stardust Sea PDF 全工作區維持 1.85.0。

**架構 GO，P2 實作 GO，P2 功能 NO-GO。** 採用 R，保留既有版面規則，僅在應用層改接 OOXML。A 為附條件備案。跨平台實跑與逐表核對仍屬 P2 驗收。 [ADR-001](../adr/ADR-001.md) · [鎖定明細](P2-BUILD-MATRIX.md) · [交付順序](P2-ACCEPTANCE.md)

## 來源與邊界

本次沿用已讀的正式規格、P1 基準和交接證據，核對 e99bc0c 新增的判定。以完整原始檔掃描兩個提交的模組、相依與函式，在參考版 43 個 src 檔案中人工細讀相容流程及其接點。GUI、結構輸出、測試與其他旁支以程式化盤點為主，未逐行人工審查。P1 的表單探查及 46 項測試仍適用於原提交。本輪實驗只處理合成資料。

| 所屬 | 最小必要範圍 | 介面及理由 |
|---|---|---|
| 可重用 PDF 核心 | 現有 syntax、filters、buffers、document、幾何、預算與取消。新增 content、font、graphics 的 P2 子集 | 借用輸入並擁有文件索引，按頁交付 Scene、文字群組與中立來源證據。保留繪製順序。核心對外無檔案、DOCX、ODT、GUI、版面模型或 XML／ZIP 型別。 |
| 應用轉接 | 根 src/lib.rs、extract/rust.rs、raw_page.rs、model.rs，以及 extract/compatibility.rs 的文字、路徑、顏色、空白、字型清理與圖區判定 | Scene → RawPage + SourceMap → PageData。RawPage 的座標和索引供現有分析器使用。字型解碼與字寬屬核心，輸出字型替換屬 fonts.rs。保留圖區判定，必要重放未支援即明確失敗。 |
| 應用版面 | layout/mod.rs、blocks、columns、figures、lines、tables、underlines | convert.rs:192、207 依序呼叫 body_size、running_lines、analyze_with、merge_across_pages。依頁序保留受限 PageData，分析完逐步釋放。Scene 不跨頁累積。先用順序迭代，毋須引入 rayon。 |
| 應用寫出與交易 | fonts.rs、writer.rs 的幾何及格式判定，convert.rs:142 的暫存寫出責任，output.rs 的衝突與提交語意，CLI 新增轉換入口 | PageLayout → OOXML → 同目錄唯一暫存檔 → 完成 ZIP、flush、關檔、確認取消 → 提交一次。探查入口保留。應用負責目標衝突與失敗清理。 |
| 後續階段 | imgxform、圖片解碼與重放、analyzer、document_ir、ir_projection、native、ODT、job、settings、scan、Slint 及封裝 | P2 只驗可編輯表單。排除 pdfium 初始化、讀取及舊版下載流程。沒有把舊專案列為路徑相依。 |

## 方案與實測

每組均直接依賴工作區的 pdfword-engine 路徑，使用小型獨立 manifest、resolver 3、共用現有 target。只從標籤讀取 writer、model、fonts 三個檔案做 A／D 實驗。先解析並下載候選套件，再用鎖定版本離線建置。工具為 Windows x64 MSVC、Rust 1.85.0 和 1.100.1。表中數量含探針與核心，分別為鎖定總數及 Windows metadata 解析數。 [各版本、功能、授權及雜湊](P2-BUILD-MATRIX.md)

| 方案 | 實際建置與相容性 | 維護、安全與授權 | 平台、獨立性與成本 |
|---|---|---|---|
| A 降版 docx-rs 0.4.20、image 0.25.9 | 55／53。1.85 原 writer 原樣建置與寫出成功，測例主 XML 與 D 逐位元組一致。 | MIT 與 MIT 或 Apache-2.0。舊版依賴 quick-xml 0.36.2、zip 0.6.6，共 8 筆。上游 0.4.21 已轉 zip 8 系列。 | Windows 已跑，Linux 解析成功。應用相依會合併 flate2 功能。重用率最高，短期成本低，長期維護舊依賴與預設圖片編解碼器負擔高。附條件備用。 |
| B 替換為 docx-rust 0.1.11 | 38／35。1.85 成功生成單格表格，特殊字元可還原。未建立複雜合併與分節等效證據。 | MIT。引入 hard-xml、衍生巨集與 zip 4.6.1，6 筆。0.1 系列需追蹤 API 演進。 | Windows 已跑，Linux 解析成功。核心程式獨立，但合併 zlib-rs。需重接整套格式物件，成本中高，缺少可抵銷改寫的相容優勢。 |
| C quick-xml 0.41.0、zip 7.3.0 | 15／15。1.85 成功寫出最小合併表格。zip 關閉預設功能，採 Stored。 | 兩者 MIT。zip 7.4 起的 MSRV 已提高，7.3 有 8 筆。 | Windows 已跑，Linux 解析成功。保留引擎功能樹。需維護 OOXML 子集，與 R 相同，舊 ZIP 分支增加維護成本。 |
| R 同一 XML 方案改用 rawzip 0.5.3 | 11／11。1.85 生成三部件 DOCX，欄寬、合併、列高、底色與文字測例通過。 | 兩者 MIT，新增傳遞相依 memchr 2.8.4 可選 MIT。零命中。rawzip 無傳遞相依且禁止 unsafe，仍在 0.x，固定版本並以封裝測例管理更新。 | Windows 已跑，Linux 解析成功。核心沿用原 flate2 功能。成本集中於必要標記及測例，重用既有版面分析和通用 XML／ZIP 實作。首選。 |
| D 核心 1.85，應用提高 | 59／58。原 docx-rs 0.4.22、image 0.25.10、zip 8.6.0 組合在 1.85 離開 101。應用宣告 1.88 後同鎖定檔下 1.85 單獨建核心成功，1.100.1 建置應用及寫出成功。 | MIT、MIT 或 Apache-2.0。zip 8.6 有 8 筆。原版寫出器易重用，但需分開驗證最低版本和共用鎖定檔。 | Windows 已跑，Linux 解析成功。核心宣告獨立，整體建置會合併 zlib-rs。兩條工具鏈及 CI 成本較高。 |
| E 整體提高 | 產品相依與 D 相同，沿用同一圖的 1.85 失敗與 1.100.1 完整建置結果。未改核心 manifest。 | 授權、8 筆通報與 D 相同。可少改 writer 和 let-chain，升級本身無法消除通報。 | Windows 較新工具鏈已跑，Linux 解析成功。所有核心使用者一併承擔新門檻，無核心功能需求支持。拒絕。 |

D／E 未實跑 Rust 1.88.0。現機沒有該工具鏈，1.100.1 成功僅證明該版本。Linux 採 cargo tree 指定 x86_64-unknown-linux-gnu，尚待 Ubuntu 實際編譯。所有鎖定圖的 Windows metadata 未見 links。D／E 的測試取自最小圖，未把參考版整份 GUI 鎖定檔當成新專案依賴。 [Rust 1.88 語法](https://blog.rust-lang.org/2025/06/26/Rust-1.88.0/) · [zip 8.6](https://docs.rs/crate/zip/8.6.0/source/Cargo.toml) · [image 0.25.10](https://docs.rs/crate/image/0.25.10/source/Cargo.toml)

### 測例、維護及限制

- A、D 以 595×842 pt 的 PageLayout 餵入原 write_docx。兩欄 100／150 pt、兩列各 20 pt，兩列均跨兩欄，首列啟動垂直合併，第二列延續，底色 AABBCC，文字「稅額 & <A>」。A、D 的 word/document.xml SHA-256 均為 6153b3c745fcb8d2c6cfadd241028cf43408545eb6d6b669fa5b875ad44d9ddd。
- C、R 以相同表格值產生固定測例，僅有 [Content_Types].xml、_rels/.rels 與 word/document.xml。使用 quick-xml 的 BytesText 處理動態文字，ZIP Stored 寫出。獨立用 Python zipfile 驗 CRC，ElementTree 解析所有 XML 和關聯檔，核對 fixed、2000／3000 twip、400 atLeast、gridSpan=2、vMerge restart／continue、底色及還原文字。B 只測單格與文字。沒有執行 Office、完整結構描述驗證、PDF 轉換或肉眼視覺比對。 [docx-rust API](https://docs.rs/docx-rust/0.1.11/docx_rust/) · [rawzip](https://github.com/nickbabcock/rawzip)
- cargo-audit 0.22.2 使用本機 RustSec 2aa72f01（2026-12-14），1,643 筆。A 的兩筆 XML 通報涉及讀取，ZIP 通報集中於讀取、解碼及解壓。此處只從內部模型生成固定部件。掃描命中數代表鎖定相依的通報，尚無產品可達性判定。保留嚴格掃描，未設定忽略。R 的零命中僅涵蓋該快照。 [RustSec XML 通報](https://rustsec.org/advisories/RUSTSEC-2026-0194.html)
- 依本機授權規則核對套件層 metadata 與發行檔。R 的所有第三方套件有授權檔，既有 P1 六套件外僅新增三項。A 的 zune-core、zune-jpeg，B 的 convert_case，D 的 docx-rs 在套件根目錄未找到慣用名稱的授權檔。各備選另須保留適用的 Unicode、BSD 及 Zlib 等聲明。正式整合須逐件補齊著作權、授權、資產與 notices，檢查新相依內 unsafe 的用途及實際編譯路徑。本次僅評選，沒有散布第三方套件。
- 實驗路徑為 target/p2-review 下的 A、B、C、D、R。鎖定檔和探針留在本機可重建區，追蹤明細保留版本與雜湊。重現時進入各目錄，共用工作區 target，執行 cargo +1.85.0 run --locked --offline，D 的應用改用 stable。再執行 cargo audit --no-fetch --stale --deny warnings。探針未使用的模型項目有警告，正式候選仍須嚴格 Clippy。

## 接點複審

1. **必要修正，來源可追溯性。** document.rs:180 的回呼只傳位元組，lib.rs:82 的 Source 卻要求物件與世代。依 §04.2 增加內部可失敗走訪，概念簽章為 `FnMut(ObjectRef, &[u8]) -> Result<()>`。原公開入口包裝此路徑。解譯器與資源解析器分借文件狀態，避免回呼重借整份文件。以分段語彙及同一 Form 重複呼叫驗證來源。
2. **必要修正，避免靜默遺失。** 參考 extract/compatibility.rs:25、31、55、73 會以 filter_map、Option 或 continue 處理失敗。依 §03–05 將投影改成 `Result<PageData, ExtractError>`，先驗證映射、幾何與必要資源。遇到未支援的必要圖像、裁切或重放回傳 Unsupported。合成測例須證明沒有部分文件提交。
3. **必要修正，輸出平台邊界。** 參考 output.rs:241 直接以 unsafe 呼叫 MoveFileExW。保留提交契約，根套件透過安全 API 完成同磁碟區無覆寫提交。依 §05 先驗證同目錄 hard_link 及暫存清理，檔案系統不支援時回報可處理錯誤，避免先刪除目標。連結成功後清理失敗須保留已提交狀態。
4. **保留的設計。** lib.rs:117 既有 scalar_index 可沿用。參考 writer.rs:51、134、244 已區分分節、邊界與表格尺度。保留這些計算和 checked_add 跨欄驗證，僅替換序列化。另將 layout/blocks.rs:28 與相容投影的 let-chain 展開成 1.85 可編譯的巢狀判斷。
