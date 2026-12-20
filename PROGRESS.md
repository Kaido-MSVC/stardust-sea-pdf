# Stardust Sea PDF 開發進度

## 2026-12-20　P3-3 預算複審及 C1 至 C3 有限原型

基準 `bc6a16f63a79c39bf116b53b2b222d3115ba5675`。**P3-3 NO-GO，等待預算契約決策。** [ADR-010](ADR-010.md) 釐清每次繪製與整頁計量，提出不提高額度的修訂建議。正式流程與限制均未變更。

- C1 在 16 組真實字形完成局部填色，映回全頁後與有理數參考逐位元組一致。ADR-009 剩餘的 6 組填色阻擋在原型中解除。
- C2 在四種尺寸按序合成兩層矩形，逐像素驗證直通輸出。4096² 用 346 單位繪製、16,797,696 單位展開與交付。後者須列入整頁計量。
- C3 在 16 組各確認一個實際墨色格，5 組確定 A8 255，其餘 11 組只確定非零。沒有完整描邊。
- 正式 128² 整頁 6/10，六張 SHA-256 不變。依 §4.3 量得 1191×1684，正式整頁 0/10。未作正式 T09，未啟動 P3-4。

[架構複審](P3-ARCHITECTURE-REVIEW.md) · [驗收與缺口](P3-ACCEPTANCE.md) · [實檔及重現](P3-REPLAY-INVENTORY.md) · [建置矩陣](P3-BUILD-MATRIX.md)

## 2026-12-20　P3-3 局部遮罩與折返聯集停止整合

基準 `d4c066ffcc922ab9d72d11486c0823bf0022c998`。[ADR-009](ADR-009.md) 記錄分階段決策。A 解除 6/12 組高解析度填色限制，實際交付的 10 張遮罩與獨立真值完全一致。另 6 組及大面積測例仍超額。B1、B2 通過整格折返反例，每種方案在 16 組實檔都達到工作上限。局部 A8 及新描邊仍限測試，正式流程維持原有全頁行為。

[實檔清冊](P3-REPLAY-INVENTORY.md)載明 10/10 Scene、6/10 完整像素，既有六頁雜湊不變。沒有可作正式 T09 的完整候選。[驗收](P3-ACCEPTANCE.md)維持 **P3-3 NO-GO**，未開始 P3-4。後續方案須先解決每格扣款的下界與重複求根成本。

## 2026-12-20　P3-3 偏移邊界原型停止整合

接續 `39bd0d570c4d1190a530f29390130013e55a1643`。已核准的有限試作僅存在於測試組態。[ADR-008](ADR-008.md) 記錄全參數誤差證明、有向繞數漏畫反例及替代方案。四個真實事件乘四種尺寸，15/16 組完成曲段包絡，GID 1 於 4096² 耗盡邊數。現有全頁遮罩在 512² 已超過每次繪製額度。

**P3-3 NO-GO**。正式程式未變，沿用前次 Scene 10/10、128² 整頁 6/10，已重新核對六頁輸出雜湊。未解除四頁實線描邊阻擋。下一步需另行核准局部遮罩契約及能處理折返的筆畫聯集原型。未開始 P3-4。

## 2026-12-20　P3-3 首批完整頁面

接續 `27b68c6`。六檔 Scene 10/10，Windows 128×128 RGBA8 完整輸出由 0/10 推進到 **6/10**。檔 0、4 全頁完成，檔 1、2 各完成第二頁。其餘四頁首錯均為填色兼描邊文字的實線輪廓工作量限制。詳見[逐頁證據](P3-REPLAY-INVENTORY.md)。

P1、P2、P3-1、P3-2 保留既有結論。**P3-3 NO-GO**。下一步需裁決[曲線描邊表示方式](P3-ARCHITECTURE-REVIEW.md)。未進入 P3-4，未放行整體 P3。

## ADR-007　曲邊覆蓋檢查點

從 `986d76a` 接續。曲邊填色與曲邊裁切進入私有整頁重放，以控制凸包包絡、活動邊面積積分及同階量化證明交付。房屋稅填寫範例首頁事件 0 的字形遮罩 16,384 格與獨立有理數參考一致。經後續幾輪十頁重放，原共同的 `Unsupported` 已進展至八頁填色限額、兩頁描邊限額。完整像素仍為 0/10，P3-3 **NO-GO**。[實檔阻塞清冊](P3-REPLAY-INVENTORY.md)

保留既有嵌入字型映射、直邊共邊消除及 Mask／SMask。輪廓資料及掃描暫存全數借用同一文件池。P2 保存證據 108/108 相符，P1、P2、P3-1、P3-2 維持 PASS／GO。正式驗收門檻及後續階段沿用原放行條件。

## ADR-007　實檔阻塞修正檢查點

從 `60aa153` 接續。每類實檔首錯修正後重放全部十頁，已解除兩頁原始描邊 `Limit` 及兩頁內建 TrueType 字碼查表缺口。原首錯由 2 缺輪廓、6 曲邊、2 直邊限額，進展至 0 缺輪廓、10 曲邊、0 直邊限額。十頁仍均回傳一般曲邊文字填色 `Unsupported`，正式 P3-3 **NO-GO**。詳見 [實檔阻塞清冊](P3-REPLAY-INVENTORY.md)。

外部 Mask／SMask 已納入私有重放，保留各自的像素格位與取樣方式。新增原生字碼、窄描邊、面積加總、遮罩、Type 3、文字直邊裁切及缺失輪廓回歸。Windows Rust 1.85.0 鎖定離線 161 項通過，既有 stable fmt 與嚴格 Clippy 通過。P2 108 份保留證據相符，P1、P2、P3-1、P3-2 維持 PASS／GO。一般曲邊掃描、獨立整頁圖像校對、產品跨平台回歸與正式誤差門檻核准待完成。

## ADR-007　私有整頁重放與首輪實檔校準

接續 f4afdc3。描邊三次曲線以導數控制向量的凸錐限制筆邊法向偏差。對可表示的葉片以精確有理數比較叉積和前向內積，寬筆需要更窄的錐，遇到折返、深度或表示範圍不足則交由細分或回報限額。此界限適用於已表示的控制點，尚須校準仿射與細分捨入、尖點、接角和虛線定位的累積覆蓋誤差。有理數比較可改用 Euclid 連分數避開交叉乘積溢位，量化可改以精確半階界比較。面積 5/6 仍量化為 213，既有 361 組獨立比較保留。

Scene 裁切與填色接線涵蓋直邊、經精確證明等於直邊的單調三次曲線、文字直邊輪廓。一般曲邊的多輪廓交集尚待整頁覆蓋區間實作。取樣借用原圖片資產，精確仿射反算、最近鄰、預乘雙線性與邊界夾取已有測試。相同格位且皆最近鄰時可使用既有外部遮罩結果，其餘外部 Mask／SMask 仍須保存獨立格位與源像素。Normal／Compatible 和 Multiply 已通過獨立像素向量與合成整頁測試。其他混合模式按既有 Unsupported 處理，必要模式尚待實檔清冊確認。

私有重放已驗證 CropBox、UserUnit、四方向、Normal／Multiply 疊繪次序、內嵌圖片、整頁成功後交付直通 RGBA8，以及在後段遇到未支援幾何、超額、池不足和取消時無畫布交付。Type 3 使用 CharProc 的後續事件。一般曲邊字形及 Form 的完整重放仍待證據。這條入口限目前能力，產品驗收維持 NO-GO。

Windows 1.85.0 locked、offline 工作區 154 項通過，另以 Release 單獨執行唯讀實檔測試。6 份共 10 頁均建立 Scene，成功交付 0 頁。2 頁缺字形輪廓，6 頁在有輪廓的文字事件遇 Unsupported，2 頁在直邊路徑事件遇 Limit。每頁回到 Scene 的原存活量。128×128 校準中，文件池觀測峰值最高 18,730,675 B，工作完成約 0.40 秒，包含提早失敗的事件，不能推算成功頁的耗時。Ubuntu 完整產品驗收等待全部正式重放路徑完成。

## ADR-007　直邊裁切與描邊切線

clip 取得 Scene 矩形邊界及較早的父裁切索引。非矩形直邊路徑各自驗繞數，掃描時求交，避免先量化遮罩再相乘。合成 PDF 的兩層裁切精確覆蓋 1/4 px²，量化為 64。重複同一幾何維持 1/2 px²，量化 128。錯誤父連結拒絕，結果與暫存由文件池計量並歸還。曲線及文字裁切、圖像遮罩、取樣、混合與整頁重放尚未完成，維持 P3-3 NO-GO。

補上曲線虛線切點切線，供零長虛線端帽決定方向。以參數曲線的解析導數校對。最終 Windows Rust 1.85.0 locked、offline 工作區 144 項通過，包含前輪 125 項。fmt、stable 嚴格 Clippy 及繁中檢查通過。P2 的 108 筆雜湊全數相符。

## ADR-007　scan／coverage 數值檢查點

整頁活動邊表涵蓋半開端點、非零與奇偶、同向輪廓、反向孔洞、自交及三角形聯集。各列依頂點與交點分段，直邊面積用 checked i128 有理數積分。AA 關使用像素中心與向右射線。覆蓋量化在工作量、交點數、算術或池容量超限時傳回錯誤並歸還，整頁成功才交付。128×128 解析三角形 Windows Release 測例，池峰值 21,808 B，單次觀測 7.359 ms，歸還後 0 B。此數值僅描述單一小型樣本。

跨 Alpha 分界的案例由整頁掃描直接算出 213，對應精確面積 5/6。另以單像素 x 單調的參數三次曲線驗證 Bernstein 精確積分、裁切處局部細分與最終區間量化，限額或無法決定量化結果時傳錯。一般曲線與描邊輪廓的整頁誤差傳遞仍待校準。有理數接收可精確表示的二進位座標，碰到表示式超限即失敗。尚未證明真實密集頁面的成本及數值覆蓋率。

Windows Rust 1.85.0 locked、offline 工作區 142 項通過，包含前輪 125 項。fmt、stable 嚴格 Clippy 及五項 Release 掃描測試通過。正式門檻未變更，P3-3 產品 NO-GO。

## ADR-007　stroke 輪廓與曲線虛線

接續 5121fd2。新增弧長區間反解、短虛線跨曲線與直線、閉合接點、三種端帽與接角、折返及裝置空間一像素髮絲線。路徑與文字的私有入口使用同一輪廓程式，先依描邊時 CTM 還原使用者空間，再轉裝置座標。同繞向三角形須交非零掃描一次合成。輪廓兩趟計數及配置，區間緩衝區成長時新舊容量同時扣款。測試覆蓋限額、取消及失敗歸還。

Windows Rust 1.85.0 locked、offline 工作區 134 項通過，fmt 與 stable 嚴格 Clippy 通過。弧長反解與解析積分交叉比對。暫訂誤差和工作量仍需涵蓋複雜曲線及實檔。特別是折線細分的描邊法向誤差、曲線上零長方帽的切線方向與累積浮點區間，須在正式採用前獨立驗證。P3-3 產品 NO-GO。

獨立有理數參考證實既有面積為 5/6 px²，按草案半階向上量化為 213。分段積分與獨立多邊形裁切比對 361 組仿射斜率與截距一致。此證據只處理該類直線裁切，不改正式驗收門檻。

## ADR-007　stroke 虛線相位檢查點

描邊第一步已加入有界虛線相位游標。以使用者空間弧長前進，跨直線延續相位，奇數表走兩次，保留零長開啟段供端帽處理。短虛線測例逐段核對間隙。游標本身不配置。測試覆蓋工作上限、取消及受管接收端可回傳的配置錯誤。Windows Rust 1.85.0 鎖定離線建置與三項針對性測試通過，fmt 及 stable 嚴格 Clippy 通過。

後續依序完成曲線切點定位、閉合接縫與終點零長段、端帽、接角、尖點和髮絲線，再進入 scan／coverage。本檢查點未執行真實 Scene 重放。P3-3 產品驗收維持 NO-GO。

## ADR-007　path 有界細分檢查點

已建立核心私有 path 模組，借用 Scene／字形輪廓命令，透過可中止回呼交付子路徑。三次曲線以控制點對同參數弦線的偏差細分，並回傳弦長與控制多邊形長度。每次二分同步拆分弧長區間預算，限制深度及總工作量。實作沒有動態配置，呼叫端負責受管儲存。測試以原池驗證額度拒絕、回呼拒絕、取消和暫存歸還。

解析曲線與共線折返兩例均保留弧長，折返案例在深度 12 遇限，使用測例深度 20 通過。此為實驗限制，浮點結果、工作量上限與草案數值尚待樣本校準。Windows Rust 1.85.0 鎖定離線工作區 122 項通過，fmt、stable 嚴格 Clippy 通過。path 暫無產品重放入口。

## ADR-007　實作授權與 Scene 檢查點

專案所有者以 42f13c3 核准 C2＋C3 自研範圍及工程估算，核准獨立驗收方向。兩個暫訂數值仍待驗證和正式核准。P1、P2、P3-1、P3-2 維持 PASS／GO，P3-3 產品驗收 NO-GO。

有理數參考已驗證固定裁切、面積、量化及 Normal／Multiply 向量。交點 x=1/3 的面積區間寬 1/16777216 仍跨 A8 分界。二次曲線深度 6 的保守上界為 1/2048 px，支撐有限案例的可達性。完整參數三次曲線及複雜裁切仍待驗。[測例與限制](scripts/p3-review/oracle/README.md)

Scene 新增繪製來源、描邊時 CTM、文字線型、圖片插值旗標以及 Normal／Multiply 狀態。成對 PDF 保留相同路徑，但第二次繪製含旋轉與非等比縮放。測得 Q 恢復 CTM 與混合狀態，文字描邊及 ET 既有結果保持，圖片內容、旗標與事件順序可核對。虛線表由同文件池一次預扣並共用，測得保留舊表的額度拒絕、取消與完整歸還。受影響工作區 117 項、追加的虛線額度單測、Windows 1.85.0 鎖定離線、fmt 與 stable 嚴格 Clippy 通過。

目前 Multiply 僅保存於 Scene，須經 blend／replay 才能產生結果。REN-01 的實檔與模式清冊仍須逐案核對。圖片的 P3-2 既有資產已合成遮罩 alpha，若使用獨立插值或遮罩尺度需要保留遮罩來源資料，應在 sample 前完成成對檢查及必要補充。

## ADR-007　P3-3 最終工程決策

2026-12-17，接續 5c4bee9。[八模組決策及交接順序](ADR-007.md)與[異演算法驗收草案](P3-RASTER-DRAFT.md)已提交審議。新實驗限 scripts/p3-review/raster-h，重用原文件池程式及離線 QEMU。未變更產品依賴或接入渲染。P2 manifest.csv 的 108 份 SHA-256 全相符。P1、P2、P3-1、P3-2 PASS／GO，P3-3 正式重放 NO-GO。停在人工核准工程範圍、維護投入及驗收規則。下一步僅於核准後建立獨立參考與 Scene 成對測例，不重開 A、B 或候選搜尋。

## ADR-006　P3-3 替代架構評估

接續 63d8885，完成 [C1／C2／C3 比較](ADR-006.md) 與[最小原型](scripts/p3-review/raster-c/)。A、B 維持否決。C2 原型已驗證外層回收及實際文件共用池，但短虛線被畫成實線，內層暫存與渲染語意未過。P3-3 正式實作與重放維持 NO-GO。下一決策點為異演算法驗收草案及有限自研成本。P1、P2、P3-1、P3-2 維持 PASS／GO，保留 108 份 P2 證據。未接入產品、未啟動 P4。

## ADR-005 方案 B 最終檢查點

接續 66795dd 完成受管虛線與描邊控制組對照。方案 B 最終 NO-GO，正式 P3-3 重放 NO-GO。P1、P2、P3-1、P3-2 維持 PASS／GO。P2 清單 108 份 SHA-256 全相符。原型、完整兩段差異、雜湊與重現程序見 [raster-b](scripts/p3-review/raster-b/)。

## P3-3 方案 B 原型檢查點

接續 6fa6dd9 完成填色及遮罩子集、整頁逐列交付、文件池轉接及受管拒絕原型。虛線和描邊仍有未受管配置，完整接入 NO-GO。P1、P2、P3-1、P3-2 維持 PASS／GO，P2 清單 108 份 SHA-256 核對全相符。固定版補丁與重現資料在 [raster-b](scripts/p3-review/raster-b/)。

## 2026-12-17　接續 57b54e7 的 P3-3 配置複審

完成[限定決策](ADR-005.md)與[最小原型](scripts/p3-review/raster/probe.rs)。P1、P2、P3-1、P3-2 維持 PASS／GO。核對 acceptance-evidence/p2/manifest.csv 的 108 份 SHA-256 全相符。Scene 裁切與透明度部分完成。五項核算及接入判定均 NO-GO。下一個決策點為是否另案驗證雙庫可失敗入口與整頁重放。未改產品、未啟動 P4。

## P3-3 Scene 檢查點與點陣化阻擋

已驗證巢狀 W／W*、非矩形裁切、父狀態、填色／描邊透明度與 q／Q 復原。文字輪廓裁切於 ET 套用，圖片承接裁切與透明度狀態。路徑裁切的緩衝區由文件池管理。現有相容投影在需要尚未接上的重放功能時回報 Unsupported。

Windows Rust 1.85.0 鎖定離線 116/116。stable fmt、嚴格 Clippy 及 Rust 1.85.0 Release、doc 通過。六份 P2 實檔 DOCX 30/30 個解壓部件相同，108 份保留證據重新核對相符。JPEG 既有 9 則上游及路徑修補編譯警告仍列於矩陣。

P3-3 點陣重放 NO-GO。tiny-skia 0.12.0 與 tiny-skia-path 0.12.0 的內部程式路徑仍會以不可失敗的介面配置必要暫存，呼叫端畫布及分帶無法涵蓋。依 ADR-002 提交 [P3-3 限定架構複審](P3-ARCHITECTURE-REVIEW.md)，待確認補丁範圍或點陣化架構。P3-4 至 P3-6 依順序等候重放，P3 整體未放行。

## P3-2 IMG-01 產品驗收

ADR-004 的擴充原型在 Windows 與 Ubuntu 各通過 55 筆流程及全部 25 個配置注入點後，正式納入 jpeg-decoder 0.3.2。產品唯讀借用解碼前的資料，先比對 PDF 尺寸、完整掃描、來源及目標像素，依文件共用池預扣受管容量。失敗後釋放同步 Decoder，保存配置階段錯誤。成功移交按像素實際容量計入，轉 RGBA 與遮罩共存時各自計費。標記範圍、APP／ICC 容量與解碼器來源見 [ADR-004](ADR-004.md) 及 [建置矩陣](P3-BUILD-MATRIX.md)。

產品測試經正式入口驗證 JPEG XObject、內嵌 JPEG 終點、1/2 IDCT、漸進照片、旋轉角點、配置失敗後重讀及預算歸還。其餘倍率、末次讀取後取消及任意中繼資料上限由同版本雙平台原型驗證。Gray／RGB／Indexed、Flate、Decode、明確遮罩、色鍵、軟遮罩及共享放置使用正式 Scene。支援 ADR 核准的 8 位元 JPEG 子集。ICC 描述檔有容量限制，其色彩管理與非預設 JPEG DecodeParms 不在本批驗收。

Windows MSVC Rust 1.85.0 鎖定離線 115/115，stable 嚴格 Clippy、1.85.0 Release 與文件建置完成。六份舊 PDF 重轉的 DOCX 30/30 個解壓部件一致。一般產品功能圖只含 `platform_independent`，配置注入功能僅測試使用。既有 RustSec 快照 `e6a4960` 對 registry 控制組嚴格掃描零命中。產品逐檔 SHA-256 見 [雜湊](scripts/p3-jpeg/evidence/production-sha256.txt)。P3-2 PASS／GO，完整 Windows／Ubuntu 候選驗收仍依 P3-6 執行。

## P3-2 非 JPEG 資產檢查點

正式 Scene 已產生 Gray、RGB、Indexed 等像素資產與個別放置事件。驗證 Decode、色鍵及兩種遮罩，核對重複放置共用資產、來源、旋轉與鏡射角點。內嵌原始取樣及 Flate 分別以計算長度和 zlib 終點辨識資料結束。原始與壓縮資料內的空白加 EI 測例皆保留完整像素及後續路徑。像素和調色盤使用文件受管緩衝區，頁面目標像素含遮罩，快取命中依放置再次計數。

Windows MSVC Rust 1.85.0 鎖定離線測試共 113 項通過。P3-2 仍在進行，JPEG 正式接入待完成 ADR-004 驗收。相容 DOCX 圖片及文字裁切的輸出屬於後續子階段。

## P3-1 字型與文字驗收

Windows MSVC Rust 1.85.0 鎖定離線通過 111/111，含原有 108 項。新增三項產品測試，涵蓋直接 Type 3 d0、八種文字模式與 ET 裁切事件，以及垂直 CID／GID、PDF 度量、相容投影、版面與 DOCX 寫出。原有間接 Type 3 d1、W2／DW2 與 TJ、TrueType、CFF、ActualText 與重疊文字測試通過。垂直樣本使用同庫合成 CID CFF，PDF SHA-256 為 `69d03a6afd9490136441a8e3537daefdd1d5a8090709d9cdf27203bd1941f781`。CLI 寫出後解壓驗證正文為「漢漢漢」。

六份基線 PDF 共 10 頁，來源 SHA-256 與 P1 探查相符。六份 DOCX 逐個解壓部件比對皆相同，共 30/30，表格數依基線順序為 1、3、3、1、3、0。P2 manifest 的 108 份保留證據重新核對大小及 SHA-256 全數相符。stable 格式與嚴格 Clippy、1.85.0 Release 與文件建置通過。

P3-1 TXT-02 通過。一般字型的模式 4–7 保留輪廓與 ET 裁切事件，其像素重放屬於 P3-3。含實際文字裁切的頁面在相容投影明確回報 Unsupported。Type 3 依 ISO 32000-1 §9.3.6 執行 CharProc，只在模式 3 隱藏繪製。JPEG 的放行及接入結果見最新 P3-2 紀錄。

## 2026-12-16　JPEG 配置複審

Windows 與 Ubuntu Rust 1.85.0 鎖定離線各通過 35/35 筆原型驗證，含 10 個配置失敗注入點。從 248f6ed 接續。[ADR-004](ADR-004.md) 採用同版可失敗配置原型，維持 ADR-003 同步工作者。固定樣本核算、受管配置傳錯與失敗回收 GO。其餘配置及產品驗收未完成，JPEG 正式接入 NO-GO。見[重現與證據](P3-BUILD-MATRIX.md)。P1、P2 維持 PASS／GO，P3-1 部分完成，沿用 Windows 108 項通過紀錄。本輪未修改產品、重跑字型測試或啟動 P4。

## 2026-12-16　P3-1 嵌入字型與 Type 3 產品檢查點

從 `f04477d` 接續，正式 Scene 新增受管的 TrueType、OpenType/CFF、裸 CFF1 與 CID CFF 字形輪廓。ActualText 保留原繪製事件，Type 3 CharProc 沿用遞迴、指令及取消限制。Windows Rust 1.85.0 共 108 項測試通過，六份 10 頁基線重轉後 30/30 部件與保存的 P2 輸出相同。P3-1 的垂直端到端及其餘正式驗收待完成。新增 JPEG 系統配置失敗的[契約複審事項](P3-ARCHITECTURE-REVIEW.md)，P3 正式產品尚未放行。

## 2026-12-16　JPEG 工作生命週期複審完成

從乾淨的 `999d996` 接續。[ADR-003](ADR-003.md) 採用 0.3.2 的同步工作者最小修補。工作生命週期、預算契約、取消與錯誤、P3-2 正式實作均 GO。Windows 與 Ubuntu Rust 1.85.0 各通過 25 項原型案例，客體正常關機。詳見[原型證據](P3-BUILD-MATRIX.md)及[限制](P3-ACCEPTANCE.md)。本輪僅變更文件及獨立原型。P3-1 仍待完成，其後依既定順序接入 JPEG。P3 正式產品尚未通過。

## 2026-12-16　P3-1 垂直度量檢查點

正式 Scene 已支援 Identity-V 的 W2／DW2 度量、垂直原點及 TJ 調距。Windows Rust 1.85.0 鎖定離線測試 103/103，stable 嚴格 Clippy 通過。P2 保留證據 108/108 通過大小與 SHA-256 核對。未新增相依。P3-1 其餘字型及驗收項目仍待完成。P3-2 的 JPEG 工作生命週期需 [Astra 架構複審](P3-ARCHITECTURE-REVIEW.md) 後才可接入。

## 2026-12-16　P3-0 重大架構複審完成

接續 92d54ac。P3-0 GO，核准從 P3-1 分階段實作，P3 產品尚未驗收。選用 skrifa 0.44.0、jpeg-decoder 0.3.2、tiny-skia 0.12.0 及應用層 png 0.18.1。維持 Rust 1.85.0、原有 Deflate 與 P2 產品鎖定檔。整合原型獨立於工作區。未加入產品相依，未修改參考專案，未啟動 P4。

下一步依 [ADR-002](ADR-002.md) 與[實作交接](P3-ACCEPTANCE.md)開始 TXT-02。JPEG 優先核算取樣、原始係數及背景工作，驗證最後一次讀取後的取消。詳見[重大架構複審](P3-ARCHITECTURE-REVIEW.md)和[建置矩陣](P3-BUILD-MATRIX.md)。

## 歷史紀錄　P3-0 初次預檢

2026-12-16 從 `9a5235b` 啟動 P3。P1、P2 維持 PASS／GO，正式 P2 產品提交為 `9b18f85`。逐筆核對 P2 證據 108/108 相符。

**初檢時 P3 NO-GO，已由上方複審取代。** Windows MSVC Rust 1.85.0 鎖定離線建置通過五個分開的候選原型。規格 §06 所述的 `image 0.25.10` 實際要求 Rust 1.88.0。直接使用 `png 0.18.1` 配合 `flate2 1.1.10` 通過透明 RGBA8 往返測試。`zune-jpeg 0.5.15` 的尺寸選項拒絕超限來源，已用合成樣本驗證 `jpeg-decoder 0.3.2` 的解碼縮放作為待複審備案。P3 產品功能尚未開工。

本輪 RustSec 資料記錄 `ttf-parser 0.25.1` 已停止維護。Windows 的 Fontations 裸 CFF1 原型已成功取得輪廓與字寬。

沿用 P2 QEMU 快照在 Ubuntu 24.04.5 x64 Rust 1.85.0 離線重驗，五個候選原型建置通過，`image 0.25.10` 的 MSRV 衝突結果一致。六份鎖定檔雜湊相符，客體正常關機。

[P3 驗收條件](P3-ACCEPTANCE.md) · [Astra 架構複審需求](P3-ARCHITECTURE-REVIEW.md) · [P3 階段報告](P3-FINAL-REPORT.md)

## P2 清理與 P3 開發前交接

P1、P2 維持 PASS／GO。正式受測產品提交為 `9b18f85`。已將正式 CLI、六份 DOCX、Office 另存副本與原始驗收證據移存至本機 `acceptance-evidence/p2` 並核對 SHA-256。清理後 D 槽可用空間增加 4,824,567,808 位元組（4.493229 GiB），QEMU 離線環境保留。P3 尚未啟動。 [清理與交接報告](P2-CLEANUP-REPORT.md)

## 2026-12-15 最終判定

**P2 PASS／GO。** 正式受測產品提交 `9b18f8538d2785512e40c65b21619405316888e6`。Windows MSVC 1.85.0、stable 1.100.1 與 Ubuntu 24.04.5 x64 離線回歸各 102/102。Word 16.0、Writer 26.8.3.1 各 6/6 開啟、編輯、另存及重開。本輪自 8229d2b 接續，新增 8 項合成回歸，完成房屋稅跨列地址與雙語欄位修正。QEMU 已正常關機。正式輸出及驗收證據保留於本機 target。尚未進入 P3，未推送或發布。 [最終驗收與證據](P2-FINAL-REPORT.md)

## 歷史判定（以下為本輪修正前的結果）

## 2026-12-15 續驗結論

**P2-5 NO-GO，P3 未放行。** 已解除先前的封裝阻塞。自 `952b8ab` 接續，`74c8278` 改用 Deflate，`17a100d` 修正基線順序，`0c0c6c7` 修正稅籍編號格線與欄名順序。六份正式輸出在 Word 和 Writer 均可編輯、另存與重開。兩份房屋稅表恢復 12 格。填寫範例的跨列地址與中英並列表單的閱讀順序尚未達標。詳見[最終驗收報告](P2-FINAL-REPORT.md)及[修訂決策](ADR-001.md)。

## 以下為截至 952b8ab 的歷史紀錄

更新日期 2026-12-15。Rust 2024 workspace 在 Windows x64 MSVC 開發，預設 Rust 1.100.1，宣告 MSRV 1.85.0。保留既有 BeautifulRust 共用 lints、`clippy.toml` 與自有程式碼的 `forbid(unsafe_code)`。

## P2 啟動與判定

**依使用者指示暫停於 P2-5。** 已停止本機 Ubuntu 測試虛擬機器，尚無此候選的 Ubuntu 測試結果。程式提交截至 `cf12aa6`，複審與待驗證清單見 [暫停進度報告](P2-REVIEW-FINAL.md)。

**P2-5 NO-GO，DOCX 封裝待複審。** Word 16.0 通過六份正式候選的編輯重開，LibreOffice Writer 26.8.3.1 無法載入 rawzip 0.5.3 產生的 Stored 串流封裝。相同 XML 改為 Deflate 診斷封裝後，Writer 通過 6/6。依 ADR-001 暫停封裝變更，保留原驗收標準。 [候選驗收與複審](P2-REVIEW-FINAL.md)

**P2-4 Windows 寫出通過。** `pdfword-cli --convert <PDF> <DOCX>` 使用 ADR-001 的鎖定相依與 Stored 封裝。先寫出房屋稅空白書表，再寫出其餘五份。六份皆通過 ZIP CRC、XML 及部件檢查。Word 16.0 實際開啟、插入驗收文字、另存及重開，保留表格數。完整內容核對、LibreOffice Writer 和 Ubuntu 離線驗收仍待完成。

**P2-3 基準版面通過。** 已從唯讀 v1.0.0 參考版移植相容投影及版面規則。六份 PDF 分析共 10 頁，表格數依序為 1、3、3、1、3、0，與歷史基準相符。字形索引保留來源群組，兩種座標檢視以非零框、旋轉與 UserUnit=2 驗證。全工作區 88 項測試通過。

**P2-2 基準解譯通過。** `PdfDocument::read_scene` 產生依繪製順序排列的文字與路徑、來源定位及矩形裁切，支援基準所用字型／CMap、ActualText 與巢狀 Form 的區域狀態。Windows MSRV 通過 51 項，嚴格 Clippy 通過，六份基準 PDF 共 10 頁均產生 Scene。 [實作證據](P2-ACCEPTANCE.md)

**P2-1 PASS（Windows）。** 共用內容快取按已知頁面引用保留，快取占用限於受管緩衝區上限四分之一，最後一頁成功走訪後釋放。快取未命中時實際解碼仍計入預算。語法前瞻只扣除尚未掃描的位元組。走訪新增可失敗回呼，交付實際物件、世代與檔案位置。Windows 1.85.0 與 1.100.1 均通過 49 項測試、嚴格 Clippy 通過，原 P1 真實 PDF 探查 6/6、10 頁通過。

**架構 GO，P2 實作 GO，P2 功能 NO-GO。** e99bc0c 所列的相容寫出問題已由 [ADR-001](ADR-001.md) 解決。全工作區維持 Rust 1.85.0，在應用層保留版面與表格演算法，採 quick-xml 0.41.0、rawzip 0.5.3 寫出。最小合成原型通過 Windows MSRV 建置、封裝及指定表格屬性核對。完整六檔轉換和候選版安全驗收待實作。 [複審報告](P2-ARCHITECTURE.md) · [分階段計畫](P2-ACCEPTANCE.md)

本次以固定鎖定檔離線建置 `93906dd`，重新確認六份基準 PDF 的 SHA-256、版本、`startxref` 與頁數。既有 `--inspect` 讀取共 10 頁，離開碼均為 0。DOCX 轉換、欄位比對及 P2 安全驗收尚待執行。

## 安全驗收政策與 P1 判定

**P1 PASS／GO（2026-12-13）。** 候選來源 `b924744` 通過 Windows x64 MSVC 與 Ubuntu Linux x64 離線回歸，每個平台均通過 46 項。六份實檔與 Rust 1.85.0 確認通過。此輪到 P1 驗收為止。

2026-12-12 起，依專案所有者決策採行十項必要安全驗收。AI 平台的資安存取審查和代理程式的工作區寫入權限限制了正式 Quick 所需的唯讀委派，故 Cloudflare Quick 與 Deep 改列為選用強化措施。正式 Quick 維持未完成，既有稽核紀錄、失敗原因與隔離環境證據保留。每項門檻及其證據見 [技術規格 §07](pdfword-Rust-Spec.md) 與 [BASELINE.md](BASELINE.md)。

| 項目 | 狀態 |
|---|---|
| P1 核心 | SYN-01／02／03、FIL-01、DOC-01 及 CLI 探查已完成。每份文件 256 MiB 的統一受管緩衝區計數已加入，原有個別上限全部保留。 |
| 一般防禦性審查 | P1 引擎與 CLI 已完成審查，確認漏洞 0 項，受管緩衝區改動後已複查相關項目。 |
| 第三方相依套件 | 2026-12-13 以 `cargo-audit` 0.22.2 重驗產品鎖定檔。RustSec 快照 `9af89d8`（2026-12-11），8 個套件、0 筆命中。 |
| 輸入、邊界、整數運算 | 已審查並通過 P1 相關回歸，涵蓋循環、截斷、畸形長度及配置大小溢位。 |
| 資源限制、記憶體與取消 | P1 上限、計數歸還及取消已有驗證。256 MiB 適用於受管緩衝區，程序整體工作集尚未量測。 |
| Windows 品質檢查 | 格式、全目標編譯、全目標與全功能嚴格 Clippy、Release 建置及文件建置通過。 |
| 單元與整合測試 | Windows x64 MSVC、Rust 1.100.1：25 項單元及 21 項整合，共 46 項通過。 |
| MSRV | Rust 1.85.0 編譯及 46 項測試通過。 |
| 真實 PDF | 以 Release CLI 執行 `verify-p1.ps1`。六份頁數依序為 1、2、2、1、3、1，共 10 頁，版本、startxref 與 SHA-256 全部相符。 |
| PDFium 執行階段相依 | Cargo 依賴與功能樹及 Windows Release CLI 的 PE 匯入表均無 PDFium。 |
| 台灣繁體中文 | `zhtw-guard` 的現行 P1 文件及程式範圍通過。歷史 PDFium 評估報告的五處提示留存於驗收紀錄。 |
| Release 預測器 | i5-8600K，單一 64 MiB 串流：最差的 TIFF 1 位元 1,902 ms，其餘 204–614 ms。整份文件最壞推算約 15 秒，可以取消。 |
| 模糊測試與 ASan | cargo-fuzz 0.13.2 加 nightly 1.102.0（2026-12-11）在 Windows MSVC 啟用 AddressSanitizer。兩個目標合計 3,008,292 次執行，沒有當掉、逾時或記憶體超限。 |
| Windows 限制 | 不在 cargo-fuzz 官方支援範圍，需要 VS 的 ASan DLL，且 libFuzzer 的子程序功能（如 merge）在含空白的路徑下會失敗。 |
| 跨平台離線回歸 | Windows x64 MSVC、Ubuntu 24.04.5 LTS x64 各通過 25 項單元及 21 項整合測試，包含既有 10 項 P0 單元測試。 |

本輪重跑 Windows 品質檢查、MSRV、真實 PDF 驗收與產品相依套件掃描，補齊候選版 Ubuntu 離線回歸。沿用 `e4fc815` 的預測器量測和 `cd870b5` 的 ASan 模糊測試，兩組證據對應的受測來源與鎖定檔經比對一致。產品程式碼維持既有實作。 [驗收紀錄](BASELINE.md)

## 已完成

| 規格 | 實作及模組 |
|---|---|
| SYN-01 | `syntax/object.rs` 解析註解、名稱跳脫、原始位元組字串、數字、布林、null、陣列、字典與間接參照。檢查間接物件標頭及 Length。 |
| SYN-02 | `syntax/xref.rs` 處理傳統表、XRef 串流的 W／Index／Size、同修訂補充串流及 Prev。從新到舊合併，釋放及未定義項目遮蔽舊記錄。 |
| SYN-03 | `syntax/resolver.rs` 延遲讀取有效物件，核對編號、世代、ObjStm 的 N／First 及索引，分別追蹤解析中、解碼中及已完成的物件。 |
| FIL-01 | `filters.rs` 依 Filter 順序對應 DecodeParms，支援 Flate、TIFF 與 PNG 預測器、ASCIIHex、ASCII85 及 RunLength。檢查 zlib 結尾、校驗值、預測器列配置與解碼預算。 |
| DOC-01 | `document.rs` 走訪 Catalog／Pages／Kids，核對 Parent 和 Count，解析繼承的 MediaBox、CropBox、Rotate、Resources 與頁面 UserUnit。提供逐頁、有序的 Contents 片段，供單一內容讀取狀態消費。 |
| CLI 與契約 | `src/bin/pdfword-cli.rs` 沿用 `--inspect <PDF 路徑>`、版本與 startxref 首行及離開碼，新增頁數第二行。保留舊 `syntax::inspect` API。錯誤附階段和代碼，在可取得時附頁碼、物件及位移。 |
| 資源管理 | `buffers.rs` 依規格 §05 實作每份文件 256 MiB 的受管緩衝區計數，涵蓋濾鏡各階段輸出、交叉引用串流、內容串流解碼結果及 ObjStm 快取。釋放時由 `Drop` 歸還。`Limits.buffers` 可調低上限，`PdfDocument::buffer_usage()` 回報用量與峰值。 |
| 驗收 | `tests/p1.rs` 含 21 項合成整合測例，其中 3 項由防禦性審查新增、3 項由受管緩衝區補強新增。單元測試 25 項，其中 6 項測試受管緩衝區。總計 46 項，兩個平台均通過。六份基準實檔共 10 頁均符合。 |

## 規格釐清與限制

- 兩份房屋稅 PDF 的混合修訂主表含 `0 0`，補充串流的物件編號等於該串流的 Size，且仍落在主表的 Size 內。混合表支援這種配置，獨立串流仍按其 Size 驗證。兩份遺產稅 PDF 的物件索引指向標頭前的換行。接受單一 LF、CR 或 CRLF，仍需核對緊接的物件編號與世代。
- DOC-01 的 Contents 陣列在本階段已完成連續供應、順序與濾鏡驗證。依同一規格的 OPS-01，運算子、跨串流圖形狀態的實際執行及 Form 留在 P2。現有 Engine／Document／Page 轉換契約保留，P1 結構入口為 `PdfDocument`。
- 預設來源 128 MiB、最多 4,096 頁以及參照深度 64。交叉引用表項、語法值與頁面內容參照各最多 100 萬筆，最多走訪 1,024 個交叉引用表或串流。檢查長度、算術與解碼區塊取消。ObjStm 的解碼快取最多 64 MiB，濾鏡單段輸出最多 64 MiB，累計最多 512 MiB。編碼資料也以 512 MiB 累計計量，涵蓋可能沒有輸出的處理工作。上述緩衝區另外受同時存活 256 MiB 的受管計數限制。輸入本身、表項索引與已解析物件值不在受管計數內，由各自的上限約束。程序整體工作集尚未量測。
- 共用內容串流重複扣除解碼預算，以及數字後間接參照前瞻重複計入語法位元組，兩項維持 P2 待辦。
- 診斷已提供階段、錯誤碼與可取得的頁面、物件和位移。完整 Diagnostic 欄位及 GUI 映射依 P4 整合。規格 §07 把雙路 CI 列在 P0，現階段無獨立 P1 CI 條件。P0 的參考 CLI 缺 DLL 路徑、雙路 CI、每頁診斷與內容摘要維持待辦。
- 新增唯一直接第三方依賴 `flate2 =1.1.10`，僅啟用 Rust 後端，支援分塊 zlib 解壓與結尾檢查。傳遞依賴由 Cargo.lock 固定。以 `cargo tree` 的 features 和 normal,build 檢視、`cargo metadata --locked`、本機套件來源與建置輸出核對。無 Cargo `links`。唯一傳遞 build.rs 來自 crc32fast，查詢 Rust 版本並輸出 cfg，無原生連結指令。檢視 flate2 的原生後端 feature 條件及依賴 SIMD 使用的 CPU feature 分派。未執行傳遞套件全面記憶體安全稽核。著作權與授權條文見 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)。

## 正式 Quick 稽核歷史紀錄

本節的 P1 NO-GO 為 2026-12-12 當時的判定。2026-12-13 的最終驗收以 `b924744` 的 Windows 與 Ubuntu 證據及 `93906dd` 驗收提交取代該階段判定。正式 Quick 保留未完成紀錄。

舊政策下，P1 因唯讀委派自我檢查、漏洞挖掘、候選獨立驗證與最終覆蓋檢查未完成而維持 NO-GO。當時 Codex CLI 已登入，唯讀委派自我檢查仍未執行。run-2 的 9 筆覆蓋單元均為 `deferred`，漏洞挖掘 0 輪、最終覆蓋檢查 0 次。一般防禦性審查、複查及短時間模糊測試均在可寫入的工作區進行，正式 Quick 的狀態維持未完成。run-2 的標的是 `02845ec`，日後若選擇對新版執行正式 Quick，須更新稽核標的與覆蓋帳本。

Cloudflare Security Audit Skill 的 Full Audit Mode 採 `quick`，範圍為 P1 CLI、引擎及相依，來源提交 `02845ec`。完成四項唯讀來源盤點。兩支官方驗證器均回報 `OS no-follow and nonblocking input protection is unavailable`，離開碼均為 1。Windows Node.js 缺少 `O_NOFOLLOW` 和 `O_NONBLOCK`，覆蓋帳本驗證前不得開始挖掘。8 項規劃覆蓋單元延後，漏洞挖掘 0 輪，最終覆蓋檢查 0 次。沒有已確認漏洞紀錄，也沒有已完成的漏洞驗證。稽核動態驗證所需的 OS 隔離亦未證實。稽核資料在 `C:\Users\max00\security-audit-skill\stardust-sea-pdf\run-1`。

### 上一輪阻塞查核

- 固定 Cloudflare 上游 `b76cf16b6b6b9d386f37ca15dbc8b4d292c9a7f6`。新版原版驗證器已內建 Windows 一般檔案與開啟前後識別檢查。本機用 Node.js 26.15.0 重驗，前次 8 筆延後單元及空 findings 均以離開碼 0 通過結構驗證。前次稽核報告仍保存原結果。 [Cloudflare 官方版本](https://github.com/cloudflare/security-audit-skill/tree/b76cf16b6b6b9d386f37ca15dbc8b4d292c9a7f6/skills/security-audit)
- Linux Node.js 對應核心的 `O_NOFOLLOW` 與 `O_NONBLOCK`。同一上游提交的公開 Actions 紀錄已在 Ubuntu 26.04、Node.js 22 通過兩支驗證器的符號連結及 FIFO 測試，提供執行相容性證據。 [上游測試紀錄](https://github.com/cloudflare/security-audit-skill/actions/runs/48402506571/job/148655760773)
- 標準 GitHub Hosted Ubuntu VM 預設可連外，工作帳號可免密碼使用 `sudo`。目前沒有專用 Runner 上的沙箱證據。可評估使用固定的 `ubuntu-24.04` 建立內層 OS 隔離，逐項實測網路、乾淨環境、唯讀來源及工具鏈、scratch 寫入、程序限額和證據移轉。 [GitHub Runner 規格](https://docs.github.com/en/actions/reference/runners/github-hosted-runners) [Cloudflare 隔離規則](https://github.com/cloudflare/security-audit-skill/blob/b76cf16b6b6b9d386f37ca15dbc8b4d292c9a7f6/skills/security-audit/SKILL.md#universal-execution-safety)
- 工作區無 Git 遠端。尚待私人預檢授權及免費額度確認。只讀的 GitHub 用量查詢回傳 404，實際剩餘額度及超額支出阻擋設定未證實。本次未啟動 Runner，未將 P1 資料上傳。漏洞挖掘、候選驗證及最終覆蓋檢查皆未執行。 [GitHub Actions 計費說明](https://docs.github.com/en/billing/concepts/product-billing/github-actions)

### 專用私人 Ubuntu Runner 預檢

2026-12-12 預檢 **PASS**。使用者已確認 GitHub Actions 付費預算為 $0、`Usage blocked` 與 `Included usage alerts` 均已啟用。專用倉庫驗證為 `PRIVATE`，只含五份通用合成測例及預檢檔案。成功的標準 `ubuntu-24.04` 工作耗時 10 秒。Runner 上的 Cloudflare 原版驗證器、安全隔離與證據移轉測例全數通過。未修改預算設定、未上傳 P1 原始碼、稽核資料或真實 PDF。 [私人 Runner 成功紀錄](https://github.com/Kaido-MSVC/ubuntu-isolation-preflight-08aa20c/actions/runs/48966910891)

此環境可作為正式 Quick 的動態驗證候選。正式執行仍需確認 P1 資料移轉與代理程式委派的授權，以及離線可用的工具鏈與依賴如何唯讀掛載。預檢未執行 P1 程式、漏洞挖掘、候選驗證或最終覆蓋檢查。

### 正式 Quick 稽核進度（2026-12-12）

| 項目 | 目前狀態 |
|---|---|
| 範圍與資料移轉 | 依本次授權，從提交 `02845ec` 取出 P1 引擎、CLI、合成測例、Cargo 設定及鎖定檔，推送至既有私人倉庫的 `p1-quick-audit` 分支。六個既有快取的供應套件共 159 個檔案、968,223 位元組，Git 暫存內容已逐檔比對 Cargo 校驗值。真實稅務 PDF、個人資料、憑證與其他專案未移轉。 |
| 官方驗證器與隔離 | 標準 `ubuntu-24.04` 重新通過固定提交 `b76cf16b6b6b9d386f37ca15dbc8b4d292c9a7f6` 的原版驗證器檢查與通用隔離測例。正式試跑另確認 P1 來源、工具鏈與依賴均唯讀，沙箱無外部路由。 |
| 正式試跑資源 | 核心實測為 150% CPU 配額、768 MiB 記憶體、交換空間停用、64 個工作上限。已配置 512 MiB scratch、128 MiB 單檔上限及 120 秒執行上限。 |
| 離線回歸建置 | 第一輪回報 `linker cc not found`。第二輪在允許清單明確指定唯讀掛載內的 `/usr/bin/gcc`，實際在 Rust 1.100.1 Linux x64 執行 `cargo test --workspace --offline --locked`，19 項單元及 15 項整合測試全數通過。工作耗時 32 秒，scratch 的建置輸出 71 MiB。 |
| Quick 正式查核 | 本機 9 筆規劃覆蓋單元已通過原版帳本驗證。原生子代理程式繼承了當前工作區的寫入權限，固定版官方技能排除以此方式做正式審查。兩次檔案來源盤點委派另被平台的資安自動審查阻擋。尚未執行漏洞挖掘、候選獨立驗證或最終覆蓋檢查。 |

[第一次正式 Runner 紀錄](https://github.com/Kaido-MSVC/ubuntu-isolation-preflight-08aa20c/actions/runs/48968221569/job/150612808284) [第二次正式 Runner 紀錄](https://github.com/Kaido-MSVC/ubuntu-isolation-preflight-08aa20c/actions/runs/48968971208/job/150615177038) [官方審查者權限要求](https://github.com/cloudflare/security-audit-skill/blob/b76cf16b6b6b9d386f37ca15dbc8b4d292c9a7f6/skills/security-audit/DELEGATION.md)

### 防禦性程式碼審查（2026-12-12）

| 項目 | 結果 |
|---|---|
| 範圍 | 引擎全部模組、CLI 與鎖定相依。原始碼和 run-2 標的 `02845ec` 相同。 |
| 分類 | `confirmed` 0、`needs_validation` 0、`rejected` 8、`hardening` 3。 |
| 修正 | 未發現需要修改引擎的安全問題，沒有修改產品程式碼。 |
| 新增測試 | 1 MiB 堆疊下三種遞迴同時達到上限、ObjStm 長度自我循環、濾鏡鏈超過 16 個。 |
| 相依套件 | 本機 RustSec 資料庫（2026-12-11）的 `cargo audit` 回報 0 筆。 |
| 後續狀態 | 受管緩衝區計數、預測器 Release 量測與模糊測試配置都已在同日補強完成，見下節。（更正：先前寫「未安裝 `cargo-fuzz`」，是依當時查詢找不到指令。複查後確認本機已有 cargo-fuzz 0.13.2。） |

詳細依據見 [BASELINE.md](BASELINE.md) 的「防禦性程式碼審查」。

### P1 受管緩衝區補強（2026-12-12）

| 項目 | 結果 |
|---|---|
| 實作 | 新增 `ManagedVec` 與 `BufferPool`，依容量先扣後配置，`Drop` 時歸還。倍增超出預算時退回剛好的容量。原有個別上限與文件累計解碼預算全部保留。 |
| 測試 | 新增 6 項單元與 3 項整合測試，涵蓋配置、釋放、超額、錯誤路徑歸還與 ObjStm 快取。46 項測試在 Rust 1.100.1 及 1.85.0 都通過。 |
| 預測器量測 | i5-8600K、Release、七輪中位數，單一 64 MiB 串流：無預測器 204 ms，TIFF 1 位元 1,902 ms，TIFF 8 位元 426 ms，TIFF 16 位元 298 ms，PNG Up 376 ms，PNG Paeth 614 ms。最差的 TIFF 1 位元推算整份文件最多約 15 秒，可以取消。 |
| 品質檢查 | fmt、嚴格 Clippy、build、doc（`-D warnings`）、zhtw-guard 都通過。六份實檔共 10 頁通過。 |
| 安全證據 | 產品程式碼已變更，run-2 標的過期。前次審查的 8 項排除結論已在新程式碼上重新確認，但不是正式稽核。 |

詳細資料見 [BASELINE.md](BASELINE.md) 的「P1 受管緩衝區補強」。

### P1 模糊測試配置（2026-12-12）

| 項目 | 結果 |
|---|---|
| Windows MSVC | 官方 README 標示不支援 Windows。本機用 nightly 1.102.0 加 VS 的 ASan 執行環境實測，建置及執行都成功，屬於非官方支援路徑。 |
| 配置 | `fuzz/` 是獨立 workspace，有 `open_document`、`decode_stream` 兩個目標，加上合成種子、PDF 詞彙字典及 `scripts/fuzz.ps1`。產品相依與 `Cargo.lock` 不變，預設工具鏈仍是 stable，MSRV 仍是 1.85。 |
| 結果 | 各跑 5 分鐘，共約 300 萬次執行，沒有當掉、逾時或記憶體超限。 |
| Ubuntu Runner | 本次不需要使用。日後若要在官方支援平台交叉驗證，需要唯讀提供 nightly、fuzz 專用套件與 C++ 編譯器，並取得推送授權。 |

### 本日清理（2026-12-12）

清理前確認沒有測試程序在執行。移除 `target`（含 `target/fuzz`）、重複的模糊測試語料、空的 `fuzz/artifacts` 及工作階段暫存。語料以 libFuzzer merge 精簡為 `open_document` 992 筆、`decode_stream` 599 筆，覆蓋沒有損失，留在本機。

| 量測 | 清理前 | 清理後 |
|---|---:|---:|
| 專案檔案數 | 4,445 | 1,752 |
| 專案目錄數 | 548 | 112 |
| 專案總容量 | 430,988,432 位元組 | 1,103,875 位元組 |
| D 槽可用空間 | 84,333,146,112 位元組 | 84,699,054,080 位元組 |

D 槽實際釋放 365,907,968 位元組，Git 工作樹在清理前後都是乾淨的。工具鏈、cargo-fuzz、cargo-audit、全域 Cargo 快取、`D:\projects\pdfword`、私人倉庫及稽核證據都沒有更動。細節見 [BASELINE.md](BASELINE.md) 的「本日結束狀態與清理」。

## 接續位置

### P1 階段結束

`b924744` 階段放行候選版的 Ubuntu Linux x64 離線回歸已完成。先前私人 Runner 的隔離證據與 `02845ec` 的回歸結果保留於歷史紀錄。正式 Quick 與 Deep 仍依現行規格列為選用項目。 [BASELINE.md](BASELINE.md)

### P0 遺留項目

參考 CLI 實跑與缺 DLL 驗證、雙路 CI、每頁診斷與內容摘要。規格 §07 把這些列在 P0，目前都還沒完成。

### P2 接續位置

P1 核准後，從 `PdfDocument::visit_page_contents` 逐頁接入 OPS-01，在第一份空白書表上驗證跨 Contents 的圖形狀態，再接續 TXT-01、基本表格線、Form 與相容 DOCX。P2 同時處理以下事項：

- 共用內容串流重複扣除解碼預算。
- 數字後的間接參照前瞻重複計入語法位元組。
- 依實際需求決定預測器是否加入整位元組快速路徑。
- 視需要在官方支援的 Linux 上做較長時間的模糊測試。

本次探針共用 `target`，候選版本與雜湊見 [建置明細](P2-BUILD-MATRIX.md)。
