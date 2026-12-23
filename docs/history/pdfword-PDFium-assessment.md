# pdfword｜PDFium 替換評估與自研引擎規格草案

2026-12-12 · Windows x64 · 決策版 0.1 · 評估範圍 D:\projects\pdfword

## 1　決策摘要

**建議核准自研原型，暫緩正式移除 PDFium。** 第一個里程碑是讓自研 Rust 引擎獨立讀完現有 6 份稅務表單，沿用相容 DOCX 寫出，逐格核對中文字、數字和位置。先證明最常用的輸出能保住，再投入完整圖片與局部渲染。原型階段維持 v1.0.0 正式行為。

本案將「自研」定義為團隊掌握 PDF 語法解析、物件解析、內容指令、文字映射、圖形狀態、頁面資料契約與降級決策。允許使用已審核的通用解壓、字型、影像解碼及 2D 點陣化元件。正式執行時不依賴另一套完整 PDF 引擎。若要求所有解碼器及字型光柵化也從零實作，須另立範圍，以下估算不適用。

| 決策 | 評估 |
|---|---|
| 保留既有分析與輸出 | 可行。已有 RawPage、Document IR、版面分析和兩套寫出路徑。 |
| 直接換掉擷取模組 | 不建議。相容模式需要頁面渲染，字形順序與合成空白也有隱含相依。 |
| 改用 Hayro 作正式核心 | 不符合上述自研邊界。可作獨立比對，無須列入第一階段依賴。 |
| 同時提高原生結構頁比例 | 另案處理。固定分析器與寫出端才能定位差異。 |

## 2　基準與本次實測

工作樹位於 master，HEAD 為 55da999，有既存未提交變更。以本機 v1.0.0 標籤 b7f8a55b179f7f59e67211d2ffc89e226b4a373b 比對，src 與 Cargo.toml 無差異。使用 dist 內 Portable ZIP，SHA-256 與隨附清單相符，為 35ff47b708dd5b53fe88a714a2804c66c524d1b3fe7660fc7583cd75f523a150。內含 pdfium.dll 8,073,216 bytes，此數值不能直接當作改版後的淨瘦身量。

以解壓後 CLI 對 pdf-test 各執行一次預設 DOCX、DOCX --analyzer、ODT。每次均回傳 0。18 份成品的 ZIP CRC 與 XML、rels 語法檢查通過。以下時間是 CLI 自報單次轉換值，四捨五入至毫秒，未含啟動，不作效能承諾。

| 來源 PDF（省略副檔名） | 頁 | 預設 DOCX ms | 結構 DOCX ms | ODT ms | 各模式表格元素數 |
|---|---:|---:|---:|---:|---:|
| 填表範例(贈與稅) | 1 | 28 | 16 | 16 | 1 |
| 減免房屋稅申報書(填寫範例) | 2 | 104 | 109 | 111 | 3 |
| 減免房屋稅申報書(空白書表) | 2 | 60 | 106 | 111 | 3 |
| 空白書表(中英並列) | 1 | 12 | 19 | 20 | 1 |
| 遺產稅延期申報申請書(中英文併列) | 3 | 109 | 204 | 207 | 3 |
| 遺產稅案件委任書(中英併列) | 1 | 18 | 30 | 32 | 0 |
| 合計 | 10 | 331 | 484 | 497 | 11 |

- 兩種進階輸出各為完整結構 0、局部結構 0、相容降級 10 頁。CLI 診斷包括方向及圖像證據不足、閱讀順序未確認、複雜表單。6 對 DOCX 的 word/document.xml 逐位元組相同。這批樣本無法驗證原生結構成功分支。
- 遞迴統計主文件的 w:tbl 或 table:table。元素數一致仍可能有錯格、缺字或分頁差異。三種模式均未發現 word/media/ 或 Pictures/ 下的媒體檔，需另外補圖像樣本。
- 原檔標頭有兩份 PDF 1.6、四份 1.7。直接掃描可見標記，六份均見 FlateDecode、ToUnicode，四份見 Type0、Identity-H，兩份房屋稅表單見 ObjStm、XRef。標記掃描未解析壓縮內容或可達性，只用於排序開發優先級。
- 歷史資料另計。docs/PHASE-7.1-OUTPUT-QUALITY-REPORT.md 記錄 11 份 15 頁中各有 2 頁完整結構、13 頁相容。docs/PHASE-8-REGRESSION-REPORT.md 記錄 10,571 筆字形來源、120 頁串流與 42 組封裝比對。未核對樣本重疊，不能相加。本次未重建、重跑完整 Rust 測試、Office 編輯或 MSI 驗收，亦未實作新引擎。

## 3　程式相依與保留範圍

| 位置（相對專案根目錄） | 現況與遷移要求 |
|---|---|
| Cargo.toml、src/extract/pdfium.rs:39–144 | pdfium-render 0.9.5、pdfium_8125、OnceLock、互斥鎖及 DLL 綁定。將引擎生命週期縮至單份文件，先保留舊後端做基準。 |
| src/extract.rs:80–147 | Docx 與 Original 有不同圖片策略，保留兩種請求。路徑入口與 bytes 入口共用讀取限制。 |
| src/extract/compatibility.rs:31–59、239 起 | 偵測向量區域後以兩倍頁寬請求渲染，再裁圖並移除區內字形。缺少渲染時不得默默漏圖，裁圖成功前不得刪字。 |
| src/raw_page.rs、src/ir_projection/raw.rs | 目前每個 RawGlyph 只有單一 u32，文字索引與路徑、圖片次序分離。新增來源對照與繪製次序，保留既有消費介面。 |
| src/convert.rs:90–120、227 起 | 預設 DOCX 直接走相容路徑。其餘先 probe，可能重讀相容版面，結構寫出失敗也可能重試。須區分解析錯誤與版面降級。 |
| src/layout、src/analyzer、src/document_ir、src/native、src/writer.rs、src/output.rs | 第一階段固定版面判斷、跨頁、IR 驗證、寫出及暫存提交邏輯。沿用 GUI 與 CLI 的工作流程。 |
| src/main.rs:74、467、src/cli.rs、src/bin/pdfword-cli.rs | 同步替換初始化、缺 DLL 提示、關於頁與 CLI 目錄參數。測試版選擇後端，正式版只提供自研後端。 |

歷史選型見 docs/PHASE-0.1-FINAL-REPORT.md。PDF Oxide 0.3.78 與 pdfplumber-rs 0.4.1 當時未通過，Hayro 0.10.0 仍待 Type 3、重疊字元、遮罩與完整輸出驗證。以上僅描述歷史版本。

## 4　目標架構與資料契約

輸入仍依 [PDF Association 規格與勘誤索引](https://pdfa.org/resource/pdf-specification-archive/) 的 ISO 32000 系列解讀。首版鎖定實測 PDF 1.6／1.7 子集，逐項公告支援能力。內部規格版本獨立於 PDF 版本。

| 建議模組 | 責任與不變條件 |
|---|---|
| engine/syntax | 從尾端定位 startxref，支援傳統交叉引用表、交叉引用串流、混合參照、Prev 更新鏈與物件串流。依有效版本解析間接參照，處理間接 Length。拒絕循環、越界及不明必要濾鏡。 |
| engine/document | 文件持有唯讀來源與有界快取。依頁樹順序解析繼承資源、頁框、旋轉和 UserUnit。不得讀取外部檔案或執行動作。 |
| engine/content | 依序解讀內容串流，維護 q/Q、cm、文字狀態、路徑、裁切與 Form XObject 資源堆疊。每次放置保留獨立變換，產生有序繪製事件。 |
| engine/text | 處理 BT/ET、Tf、Tm、Td、TJ、Tj、字距與字寬。先解簡單字型、Type0/CID、ToUnicode 與 Identity-H。保留原字碼、CID、Unicode 字串、來源與推定可信度，禁止直接把 CID 當 Unicode。 |
| engine/graphics | 保留線寬、曲線、填色、描邊與裁切。圖片資產與放置分離，記錄四角、方向、色彩、遮罩及 alpha。需要時依繪製次序重放區域，含文字與背景。 |
| engine/adapter | 將事件轉為 RawPage，另供相容模式按需請求渲染。維持 PageData 與 Document IR 兩條輸出，避免強迫舊 DOCX 改走新 IR。 |

### 介面草案

~~~rust
trait PdfEngine {
    fn open<'a>(&self, bytes: &'a [u8], limits: Limits)
        -> Result<Box<dyn PdfDocument + 'a>, EngineError>;
}
trait PdfDocument {
    fn page_count(&self) -> usize;
    fn read_page(&mut self, index: usize, request: Request,
                 cancel: &AtomicBool) -> Result<PageBundle, EngineError>;
}
~~~

- Request 指定 Compatibility 或 Original、是否保留繪製事件。PageBundle 持有 RawPage、字碼對照、診斷及按需渲染所需的頁面資料。首版 render_page(width_px) 配合現有裁圖，通過後才改 render_region。不得將引擎借用或鎖傳給分析器。
- 頁碼內部從 0 起，對外加 1。來源鍵由頁索引、內容物件編號與世代、Form 呼叫序、運算子序和字碼偏移組成。合成空白另標 generated，連字可對應多個 Unicode 純量，共享來源與幾何，禁止重複計算字寬。
- 內部矩陣採 f64，輸出前檢查有限值。原始頁面維持 Y 向上，頁框和物件一致套用 UserUnit，保留原始比例。結構投影依 visible_point 轉至可見頁左上。相容投影目前自行翻轉 Y，禁止重複旋轉或裁切。測試涵蓋非零頁框及四種旋轉。
- 逐頁釋放繪製事件與解碼像素，僅保留有界索引、必要跨頁資訊及現行輸出資料。以同一來源重試，先量測第二次解讀成本，再決定快取。現有輸出仍會累積整份版面，不能宣稱固定記憶體。

## 5　能力分級與失敗規則

| 等級 | 必備能力 | 不滿足時 |
|---|---|---|
| 表單原型 | 交叉引用兩種形式、物件串流、Flate 與預測器、頁樹、簡單及 CID 橫排文字、基本向量表格、Form、相容 DOCX | 回報頁碼與原因，停止該份轉換，不得用 PDFium 補齊後計成功。 |
| 候選版 | 三模式、增量更新、圖片放置、JPEG、灰階與 RGB、遮罩、透明 PNG、向量圖裁取、混合頁、直排與 Type 3 測例 | 每一功能需有正反例。不能保真時明示不支援，列入發布差距。 |
| 擴充項 | CMYK／ICC、JPX、JBIG2、CCITT、複雜混合與透明群組、表單外觀、損壞檔修復 | 先盤點舊版可處理範圍。已成功案例若退步，阻擋等價替換或明確縮小產品承諾。 |
| 首版排除 | OCR、新增密碼解密、動態表單執行、JavaScript、通用 PDF 閱讀器與 PDF 寫回 | 無文字層保留原有提示。加密檔不得解成空白成功。 |

**失敗分流**　以 Password、Cancelled、Malformed、UnsupportedFeature、LimitExceeded、RenderFailed、Io 區分，附階段、頁碼、物件編號與原因碼。避免記錄文件正文。僅在已取得完整頁面且版面判定不足時降級，結構寫出錯誤可沿用受控重試。解析失敗、必要圖像缺失、資源超限與取消不可被 convert.rs 的通用 Other 分支吞掉。批次中保留已提交文件，失敗項不得覆蓋原檔或留下暫存檔。

**既有限制**　輸入 128 MiB、文件 1–4,096 頁、來源單圖 3,600 萬像素、每頁解碼目標合計 2,400 萬像素、目標圖長邊 3,000 px、頁面渲染長邊 4,096 px。相容路徑上限 100 萬字形和 128 MiB PNG。結構路徑 512 頁、30 萬字形、64 MiB 資產屬候選預算，超額可按既有策略改走相容路徑。依據為 src/extract.rs、src/extract/pdfium.rs、src/convert.rs。

**新增建議值，須校準**　單串流展開 64 MiB、文件累計展開 512 MiB、物件參照深度 64、Form 深度 32、每頁 200 萬指令。先檢查配置大小與整數運算，解壓時逐塊計量，循環偵測使用當前呼叫鏈，允許不同位置重用同一物件。每頁、解碼區塊及每 1,024 指令檢查取消。資源計量含重試，另記錄峰值工作集。原型以獨立 CLI 行程量測，若單次解碼無法中止，正式版評估受限工作行程與超時終止。

## 6　遷移計畫與成本

下列為單人全職、熟悉 Rust、允許通用元件的工程估算，單位為人週。未計完整 PDF 2.0 相容、OCR、從零撰寫 codec 或廣泛損壞檔修復。字型與渲染尚未經原型驗證，信心偏低。

| 階段 | 人週 | 交付與停止條件 |
|---|---:|---|
| A　固定基準 | 1–2 | 抽出介面，舊後端接回。保存來源雜湊、逐頁事件、診斷與三模式結果。僅抽介面就改變輸出則先修復。 |
| B　表單垂直原型 | 4–8 | 先跑空白書表，再跑含 ObjStm 的房屋稅表單，最後挑戰三頁大型檔。6 份 10 頁純自研讀取並產生相容 DOCX，逐格驗證。未通過則暫停功能擴張。 |
| C　圖形與字型 | 6–12 | 完成進階字型、圖片、遮罩、裁切與繪製重放。若仍需舊引擎提供必要像素，維持實驗狀態。 |
| D　三模式與穩定性 | 4–8 | 接回結構 DOCX、ODT、長文件、取消、資源測試、隨機輸入測試與 Office 人工驗收。 |
| E　移除舊核心 | 2–4 | 完成無 DLL 建置、乾淨環境與升降版測試、授權盤點及回復演練。 |

**第一個投資決策點為累計 5–10 人週。** 在上述限定範圍內，候選版合計 17–34 人週。B 結束後依實際缺字率、未支援功能以及圖形測例重估。若主要目標是提高表單可編輯性，優先分析閱讀順序與 native::eligible 的拒絕原因，另設品質專案。

## 7　可驗收的切換條件

以下為建議門檻，尚未由自研引擎通過。基準可用於找差異，最終判定以來源文件及人工標註為準。

1. **測試不可跳過。** tests/common/mod.rs 目前缺 DLL 時可能提前返回。拆成舊後端必要測試與純自研必要測試。舊組設 PDFWORD_REQUIRE_PDFIUM=1，新組必須在無 DLL 下實跑，記錄案例及頁數。歷史 PDFWORD_PHASE0_SYNTHETIC 樣本缺失時列為未驗證，補回或重建等價測例。
2. **文字與幾何。** 六檔逐頁核對欄名、數字、日期及符號，關鍵欄位零錯漏。嚴格比較 Unicode，另列相容字差異，不以全域正規化掩蓋。排除合成空白後按來源群組匹配，公開未匹配數。建議已匹配基線位置誤差 P95 ≤ 0.5 pt，超過 1 pt 逐筆審查。
3. **結構與圖片。** 逐檔核對表格拓撲、儲存格文字及合併關係，11 個表格元素只作警示。重現歷史 6×5 表格、23 錨點、4 合併跨度、6 底色、雙欄、透明圖和跨頁案例。增加一張含向量圖與區內文字的測例，檢查裁圖後無重複或缺字。歷史原生成功頁不得無理由降級。
4. **實際使用。** 擴充至至少 50 份、200 頁，含未參與調校的保留組。三模式核對 XML、資產關聯、頁序與可見內容。Word、Writer 各執行文字、儲存格、圖片編輯及另存重開。標記可接受的字型及抗鋸齒差異。不得以整頁截圖充當可編輯成功。
5. **資源與效能。** 同機同版 Release，兩後端交錯至少五輪，分模式比較每檔中位數加總和峰值工作集。建議時間 ≤ 舊版 1.25 倍、峰值 ≤ 1.2 倍，超標先定位。另跑 120 頁、邊界值、損壞檔、批次取消和檔案衝突，不接受崩潰、無限等待或輸出殘留。
6. **發布。** 在過渡期以 Cargo feature 隔離參考後端，正式切換時移除 pdfium-render、DLL 複製及下載步驟。核查 scripts/build.ps1、fetch-pdfium.ps1、gen-notices.py、make-license-rtf.py、phase8-native.ps1、測試與說明。installer/pdfword.wxs:42 以萬用字元收錄 AppDir，須清空舊封裝暫存後重建並檢查 ZIP、MSI 管理映像和升級目錄。以無 DLL、無 vendor、無 Office 的環境啟動 GUI 與 CLI，確認無執行期載入。重驗 MSI 語系、升級、阻擋降版與解除安裝。只移除已不再散布之元件的聲明。

**回復策略**　過渡期保留獨立 v1.0.0 參考執行檔及雜湊。發現重大漏字、漏圖或資料破壞即停止新版本發布。已部署 MSI 以更高修補版恢復已驗證後端，維持降版保護。最終純自研版不得暗中尋找系統 PDFium。

## 8　重現與證據索引

在 Portable 目錄使用同一來源、不同且未存在的輸出路徑，各執行一次下列命令。記錄回傳碼、標準輸出及診斷。DOCX 讀取 word/document.xml，ODT 讀取 content.xml，依 XML 命名空間遞迴計數。

~~~powershell
.\pdfword-cli.exe $inputPdf $compatDocx
.\pdfword-cli.exe $inputPdf $analyzerDocx --analyzer
.\pdfword-cli.exe $inputPdf $nativeOdt
~~~

本機參考文件另含 docs/V1.0.0-FINAL-RELEASE-READINESS.md、docs/FINAL-MSI-ACCEPTANCE-REPORT.md、docs/PHASE-0.1-HAYRO-EVALUATION.md、docs/DOCUMENT-IR-DESIGN.md。發布基準取自本機標籤與成品，未另行驗證遠端發布狀態。本報告未改動正式專案。
