# P2 正式候選驗收與 DOCX 封裝複審

## 2026-12-15 最終判定

**P2 PASS／GO。** 正式受測產品提交 `9b18f8538d2785512e40c65b21619405316888e6`。Windows MSVC 1.85.0、stable 1.100.1 與 Ubuntu 24.04.5 x64 離線回歸各 102/102。Word 16.0、Writer 26.8.3.1 各 6/6 開啟、編輯、另存及重開。兩項阻塞均已解除。房屋稅兩處地址由局部欄群保留行政區、道路與門牌順序，中英並列書表的英文延期片語保持連續。重新核對贈與稅選項與證號，表格結構不變。ADR-001 無須變更。 [最終驗收與證據](P2-FINAL-REPORT.md)

## 歷史判定（以下為本輪修正前的結果）

## 2026-12-15 續驗結論

**P2-5 NO-GO，P3 未放行。** 已解除先前的封裝阻塞。自 `952b8ab` 接續，`74c8278` 改用 Deflate，`17a100d` 修正基線順序，`0c0c6c7` 修正稅籍編號格線與欄名順序。六份正式輸出在 Word 和 Writer 均可編輯、另存與重開。兩份房屋稅表恢復 12 格。填寫範例的跨列地址與中英並列表單的閱讀順序尚未達標。詳見[最終驗收報告](P2-FINAL-REPORT.md)及[修訂決策](../adr/ADR-001.md)。

## 以下為截至 952b8ab 的歷史紀錄

2026-12-15。實作驗收候選為 `cf12aa6`，產品來源與 `eff1131` 相同。**P2 功能 NO-GO，依使用者指示暫停。** 正式產品 DOCX 無法在 LibreOffice Writer 開啟，目前停在 P2-5。P1 PASS／GO 仍有原驗收證據。

## 需要複審的架構衝突

ADR-001 固定應用層使用 quick-xml 0.41.0、rawzip 0.5.3 及 Stored。實作的 `src/writer.rs` 使用 rawzip 的串流 API，實際輸出每個部件的壓縮方法為 0、通用旗標 bit 3 設定，且 CRC 與長度寫在部件之後的資料描述子。LibreOffice Writer 26.8.3.1 無法載入這條路徑生成的 DOCX。Windows Microsoft Word 16.0 能開啟、編輯、另存並重新開啟六份原始候選輸出。

在同一份中英並列書表上，隔離 [封裝格式](../adr/ADR-001.md) 的變因。Writer 環境為官方 26.8.3 MSI 的本機管理映像，取得檔案已核對官方下載中繼資料的 SHA-256。測試使用獨立設定檔。

| 對照 | Writer 26.8.3.1 實測 |
|---|---|
| 純文字控制檔 | 可轉為 ODT，確認 Writer 環境可用 |
| 六份原產品 DOCX，Stored 串流資料描述子 | 0/6 可開啟，六次回報來源無法載入，沒有產生 ODT |
| 原 ZIP 只補正 DOS 日期 | 無法開啟 |
| 原 ZIP 補正標頭 CRC、大小與旗標，保留描述子位元組 | 無法開啟 |
| 補正標頭後移除描述子、同步更新目錄位移，保留所有 XML | 可開啟並轉為 ODT |
| 保留相同五個部件與內容，改用標頭含大小的 Stored ZIP | 可開啟並轉為 ODT |
| 六份診斷檔保留原始 XML，改用含資料描述子的 Deflate ZIP | 6/6 實際開啟、插入驗收文字、另存並重開。表格數一致，離開碼 0 |

故障已重現，限定在測得的 Writer 版本與這組封裝。所有診斷檔均由本機測試工具額外產生，未併入產品或作為候選通過的證據。rawzip 0.5.3 的公開串流寫出 API 對檔案會使用資料描述子，目前的 API 路徑無法直接產生對照實驗中的 Stored 標頭形式。 [rawzip 文件](https://docs.rs/rawzip/0.5.3/rawzip/) · [LibreOffice 程式啟動參數](https://help.libreoffice.org/latest/sid/text/shared/guide/start_parameters.html)

**待複審選項。** 優先評估調整 ADR 的 Stored 要求，保留 quick-xml 與 rawzip 既有版本，將候選所用的純 Rust flate2 1.1.10 加入根應用層的直接依賴，用於 Deflate 串流。需另外限制未壓縮部件與壓縮封裝大小，並證明 Windows、Ubuntu、Rust 1.85、Word、Writer 和欄位驗收。若須保留 Stored，評估具備可預先提供 CRC 與大小的成熟 ZIP 寫出 API，重新驗證鎖定、授權及風險。未選定替代方案，產品封裝維持 ADR-001。

## 實作及平台驗收

| 階段 | 證據 | 結果 |
|---|---|---|
| P2-1 | `b4e6dc6`，共用預算、前瞻計數、來源走訪及既有 P1 測試 | Windows 49 項通過，原六檔讀取 6/6、10 頁 |
| P2-2 | `2301677`，OPS、TXT、基本路徑、含來源的 Scene、CMap 與 Form | MSRV 51 項通過，基準 Scene 6/6、10 頁，基準字形皆有映射與字框 |
| P2-3 | `8f75209`，RawPage 及雙檢視、相容演算法、基準版面 | Windows 88 項通過，6/6、10 頁，基準表格數一致 |
| P2-4 | `eff1131`，Release CLI、安全提交及鎖定封裝 | Windows 89 項，實寫 6/6，ZIP CRC、五部件 XML 與關聯均可解析 |
| P2-5 | 同候選，Windows 及辦公軟體驗收 | Word 6/6 編輯重開，Writer 產品格式不相容，P2 NO-GO |

Windows x64 MSVC 的 Rust 1.100.1 與 1.85.0 均通過 89 項，其中 38 項應用單元、26 項核心單元、25 項核心整合。格式、全目標全功能嚴格 Clippy、文件、Release 建置、六份真實 PDF 的 P1 結構讀取及 Release PE 匯入比對均通過。Ubuntu 24.04.5 LTS x64 已在無網路介面的本機 QEMU 啟動；前兩次停在離線工具鏈準備，最後一次診斷因暫停指示停止。尚未取得測試輸出及客體離開碼，Ubuntu 離線回歸待驗證。

發行候選使用 `quick-xml 0.41.0`、`rawzip 0.5.3`、`memchr 2.8.4` 與原有 `flate2 1.1.10` 純 Rust 功能。鎖定檔 SHA-256 為 `9ee6a749f3f30bff1f19ded999e6f27ff7360a1cfdb2006acaadafa8f57bf1239`。Release CLI SHA-256 為 `de37497a7e6ed52b75d6b08ef66fc42039b5f1b81e732a4e7492134da0895f84`。以凍結提交重新建置的六份 DOCX 與 Word／Writer 初次受測檔逐位元組相同。核心依賴樹維持原 Rust 解壓縮路徑，PE 匯入沒有 PDFium。核對九項鎖定第三方套件的 metadata，未宣告原生 `links`。新增三項均可依 MIT 使用，著作權及條文已更新至 THIRD-PARTY-NOTICES.md。參考版版面模組保留 MIT 授權。

### 實檔與欄位證據

| 基準順序 | PDF 頁數 | DOCX 表格 | DOCX 位元組 | Word 開啟、編輯、重開 |
|---|---:|---:|---:|---|
| 填表範例（贈與稅） | 1 | 1 | 24,582 | PASS |
| 減免房屋稅申報書（填寫範例） | 2 | 3 | 46,129 | PASS |
| 減免房屋稅申報書（空白書表） | 2 | 3 | 34,588 | PASS |
| 空白書表（中英並列） | 1 | 1 | 34,588 | PASS |
| 遺產稅延期申報申請書（中英文併列） | 3 | 3 | 55,496 | PASS |
| 遺產稅案件委任書（中英併列） | 1 | 0 | 25,018 | PASS |

輸出採相容流式分頁。此處頁數為輸入 PDF 頁數，Word 另存副本的頁數受排版引擎與編輯測例影響。已核對代表性欄名、遺產延期表的 38 個跨欄標記及 12 個垂直合併標記。對十頁做 RawPage 至同頁 PageLayout 的 ASCII 數字重數比較，來源合計 213 次，逐頁逐字的重數均未減少。其他非空白字元重數比對發現遺產稅案件委任書第 1 頁少一個 U+002D，是否為正常的斷字還原仍待核實。**完整關鍵值、實際格位與閱讀順序的逐項標註仍待驗證。** 重數無法證明順序及欄位關聯，候選仍維持 NO-GO。

### 安全驗收

- 來源防禦性檢查覆蓋取消、指令、堆疊、Form 循環、CMap 展開、字形、受管緩衝區、暫存及無覆寫提交。XML 動態內容使用合法字元驗證與函式庫跳脫。輸出只使用固定 OPC 部件名稱。以測試證實同名不覆寫、無效 XML 和取消不提交。此輪檢查未確認新增安全漏洞。
- cargo-audit 0.22.2 使用 RustSec `2aa72f01`、1,643 筆通報及完整產品鎖定檔，11 套件、零命中。
- Windows MSVC 的 cargo-fuzz 及 AddressSanitizer 走既有 `open_document` 目標，改為實際呼叫 `read_scene`。91 秒完成 541,597 次執行，離開碼 0，峰值 RSS 436 MiB。以 PE 匯入表確認測試執行檔連結 ASan 執行環境。模糊測試範圍為 PDF 引擎與合成語料。
- `zhtw-guard` 檢出三筆沿用的原始簡體字型名稱，皆是輸入識別別名，保留來源名稱。輸出與程式說明仍用台灣繁體中文。
- 依既有專案規格，正式 Cloudflare Full Audit quick 為選用項目。本次以防禦性檢查與實測為證據，未執行獨立正式 Quick。產品範圍未涉及 P3 圖片、任意路徑裁切重放或進階字型光柵化。

### 本機證據

| 日誌 | SHA-256 |
|---|---|
| `target/p2-local-validation/writer-product-all.log` | `c0aa03678dd1d2b6a120eb8456b768e418159cfe85ee58f450bbe1b297f6eeb2` |
| `target/p2-local-validation/diagnostic-deflate-writer.log` | `6c61b9d4e33eff27c3f33fa097b824a9d725f6103f20fa14d04fc276843ce1ed` |
| `target/p2-fuzz-scene.log` | `a0c0c43db624dde77c01c87d46bc58404b06b9834ad75d065d8a1e758191f194` |

六份輸出、另存副本、工具管理映像及 VM 均留在本機忽略目錄 `target`。提交只收錄程式與文字驗收證據。原始資料及輸出皆未上傳。
