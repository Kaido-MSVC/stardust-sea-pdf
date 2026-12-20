# P3 重大架構複審報告

## 2026-12-20　ADR-007 內部填色改良與描邊決策點

### 填色複審與實作範圍

基準 `27b68c6` 的快速積分只處理單輪廓、最多 64 點且完全落在裁切內的形狀。真實字形包含多個互相交疊的封閉輪廓。活動邊要對同一字形反覆展開、排序及積分，細分又會增加下一輪成本。檔 0 事件 0 在 9、12、15 位精化分別有 615、1,372、1,658 條邊，第三輪耗盡工作量。檔 4 頁 2 事件 255 在 18 位精化達 4,096 條邊。僅改成不同輪廓完全分離才積分，十頁首錯無進展。

保留 scan／coverage 介面與活動邊備援。改用水平範圍排序縮小同輪廓配對集合，確認單調性、相鄰接觸與非相鄰分離，以有向面積確認各閉合輪廓方向。跨輪廓的完全反向共邊逐對相消，保留原輪廓供繞數查詢。假設自身方向 s，其他輪廓繞數 n，填色指示函數 f，局部 Green 權重為 `s × (f(n+s) − f(n))`。同向重疊、孔洞與奇偶規則因此可以分別處理。

控制框分離使用 2⁻⁴² px 向外取界，軸限仍為 ±8,192 px。右側曲段沿射線的淨穿越由端點決定，跨越測試框時同步細分。無法分離的部分以 y 總變差乘上裁切後 x 的上界涵蓋未知正負貢獻。矩形交集直接限制每格積分域，反射及換軸同步校正方向。上下界量化同階才交付。非矩形裁切、無法證明單純或未收斂時仍受原活動邊路徑與剩餘額度限制。

原 64 點是避免平方配對的快速路徑條件。改用已計費的排序與局部配對，來源點、候選堆疊及積分片段各受既有邊數限制。原先試算預留剩餘工作的四分之一，現改由局部積分依實際用量與活動邊共用全部剩餘工作。沒有重新配發額度。高成本字形可能使備援無額度可用，仍回傳 Limit。文件池預扣、取消傳遞與每頁、每次繪製限額維持不變。

### 需決策的曲線描邊

重放中四頁的文字皆為 mode 2。填色完成後，`stroke/scene.rs` 經 `path::flatten_with` 逐段檢查弦偏差及法向錐。非零筆寬以半徑和 CTM 上界限制法向誤差，法向容許值只有 1/131,072 px。細分點在輪廓計數和生成時至少各處理一次。每子路徑 196,608 ÷ 64 = 3,072 單位，在已有 1,536 個頂點且還需新增時即無法完成。事件三角形還受 4,096 ÷ 3 = 1,365 個限制。現有失敗均發生於前者，未把後者推定為已觸發。

**提請核准一個限定的描邊原型**，讓實線曲段保留參數區間與偏移邊界包絡，直接交給覆蓋器求並集面積。保留既有直線、虛線相位、髮絲、端帽與接角基準。這會改變目前 stroke → triangles → clip 的資料契約，故停在複審，未實作。若維持全三角形契約，須提出可在固定邊數內證明同等幾何及面積的方案。兩者都不放寬誤差或工作預算。核准後先以三個失敗 GID、鏡射及非等比 CTM、零導數、急轉和共邊對照獨立偏移邊界，再接回整頁。

## ADR-007　最終工程建議

接續 5c4bee9。選擇 [C2 分工與 C3 有限自研](ADR-007.md)，保留已驗收核心、Scene、字型、圖片與應用封裝，停止候選搜尋及雙庫修補。八個模組、池容量與工作量控制、維護分工和六步交接見決策書。首要前置為確認 Scene 能區別描邊時 CTM、文字線型與混合模式。固定 8×8 點取樣有削角偏差，正式方向為活動邊與面積積分。尚未核准產品接線，P3-3 NO-GO。

## ADR-006　替代點陣架構評估

[方案矩陣與配置分析](ADR-006.md) 接續 63d8885。保留自研 Scene、gs、幾何、字形、影像和文件預算。vello_cpu 0.0.1 在版本上可進原型，幾何展開、稀疏區塊命令和混合暫存仍自行成長。zeno 0.2.3 與 0.3.3 的遮罩輸出可借用，輪廓超過 128 個 Segment、超過 512 列或 1,024 格可能轉入堆積配置。0.3.3 另有可重現的短虛線退化。

建議下一步只研究 C2 的可中止輪廓與覆蓋介面，維持合成、巢狀裁切與整頁交付在引擎端。候選若需改寫多層儲存與上游回呼即停止。C3 只在人工同意估算與正確性驗收後考慮。A、B 保持否決，沒有新核准的第三方相依。

## ADR-005 方案 B 最終架構判定

[ADR-005](ADR-005.md) 記錄受管虛線的完成範圍及仍會配置的描邊分支。兩段套用後 +602／−211、13 檔、11 個 Rust 模組。虛線量測、輪廓迭代、遞迴首錯、輸出及票據移交已具驗收證據。方案 B 最終 NO-GO。後續若重啟，應經 Astra 就方案 C 的 MSRV、可失敗配置、像素與共用預算重新決策。

## 方案 B 整頁點陣配置驗證

[ADR-005](ADR-005.md) 的後續原型在同一 Rust 行程比較 registry 控制組及兩個修補套件。受管路徑先以固定上限建構，畫布、裁切遮罩、掃描邊線、哨兵與 AA 列共享文件池。排序使用既有邊線欄位保留同鍵次序。八組子集像素對照全數相符。須跨虛線輪廓迭代、遞迴與描邊回呼的配置錯誤仍未打通。決策記錄固定版 B 的剩餘成本與 C 的初篩，正式產品接入維持 NO-GO。

## P3-3 配置複審結論（2026-12-17）

[ADR-005](ADR-005.md) 記錄兩庫配置位置、上限、生命週期與失敗語意。A 無法處理內部配置，且獨立分帶有像素反例。B 須同時處理兩庫，虛線輪廓、尖點、穩定排序、哨兵及轉換副本都在範圍內。僅列為後續受限驗證方向，未核准修改或納入產品。未觸發 C。下方為原始阻擋與歷史預檢。

## P3-3 點陣化配置契約需要限定複審

P3-1、P3-2 已通過，JPEG 同步及配置失敗方案已接入。此阻擋只涉及 P3-3 正式點陣重放。規格 §05 第 93–104 行要求重放容量納入文件共用預算，配置失敗須回傳可處理錯誤。ADR-002 對 tiny-skia 的批准以維持像素及預算契約為條件。

| 固定來源 | 可達配置及影響 |
|---|---|
| tiny-skia-path 0.12.0 `path_builder.rs:55–58、112–115` | 路徑動詞與座標使用 `Vec::with_capacity` 及 `reserve`，無呼叫端向量接入或可失敗保留介面。屬字形、任意路徑與文字裁切的必要資料。 |
| tiny-skia 0.12.0 `scan/path.rs:100–125`，`edge_builder.rs:63–81、180–193` | 一般填色從 `fill_path_impl` 建立邊線 Vec，初始容量 64，曲線切分及裁切會繼續 push。直接供應畫布仍會經此路徑。 |
| tiny-skia 0.12.0 `alpha_runs.rs:27–30` | 反鋸齒掃描依列寬建立 runs 與 alpha 兩個向量。分帶可縮短暫存長度或存活期，內部配置依然存在。 |
| tiny-skia-path 0.12.0 `stroker.rs:366–371` | 一般描邊內部保留內外輪廓的動詞及點位，公開描邊介面無法傳回這些配置錯誤。 |

[PixmapMut 公開介面](https://docs.rs/tiny-skia/0.12.0/tiny_skia/struct.PixmapMut.html) 與 `Mask::from_vec` 可由呼叫端提供畫布及遮罩；已查閱固定版 [PathBuilder](https://docs.rs/crate/tiny-skia-path/0.12.0/source/src/path_builder.rs) 與 [stroker](https://docs.rs/tiny-skia-path/0.12.0/src/tiny_skia_path/stroker.rs.html)。核對本機 crates.io 封存與鎖定檔，tiny-skia 為 `47ffee5eaaf5527f630fb0e356b90ebdec84d5d18d937c5e440350f88c5a91ea`，tiny-skia-path 為 `edca365c3faccca67d06593c5980fa6c57687de727a03131735bb85f01fdeeb9`。

只預扣工作量、採分帶或轉用呼叫端畫布，均未解決上述內部配置錯誤。要完成 REN-01 必須同時改動兩個第三方套件的路徑、描邊、邊線及反鋸齒暫存介面，或調整渲染架構。依 ADR-002 暫停正式點陣核心接入。限定複審需判定同版修補能否逐項算清最壞容量、把配置錯誤傳到 Scene 重放入口，並保留分帶／整頁逐像素、取消與硬上限契約。原型已證明的正常像素結果保留，未測配置器拒絕新渲染器的請求。

產品 Scene 已獨立保存任意路徑裁切、文字 ET 裁切、父狀態與填色／描邊透明度，新增 nested W／W*、q／Q、色值及預算歸還回歸。Windows Rust 1.85.0 鎖定離線 116/116。P3-3 正式重放仍 NO-GO。

## 248f6ed 後的 JPEG 配置契約

[ADR-004 的逐項配置清冊與判定](ADR-004.md) 取代下方待確認事項。A 無法傳出內部配置錯誤。B 保留同版與同步工廠，針對原尺寸係數、循序與漸進列、EOI 補繪、平面、輸出、升頻列及兩處標頭加入可失敗保留。原型證據支持這些配置點，尚未支持完整解碼器。小型表格、容器及中繼資料的缺口仍阻擋產品。未重選相依或啟動 C。

配置失敗與預算超額的觀察值不同。差一位元組時不進入 Decoder。漸進掃描與 EOI 注入失敗時，解碼已回傳錯誤、worker 已歸零，Decoder 尚持有 25,165,824 位元組係數。不可在 decode 返回時直接歸還預扣。

## 歷史提案（已由 ADR-004 複審）

接續 `f04477d` 查閱 ADR-003 固定版及實際修補來源。同步工廠的結論保留。正式規格 §05 另要求配置失敗轉成可處理的錯誤。固定版 `decoder.rs` 的漸進係數、列替換與輸出合成，以及 `worker/immediate.rs` 的平面配置，仍使用標準 Vec 的不可失敗配置介面。工作預扣及長邊限制可以限制可請求的容量，無法保證系統配置成功。公開 API 沒有由呼叫方提供這些緩衝區或回收系統配置錯誤的介面。

兩行同步修補無法同時完成上述配置失敗契約。請複審正式修補能否另涵蓋必要的 fallible allocation，或是否有符合現有架構、可傳遞系統配置失敗的受控執行方式。未在產品接入 JPEG，未模擬耗盡系統記憶體。既有原型的同步生命週期及雙平台證據仍適用於原型所測範圍。

## 2026-12-16　999d996 後的 JPEG 限定複審

本次審查對象是固定版 Rust 函式庫及獨立原型。決策見 [ADR-003](ADR-003.md)，測試與重現方式見[建置矩陣](P3-BUILD-MATRIX.md)。以下行號均對應未修補的 0.3.2。

### 必須修正的整合條件

ADR-002 要求預扣涵蓋最後一個使用者的存活期。原版 `decoder.rs:245–259` 讀取輸出寬度兩次，實際條件為輸出寬度大於 128，非面積。掃描處 458 和 EOI 後 610 均要求 Multithreaded。原型 half 的 1501 × 4 雖小於 16384 像素，仍會選多執行緒。`worker/mod.rs:66–95` 只在首次需要時建立工作者，原生平台關閉 Rayon 後選 MpscWorker。真正啟動執行緒還要走到分量 start，漸進掃描可在尚未啟動時就取消。

| 路徑 | 固定版的所有權及結束條件 |
|---|---|
| 派送 | `worker/multithreaded.rs:33–55,85–118` 依分量延遲建立執行緒。工作者持有接收端、平面及量化表。無容量上限的通道接收擁有係數的 Vec。建立時未保存 JoinHandle。 |
| 正常 | `decoder.rs:1069–1083` 取回完成的平面。GetResult 排在既有列後，工作者送出平面再退出。收到平面證明先前工作已處理，無法證明執行緒已完成析構。 |
| 取消或錯誤 | 掃描中的讀取或解析錯誤可以在 GetResult 前返回。WorkerScope 隨呼叫退出而丟棄傳送端，接收端仍能取得已排入的資料。Decoder 不持有工作執行緒控制代碼，丟棄它無法等待工作結束。 |
| 係數 | `decoder.rs:400–411,871–879,1035–1058` 的漸進係數依來源區塊配置，存於 Decoder，派送時另複製一列。循序解碼用新列替換舊列。EOI 補繪也能逐列複製，見 645–685。 |

標準函式庫的控制代碼與通道語意支持上述判讀。 [JoinHandle](https://doc.rust-lang.org/std/thread/struct.JoinHandle.html) · [Receiver](https://doc.rust-lang.org/std/sync/mpsc/struct.Receiver.html)

### 方案取捨與保留行為

A 為 NO-GO。公開 scale 指定 IDCT 尺寸，set_max_decoding_buffer_size 在 `decoder.rs:625–642` 核對輸出時，係數及部分平面可能已經配置。兩者均無法控制工作者或等待完成。 [0.3.2 公開 API](https://docs.rs/jpeg-decoder/0.3.2/jpeg_decoder/struct.Decoder.html)

B 採同步工廠。兩行差異見 ADR-003。`worker/immediate.rs:34–63` 在目前執行緒完成 IDCT，每列由參數取得所有權，函式退出即釋放。取用平面以 mem::take 移交。未移交平面隨 WorkerScope 退出釋放。關閉 Rayon 後 `worker/mod.rs:97–130` 在相同執行緒逐列組合色彩。此路徑無背景工作、派送佇列或等待延遲，保留原有縮放、漸進掃描及色彩處理。代價是放棄分量平行化及維護固定補丁。備案保留多執行緒並明確等待，額外涉及傳送阻塞、建立失敗、回收和佇列容量，未採用。B 成立，依範圍不另評 C。

### 預算及取消證據的適用範圍

原型以尾端欄位觀察工作者與 Decoder 析構，各列與建構點比對呼叫端執行緒 ID。Rust 結構欄位依宣告順序釋放，因此尾端觀測點位於係數及平面容器之後。工作者傳出的平面由呼叫堆疊或成功像素持有，原型確認丟棄輸出後才釋放預扣。試驗計量的是這些所有權邊界和向量容量，未量測配置器是否把實體記憶體交回作業系統。 [Rust 析構順序](https://doc.rust-lang.org/reference/destructors.html)

固定測資只有短 JFIF 標頭。解析器 `parser.rs:536–590` 的 Huffman 表每類最多四份、單表最多 256 個值，含新舊及合併暫存即使按 24 份各 4 KiB 計也低於 96 KiB。固定樣本預留的 1 MiB 足以涵蓋這些表、量化表、分量描述和小型容器。一般輸入仍須依 `parser.rs:613` 的 APP 複製及 ICC 累積另計。受管預算拒絕、系統記憶體不足及解碼結果大小限制是三個獨立情境。本次僅以固定樣本驗證預扣與歸還，沒有模擬系統耗盡記憶體。

取消測例在讀取邊界確定性觸發。末次讀取已交付 EOI 時，解碼可成功返回，外層取消狀態仍阻止輸出。正式入口須在第三方呼叫前後、讀取及提交前查取消，保留具體錯誤，並驗證真實照片與其他取樣的延遲。以下為原始問題與歷史決策。

## 正式整合前補充：JPEG 工作生命週期複審

2026-12-16，依 ADR-002 核對本機 Cargo 快取中固定版 `jpeg-decoder 0.3.2` 原始碼與版本文件。Windows／Ubuntu 的既定旗標 `platform_independent` 不排除原生 Rust 執行緒。在 `src/decoder.rs` 的 `select_worker`，目前比較輸出寬度平方與 `128 × 128`。對高於門檻的 8 位元循序或漸進工作，`src/worker/mod.rs` 在未開 Rayon 的原生目標選擇 `MpscWorker`。

`src/worker/multithreaded.rs` 的 `create_worker` 使用無固定容量的 `mpsc::channel`，`AppendRow` 會移交係數向量。`spawn_worker_thread` 未保存 `JoinHandle`。若讀取在列已入列之後取消，`decode` 可提早傳回，工作端仍可繼續消化已排入的列，直到收件端發現通道斷開。解碼器的銷毀與取消後丟棄結果都未提供工作完成通知。公開 `Decoder` 介面也沒有控制工作類型或等待所有背景工作結束的方法。 [固定版本 API](https://docs.rs/jpeg-decoder/0.3.2/jpeg_decoder/struct.Decoder.html)

係數及訊息的潛在峰值可另外按列數及分量推算，但現行 API 無法證明何時能安全歸還這筆預扣。持續保留預算直到文件結束也跨不過文件生命週期，削減輸出尺寸避開工作者則會改變 ADR-002 的縮放規則。正式路徑暫停。請 Astra 核定可控的同步解碼方案，或同版受控修補以提供有界佇列、取消與工作完成合約，再依原三項像素上限及 256 MiB 受管預算重驗。這是原始碼確認的整合缺口，尚無正式產品的配置或取消量測。

2026-12-16，接續 92d54ac。比較 9b18f85 至複審起點僅有八份文件異動。本次只增加驗證程式和文件，正式原始碼與根 Cargo.lock 沿用 P2。詳見 [ADR-002](ADR-002.md)、[建置矩陣及重現步驟](P3-BUILD-MATRIX.md)。

| 決策 | 判定 | 放行範圍 |
|---|---|---|
| PNG | GO | 應用層逐列編碼與 Deflate DOCX |
| JPEG | GO | 單一縮放解碼器，僅限可預算的模式，P3-2 必須驗證工作生命週期 |
| 嵌入字型 | GO | 單一 Fontations 直接相依，保留核心的 PDF 語意 |
| 渲染整合 | GO | Scene 重放、預乘畫布與直通輸出 |
| P3 正式功能實作 | GO | 解除 P3-0 選型阻擋，從 P3-1 開始。P3 產品仍未驗收，禁止據此發布。 |

## JPEG 的三道尺寸檢查

[0.3.2 的 scale](https://docs.rs/jpeg-decoder/0.3.2/jpeg_decoder/struct.Decoder.html) 在 IDCT 階段降解析度。相較之下，前次 zune-jpeg 0.5.15 原型在 3000 上限直接拒絕 3001 × 8。前者已覆蓋必要差異，不新增第三套解碼器。[上游](https://github.com/image-rs/jpeg-decoder)處於維護模式，保持精確鎖定與每次採納時重查通報。

1. 原始 6001 × 6000 即使可縮小也拒絕。6000 × 6000 剛好合格。先核對 PDF 和 JPEG 標頭，讀取標頭本身也可能累積 APP 資料，需另限壓縮輸入與中繼資料。
2. 6000 × 6000 在解碼時降至 3000 × 3000。12001 × 1 的規劃值是 1501 × 1，24001 × 1 即使除以八仍超長，明確失敗。這兩個長條案例只測規劃器。離散倍率可能比等比縮至 3000 更小，須維持 Placement 的實體尺寸並在實際文件查驗清晰度。
3. 每頁從 2400 萬目標像素扣除 900 萬，餘額只有 8,999,999 時拒絕該次需求。不可藉改倍率規避來源、累計或文件限制。

### 實際配置與取消

核讀鎖定原始碼 jpeg-decoder/src。decoder.rs 的 select_worker 以輸出寬度平方與 128² 比較。停用 Rayon 後仍可能在 worker/multithreaded.rs 透過標準庫啟動分量執行緒，mpsc 通道未設容量，沒有公開 join。decoder.rs 約 409 行為漸進模式保存原尺寸 i16 係數，約 1043 行複製列。worker/immediate.rs 配置縮小後平面。set_max_decoding_buffer_size 的結果檢查晚於部分配置，不能代替前置估算。

令 B = ceil(W/(8 Hmax)) × ceil(H/(8 Vmax)) × Σ(Hi Vi)，Hi、Vi 為取樣因子。按每個區塊 128 B 估算整批可能排隊的係數，漸進模式再加一份。另計每塊 (8/d)² 位元組的縮放平面及目標像素的 RGB、RGBA。4:2:0 半尺寸漸進式 4096 × 2048 的這些項目合計 68,157,440 位元組。相同模式 6000 × 6000 已超過 256 MiB，必須拒絕，即使一般循序樣本實測可通過。這只涵蓋所列項目，仍須加計對齊、訊息、掃描列、暫存、描述檔、其他存活物件。P3-2 須在配置前取得取樣與掃描模式，無法從公開 info 得知者由有界標頭檢查取得或採保守上界。禁止以平均工作集代替核算。

Windows 於漸進樣本的 Read 主動回報錯誤後約 51.3 µs 返回。改在最後一次讀取時設取消旗標，漸進與大型循序圖均仍成功產生像素。Release 分別延遲 18.231、94.1279 ms，Debug 約 336、1676 ms。這些僅為單次呼叫觀測，未量到所有工作執行緒退出。必須在呼叫後檢查並丟棄結果。P3-2 用實際樣本驗證取消、錯誤後的存活量與下一份文件交接。無法證明時依 ADR-002 停止相關整合。

## 字型

[RUSTSEC-2026-0192](https://rustsec.org/advisories/RUSTSEC-2026-0192.html) 屬停止維護資訊。ttf-parser 原型漏洞計數 0，嚴格拒絕警告時離開 1。不豁免該警告，也沒有可據以宣稱可利用漏洞的證據。[skrifa](https://docs.rs/skrifa/0.44.0/skrifa/) 透過 raw 重匯出 read-fonts，單一直接宣告即能編譯四種測例。

最小 TrueType 和 OpenType/CFF 表各取得 hmtx 540、輪廓寬 100，無提示繪製回報工作空間 125／0 位元組。裸 CFF1 及 CID-keyed CFF1 各得前進量 500，後者以 charset 將 GID 1 對應 CID 42，依 FDSelect 選取單一子字型。四位元組截斷、125 降至 124、輪廓回呼超額及取消均在 Windows 測試拒收。回呼無法中斷整個第三方呼叫，工作空間值也不含所有配置。產品還須計入字型串流、表、反向索引、子字型、路徑與快取。

獨立測試用解析後欄位，驗證 Widths 625 覆寫原生 540、缺字 400、W／DW、W2／DW2、Identity-V 原點、CID 42／GID 1／連字 fi 分離，以及 Type 3 矩陣的位置與向量差異。未涵蓋完整 PDF 字典解譯、CharProcs、實際多 FD、非預設 CFF 矩陣或所有垂直字型。保留為 P3-1 必驗。

## 同一條像素路徑

128 × 128 畫布以 EvenOdd 遮罩挖空，Winding 填入 CID 輪廓，寬 4 描邊，以一般 SourceOver 疊色並繪入不透明 JPEG。另沿用前輪遮罩交集測試。tiny-skia 的 mask.rs 中 intersect_path 額外建立一張遮罩。4096² 畫布需 64 MiB，每張完整遮罩另需 16 MiB。實作應限制同時存活層數或分帶重建，預扣路徑與邊緣暫存，不可按圖形狀態深度直接複製畫布。

預乘轉直通後，透明點 (0,0,0,0)，原色 (200,100,50,128) 量化為 (199,100,50,128)。PNG 回讀與轉換後的全圖逐位元組一致。逐列輸入使用 4096 位元組串流緩衝，明確完成串流與 PNG 收尾。原型上限 100000 位元組，實得 855，改限 854 或第二列取消均失敗。正式版按可用餘額逐次預扣容量，另計列篩選、壓縮及輸出。原型的固定容量與斷言只用於驗證。

Windows 另讀回 2369 位元組 DOCX，五個部件的 CRC、Deflate、image/png、文件與圖片關聯、812800 × 812800 EMU 及透明像素通過。原型使用固定 XML，未執行 Office 編輯、正式排版或移除區內文字。這些保留在 P3-4、P3-6。

## 歷史附件　92d54ac 預檢與當時的待決項目

以下保留當時的單項證據。其待決狀態由本次結論取代。

### Astra 決策

**P3-0 尚未通過。** 本輪停在相依預檢，產品工作區維持 P2 正式受測內容。下列決策適用於相容 DOCX、圖片解碼及嵌入字型。

1. **以直接 PNG 編碼修訂規格 §06。** §06 所述的應用層 `image 0.25.10` 與全工作區 MSRV 1.85.0 衝突。僅開 `png` 並以 Rust 1.85.0 對鎖定圖實際建置，Cargo 離開碼 101，指出該版要求 1.88.0。建議在根套件直接採用 `png 0.18.1`，使用自有像素資料、裁圖座標與受管輸出，沿用 ADR-001。以 P2 鎖定的 `flate2 1.1.10` 實測往返後，半透明像素的四個直通 RGBA8 通道均保持原值。PNG 的 `miniz_oxide 0.8.9` 與既有路徑的 `0.9.1` 共存，`flate2` 加入 `runtime_detection`，實際應用整合仍須複核統一後的功能圖、PNG 預算與取消。 [image 發行清單](https://docs.rs/crate/image/0.25.10/source/Cargo.toml) · [PNG 編碼 API](https://docs.rs/png/0.18.1/png/struct.Writer.html)
2. **確認 3,000 px 目標的 JPEG 解碼方案。** 正式規格分列 3,600 萬來源像素上限、每頁 2,400 萬目標像素上限、3,000 px 解碼長邊。歷史唯讀參考的 `target_image_size` 會將超過 3,000 px 的來源按比例縮到上限。合成 3,001 × 8 JPEG 在 `zune-jpeg 0.5.15` 可讀取標頭，但把寬高上限設為 3,000 時會拒絕同一份來源。該版 `decode_into` 依原始尺寸要求輸出空間，沒有可指定目標尺寸的 API。若先完整解碼，須考量逐行處理、漸進式係數及 RGBA 工作緩衝區，不能假設僅有呼叫者提供的輸出配置，也不能用縮放後的尺寸低估配置。 [zune-jpeg 0.5.15 解碼器](https://docs.rs/crate/zune-jpeg/0.5.15/source/src/decoder.rs)
3. **評估單一縮放解碼器。** 備選 `jpeg-decoder 0.3.2` 關閉預設平行功能且啟用 `platform_independent`。Windows Rust 1.85.0 離線測試確認合成樣本從 3,001 × 8 在解碼階段縮至 1,501 × 4，輸出 18,012 位元組。該專案目前為維護模式，且輸出緩衝上限無法單獨證明其內部係數配置和取消延遲。建議複審准許評估此備案，再以灰階、RGB、漸進式、小尺寸、臨界尺寸及代表性真實 JPEG 驗證預算、縮放、顏色、取消及診斷。仍保留原三項尺寸限制。備案測試和 audit 只涵蓋最小原型。 [維護狀態](https://github.com/image-rs/jpeg-decoder) · [縮放及輸出上限 API](https://docs.rs/jpeg-decoder/0.3.2/jpeg_decoder/struct.Decoder.html)

4. **優先驗證仍受維護的 Fontations 路徑。** 本輪 RustSec 回報 `ttf-parser 0.25.1` 的停止維護通報。Windows Rust 1.85.0 已離線建置 `skrifa 0.44.0`。同一相依圖的 `read-fonts 0.41.0` 可由 `CffFontRef` 直接解析裸 CFF1。合成測試取得兩段預期線段及 500 字型單位的前進量。建議以 skrifa 處理 SFNT TrueType／OpenType，以同一份 read-fonts 處理裸 CFF，驗證 CID-keyed 字型、子字型、PDF 字寬覆寫、長度、工作預算與取消。 [停止維護通報 RUSTSEC-2026-0192](https://rustsec.org/advisories/RUSTSEC-2026-0192.html) · [Fontations](https://github.com/googlefonts/fontations)

請 Astra 核定上述規格及選型決策。規格與 ADR-001 仍以 P2 交接版本為準。

### Windows Rust 1.85.0 鎖定原型

下表以獨立、極小 Cargo 清單執行 `cargo +1.85.0 build --locked --offline --target x86_64-pc-windows-msvc`，使用同一份建置快取。PNG／JPEG 對照另以相同目標執行 `cargo test --locked --offline`。

| 候選 | 功能與完整的鎖定相依 | 結果與適用範圍 |
|---|---|---|
| ttf-parser 0.25.1 | 關閉預設。開 `std,glyph-names`，無傳遞相依。MIT 或 Apache-2.0。 | 建置通過。上游 crate 本身 `forbid(unsafe_code)`。TrueType/OpenType `Face` 與裸 CFF `cff::Table` 可提供輪廓。裸 CID CFF 由 GID 查 CID，反查須建有界索引並套用 PDF W／DW 度量。輪廓回呼不能中途傳回錯誤。上游停止維護，建議保留為選型對照。 |
| skrifa 0.44.0 | 關閉預設。開 `std`。bytemuck 1.25.2、bytemuck_derive 1.12.1、font-types 0.12.7、once_cell 1.21.4、proc-macro2 1.0.107、quote 1.0.47、read-fonts 0.41.0、syn 3.0.10、unicode-ident 1.0.27。 | 建置通過。裸 CFF 原型通過，建議優先評估。額外相依含型別轉換、緩衝轉型、proc-macro 與快取同步實作中的 unsafe。授權表示式涵蓋 MIT／Apache-2.0、可選 Zlib 及 unicode-ident 所需 Unicode-3.0。 |
| tiny-skia 0.12.0 | 關閉預設。開 `std`。tiny-skia-path 0.12.0、arrayref 0.3.9、arrayvec 0.7.9、bytemuck 1.25.2、cfg-if 1.0.5、log 0.4.35、strict-num 0.1.1。 | 建置通過。授權涵蓋 BSD-3-Clause、BSD-2-Clause 與 MIT 選項。原始碼有型別轉型、容器及 SIMD 的 unsafe。實際依目標編譯 `cfg` 查核。可用呼叫端像素緩衝區包裝預乘 RGBA。裁切遮罩、點陣化暫存及單次呼叫的工作量仍需量測，分段查取消。 |
| zune-jpeg 0.5.15 | 關閉預設。開 `std`，傳遞 zune-core 0.5.5 `std`。兩者可選 MIT。 | 建置通過，並確認尺寸選項是來源上限。x86、neon、portable_simd 未啟用，unsafe SIMD 原始碼仍須依目標 `cfg` 納入稽核。漸進式解碼會配置係數陣列。公開 API 未提供掃描／列取消回呼。 |
| png 0.18.1 | 無額外旗標。adler2 2.0.1、bitflags 2.13.2、cfg-if 1.0.5、crc32fast 1.5.6、fdeflate 0.3.7、flate2 1.1.11、miniz_oxide 0.8.9／0.9.1、simd-adler32 0.3.10、zlib-rs 0.6.10。第二個原型明確固定 P2 的 flate2 1.1.10，同時移除 zlib-rs。 | 兩個原型均建置通過，固定 P2 flate2 的原型通過一項 RGBA 往返測試。PNG 本身原始碼未找到 unsafe 區塊。掃描涵蓋傳遞的 CRC、SIMD Adler 及壓縮路徑。採列式輸入與受限輸出寫入器才可在實際應用測試限制與取消。 |
| image 0.25.10 | 關閉預設。僅開 `png`。 | Rust 1.85.0 拒絕建置。 |

原型 `cargo metadata` 無原生 `links`。五個通過建置的原型中，建置腳本出現在 skrifa 傳遞圖的 proc-macro2、quote，以及 PNG 傳遞圖的 crc32fast。Windows `-vv` 日誌未發現額外的原生連結指令。預檢原始碼的 unsafe 掃描含未啟用的目標分支，最終審查仍須將實際編譯路徑、unsafe 用途與安全前提逐項對上。上游版本與維護資訊可由套件發行資料及專案紀錄查驗。 [ttf-parser](https://github.com/harfbuzz/ttf-parser) · [skrifa](https://github.com/googlefonts/fontations) · [tiny-skia](https://github.com/linebender/tiny-skia) · [zune-jpeg](https://github.com/etemesi254/zune-image) · [png](https://github.com/image-rs/image-png)

補充的 Windows Rust 1.85.0 測試使用同一鎖定集合。skrifa 使用第三方套件隨附的 `demo.ttf`（SHA-256 `cb40a3b0aed56dbd2465355ff5ac53ea5e6b567877132844d8f780fd600bdade`）驗證 TrueType 前進量 540 及輪廓輸出，並由呼叫端提供預先計算尺寸的暫存緩衝區。tiny-skia 將兩次裁切取交集，使用呼叫端 RGBA 緩衝區比對半透明填色的預乘通道與裁切區外像素。成功案例涵蓋各函式庫最小入口，完整 PDF 資產、預算與取消驗證仍屬實作階段。

cargo-audit 0.22.2 使用本輪更新的 RustSec 快照 `e6a4960f44887d97ef7978baf51dbfcb12c89ef2`。產品鎖定檔、五個規格候選原型、PNG 固定 P2 flate2 原型、JPEG 備案及 Fontations 裸 CFF 原型的漏洞計數均為 0。以 `--deny warnings` 重驗，產品和 Fontations 原型通過，`ttf-parser` 原型因停止維護警告離開 1。現有 notices 仍對應 P2 鎖定圖。已依 `D:/licenses/README.md` 核對候選涉及的本機條文類別。產品選型通過後依最終版 crate 著作權與條文更新聲明。

### Ubuntu 24.04.5 x64 離線建置

沿用 P2 的 QEMU 快照、唯讀工具鏈及套件媒體，客體僅有 loopback。第一輪 `ttf-parser` 通過，`skrifa` 的 Rust 建置腳本找不到 `cc`，客體正常關機。重試指定 P2 使用的 `/usr/bin/gcc`，五個候選原型以 Rust 1.85.0 通過鎖定離線建置，`image 0.25.10` 因相同 MSRV 限制離開 101。六份客體 Cargo.lock 雜湊均與主機原型相符。客體輸出 `P3_PROBE_EXIT=0` 後正常關機，QEMU 離開 0。重試序列日誌 `ubuntu-gcc-retry.log` SHA-256 為 `dd0b2a75bf5ca07ecea354efeade8ca048528c45337b441e1c01facbb187683b`。額外的 PNG、JPEG、字型及點陣化行為測試本輪僅在 Windows 執行。

### 證據及後續

原型、鎖定檔、Windows 詳細建置與功能圖、metadata、稽核 JSON、Ubuntu 序列紀錄保存於本機 `target/p3-preflight`。合成 JPEG 由 Windows 影像編碼器產生，只有固定尺寸與顏色，編碼器僅供產生測資。合成 JPEG SHA-256 為 `025f171d6bcc413eb587d24acfea2a84dd3c8a9c402ec77fc81365a66ac445d7`。

歷史圖文混排候選 `D:/projects/pdfword/tests/fixtures/image.pdf` SHA-256 為 `b080dbc3ef1314e73ecf8b10b11912385883fa2913939549f92f8f8bda7d929d`。同目錄 README 佐證它來自專案的合成 HTML，原稿內含 PNG 與 SVG。歷史相容 DOCX 驗收有兩張帶 alpha 的 PNG，並在 Word、Writer 調寬後另存重開。P3 沿用原位置進行本機回歸，素材與內嵌字型的再散布權須依各自來源確認。
