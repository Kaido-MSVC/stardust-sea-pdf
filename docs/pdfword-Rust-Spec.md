# pdfword 2.0｜純 Rust PDF 引擎架構與開發規格

## 2026-12-22　[ADR-016](adr/ADR-016.md)、[ADR-017](adr/ADR-017.md)　描邊表示與數值來源，P3-3 NO-GO

- 字形輪廓存在且沒有路徑段時，視為沒有墨色。缺少輪廓一律 `Unsupported`，不看字碼或 Unicode。未嵌入字型政策待核准。
- 來源沒有曲線的描邊，圓接角與圓端帽以圓心及三次曲線扇片表示，沿用既有額度、深度及 1/65,536 px 容許。
- 私有 RenderScene 保存不可變的有界運算圖：節點 2¹⁹、參照 2²⁰、事件與裁切各 2¹⁶、深度 1,024、單一數值 32 位元組，計入 256 MiB 文件池。超出時不提供精確回查，不改用任意精度。公開 Scene 不變。

## 2026-12-22　[ADR-015](adr/ADR-015.md)　原始數值與限定資源試驗，P3-3 NO-GO

§05 保留公開 Scene。私有 RenderScene 一併保存同次解碼內容與不可變場景，來源字串在 numeric 前保存。限 512 bytes、每數 32 bytes、四個軸向 cm、單一矩形或水平平端線。區間跨 A8 半階才以 checked i128 有理數重建，與既有重放共用頁面及事件扣款。缺來源、超限、無法證明時拒絕精確入口。不得由已捨入係數反推字面值。頁框、Form、字型與任意文字矩陣來源尚無完整契約。

閉合實線文字 mode 2 的測試候選依長邊 ≤2048 或 2049–4096 採共同幾何 2²⁴／2²⁵、跨輪總弦 2¹⁸／2¹⁹、單子路徑跨輪 2¹⁶／2¹⁷。填色仍限 196,608，整頁 10⁹，深度 24，精度 1/65,536 px，共用池 256 MiB。無正式證明及完整驗收前不得啟用。實際預算與測試範圍見 [ADR-015](adr/ADR-015.md) 及[數學附錄](../scripts/p3-review/section/BOUNDS.md)。

## 2026-12-22　[ADR-014](adr/ADR-014.md)　活動集合與幾何展開，P3-3 NO-GO

§05 的測試原型採用固定邊識別碼、退場最小堆及未證相鄰對清單。唯一同權重接續須通過頂點、退場高度和鄰序檢查，否則回到完整更新。線性折返分界與多分割仍須逐片驗證誤差、深度並扣款。列末不得沿用積分狀態。

[誤差範圍](../scripts/p3-review/section/BOUNDS.md) 從已儲存的 Scene 係數開始。原始十進位半階會在剖析時失去資訊。一般化需要能追溯數值來源的有界表示，無法判定時必須拒絕。正式共同幾何 196,608、整頁 10⁹、展開邊 4,096、深度 24、精度 1/65,536 px、文件池 256 MiB 均不變。

### 2026-12-22　§05 測試邊界

[ADR-013](adr/ADR-013.md) 僅加入測試用的單調列帶聯集。法向 Jacobian 分片後，以二階導數界控制弦偏差及面積，以相鄰邊的共同高度區間證明次序，按外露區間批次積分。正式渲染維持 [ADR-010](adr/ADR-010.md) 共同幾何 B=196,608、G=1,000,000,000、4,096 展開邊、深度 24、1/65,536 px 及 256 MiB 文件池。測試預算不得成為正式重試或超額後備。P3-3 NO-GO。

提案 0.1　·　2026-12-12　·　基線 v1.0.0 / b7f8a55　·　Rust 2024 / Windows x64 MSVC

2026-12-16 局部修訂，§05、§06 納入 [ADR-002](adr/ADR-002.md)，封裝遵循 [ADR-001](adr/ADR-001.md)。

## 01　產品目標與決策

首個可交付成果是讓 pdfword-cli 在完全沒有 pdfium.dll 的目錄內，用自研核心將 6 份稅務 PDF 的 10 頁轉成可編輯相容 DOCX。第二步補足圖片、字型和向量圖渲染，再接回結構 DOCX 與 ODT。正式切換以前，舊版僅作獨立參考程式。版本 2.0 為建議名稱，未變更正式版本號。

**純 Rust 的驗收邊界**涵蓋從 &[u8] 到頁面事件、文字、圖片與重放像素的全部 PDF 處理。引擎自行實作 PDF 語法、物件圖、內容指令、字碼映射決策、裁切和組合。允許純 Rust 通用元件。禁止 PDFium、MuPDF、Poppler、Ghostscript、Hayro、lopdf 等完整或部分 PDF 解析後端，也禁止呼叫外部轉檔程式、Office 自動化、網路服務或系統 PDF API。這是本案自研範圍的選擇。

引擎自有 crate 使用 #![forbid(unsafe_code)]，無 C/C++、原生 codec 或動態載入。第三方 Rust crate 若有 unsafe，須單獨審查用途。Slint、原生檔案對話方塊、Windows 檔案提交 API、MSVC 系統執行環境、連結器與安裝程式屬應用外層。此規格不承諾整個 Windows 程式零系統 DLL。現有 .cargo/config.toml 使用 lld-link 與靜態 CRT，不構成引擎純 Rust 的證明。

**不在首版範圍**　通用閱讀器、PDF 寫回、OCR、密碼解密、互動腳本、任意損壞檔修復、完整 PDF 2.0 合規。輸入遵循 ISO 32000，優先支援本機 PDF 1.6／1.7 使用的功能。以實際物件能力判定，不按副檔名或版本號直接承諾成功。

## 02　專案結構與依賴方向

保留現有根套件 pdfword 和 src/lib.rs 公開模組。先在 Cargo workspace 加一個獨立 crates/pdfword-engine，內部模組採下表分工。契約範本可併入 engine 的 api 模組，避免為每一層另建 crate。引擎不能反向引用 pdfword、Slint、DOCX、ODT 或檔案系統。應用層負責讀檔，亦可用記憶體測試輸入。

| 模組 | 唯一責任 | 交付資料 |
|---|---|---|
| api、limits、diagnostic | 請求、取消、錯誤和用量 | Limits、Budget、Diagnostic |
| syntax/lexer、object | 位元組詞法、直接與間接物件 | 帶來源位移的 PdfValue |
| syntax/xref、resolver | 修訂鏈、世代、延遲解析、物件串流 | ObjRef → 有效物件 |
| filters | 有界解碼與預測器還原 | 解碼片段或錯誤 |
| document | Catalog、Pages、資源繼承、頁面索引 | PageSpec |
| content/state、operators、forms | 圖形狀態、文字狀態、Form 呼叫 | 依繪製次序排列的 Scene |
| font/cmap、encoding、metrics | 來源字碼、CID、字形、Unicode、字寬 | Cluster、FontEvidence |
| graphics/path、image、clip | 路徑、放置、遮罩與裁切 | Path、ImageAsset、Placement |
| render | 按需重放同一份 Scene | 有界 RGBA8 像素 |
| 根專案 src/extract/rust.rs | 事件投影、來源對照、錯誤轉接 | RawPage、SourceMap、渲染回呼 |

**生命週期**　每次轉換持有同一份不可變來源。Engine.open 借用來源，Document 擁有索引與文件預算。Document.read 逐頁交付持有資料的 Page，頁面可用 Arc 共用唯讀資產。Page.scene 借用事件，Page.render 按需產生像素。轉接器先投影，再於同頁生命週期內完成裁圖。頁面離開作用域即釋放事件及像素。禁止全域解析鎖與跨文件字型快取。先採文件內單執行緒，批次並行留在 job 層。

**入口選擇**　預設 DOCX 使用 Compatibility → compatibility::project → layout → writer。結構 DOCX 與 ODT 使用 Original → analyzer → native::eligible → native。版面證據不足時沿用 convert.rs 的相容決策。不得重新開檔或重置硬限制以取得成功。若需重播，沿用同一文件預算。保留現有批次取消和 output::commit 的單次提交。

> 結構 DOCX 與 ODT 的入口已由 [ADR-023 §1](adr/ADR-023.md) 取代：兩種格式共用同一次版面分析。

**2026-12-15 P2 正式決策**　依 [ADR-001](adr/ADR-001.md)，在根套件補齊目前缺少的應用模組。參考版只作唯讀移植來源。全工作區 Rust 2024、MSRV 1.85.0。核心維持獨立，輸出格式、字型替換、版面及檔案提交歸根套件。適用範圍與驗證依 [複審報告](history/P2-ARCHITECTURE.md)。

## 03　PDF 解析能力與里程碑

| 編號 | 功能與必要行為 | 完成階段 |
|---|---|---|
| SYN-01 | 支援註解、名稱 #xx、整數、實數、布林、null、巢狀括號、跳脫、十六進位字串、陣列、字典、間接參照。字串先存 bytes。拒絕越界及無效長度。 | P1 |
| SYN-02 | 由尾端 startxref 定位傳統 xref、XRef 串流的 W、Index、Size、混合 XRefStm 與 Prev。由新至舊不可復活已釋放物件。同修訂混合表依規格決定優先權。 | P1 |
| SYN-03 | ObjStm 按 N、First、物件編號與索引定位。驗證間接 Length、壓縮物件索引和世代。解析中與已完成分開記錄，避免循環，允許合法共用。 | P1 |
| FIL-01 | 依 Filter 陣列順序解碼，DecodeParms 逐項對齊。FlateDecode 支援 TIFF／PNG 預測器，驗證列寬、色彩數與位深。ASCIIHex、ASCII85、RunLength 另列測例。 | P1–P2 |
| DOC-01 | 由 Catalog 走訪 Pages/Kids，驗證實際頁數、循環與繼承。解析 MediaBox、CropBox、Rotate、Resources，另讀頁面 UserUnit。Contents 陣列連續執行，不在串流間清空圖形狀態。 | P1 |
| OPS-01 | q Q cm、w J j M d、m l c v y h re、S s f F f* B B* b b* n、W W*、g G rg RG k K、Do。裁切至結束路徑時生效。Form 使用局部矩陣、BBox 與資源範圍，返回時恢復父狀態。 | P2 |
| TXT-01 | BT ET、Tf Tm Td TD T*、Tc Tw Tz TL Ts Tr、Tj TJ 與兩種引號運算子。Simple Font 與 Type0/CID 橫排、Widths、W、DW、Encoding Differences、ToUnicode、Identity-H。 | P2 |
| TXT-02 | codespacerange、bfchar、bfrange 純量與陣列、代理對、連字、usecmap 深度。另驗 Identity-V、W2／DW2、Type 3 CharProcs、ActualText、不可見文字與重疊字。 | P2–P3 |
| IMG-01 | Image XObject 與內嵌圖 BI/ID/EI、Gray/RGB、Indexed、Decode、JPEG、Flate、Mask／SMask、旋轉、鏡射、重複放置。不能以任意 EI 位元組切斷圖像。 | P3 |
| REN-01 | gs、透明度、一般混合、矩形及路徑裁切、文字與圖形重放。對 CMYK/ICC、JPX、JBIG2、CCITT、複雜透明群組、圖樣與漸層逐項建立能力清單。 | P3–P4 |

未知且影響可見內容的運算子、色彩或濾鏡必須回報 Unsupported。僅在規格允許忽略且能確認不影響目標內容時繼續。不能完整呈現的必要功能列為切換阻擋項，禁止將未解碼頁面宣告空白。加密字典存在時先回報 Password／UnsupportedEncryption，避免誤讀正文。

## 04　頁面契約與不變條件

### 4.1 幾何

使用 f64，矩陣 [a,b,c,d,e,f] 作用於點得到 (ax+cy+e, bx+dy+f)。實作固定以欄向量表示，局部點依序套用物件、內層 Form、外層 Form、頁面轉換。記錄來源頁座標與顯示座標的型別，禁止重複套用。所有矩形轉換四角後取外框，不能只轉對角點。

設可見交集為 [L,B,R,T]，U 為 UserUnit。下表結果均再乘 U，單位為 pt。旋轉先正規化成 0、90、180、270 度。空交集、非有限值、非正 U 或轉成 f32 後溢位必須拒絕。

| 順時針旋轉 | 顯示點 | 顯示寬高（乘 U 前） |
|---|---|---|
| 0 | x−L, T−y | R−L, T−B |
| 90 | y−B, x−L | T−B, R−L |
| 180 | R−x, y−B | R−L, T−B |
| 270 | T−y, R−x | T−B, R−L |

Original 交給 RawPage 時，來源框與物件同步乘 U，仍為 Y 向上，由 PageGeometry::visible_point 處理裁切和旋轉。Compatibility 在轉接層另建顯示用檢視，對已轉換的 (X,Y) 輸出 (X,H−Y) 給舊 project，頁框設 [0,0,W,H]、旋轉歸零。同步處理路徑、字形原點、字框、圖片角點與方向。禁止把兩種檢視混用。隨附 Geometry::display 是完整顯示轉換的對照實作。

### 4.2 文字

- Source 由來源頁、內容物件、世代、Form 呼叫流水號、運算子序與解碼後字串位移組成。呼叫流水號在每頁展開時唯一。TJ 多段字串的 offset 依該運算子的字串資料連續計數。
- 字碼先按字型 Encoding/CMap 切分。Unicode 優先採有效 ToUnicode，缺少時使用有證據的編碼映射並記錄來源。CID、GID 及 Unicode 分開保存。無映射時禁止憑數值猜字。保留未映射原碼以供診斷，正式文字輸出不能靜默刪字。
- Cluster 持有來源與一次排版位移。Scalar 僅表示 Unicode 純量索引。單一字碼對應 fi 時建立兩個連續索引和一個來源群組。每頁 RawGlyph.index 必須等於向量下標，因 src/ir_projection/raw.rs:124 與 analyzer/lines.rs 依賴此條件。
- 多純量投影需保留完整群組框及總位移。先按可用字型度量分配，無度量時沿基線等分並標記估算，組合符號不增加前進量。若無法可靠表示則降低結構信心，必要時拒絕。禁止複製完整字寬給每個字元。
- 實際空白標記 generated=false。合成空白另標來源，避免 compatibility.rs:70 起的 pending_space 誤判。缺 loose_bounds 時以可驗證字寬與字型度量推導並記錄，否則明確失敗。不可將繪製順序直接當成閱讀順序。

### 4.3 圖形與渲染

Scene 保留文字、路徑、圖像與狀態事件的共同繪製順序。RawPage 只用於分析，不能從分離的 glyphs 和 objects 反推完整繪製順序。ImageAsset 與 Placement 分離，後者保存矩陣、裁切、遮罩與四角。輸出 RawImage.corners 固定為左上、右上、左下，第四點用平行四邊形關係驗證。

第一版仍由 compatibility::project 偵測圖形區域，按頁寬兩倍請求頁面像素，等比限制長邊 4,096 px。重放時內部可用預乘 alpha，對外 RGBA8 明示直通 alpha、列寬與背景。以實際輸出寬高換算裁圖比例。裁圖與 PNG 編碼均成功後才移除區內文字。舊回呼 Option 無法攜帶原因，遷移時改為 Result 並調整 PendingPage::encode_images。未支援裁切不得當作 NoPath，缺遮罩不得當作 Processed。

## 05　限制、診斷與錯誤處理

| 範圍 | 上限 | 性質與處置 |
|---|---|---|
| 文件 | 128 MiB、1–4,096 頁 | 沿用既有硬限制。讀取時及 open 入口均檢查。 |
| 來源與解碼 | 單圖 3,600 萬像素、每頁目標合計 2,400 萬像素、解碼長邊 3,000 px | 沿用既有限制。先計算尺寸再配置，超額不得偽裝成無圖。 |
| 相容輸出 | 100 萬字形、128 MiB PNG | 沿用文件總量限制。另於字串展開前限制純量數。 |
| 結構候選 | 512 頁、30 萬字形、64 MiB 資產 | 軟限制。可以改走相容版面，必須記錄原因。 |
| 解壓 | 每串流 64 MiB、每份文件 512 MiB | 建議初值。各濾鏡輸出分別計入文件累計，巢狀串流各有獨立計數。 |
| 解析 | 參照深度 64、Form 深度 32、每頁 200 萬指令 | 建議初值。遞迴展開也計入，不能透過 Form 重設。 |
| 額外防護 | 物件索引 100 萬項、圖形狀態深度 256、每頁事件 50 萬筆、同時存活的受管緩衝區 256 MiB | 建議初值。依實測校準。緩衝區預算涵蓋解碼、重放、暫存及快取，不代表整個程序記憶體上限。 |

### P3-3 重放工作契約（2026-12-21）

依 [ADR-010](adr/ADR-010.md)，單一繪製幾何最多 196,608，整頁最多 1,000,000,000，展開邊最多 4,096，描邊容許誤差不超過 1/65,536 px。維持曲段展開深度 24、每列交叉 128 與文件池 256 MiB。幾何工作涵蓋求界、索引、展開、裁切、排序比較、面積、精化與重試、遮罩與區間生成、暫存搬移。同一事件的填色及描邊共用遞減額度。整頁先預扣畫布、列暫存及一次直通輸出，再逐事件支付幾何及實際取用、展開與合成。每個非零區間取用一次，每個展開像素一次，同步展開及合成不重複扣款。額外走訪與複製不能由接收端隱藏。配置、運算及輸出先檢查額度與溢位，取消、超額、數值未決或接收失敗須捨棄未完成結果並歸還文件池。禁止因分帶或重試重設預算。此契約未改變 §4.3 或 T09 的交付要求。

2026-12-22 限定修訂：

- **mode 2 描邊**：符合 [ADR-014 §6](adr/ADR-014.md) 資格的閉合實線文字，共同幾何上限依長邊分為 16,777,216（≤2048）與 33,554,432（2049～4096）。其餘限制不變。
- **空白替代**：未嵌入字型的標準編碼空白依 [ADR-016 §2](adr/ADR-016.md) 以合成空白處理，並計數回報。
- **數值來源**：私有 RenderScene 依 [ADR-017](adr/ADR-017.md) 將座標誤差納入 A8 判定。沒有證明的圖形明確拒絕。數值來源與字型度量計入 256 MiB 文件池。
- **字型指令**：skrifa 判定需要解譯器的 TrueType 字型依 [ADR-018](adr/ADR-018.md) 執行指令，資源受該文件 §4 的上限約束。執行失敗即拒絕，不退回未執行指令的輪廓。
- **一般填色**：單純輪廓無法證明時，依 [ADR-014 §7](adr/ADR-014.md) 改用列帶核心，共用同一筆 196,608 餘額。
- **JPG 輸出**：`pdfword-cli --jpg <PDF> <資料夾>` 逐頁輸出 JPG，可加 `--dpi 144|200|300` 與 `--quality 1-100`，依 [ADR-020](adr/ADR-020.md)。
- **候選渲染入口**：`pdfword-cli --render-candidate <PDF> <資料夾>` 逐頁輸出 PNG，可加 `--dpi 144|200|300`。渲染核心、上限與誤差標準依 [ADR-019](adr/ADR-019.md)，取代上列逐像素證明的要求。任何一頁失敗即以非零代碼結束，不改用其他流程。預設輸出不變。

[ADR-011](adr/ADR-011.md) 核准的 C3 邊界積分僅限驗證。法向掃掠必須證明單射或先求聯集的外露邊界，不能直接累計偏移輪廓的繞數或各片絕對面積。保留位置誤差要求，另需每格聯集面積界寬不超過 1/4096 且兩端 A8 相同。未決區、接角、端帽、裁切及合成均不能省略。逐片逐格原型已發現單一事件餘額衝突，禁止接入正式重放。

[ADR-012](adr/ADR-012.md) 外露邊界實驗限測試使用。只對已證單射且沒有外部遮蔽的片段沿列積分，未證閉合不得以部分差分量化輸出。模式 2 填色與描邊保持事件內順序與共用額度，禁止將分帳試算當成額外工作權限。

來源上限以解碼前原始寬高計算。JPEG 以縮放 IDCT 的實際輸出驗證長邊，禁止先解成完整像素再縮圖。按放置與需解碼的遮罩累計目標像素，重放同一放置沿用紀錄。另預扣原尺寸係數、工作佇列、色彩平面、遮罩、重放、快取與編碼容量。解碼器呼叫前後均檢查取消，晚到的結果不得提交。細節依 ADR-002。

JPEG 同步工作與預算所有權依 [ADR-003](adr/ADR-003.md)。預扣涵蓋 Decoder 的係數及同步工作，結果容量保留到丟棄或移交後。固定版解碼器內部配置失敗的錯誤傳遞另列 [P3 架構複審](history/P3-ARCHITECTURE-REVIEW.md)。

先用 checked_add、checked_mul、try_from 驗證大小，再預扣預算和 try_reserve。配置失敗須回傳可處理錯誤。不可直接依宣告的 Size 或 Length 建立陣列。取消檢查設於 open、每頁、每個解碼區塊、每 1,024 個運算子、渲染分段及提交前。第三方解碼器若無法在可接受時間內停止，列為候選版阻擋項。

**診斷欄位**　stage、code、severity、page_index、object、generation、offset、feature、limit、observed、action。內部索引從 0 起，GUI 顯示加 1。正式紀錄不含文件正文、完整路徑、密碼或圖片。輸出狀態分成完整、版面降級、失敗與取消。

| 情境 | 轉換決策 |
|---|---|
| 完整資料但閱讀次序不足，或結構軟限制超額 | 沿用相容版面，記錄原因及頁數。 |
| 原生格式無法表達已擷取內容 | 在同一預算內允許一次相容寫出重試。 |
| Password、Malformed、Unsupported、Limit、Render、InvalidGeometry、PageIndex | 終止該份文件，保留既有輸出。不得經 ExtractError::Other 路徑無條件重試。 |
| Cancelled 或磁碟寫入錯誤 | 取消或失敗，清理暫存。已完成文件不回滾。 |

## 06　依賴選型與驗證

P2 相容寫出限定應用層使用 quick-xml 0.41.0、rawzip 0.5.3 及鎖定的 memchr 2.8.4，採 ADR-001 Deflate，ZIP 原文合計及封裝各限 128 MiB。整合時比對單獨核心與全工作區的 flate2 功能樹，驗證 ZIP 完成、輸出限額與取消。

依 ADR-002 分階段納入下列精確版本，直接宣告均關閉預設功能，只啟用所列旗標。維持 Rust 2024 與 MSRV 1.85.0。禁止一次加入全表。

| 用途 | 核准組態 | 驗收方式 |
|---|---|---|
| 既有 Flate | flate2 1.1.10 rust_backend | 分塊解壓、結尾檢查、預算與取消。 |
| 核心字型 | skrifa 0.44.0 std，透過 raw 使用 read-fonts 0.41.0 | TrueType、OpenType/CFF、裸 CFF1、CID-keyed。核心負責 CMap、文字、PDF 字寬與垂直位移、Type 3。 |
| 核心 JPEG | jpeg-decoder 0.3.2 platform_independent | 核對來源、縮放、掃描模式、取樣、配置與取消。無法滿足上限時明確失敗。 |
| 核心點陣化 | tiny-skia 0.12.0 std | 驗證填色規則、曲線、遮罩、預乘 alpha、分帶及輸出。 |
| 應用層 PNG | png 0.18.1 無額外旗標 | 直通 RGBA8 逐列編碼，檢查收尾、累計預算、取消及圖片關聯。 |

每次加入依賴執行 cargo tree -p pdfword-engine -e features、cargo tree -p pdfword-engine -e normal,build 及 cargo metadata --locked --format-version 1。檢查實際目標的完整傳遞依賴、links、build.rs、編譯紀錄、原生連結指令及嵌入資產。鎖定通過驗證的版本並更新 notices。單看 crate 名稱或 PE 匯入表都不足以判定純 Rust。

## 07　工作拆分與階段驗收

| 階段 | 人週估算 | 首要變更 | 通過條件 |
|---|---:|---|---|
| P0 基準 | 1–2 | 固定 v1.0.0 參考 CLI；建立 engine crate、轉接器、測試清單。舊 PDFium 僅過渡使用。 | 兩條 CI 路徑各自報實跑數。參考組缺 DLL 必須失敗，純 Rust 組無 DLL 可執行。 |
| P1 讀取 | 2–3 | SYN、FIL、DOC 與錯誤碼。先做記憶體解析測試，再讀真實檔。 | 六檔依下表順序取得 1、2、2、1、3、1 頁。循環、截斷及超額明確失敗。通過下列必要安全驗收。 |
| P2 表單 | 2–5 | 文字與基本路徑、Form、RawPage 轉接、相容 DOCX。 | 6/6 文件共 10 頁無 PDFium 轉換，關鍵欄位零錯漏，逐表核對。未通過先停在此階段。 |
| P3 圖形 | 6–12 | 字型進階、圖像、遮罩、裁切、重放及編碼交易。 | 圖文混排無缺圖、重複字或漏字；複雜樣本逐項確認能力。 |
| P4 整合 | 4–8 | 結構 DOCX、ODT、診斷、GUI、批次和跨頁回歸。 | 通過下列品質、效能與故障測試。 |
| P5 切換 | 2–4 | 移除舊依賴、初始化、下載腳本、封裝及過期聲明。 | 純 Rust 依賴稽核、無 DLL 安裝、升降版與回復演練均通過。 |

單人全職、允許通用元件的初估合計 17–34 人週。P2 累計 5–10 人週後重新估算。若原型必須依靠其他 PDF 引擎才能完成基準，則不通過。保留舊版正式發行線，勿把兩套解析器混用結果列為合格。

### 階段安全驗收政策（2026-12-12 生效）

專案所有者決定將 Cloudflare Security Audit Skill 的正式 Quick 與 Deep 稽核改列為選用強化措施。正式 Quick 的執行受到 AI 平台資安存取審查與代理程式執行環境限制，現有環境無法完成要求的唯讀委派。階段放行依下列必要項目判定，驗證範圍依該階段已實作的功能與威脅模型界定。

1. 一般防禦性程式碼安全審查。
2. 第三方產品相依套件安全性檢查，記錄鎖定檔、通報資料庫版本及結果。
3. 輸入驗證、邊界檢查及整數運算安全性審查。
4. 資源限制、記憶體管理及取消機制驗證。
5. 嚴格 Clippy，涵蓋 workspace 全目標與全功能，將警告視為錯誤。
6. 單元測試與整合測試。
7. 宣告的最低支援 Rust 版本（MSRV）相容性驗證。
8. 使用 cargo-fuzz 與 AddressSanitizer 執行健壯性測試。
9. 真實 PDF 回歸驗收。
10. 跨平台離線回歸測試。P1 沿用 Windows x64 MSVC 與 Ubuntu Linux x64，以鎖定的相依套件離線執行 workspace 回歸。

放行紀錄須列明候選版本、證據來源及適用範圍。舊結果可沿用至相同的受測內容與條件，適用性須有版本差異或等效證據。必要項目尚未驗證時標記為「待驗證」，階段維持 NO-GO。既有 Cloudflare 稽核紀錄、阻塞原因與隔離環境證據依原狀態保留，未完成的正式 Quick 維持「未完成」。P1 判定與證據見 [PROGRESS.md](history/PROGRESS.md) 與 [BASELINE.md](history/BASELINE.md)。

### 表單基準（上一輪本機 v1.0.0 實測）

| 檔名 | 頁數 | 預設 DOCX 表格元素 |
|---|---:|---:|
| 填表範例(贈與稅).pdf | 1 | 1 |
| 減免房屋稅申報書(填寫範例).pdf | 2 | 3 |
| 減免房屋稅申報書(空白書表).pdf | 2 | 3 |
| 空白書表(中英並列).pdf | 1 | 1 |
| 遺產稅延期申報申請書(中英文併列).pdf | 3 | 3 |
| 遺產稅案件委任書(中英併列).pdf | 1 | 0 |

表格數只作警示。人工標註欄名、日期、金額、格位、合併和閱讀順序。上輪兩種進階輸出各有 10 頁使用相容版面，且無媒體部件，無法取代原生結構與圖片測試。歷史 11 份 15 頁另列，擷取或重建測資後再執行，禁止將歷史成績視為新版通過。

### 必測案例與建議發布門檻

| ID | 測資 | 斷言 |
|---|---|---|
| T01 | 混合 xref、增量替換、釋放項、ObjStm | 新版本有效，舊物件不復活。 |
| T02 | 循環 Prev、頁樹、Form、畸形 Length、解壓超額 | 有界失敗，無 panic、無無限迴圈、無殘檔。 |
| T03 | 非零裁切框、UserUnit=2、四方向、巢狀矩陣 | 兩條投影顯示點一致；已匹配基線誤差 P95 ≤ 0.5 pt，超過 1 pt 逐筆審查，另列未匹配數。 |
| T04 | 繁中、連字、非 BMP、組合字、全形空白、缺 ToUnicode | 索引連續、可追溯、群組總位移守恆，關鍵文字零錯漏。 |
| T05 | 透明 PNG、軟遮罩、鏡射、同圖多次放置、區內文字 | 角點與 alpha 正確，重放失敗不刪除文字。 |
| T06 | 雙欄、跨欄標題、6×5 表格、120 頁長檔 | 23 個錨點、4 個合併跨度、6 個底色與原生成功頁保留，頁序一致。 |
| T07 | 取消、鎖定、唯讀、同名目標、空間不足 | 已提交內容完整，未完成項無殘檔、無錯誤重試。 |
| T08 | 至少 50 份、200 頁，預留未參與調校的樣本 | 三模式均核對封裝和可見內容。Word、Writer 各編輯文字、表格和圖片後另存重開。 |
| T09 | 同機 Release、交錯至少五輪、同模式同來源 | 各檔時間中位數加總 ≤ 舊版 1.25 倍；各檔峰值工作集中位數的最大值 ≤ 1.2 倍。失敗檔不可從分母刪除。 |
| T10 | 無 vendor、無 PDFium、無 Office 的乾淨環境 | GUI 與 CLI 均正常，ZIP、MSI 管理映像及升級目錄無舊 DLL。 |

P5 檢查 src/main.rs、src/cli.rs、src/bin/pdfword-cli.rs、tests/common/mod.rs、scripts/build.ps1、fetch-pdfium.ps1、gen-notices.py、make-license-rtf.py、phase8-native.ps1 及 installer/pdfword.wxs。WiX 會收錄 AppDir 全部內容，使用乾淨封裝目錄。保留 MSI 語系、降版阻擋及解除安裝驗收。重大問題停止發行，以較高版本修補包回復已驗證核心。

## 08　隨附契約範本與第一批提交

ZIP 內的 pdfword-engine-contract 0.1.0 是可獨立編譯的 API 草案。Engine、Document、Page 以關聯型別隔離場景和像素實作。Geometry、scalar_index 與 Budget::charge 提供三項可執行規則。範本的 Error 只含類別，詳細診斷、場景、解碼器、真實投影、完整限制與 CLI 尚待實作。其六項單元測試不代表 T01–T10 已完成。

解壓後在 Cargo.toml 所在目錄執行下列指令。獨立範本的 [workspace] 供離線測試使用，併入正式 workspace 時移除該段。

~~~powershell
cargo fmt --check
cargo test --offline --locked
cargo clippy --offline --locked --all-targets -- -D warnings
~~~

1. 提交 A 建立 baseline 清單與必要測試，記錄來源 SHA-256、每頁診斷、內容摘要及實跑數。私人文件不提交公開儲存庫。
2. 提交 B 建立 engine crate 並移入契約，補診斷資料和硬限制，禁止應用型別滲入。
3. 提交 C 以最小合成 PDF 完成從 startxref 到頁面清單，加入錯誤範例，再測六份實檔。
4. 提交 D 完成第一份空白書表的文字、表格線和相容 DOCX，逐步擴充至其他五檔。成功前不改 GUI 預設值。

## 09　查核依據

- 專案原始碼與設定以 D:\projects\pdfword 為根，重點見 Cargo.toml、Cargo.lock、src/extract.rs、src/extract/pdfium.rs、src/extract/compatibility.rs、src/raw_page.rs、src/convert.rs、src/ir_projection/raw.rs、src/analyzer/lines.rs。
- 歷史回歸見 docs/PHASE-7.1-OUTPUT-QUALITY-REPORT.md 與 docs/PHASE-8-REGRESSION-REPORT.md。
- [PDF Association 規格索引](https://pdfa.org/resource/pdf-specification-archive/) 與 [ISO 32000-2 勘誤](https://pdf-issues.pdfa.org/32000-2-2020/clause09.html)。實作時按目標 PDF 版本核對語法、圖形、文字、渲染及透明度章節。本文為工程規劃，未做標準符合性認證。
