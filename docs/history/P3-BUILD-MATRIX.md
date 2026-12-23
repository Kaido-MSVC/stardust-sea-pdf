# P3-0 建置與執行矩陣

## 2026-12-22　[ADR-018](../adr/ADR-018.md)　字型指令、截面填色與候選入口，P3-3 NO-GO

[輸入與測試日誌摘要](../../scripts/p3-review/outline/release.txt)。程式碼為提交 fc939fe。兩邊均以 Rust 1.85.0、Edition 2024 執行 cargo test --workspace --all-features --release --locked --offline。

| 環境 | 結果 |
|---|---|
| Windows x64 MSVC | 247 通過，0 失敗，6 忽略。另跑實檔整頁、獨立真值、取消、候選命令列與正式 T09 |
| Ubuntu 24.04.5 x86_64 | 既有離線 QEMU 快照，建置 13m 12s。247 通過，0 失敗，6 忽略。P3_PROBE_EXIT=0。未帶入私有 PDF，未跑實檔驗收 |
| 品質 | 穩定版 fmt、全工作區全目標全功能 Clippy -D warnings 通過，vendor/jpeg-decoder 既有警告保留。cargo audit --no-fetch 以本機 1,673 筆通報核對 22 個套件，未報告漏洞，未更新資料庫。腳本通過 Ruff E4、E7、E9、F、S，測試 assert 除外 |
| 模糊測試與 AddressSanitizer | Windows，各 60 秒。新目標 render_font 將任意指令包進合成字型後渲染，13,197 次。open_document 300,087 次。沒有當機、洩漏或逾時。Windows 不在 cargo-fuzz 官方支援範圍，時間也短，只作為開發期回歸 |

Cargo.lock、依賴、MSRV 與工具鏈未變，沒有新增 unsafe。`fuzz/Cargo.lock` 是獨立 workspace，僅補上引擎既有的字型與圖片套件，版本與產品相同。一般防禦性檢視確認產品執行檔不含測試用環境變數，沒有新增網路或程序呼叫。未執行 Cloudflare 稽核模式。

## 2026-12-22　[ADR-014](../adr/ADR-014.md)、[ADR-016](../adr/ADR-016.md)、[ADR-017](../adr/ADR-017.md)　限定整合，P3-3 NO-GO

[輸入與測試日誌摘要](../../scripts/p3-review/section/integrated-release.txt)。程式碼為提交 65827e0。兩邊均以 Rust 1.85.0、Edition 2024 執行 cargo test --workspace --all-features --release --locked --offline。

| 環境 | 結果 |
|---|---|
| Windows x64 MSVC | 237 通過，0 失敗，5 忽略。另跑實檔兩尺寸整頁、五尺寸事件、取消與獨立核對 |
| Ubuntu 24.04.5 x86_64 | 既有離線 QEMU 快照，建置 12m 45s。237 通過，0 失敗，5 忽略。P3_PROBE_EXIT=0。未帶入私有 PDF，未跑實檔診斷 |
| 品質 | 穩定版 fmt、全工作區全目標全功能 Clippy -D warnings 通過，vendor/jpeg-decoder 既有警告保留。cargo audit --no-fetch 以本機 1,673 筆通報核對 22 個套件，未報告漏洞，未更新資料庫。新增或修改的腳本通過 Ruff E4、E7、E9、F、S |

Cargo.lock、依賴、MSRV 與工具鏈未變，沒有新增 unsafe。一般防禦性檢視確認本輪變更的產品路徑沒有新增 panic、環境變數讀取、網路或程序呼叫。未執行正式 T09、模糊測試、記憶體消毒工具及 Cloudflare 稽核模式。

## 2026-12-22　[ADR-016](../adr/ADR-016.md)、[ADR-017](../adr/ADR-017.md)　描邊表示與數值來源，P3-3 NO-GO

[輸入與測試日誌摘要](../../scripts/p3-review/section/graph-release.txt)。程式碼為提交 f758ffc。兩邊均以 Rust 1.85.0、Edition 2024 執行 cargo test --workspace --all-features --release --locked --offline。

| 環境 | 結果 |
|---|---|
| Windows x64 MSVC | 52+126+38=216 通過，0 失敗，5 忽略。另跑實檔清冊、兩尺寸正式整頁及候選五尺寸診斷 |
| Ubuntu 24.04.5 x86_64 | 既有離線 QEMU 快照，建置 11 分 37 秒。216 通過，0 失敗，5 忽略。P3_PROBE_EXIT=0，正常關機。核對 103 份建置輸入與工作樹相同。未帶入私有 PDF，未跑實檔診斷 |
| 品質 | 穩定版 fmt、全工作區全目標全功能 Clippy -D warnings 通過。cargo audit --no-fetch 以本機 1,673 筆通報核對 22 個套件，未報告漏洞，未更新資料庫。本次新增或修改的腳本通過 Ruff E4/E7/E9/F/S，測試 assert 除外。修改的文件通過 zhtw-guard default |

Cargo.lock、依賴、MSRV 與工具鏈未變，沒有新增 unsafe。未執行正式 T09、模糊測試及記憶體消毒工具。

## 2026-12-22　[ADR-015](../adr/ADR-015.md)　限定精度與資源試驗

[輸入與測試日誌摘要](../../scripts/p3-review/section/bounded-release.txt)。Rust 1.85.0、Edition 2024，Windows x64 MSVC 及 Ubuntu 24.04.5 x86_64 離線 QEMU 快照。兩邊執行 cargo test --workspace --all-features --release --locked --offline，各 52+118+38=208 通過、0 失敗、5 忽略。客體核對 101 份建置輸入，P3_PROBE_EXIT=0，正常關機。Windows 首次全量測試找到開放自交曲線被誤套文字弦數上限，修正範圍後保留原像素斷言重跑。兩項實檔整頁診斷另跑，測試函式成功僅表示盤點完整，正式整頁結果仍各 6/10。

Windows 穩定版 fmt、Clippy 全工作區全目標全功能 locked offline -D warnings 通過，vendor/jpeg-decoder 既有警告保留。cargo audit --no-fetch 使用本機 1,673 筆通報核對 22 個套件，未報告漏洞，未更新資料庫。Ruff E4/E7/E9/F/S 排除測試 assert，zhtw-guard default 檢查本次新增文字。未更動依賴、MSRV 或工具鏈。未執行正式 T09。

## 2026-12-22　[ADR-014](../adr/ADR-014.md)　活動集合與幾何展開，P3-3 NO-GO

[回歸與輸入雜湊](../../scripts/p3-review/section/scheduled-release.txt)｜[診斷重現](../../scripts/p3-review/section/README.md)

Windows x64 MSVC 及 Ubuntu 24.04.5 x86_64 均以 Rust 1.85.0 執行 cargo test --workspace --all-features --release --locked --offline。各 52+112+38=202 通過、0 失敗、5 忽略。Ubuntu 離線 QEMU 客體核對 100 份工作區輸入，退出 0，正常關機。Windows 另跑忽略的實檔診斷。原始紀錄保留於 target/sec15-win.log 與 target/sec15-ubuntu.log。

穩定版 fmt、全工作區全目標全功能 Clippy（locked、offline、-D warnings）通過，保留 vendor/jpeg-decoder 既有警告。本機 cargo audit --no-fetch 檢查 22 個套件、1,673 筆通報，未報告漏洞。Ruff E4、E7、E9、F、S 排除測試 assert。一般防禦性檢視涵蓋扣款、退場失效、容量與取消。未驗證配置器最壞延遲。

## 2026-12-22　ADR-013 單調列帶診斷

[摘要及本機日誌雜湊](../../scripts/p3-review/section/release.txt)｜[獨立診斷](../../scripts/p3-review/section/README.md)

- Windows x64 MSVC、Ubuntu 24.04.5 x86_64 均用 Rust 1.85.0，cargo test --workspace --all-features --release --locked --offline 各 52+110+38=200 通過，0 失敗，5 忽略。Windows 另執行忽略的實檔測試。Ubuntu 只跑工作區回歸。
- 客體以既有無網路 QEMU 快照及唯讀離線 ISO 重建。輸入 tar SHA-256 為 79dde246df2c3c96cd290a023692ec111b63da23cb0094f63542f7c5aaa1f64b。核對 99 個工作區輸入檔，Cargo.lock 與本機相同。客體測試及退出狀態皆 0，正常關機。保留上次中斷的 sec13 紀錄，本輪為 target/sec14-win.log、target/sec14-ubuntu.log。
- MSRV 工具鏈缺 rustfmt，改用已安裝的穩定版執行 cargo fmt --all -- --check 及全工作區 Clippy，所有目標與功能，locked、offline、-D warnings 通過。保留 vendor/jpeg-decoder 的既有 9 項相依警告。cargo audit --no-fetch 使用本機 1,673 筆通報檢查 22 個套件，未報告漏洞，未更新資料庫。Ruff E4、E7、E9、F、S 規則保留測試用 assert，未將掃描結果視為完整安全證明。

## 2026-12-21　ADR-012 外露邊界最小原型

Windows MSVC 與 Ubuntu 24.04.5 x64 均使用 Rust 1.85.0、Edition 2024，執行 cargo test --workspace --all-features --release --locked --offline。兩端 Cargo.lock SHA-256 相同，為 7968aa697823a20587928db85fabb39dffe1b61407a4314d6ae3b254c544e4fe。[執行摘要](../../scripts/p3-review/exposed/regression.txt)｜[實檔與合成案例](../../scripts/p3-review/exposed/README.md)

| 環境 | 結果 |
|---|---|
| Windows | 52 + 104 + 38 = 194 通過，0 失敗，5 ignored。另跑兩組 real_green_events 及兩項整頁盤點。只把診斷作為失敗與資源證據。 |
| Ubuntu | 既有 QEMU 無網卡客體、快照磁碟與唯讀驗證媒體。建置 12 分 31 秒。194 通過，0 失敗，5 ignored。P3_PROBE_RESULT=ren:0、P3_PROBE_EXIT=0，正常關機。未帶入私有 PDF。 |
| 品質 | stable 1.100.1 格式、全工作區全目標全功能 Release Clippy -D warnings、Ruff E4/E7/E9/F/S 與 zhtw-guard default 通過。內附 jpeg-decoder 保留既有九則警告。Cargo.lock 未變，沿用 ADR-011 本機公告庫掃描，未刷新公告庫或重跑。 |

既有 P1、P2、P3-1、P3-2 測試未見回歸。C1 共用函式抽出後，原有六頁在兩尺寸的 12 份輸出雜湊均相同。未把此結果列為 P3-3 放行。

## 2026-12-21　ADR-011 有限邊界積分

兩平台均使用 Rust 1.85.0、Edition 2024，執行 cargo test --workspace --all-features --release --locked --offline。Windows 另以 --nocapture 保留合成案例。共用 Cargo.lock SHA-256 為 7968aa697823a20587928db85fabb39dffe1b61407a4314d6ae3b254c544e4fe。見 [回歸摘要](../../scripts/p3-review/green/regression.txt) 與 [獨立檢核](../../scripts/p3-review/green/results.txt)。

| 環境 | 結果 |
|---|---|
| Windows MSVC x64 | 52 + 100 + 38 = 190 通過、0 失敗、5 ignored。另執行 real_green_events，30 筆診斷皆拒絕完整描邊。 |
| Ubuntu 24.04.5 x64 | 沿用離線 QEMU 客體、快照磁碟與唯讀驗證媒體，未載入實檔。建置 10 分 31 秒。190 通過、0 失敗、5 ignored。P3_PROBE_RESULT=ren:0，P3_PROBE_EXIT=0，正常關機。客體啟動時有 fd0 讀取、等待網路及序列登入服務警告，測試已完成。 |
| 品質 | stable 1.100.1 cargo fmt、全工作區 Release 全目標全功能 Clippy -D warnings 通過。內附 jpeg-decoder 既有九則警告。cargo audit --no-fetch 以本機 1,654 筆公告掃描 22 項，退出碼 0，未更新公告庫。Ruff E4/E7/E9/F/S、zhtw-guard default 檢查本輪變更。 |

既有 P1、P2、P3-1、P3-2 測試未見回歸，不推論未測功能。非正式放行，未執行 T09。

## 2026-12-21　ADR-010 與 Rust 版本評估

工作區為 Edition 2024，MSRV 1.85.0。命令為 cargo test --workspace --all-features --release --locked --offline。測試計數不包含 ignored。前期暫存快照未用於最終判定，交會處仍沿用 24 層。兩平台均不取用線上套件。詳見 [Rust 評估](RUST-EVALUATION.md)、[重放證據](../../scripts/p3-review/adr010/README.md) 與 [驗收](P3-ACCEPTANCE.md)。

| 環境 | 判定 |
|---|---|
| Windows MSVC x64 1.85.0 | 52 + 96 + 38 = 186 通過，0 失敗，4 ignored。另跑三項實檔盤點，保留所有失敗頁。未重跑舊偏移探針。 |
| Windows MSVC x64 stable 1.100.1 | 同一工作區 186 通過，0 失敗，4 ignored。未把 stable 設為最低版本。 |
| Ubuntu 24.04.5 x64 1.85.0 | 建置 10 分 51 秒，52 + 96 + 38 = 186 通過，0 失敗，4 ignored。P3_PROBE_RESULT=ren:0、P3_PROBE_EXIT=0，正常關機。無網卡客體的網路等待與序列登入服務未啟動成功，不影響測試。[摘要](../../scripts/p3-review/adr010/regression.txt) |
| 品質 | stable 格式、全工作區 Release 全目標全功能 Clippy -D warnings、1.85.0 離線 Release doc 通過。內附 jpeg-decoder 既有九則警告。Ruff E4/E7/E9/F/S 及 zhtw-guard default 通過。 |
| 既有階段 | P1、P2、P3-1、P3-2 的工作區自動回歸未發現退步。未重做 Office 人工驗收。 |

客體使用既有 QEMU TCG snapshot、無網卡、唯讀 ISO 與受限非特權建置服務。最終 input.tar SHA-256 為 3fb70caa9573ad9c496c8da55d3c06eb39164670724a69be1ccff8a9daf9d4ba。95 個非 registry 檔案逐檔核對，套件封存檔依 Cargo.lock 驗證。鎖檔 SHA-256 為 7968aa697823a20587928db85fabb39dffe1b61407a4314d6ae3b254c544e4fe。未在客體放入私人 PDF。

### 一般防禦性安全審查

複核外來幾何的限額、排序與擴容預扣、交會未決、掃描重試、受管容量歸還、取消及晚到錯誤。已修正先排序後計費與部分暫存搬移漏計。C3 的未決格以工作量和受管池限制，未證明的像素不進正式重放。匯出檔限本機測試並採獨占新建。未改鎖檔、依賴或引入 unsafe。cargo audit --no-fetch 以本機 1,654 筆公告掃描 22 個套件，未報漏洞，未更新公告庫。未確認本輪新增安全漏洞。未驗證完整描邊、所有錯誤路徑及程序峰值。未執行 ASan、新一輪模糊測試或 Cloudflare Full Audit，不標示 Quick 通過。

## 2026-12-20　C1、C2、C3 與資源模型

Rust 2024、MSRV 1.85.0，未修改任何 Cargo.toml、Cargo.lock、第三方原始碼或正式預算。新原型入口限測試。兩平台均使用 `cargo test --workspace --all-features --release --locked --offline`。[保留摘要](../../scripts/p3-review/budget/regression.txt)與[實檔驗收](P3-REPLAY-INVENTORY.md)分開判讀。

| 項目 | 實測結果 |
|---|---|
| Windows MSVC x64 1.85.0 | 52 + 90 + 38 = 180 通過，0 失敗，4 ignored。另執行 real_indexed_paints、real_product_dimensions、real_document_replay_inventory。未重跑 ADR-009 舊偏移基準。 |
| Ubuntu 24.04.5 x64 | Rust 1.85.0，建置 12m 13s，52 + 90 + 38 = 180 通過，0 失敗，4 ignored。P3_PROBE_RESULT=ren:0、P3_PROBE_EXIT=0，正常關機。無網卡客體的網路等待和序列登入服務啟動失敗，未影響測試。未在客體重播私人 PDF。 |
| 客體來源 | 沿用既有無網卡 QEMU TCG snapshot、唯讀 ISO 及離線 Rust。input.tar SHA-256 為 `59d02327798afe0c9556a53a930c55e36d2ca9e2adf7e7e416f5610aad67870b`，95 個非 registry 檔案與封裝時工作樹逐檔核對，之後只統一 render/mod.rs 最後一行的換行格式，registry 封存檔與鎖檔核對。未傳送私人 PDF 或推送原始碼。 |
| 品質 | stable 1.100.1 fmt、工作區全目標全功能 Release 嚴格 Clippy、1.85.0 離線 Release doc 通過。既有 jpeg-decoder 9 則警告。zhtw-guard default 通過，新增 Python 標準函式庫程式通過 Ruff E4/E7/E9/F/S。 |
| 既有功能 | P1、P2、P3-1、P3-2 自動化回歸未發現退步。六份輸入雜湊、六頁既有輸出及 10 張舊局部遮罩相符。未重跑舊 Office 人工驗收。 |

### 本輪一般防禦性安全審查

以文件來源、索引與算術界限、工作超額、取消、文件池歸還及診斷輸出為範圍。C1 以畫布交集及 4,096 個引用限制掃描索引，使用同一份餘額進行積分和重試。C2 在限制尺寸後才配置列，分界排序預扣，計量每次展開及交付，取消或超額後歸還文件池。C3 的二元樹依輸入長度對半遞迴，節點數小於兩倍來源段數，最多 4,096 筆子格見證，單格深度受 128 格邊長限制。未證明的部分不產生正式輸出。實檔診斷使用新目錄與 create_new，未把原始輪廓和私人內容加入版本控制。獨立參考只接收本機可信診斷結果，不是產品解析介面。

`cargo audit --no-fetch --stale` 使用本機 1,654 筆公告檢查鎖檔 22 個套件，未報漏洞，沒有更新公告庫。新增程式未使用 unsafe。未確認新增安全缺陷。未執行 ASan、新一輪模糊測試或 Cloudflare Full Audit，先前未完成的 Quick 狀態不變。尚待驗證通用事件整合後的配置、取消延遲及程序峰值。

## 2026-12-20　局部遮罩與聯集原型回歸

基準 `d4c066ffcc922ab9d72d11486c0823bf0022c998`，Rust 2024、MSRV 1.85.0。沿用鎖檔與既有核心依賴，無新增 unsafe。雙平台指令為 `cargo test --workspace --all-features --release --locked --offline`。詳細結果見[回歸摘要](../../scripts/p3-review/union/regression.txt)。

| 驗證 | 實際範圍 |
|---|---|
| Windows MSVC 1.85.0 | 52 + 87 + 38 = 177 項通過，0 失敗，2 ignored。兩項實檔清冊另行執行，正式渲染 6/10，局部遮罩 10/16，B1、B2 各 0/16。 |
| Ubuntu 24.04.5 x64 | Rust 1.85.0，建置 12m 25s，52 + 87 + 38 = 177 項通過，0 失敗，2 ignored。P3_PROBE_RESULT=ren:0、P3_PROBE_EXIT=0，正常關機。無網卡環境的網路等待與序列登入服務啟動失敗，未影響離線測試。未在客體重播私人 PDF。 |
| 客體來源 | QEMU TCG、無網卡、snapshot、唯讀 ISO，工作區測試來源與鎖定 registry 直接封裝進 input.tar。SHA-256 為 `1ed076d99185b4afc08b7b36dfd1699bca2490ee7af11fd54f4e67c072f0d2bc`，92 個非 registry 檔案與工作樹逐一相符。初版測例每列交叉層數設為 256，該次客體在編譯前中止。最終合成測例沿用 128。 |
| 工具 | Windows stable 1.100.1 的 fmt、工作區全目標全功能 Release 嚴格 Clippy 通過。1.85.0 離線 Release doc 通過。既有 jpeg-decoder 9 則警告。zhtw-guard default 及三支新增 Python 標準函式庫驗證程式的 Ruff E4/E7/E9/F/S 通過。 |
| 回歸範圍 | P1、P2、P3-1、P3-2 既有自動化測試未觀察到回歸。P2 保留清單 108/108 大小及 SHA-256 相符。Windows 六張 128² RGBA 與歷史雜湊相同。未重新執行舊 Office 人工驗收。 |

### 防禦性檢視

本次範圍是受管緩衝、裁切與局部索引、工作上限、取消、區間求積及測試輸出。確認有效寬高相乘先檢查溢位，偏移先檢查原點及範圍，緩衝列步幅等於已配置寬度。原型使用文件池，擴容先預扣新舊陣列同時存活的成本，工作不足拒絕，測試確認釋放後回到 Scene 基準。測試證據寫入新檔，原始 PDF、輪廓與像素未納入提交。Python 參考器只供本機可信測試輸出，無產品文件池限制。

`cargo audit --no-fetch --stale` 使用本機 1,654 筆公告檢查 22 個鎖定套件，未報漏洞。未重新整理公告庫。未執行 ASan 或新一輪模糊測試。未確認本次變更新增安全缺陷，待驗證項目包括尚未整合的通用描邊、完整大面積合成與程序記憶體峰值。

Cloudflare Security Audit Full Audit Mode 設定為 quick，狀態 **incomplete**。實際執行限一般防禦性檢視，未進行針對實際系統的主動漏洞挖掘或最終覆蓋度檢查（0 輪、0 次），未執行候選獨立驗證，沒有正式 Quick 通過結論。未升級 Standard 或 Deep。既有實檔缺頁與 T09 尚未完成，P3-3 維持 NO-GO。

## 2026-12-20　偏移原型離線回歸

Rust 2024、MSRV 1.85.0，沿用下方鎖檔。所有 Rust 新入口限測試組態。雙平台指令為 `cargo test --workspace --release --all-features --locked --offline`。兩項需本機資料的 ignored 測試分別為舊整頁清冊與新偏移探針。

| 檢查 | 結果 |
|---|---|
| Windows MSVC 1.85.0 | 52 + 85 + 38 = 175 通過，0 失敗，2 ignored。新偏移探針另行執行，觀察到 1 組邊數與 12 組填色工作量拒絕 |
| Ubuntu 24.04.5 x64 | Rust 1.85.0，建置 10m 49s。52 + 85 + 38 = 175 通過，0 失敗，2 ignored。P3_PROBE_RESULT=ren:0、P3_PROBE_EXIT=0，正常關機。無網卡環境的網路等待與序列登入服務啟動失敗，未中斷客體測試 |
| 相容性 | 未變更 Cargo.toml 或 Cargo.lock。QEMU TCG snapshot、無網卡，客體 input.tar SHA-256 為 015c87cd2914528a23f2eb49c30a5e477cf172ab78a372dcdfb35ee0cb249026，89 個非 registry 檔案逐一與工作樹比對相同 |
| 獨立幾何驗證 | [驗證器](../../scripts/p3-review/oracle/offset.py) 退出 1，檔 3 的 4096² 偏移包絡不完整。幾何、聯集反例與產品驗收分列於 [ADR-008](../adr/ADR-008.md) |
| 舊證據 | P2 清單 108/108 大小和 SHA-256 相符。六份輸入與六頁舊 RGBA 雜湊相符。沿用原 128² 整頁結果，未重跑未更動的正式重放 |
| 防禦性審查 | [雙平台執行摘要](../../scripts/p3-review/offset/regression.txt)。zhtw-guard default、Windows stable fmt check、全工作區全部目標及功能嚴格 Clippy、Python Ruff E4/E7/E9/F/S 通過。既有 jpeg-decoder 9 則警告。cargo audit --no-fetch --stale 使用本機 1,654 筆公告，掃描鎖檔 22 個套件未報漏洞。未更新資料庫 |

未新增 unsafe。檢視有限數值、深度限制、固定邊數、池預扣、取消傳遞與檔案建立。Rust 匯出只在明確指定的空白測試目錄進行，檔案採 create_new。Python 離線參考只處理本機測試輸出，並未受產品文件池管理。未執行 ASan、模糊測試、Cloudflare Full Audit 或正式 T09。

## 2026-12-20　P3-3 多輪廓積分檢查點

Rust 1.85.0，`cargo test --workspace --all-features --release --locked --offline`。Cargo.lock SHA-256 `7968aa697823a20587928db85fabb39dffe1b61407a4314d6ae3b254c544e4fe`。

| 環境與檢查 | 結果 |
|---|---|
| Windows x64 MSVC | 52 + 82 + 38 = 172 通過，0 失敗。另有 1 項需本機實檔的 ignored 清冊，已在 Windows 另行執行 |
| Ubuntu 24.04.5 x64 | QEMU TCG snapshot 無網卡，Rust 1.85.0，鎖檔相符，Release 建置 11m 56s。52 + 82 + 38 = 172 通過，0 失敗，1 項實檔清冊未在客體執行。P3_PROBE_RESULT=ren:0、P3_PROBE_EXIT=0，正常關機 |
| Windows 實檔 | 6 檔 10 頁，Scene 10/10，整頁 6/10。輸出共 393,216 B。[時間、記憶體及雜湊](P3-REPLAY-INVENTORY.md) |
| P2 保存證據 | `acceptance-evidence/p2/manifest.csv` 108/108 路徑、長度與 SHA-256 相符 |
| Windows stable 1.100.1 | fmt check、Clippy 工作區全部目標與功能 locked offline -D warnings 通過，既有 jpeg-decoder 路徑相依仍有 9 則警告。1.85.0 未安裝 rustfmt，未安裝新工具 |
| 防禦性檢查 | `cargo audit --no-fetch --stale` 以本機 1,654 筆公告掃描鎖檔 22 個套件，未報漏洞。未更新公告庫。變更不含 unsafe，檢視格位範圍、遞迴停止、工作扣款、池預扣與取消。未執行 Cloudflare Full Audit、ASan 或新一輪模糊測試 |

客體沿用既有離線工具鏈，測試來源封裝 input.tar 的 SHA-256 為 47266a1e1c6504783005e6de27a785979f1bd1f6487c0d49645436f8f573409f，其中 88 個非 registry 檔案與工作樹逐位元組相符。早期候選客體因程式碼更新中止。最終版初次執行在 Cargo 前因鎖檔路徑仍指向掛載點中止，改查 /opt/ren/Cargo.lock 後沿用同一份測試資料完成。無網卡客體的網路等待及序列登入服務啟動失敗，已核對實際測試輸出與關機紀錄。

頁面工作 1,000,000,000，每繪製 196,608，邊 4,096，每列交叉 128，曲段展開深度 24，描邊容許值 1/65,536 px。保留原文件池及拒絕語意。實檔為單次診斷，未以 QEMU 估算效能，未取得正式 T09 工作集與時間中位數。

## ADR-007　曲邊覆蓋檢查點

| 環境／檢查 | 結果 |
|---|---|
| Windows x64 MSVC Rust 1.85.0 | `cargo +1.85.0 test --workspace --locked --offline` 通過 170 項。保留接續提交 161 項測試，加入曲邊、精化失敗、池、取消、垂直 TrueType、CFF、Type 3 與描邊法向回歸 |
| Windows stable 格式及靜態檢查 | fmt、工作區嚴格 Clippy 及本次變更範圍台灣繁體中文 `zhtw-guard` default 檢查通過。沿用既有 stable 工具元件，JPEG 路徑相依保留既有 9 則警告 |
| Windows 1.85.0 Release | 六檔十頁 Scene 10/10、整頁輸出 0/10；逐頁資料及字形遮罩 SHA-256 見 [實檔阻塞清冊](P3-REPLAY-INVENTORY.md) |
| 獨立參考 | 5/6 px² → A8 213、361 組直線比對、短虛線、削角、曲邊與直邊／曲邊的交集及首個實檔字形覆蓋通過 |
| P2 正式保留證據 | 108/108 個檔案大小及 SHA-256 與 manifest 相符 |
| Windows stable／Ubuntu 完整產品回歸 | 等待十頁完整交付和必要功能驗收 |

## ADR-007　實檔阻塞修正檢查點

| 環境／檢查 | 實際結果 |
|---|---|
| Windows x64 MSVC，Rust 1.85.0 (4d91de4e4) | `cargo +1.85.0 test --workspace --locked --offline` 通過 161 項，1 項唯讀實檔診斷另以 Release 執行。保留原有 154 項 |
| Windows stable 格式與嚴格 Clippy | `cargo +stable fmt --all -- --check` 及 `cargo +stable clippy --workspace --all-targets --all-features --locked --offline --no-deps -- -D warnings` 通過。依既有工具鏈配置，1.85.0 只有 rustc、cargo、std。路徑相依 JPEG 保留既有 9 則編譯警告 |
| Windows Rust 1.85.0 Release 十頁 | 四輪均 Scene 10/10、像素 0/10。原兩頁直邊錯誤與原兩頁缺輪廓已解除。逐頁時間、文件池與輸入雜湊見 [阻塞清冊](P3-REPLAY-INVENTORY.md) |
| 獨立數值核對 | Python 有理數參考通過 361 組直邊交叉比對、精確 5/6 px² → alpha 213、短虛線、削角負控制及兩個曲邊交集案例。曲邊參考數值與耗時見 [參考案例](../../scripts/p3-review/oracle/README.md) |
| P2 保存證據 | 依原清單核對 108/108 個檔案大小及 SHA-256 |
| Windows stable／Ubuntu 完整產品回歸 | 待完整交付與必要功能驗收 |

## ADR-007　零第三方相依的固定圖形原型

基準 5c4bee9。[重現與範圍](../../scripts/p3-review/raster-h/README.md)。沿用審查套件格式及產品 buffers.rs，Rust 2024。兩平台均實際執行 cargo run --release --locked --offline，rustc 1.85.0 (4d91de4e4)。[驗證腳本](../../scripts/p3-review/raster-h/verify.ps1) 核對 Cargo.lock、Cargo.toml、probe.rs、pool.rs 四份 SHA-256 與六列結果，全部一致。

| 環境 | 實際結果 |
|---|---|
| [Windows x64 MSVC](../../scripts/p3-review/raster-h/windows.txt) | 1.85.0 Release 測試 1/1 與執行通過。rustfmt 與全目標全功能 Clippy -D warnings 使用既有 stable |
| [Ubuntu 24.04.5 x64](../../scripts/p3-review/raster-h/ubuntu.txt) | P2 QEMU TCG snapshot、無網卡、客體 1.85.0 rustfmt、Clippy -D warnings 及 Release 執行通過。P3_PROBE_EXIT=0，正常關機 |

兩平台二次曲線 8 段、折返面積 8、斜接 12、非零／奇偶 16／12。共用池基準 4,096、峰值 5,320 bytes，峰值少一拒絕，最後 0。短虛線 3 次配置前拒絕、26 次取消。固定點取樣削角偏差 −1/16 px²，正式像素 NO-GO。未模擬系統 OOM。沿用 [C 實檔資料](../../scripts/p3-review/raster-c/live.txt) 的六份十頁同池基準最高 3,073,728、與舊樣例同存最高 3,175,216 bytes，本次未重新跑真實文件或完整工作區。

## ADR-006　C1 / C2 鎖定組與實測

接續 63d8885。依[重現程序](../../scripts/p3-review/raster-c/README.md)在 target 暫存，完整 [Cargo.lock](../../scripts/p3-review/raster-c/Cargo.lock) 及 [雙目標相依、功能、授權與原生檔清單](../../scripts/p3-review/raster-c/inventory.csv) 隨附。只使用既有編譯快取和 QEMU 離線環境。原型 Rust Edition 2024。新鎖定組的 28 個 Registry 套件於驗收前備妥，沒有修改產品鎖定檔。

| 目標 | 編譯與執行範圍 | 結論 |
|---|---|---|
| [Windows x64 MSVC](../../scripts/p3-review/raster-c/windows.txt) | Rust 1.85.0，Release locked offline。既有 Windows 1.85 工具鏈缺 Clippy，使用 stable rustfmt 1.11.0 及 Clippy 0.1.100 全目標全功能 -D warnings | 主原型執行 PASS，像素 NO-GO |
| [Ubuntu 24.04.5 x64](../../scripts/p3-review/raster-c/ubuntu.txt) | QEMU TCG、無網卡、Rust 1.85.0，同版 rustfmt 及 Clippy -D warnings，Release locked offline。客體檢查八項輸入 SHA-256 | 主原型 PASS，與 Windows 五列統計全相同。P3_PROBE_EXIT=0，確認正常關機。像素 NO-GO |
| [附加 Windows 診斷](../../scripts/p3-review/raster-c/live.txt) | 1.85.0 rustc -C opt-level=3，引用產品及原型鎖定組的 rlib，六份實檔、10 頁。取得同一解析器的池，同時持有真實 Scene 與固定渲染樣例。各頁新增受管容量最大 101,488 bytes，含既有輸出 | Scene 基準最高 3,073,728，成功期間最高 3,175,216，釋放後 0。另有真正額度不足與重試。未複製實檔至客體，無真實頁面重放宣稱 |

兩個目標的功能樹各 112 行，normal,build 各 41 行。zeno 0.2.3 只試路徑長度、0.3.3 執行圖形對照，vello_cpu 0.0.1 std 不含 png，只試實心方框。早期 vello 間接帶入 skrifa 0.31.3 和 read-fonts 0.29.3，不能取代產品核准版。cargo-audit 0.22.2、離線資料庫 e6a4960f，1,651 則，0 通報及 0 警告。純 Rust 邊界、unsafe 盤點和未做項目見重現程序。未核准版本提升或產品散布。

鎖定檔 SHA-256 為 `6f3e8a1cd9381fec6c39bd81bd5d2890fa5c22c693479161d0be6e2c0c08993c`，probe.rs 為 `c97fdfbdb029a4934785373022d1b2610f50337e6798706e24c25f1e18ca3096`。客體執行時 Cargo.toml 為混合換行，原始 SHA-256 為 `d582e54ced23ea57422dbc4e6e440dd69d96bbb0f50d6dbfbaf8f88b13270c2a`。提交前統一 LF，已比對移除 CR 後內容完全相同，其他七個輸入雜湊均相同。主原型只輸出差異統計，重現失敗不構成通過像素契約。

原始客體紀錄留在 target/raster-c-2117d516-ubuntu.log，SHA-256 `bd54313849f42a18f1a91a7e920d4bfae40022e67337e6b83fd924ac0986fd1c`，提交僅包含必要摘要。客體開機時無網路介面，等待網路逾時後正常執行離線測試。


## ADR-005 最終雙平台驗證

本輪在 66795dd 的 [raster-b](../../scripts/p3-review/raster-b/) 上追加虛線配置修補。原型先比對同版 Registry 的虛線路徑，逐動詞比對座標位元，再用原有輪廓描邊器走實線及虛線。3 種端帽 × 4 種接角 × 2 種線型 × 4 方向 × 2 種 AA 狀態，共 192 組。每組都含曲線、尖角、閉合曲線或折線、非矩形裁切、半透明 Multiply，逐位元組比較完整 RGBA8。未量測專屬的 cubic cusp 分支是否每組命中，也未以這些案例冒充可失敗描邊或細線的正式像素驗收。

| 平台 | 結果 |
|---|---|
| Windows x64 MSVC | Rust 1.85.0 Release、locked、offline。既有 stable fmt、Clippy -D warnings 通過。192 組零差異，虛線 21 次配置及 222 次取消 |
| Ubuntu 24.04.5 x64 | 既有 QEMU，Rust 1.85.0 x86_64-unknown-linux-gnu。Release、locked、offline、同版 rustfmt 及嚴格 Clippy 通過。輸出與 Windows 一致，P3_PROBE_RESULT=raster:0、P3_PROBE_EXIT=0，正常關機。首次啟動在檢出命令未展開 --stroke 後中止，該次未列為驗收。 |

```powershell
pwsh -NoProfile -File scripts/p3-review/raster-b/stage.ps1 -Destination target/raster-adr005-final
$env:CARGO_TARGET_DIR = (Resolve-Path target/p3-preflight/build).Path
rustfmt --edition 2024 --check --config skip_children=true scripts/p3-review/raster-b/probe.rs scripts/p3-review/raster-b/stroke-probe.rs
cargo clippy --release --locked --offline --manifest-path target/raster-adr005-final/Cargo.toml -- -D warnings
cargo +1.85.0 run --release --locked --offline --manifest-path target/raster-adr005-final/Cargo.toml -- --stroke
pwsh -NoProfile -File scripts/p3-review/raster-b/guest.ps1
```

參照先前紀錄保留八組整頁、280 次配置及 9,734 次取消成功紀錄。新原型覆蓋虛線間隔、量測點、Segment、輸出、最終動詞及點容量，可溢位拒絕且失敗／取消時保留原輸出、額度返回同一基準，並以原池重試。標準輸出如下。

```text
STROKE_ORACLE cases=192 diff=0
PASS dash allocations=21 checkpoints=222 assets=82882 peak=256701
```

82,882 bytes 為正式 BufferPool 中持有的既有 PDF 測例、字型測例與實際照片的原始 bytes。256,701 bytes 是同池的受管容量峰值，涵蓋原型虛線、填色及遮罩。這些 PDF／TTF 樣本是合成測例。照片為既有 NASA 公有領域來源。這一峰值未包含上游非受管描邊、對照組及真實 PDF 的產品解析與解碼。未執行 OS 拒絕配置或全程序 OOM。

### 描邊容量與實際 PDF 補充量測

使用 [growth-probe.rs](../../scripts/p3-review/raster-b/growth-probe.rs) 取代另一個暫存工作區的 probe.rs，透過同一鎖定檔與 Rust 1.85.0 Release offline 執行，參數不含 --stroke。其非共線返折 cubic 控制點為 (28,70)、(75,30)、(51,28)、(52,72)，中點導數為零。輸入 2 個動詞、4 個點，Round 端帽及接角、寬 4.25。解析度比例 1、4、16、64 分別輸出 70／110、70／108、72／112、78／124 個動詞／點。即使比例 1 的輸出下限也超過外輪廓 3 倍初始保留。此測量只給輸出大小下限，未把輪廓長度當配置峰值。

使用同版產品引擎在 Windows 逐頁試讀六份既有實際表單，共 10 頁。只使用唯讀資料路徑，沒有複製實檔到客體或提交。觀察到 Scene 同時存活的文件受管容量最大 **3,073,728 bytes**，產品文件池單一文件峰值最大 **18,730,675 bytes**。Scene 釋放後各頁回到 0 bytes。六份成功實檔有文字和向量，圖片事件均為 0。另試讀既有圖片 PDF fixture，該頁回傳 Unsupported，沒有當作零圖片的成功證據。未將此組解析量測與原型容量相加冒充共用峰值。

```powershell
cargo +1.85.0 build -p pdfword-engine --lib --release --locked --offline
rustc +1.85.0 --edition 2024 -C opt-level=3 -L dependency=target/release/deps --extern pdfword_engine=target/release/libpdfword_engine.rlib -o target/raster-document-probe.exe scripts/p3-review/raster-b/document-probe.rs
$files = Get-ChildItem 'D:/projects/pdfword/pdf-test' -File -Filter '*.pdf' | Sort-Object Name
& ./target/raster-document-probe.exe @($files.FullName)
```

### 封存與安全證據

| 項目 | SHA-256 |
|---|---|
| 上游兩個 0.12.0 封存及第一段補丁 | 沿用下節鎖定雜湊 |
| dash.patch | `1b3206b2c9548272818c0c833faab8f1e7d0da9900d78a6dfccfbd7cdabc36cc` |
| dash-sha256.json | `ad572195e0cd21da283ea583b4ff6ad896a9911ab7164d0fdb744a19d71cf316` |
| probe.rs | `d7d8db353f6e96b2061b12be8806fc834d06fe83c26a826bd7c6611f1bd68cc0` |
| stroke-probe.rs | `65f446d35ca06e598b576379d8f6dabd7990b94665f8e0b3361fdefa61b6177d` |
| 原型 Cargo.lock | `8e330580307734606b057cac2a28cd4c1c73a92f8dd65ac6899c795590fd63b6` |

客體啟動前重建原始封存與完整兩段補丁。通過上游封存與最終樹 220 檔雜湊核對。鎖定圖與既有通知相同，沒有新 Registry 相依。BSD-3-Clause 上游 LICENSE 與原著作權保留。Registry 控制組執行 `cargo audit --no-fetch --deny warnings --file scripts/p3-review/raster/Cargo.lock --json`，RustSec e6a4960f44887d97ef7978baf51dbfcb12c89ef2，1651 則，零命中、零警告。結果適用固定快照與原版控制組。


## 方案 B 受管整頁原型矩陣

基準為 6fa6dd9。[原型工作區](../../scripts/p3-review/raster-b/)同時連結 registry tiny-skia／tiny-skia-path 0.12.0 與兩份改名補丁。畫布完整渲染一次，成功後才逐列輸出。先前八組分帶反例仍在下節。

| 環境 | 實際驗證 |
|---|---|
| Windows x64 MSVC | Rust 1.85.0 Release locked offline。以主機已安裝的 stable rustfmt 及 Clippy 執行格式與 `-D warnings` 檢查。原型與修補版正常編譯 |
| Ubuntu 24.04.5 x64 | 既有 QEMU，Rust 1.85.0 x86_64-unknown-linux-gnu。隨附 rustfmt 及嚴格 Clippy 通過，Release locked offline 成功，P3_PROBE_RESULT=raster:0、P3_PROBE_EXIT=0，正常關機。比對了 220 份修補來源的 SHA-256 |

```powershell
pwsh -NoProfile -File scripts/p3-review/raster-b/stage.ps1
$env:CARGO_TARGET_DIR = (Resolve-Path target/p3-preflight/build).Path
rustfmt --edition 2024 --check --config skip_children=true scripts/p3-review/raster-b/probe.rs
cargo clippy --release --locked --offline --manifest-path target/raster-b-validation/Cargo.toml -- -D warnings
cargo +1.85.0 run --release --locked --offline --manifest-path target/raster-b-validation/Cargo.toml
pwsh -NoProfile -File scripts/p3-review/raster-b/guest.ps1
```

若需要重複在 Windows 重建，可為 stage.ps1 提供新的 `-Destination`，再於兩個 Cargo 命令指定該處的 Cargo.toml。原型產生時重用 P2 QEMU 與 P3-0 的八份離線 Registry 來源。客體使用唯讀映像及無網卡快照，從同一鎖定檔執行。原始碼產生器用兩份已鎖定的 .crate 解包重建，產生的 Rust 檔及授權均列在 [修補後雜湊清單](../../scripts/p3-review/raster-b/patched-sha256.json)。裝配時只取用產品 buffers.rs 的非測試部分，加一層測試轉接來呼叫原有的 acquire 及 release。

| 來源 | SHA-256 |
|---|---|
| tiny-skia 0.12.0 封存 | `47ffee5eaaf5527f630fb0e356b90ebdec84d5d18d937c5e440350f88c5a91ea` |
| tiny-skia-path 0.12.0 封存 | `edca365c3faccca67d06593c5980fa6c57687de727a03131735bb85f01fdeeb9` |
| upstream.patch | `ff3eec2947880069e40da9b90e300d35c4f5e9f87726df90bc2e262c196ec1c9` |
| patched-sha256.json 工作檔 | `4ec8874a38f5e6aebe47274a0e53f5173f7382bad89d57a45fd3b4d7042c8755`（執行當時 CRLF） |
| 兩份上游原始 LICENSE | `6d41e05f1d54fe726997cb0334ec539f1dff50600b1d5d90462ec2b392770ced` |
| 此輪執行的 probe.rs | `7dcdb28e56506a3b4f2133d34adb8b30a969f59943842f6a3110bab44aa3d453` |
| 原樣取用並附轉接的 product-buffers.rs | `d3fb6f069454a36e9705dd323acfba6da492e65fe7a7f13f441632466496d35c` |
| 原型 Cargo.lock | `8e330580307734606b057cac2a28cd4c1c73a92f8dd65ac6899c795590fd63b6` |

相依圖固定 std 組態，八個原始 Registry 套件與上輪相同。新增鎖定項為兩個本機同版修補套件，未新增 Registry 依賴。tiny-skia 及 tiny-skia-path 為 BSD-3-Clause，arrayref 為 BSD-2-Clause，strict-num 為 MIT，arrayvec、cfg-if、log 為 MIT OR Apache-2.0，bytemuck 為 Zlib OR Apache-2.0 OR MIT。兩個修補來源保留上游完整 LICENSE 及著作權。控制組執行 `cargo audit --no-fetch --deny warnings --file scripts/p3-review/raster/Cargo.lock --json`，RustSec 本地快照 e6a4960f44887d97ef7978baf51dbfcb12c89ef2，1651 則通報，零命中及零警告。修補組依差異及鎖定來源核對，控制組掃描不涵蓋路徑修補新增的行為。

兩平台輸出逐組比對。diff=0 由同一行程對完整畫布每個 RGBA8 位元組斷言。人工持有的文件資產額度及實際替換時的新舊容量皆納入產品 BufferPool。逐個注入原型實際走到的配置與取消位置，檢查返回值、輸出未被覆寫、資產基準歸還與同池重試。排序改為原地，以原索引保留同鍵順序，沒有排序暫存配置注入點。掃描列之間有取消點，本輪未量測單列及排序內的最壞取消延遲。原型不涵蓋正式描邊與虛線分支。

```text
rotation=0 aa=false diff=0 allocations=30 checkpoints=544
rotation=1 aa=false diff=0 allocations=30 checkpoints=537
rotation=2 aa=false diff=0 allocations=30 checkpoints=544
rotation=3 aa=false diff=0 allocations=30 checkpoints=537
rotation=0 aa=true diff=0 allocations=40 checkpoints=1904
rotation=1 aa=true diff=0 allocations=40 checkpoints=1882
rotation=2 aa=true diff=0 allocations=40 checkpoints=1904
rotation=3 aa=true diff=0 allocations=40 checkpoints=1882
PASS allocations=280 checkpoints=9734 peak=74294
```

## ADR-005　P3-3 配置及分帶原型

接續 57b54e7。重用 P3-0 的 tiny-skia 鎖定檔、vendor 來源、P2 QEMU 快照及 Rust 離線封存。原型沿用 p3-probe 獨立工作區，未變更產品相依。檔案見 [raster](../../scripts/p3-review/raster/)。

| 環境 | 驗證及結果 |
|---|---|
| Windows x64 MSVC | Rust 1.85.0 Release locked offline 成功。主機 1.85.0 僅裝 rustc/cargo/std，依既有矩陣使用 stable rustfmt 1.11.0 及 Clippy 0.1.100，fmt --check、Clippy -D warnings 通過。未新增工具鏈元件 |
| Ubuntu 24.04.5 x64 | QEMU TCG，Rust 1.85.0（4d91de4e4）x86_64-unknown-linux-gnu，隨附 rustfmt --check、Clippy Release locked offline -D warnings 通過。Release locked offline 執行成功，P3_PROBE_RESULT=raster:0、P3_PROBE_EXIT=0，正常關機 |

在 scripts/p3-review/raster 執行下列 Windows 命令。重建型別證據時才執行最後兩行，讀取 release/deps 下 .ll 的 DICompositeType 位數及 align 4 的 driftsort_main。此偵錯資訊未連入原型。

```powershell
$env:CARGO_TARGET_DIR = (Resolve-Path ../../../target/p3-preflight/build).Path
cargo fmt --check
cargo clippy --release --locked --offline -- -D warnings
cargo +1.85.0 run --release --locked --offline
cargo +1.85.0 rustc --locked --offline --release -p tiny-skia -- --emit=llvm-ir -C debuginfo=2
cargo +1.85.0 rustc --locked --offline --release -p tiny-skia-path -- --emit=llvm-ir -C debuginfo=2
```

在專案根目錄執行 `pwsh -NoProfile -File scripts/p3-review/raster/guest.ps1`。依賴 target/p2-local-validation 的 make-iso.ps1、QEMU、guest-runtime.qcow2、deps.iso、order-data.iso 及 target/p3-preflight 的 adr-seed/user-data、guest-data/vendor。快照無網卡，建置使用 nobody、暫時 CARGO_HOME 與唯讀來源。輸出日誌路徑由腳本列印。早期取消注入順序不正確的快照已中止，另一次 Clippy 未取得 vendor 設定而離線退出 101，改由客體專用 config.toml 指定來源。這兩次不列為通過。

| SHA-256 | 檔名 |
|---|---|
| 97b4462a1077a31ff725f17693e91cd108d54d0a412db6c1235a75d771e4bee4 | Cargo.lock |
| fe557504e26882993edc3574d25da7434930c690a9ee2680e6ba25bb4199cf15 | Cargo.toml |
| 706e1bad1830605aedc310b7e94fd9be34309cd2638d7569f3b9fa43c5de8717 | probe.rs |

上表是執行時雜湊。提交前只統一 Cargo.toml 為 CRLF 並移除檔尾空白行，逐行核對內容相同，提交版 Windows 工作檔 SHA-256 為 `ab907fa3b63d6373e677b1e8b3f421939511e085d1a5f344b24f29a69578df3b`。

### 傳遞相依及授權

逐一核對八份本機 .crate 的 SHA-256 與 Cargo.lock，及客體來源的 src 和 LICENSE 檔案與封存內容。tiny-skia、tiny-skia-path 分別涵蓋 45、13 份 Rust 原始碼檔。依鎖定圖、metadata 和封存檢查，無 links、build.rs 或額外原生後端。未啟用 PNG、tiny-skia simd。第三方有 unsafe 及條件編譯程式碼，不能延伸自研核心的 forbid 保證。僅做本機驗證，無授權條文或發布物變更。

| 套件與版本 | 相依與授權檔 |
|---|---|
| tiny-skia 0.12.0 | std，直接相依下列各項，strict-num 經 path 引入。BSD-3-Clause LICENSE |
| tiny-skia-path 0.12.0 | std，arrayref、bytemuck、strict-num。BSD-3-Clause LICENSE |
| arrayref 0.3.9 | BSD-2-Clause LICENSE |
| arrayvec 0.7.9、cfg-if 1.0.5、log 0.4.35 | MIT OR Apache-2.0，各有 LICENSE-MIT、LICENSE-APACHE |
| bytemuck 1.25.2 | Zlib OR Apache-2.0 OR MIT，含 LICENSE-ZLIB、LICENSE-APACHE、LICENSE-MIT。aarch64_simd 旗標不代表 x64 使用 ARM 指令 |
| strict-num 0.1.1 | MIT LICENSE |

### 實測與解讀

96² 預乘 RGBA8，圓形與合成 A 形中空輪廓取交集，三次及二次曲線先 SourceOver 填色再以 9.5 寬 Multiply 描邊。兩次皆半透明。遮罩取整公式與 color.rs 的 premultiply_u8 對所有 0 到 65,025 乘積相同。整頁與每帶 13 列（末帶 5 列）分別套用四方向矩陣，逐像素比較四通道，任一不同即計一次。full 為原型 64 位滾動摘要，只供定位。跨平台比較摘要不等於交換完整位元組。差異判準為零，無容差。

```text
aa=false r=0 full=73c2425962c9f5f3 diff=11
aa=false r=1 full=e60077add7cceb30 diff=12
aa=false r=2 full=9493d8fdfbf733c8 diff=4
aa=false r=3 full=70790f9421895761 diff=12
aa=true r=0 full=51454382250c662e diff=86
aa=true r=1 full=5b5088e08b79d849 diff=85
aa=true r=2 full=1592161088ef315b diff=91
aa=true r=3 full=f4ff5404f2bc7851 diff=80
PASS outer=3 cancel=3 peak=55296 live=0
```

上述為 Windows 標準輸出。Ubuntu 八組摘要、差異像素數與外層結果逐行一致。PASS 僅適用外層配置測例。256 MiB 加一在 reserve 前拒絕。依序讓畫布、父遮罩與暫存遮罩以 usize::MAX 產生 TryReserveError，檢查階段與未提交。另於遮罩完成、填色完成、描邊後提交前取消。六次共用池每次回到零，之後成功重放。55,296 bytes 只含三份外層容量，未含上游及測試用比較陣列。注入的是容量溢位，非實體記憶體不足或配置器實際拒絕。未用 catch_unwind。未注入上游隱藏配置，未證明實際文字、完整 Scene、圖片順序或分帶等價。

## ADR-004 剩餘配置與產品入口原型

Windows MSVC 與 Ubuntu GNU 的 Rust 1.85.0，Release、鎖定及離線各通過 55 筆流程。核對 36/36 份輸入雜湊及兩平台紀錄。Windows 編譯 4.94 秒，Ubuntu 1 分鐘，客體與 QEMU 離開碼為 0。原型保留上游 asmjs、append_rows 與只在產品使用的 BufferPool 項目警告。

- [Windows 摘錄](../../scripts/p3-jpeg/evidence/complete-win.txt)與 [Ubuntu 摘錄](../../scripts/p3-jpeg/evidence/complete-ubuntu.txt)。原始紀錄 SHA-256 分別為 `e7f51dc620564be6f15316ec3dfc06c097b7db9d537f99a27014f669d27eb0f3` 與 `47919d9d697beb564320f7d1938f6312ee8ddbd32d969e7ef99c81cacadb02a5`。
- [第二段修補](../../scripts/p3-jpeg/allocation-complete.patch) SHA-256 `1e0185714582d55b2ee78a0f1b7c0a957ddb35ca97ffdc4d3b9fcb6ccf7f8c6a`，套用於既有 ADR-004 原型。受測輸入清單 SHA-256 `b48a6adf190ff5c3a785d13a9a0c75fb85b41ca3df9d62289d164954abe8d3d0`，見[修補後逐檔雜湊](../../scripts/p3-jpeg/evidence/allocation-complete-sha256.txt)。上游封存未變。
- 25 個配置注入點產生 `TryReserveError` 並核對錯誤階段。量化、Huffman 及工作者的固定槽位使用陣列。可達的格式診斷使用靜態字串。ICC 描述槽一次保留至 254，APP／COM payload 加總上限 1 MiB，含掃描間標記。預算按標記實際宣告容量核算，包含中繼資料的共存複本。原型拒絕 AVI1、非核准取樣與未核算模式。
- 1:1、1/2、1/4、1/8 IDCT、漸進式、25 個注入點及掃描後中繼資料超限都涵蓋。獨立 Pillow 13.0.0 解碼的照片 RGB 比對，雙平台最大通道差均為 3。照片由 NASA 公有領域 Eileen Collins 樣本轉為 JPEG。原始 [PNG](https://raw.githubusercontent.com/scikit-image/scikit-image/v0.22.0/skimage/data/astronaut.png) SHA-256 `88431cd9653ccd539741b555fb0a46b61558b301d4110412b5bc28b5e3ea6cb5`，[來源與權利說明](https://scikit-image.org/docs/0.22.x/api/skimage.data.html#skimage.data.astronaut)。
- Bridge 使用與產品同一 BufferPool 原始碼驗證。包含來源、解碼工作、已有像素與新資產的共存，測每頁像素門檻及失敗後既有資產容量不變。注入驗證可處理的配置錯誤傳遞，涵蓋容量溢位分支，未耗盡主機 RAM。

於根目錄執行，`$photo` 為上述 PNG 的本機路徑。輸出路徑以新資料目錄與紀錄重現。

```powershell
$archive = (Get-Item "$env:USERPROFILE/.cargo/registry/cache/*/jpeg-decoder-0.3.2.crate").FullName
py -3.14 scripts/p3-jpeg/prepare.py $archive target/p3-preflight/review target/jpeg6-data --complete $photo
Push-Location target/jpeg6-data
try {
    cargo +1.85.0 run --release --locked --offline --target-dir ../p3-preflight/build *> ../jpeg6-win.log
    if ($LASTEXITCODE) { throw 'Windows 原型失敗' }
} finally { Pop-Location }
pwsh -NoProfile -File scripts/p3-jpeg/guest.ps1 -Complete
py -3.14 scripts/p3-jpeg/verify_complete.py target/jpeg6-data target/jpeg6-win.log target/jpeg6-ubuntu.log
```

## 2026-12-16　JPEG 受管配置原型

基準 `248f6ed`。沿用下方 ADR-003 的工具鏈、快取、客體映像與封存。無產品編譯或變更。Windows x64 MSVC 與 Ubuntu 24.04.5 x64 GNU 各使用 rustc 1.85.0 (4d91de4e4)，Rust 2024 原型，僅啟用 jpeg-decoder 0.3.2 platform_independent。上游維持 Rust 2021，本次修補只驗證 1.85.0。Release、鎖定、離線，QEMU 使用既有無網卡快照。受測輸入由 ADR-003 原型套用變更產生，再抽出差異，反向及正向套用分別核對 28/28。客體使用獨立檔名及 instance-id 的既有腳本，已將同一流程整理為 -Allocation 選項。

| 證據 | 結果 |
|---|---|
| [Windows 摘錄](../../scripts/p3-jpeg/evidence/allocation-win.txt) | 35/35，編譯 2.87 秒，4379 列，最大列 192000 位元組 |
| [Ubuntu 摘錄](../../scripts/p3-jpeg/evidence/allocation-ubuntu.txt) | 35/35，編譯 40.23 秒，列數及最大列相同，客體與 QEMU 離開碼均為 0 |
| [驗證程式](../../scripts/p3-jpeg/verify.py) | 28/28 輸入符合雜湊，兩平台 35 筆排除時間後相同，五份 SOF 獨立重算相符，客體已關機 |

每平台 25 筆既有流程涵蓋五份正常輸出、超額、取消、截斷和錯誤輸入，另有十筆配置注入。測試用靜態選擇器只在指定階段將 reserve 請求換成 usize::MAX，實際產生 TryReserveError 的容量溢位分支，與配置器拒絕請求共用 map_err。未測得作業系統拒絕實體配置，亦未模擬全程序 OOM。尺寸與 checked 算術斷言另計。上游 asmjs 條件及改用逐列後未使用的 append_rows 產生警告，未改成背景派送。未重新執行產品測試或安全稽核。

### 固定來源與重現

- crates.io 封存 SHA-256 `00810f1d8b74be64b13dbf3db89ac67740615d6c891f0e7b6179326533011a07`。參見[上游及兩版觀測來源逐檔雜湊](../../scripts/p3-jpeg/evidence/allocation-sha256.txt)。
- [修補差異](../../scripts/p3-jpeg/allocation.patch) SHA-256 `7f956e8f9b5a7d02bcb485d2a3a9b47b11dd4b80a08aa0fe46bd87061ad2d07e`。含注入與 probe.rs，不能直接納入產品。
- SHA256SUMS 從 `c964c29fd545505af1e8a82e99dd5a0da8b9fec97672d22b47beda8eb0ba0d97` 變為 `b4870fcce6cdbc677135180bb82b61b918cc4280cd4d37e417ad6239a47ad0f5`。Git 套用差異時僅該指令停用 autocrlf。
- 原始紀錄 SHA-256，Windows `ccf1b4aab60a0272e04fb4ba4666363445fd9fbd13f047cefca2b35afca75000`，Ubuntu `ad142503f99a2503af133ccb4db5ccc8302faf7152b8b3ee20bdb77b8020713e`。

於根目錄使用尚未建立的 target/jpeg4-data、jpeg4-seed 及相應媒體和紀錄路徑。若已有受測資料與紀錄，可只執行最後一行。

```powershell
$archive = (Get-Item "$env:USERPROFILE/.cargo/registry/cache/*/jpeg-decoder-0.3.2.crate").FullName
py -3.14 scripts/p3-jpeg/prepare.py $archive target/p3-preflight/review target/jpeg4-data --allocation
if ($LASTEXITCODE) { throw '輸入準備失敗' }
Push-Location target/jpeg4-data
try {
    cargo +1.85.0 run --release --locked --offline --target-dir ../p3-preflight/build *> ../jpeg4-win.log
    if ($LASTEXITCODE) { throw 'Windows 原型失敗' }
} finally { Pop-Location }
pwsh -NoProfile -File scripts/p3-jpeg/guest.ps1 -Allocation
if ($LASTEXITCODE) { throw 'Ubuntu 原型失敗' }
py -3.14 scripts/p3-jpeg/verify.py target/jpeg4-data target/jpeg4-win.log target/jpeg4-ubuntu.log --allocation
```

## 2026-12-16　JPEG 同步工作驗收

Windows x64 MSVC 及 Ubuntu 24.04.5 x64 GNU 均為 rustc 1.85.0 (4d91de4e4)，Release、--locked --offline。兩平台各 25/25，獨立驗證程式由 SOF 重算尺寸、取樣與預扣，核對 28 個輸入及兩份結果。原始紀錄摘要見 [Windows](../../scripts/p3-jpeg/evidence/win.txt) 與 [Ubuntu](../../scripts/p3-jpeg/evidence/ubuntu.txt)。

| 樣本 | 來源 → IDCT 結果 | 預扣位元組 | Decoder 係數容量 | 正常分量列數 |
|---|---|---:|---:|---:|
| Gray | 32×16 → 32×16 | 1,050,656 | 0 | 2 |
| 4:4:4 | 64×32 → 64×32 | 1,067,200 | 0 | 12 |
| 4:2:2 | 3001×8 → 1501×4 | 1,280,138 | 0 | 3 |
| 4:2:0 漸進 | 4096×2048 → 2048×1024 | 36,057,088 | 25,165,824 | 384 |
| 4:2:0 循序 | 6000² → 3000² | 42,142,576 | 0 | 1125 |

五次正常解碼逐像素核對固定色，容差 3。後兩圖各加六例，涵蓋解碼前取消、預算少一位元組、中途取消、截斷、無效標頭與末次讀取取消。漸進圖再連續八次中途取消。每平台累計 4343 次分量列處理，最大單列 192000 位元組，均在解碼呼叫端。循序圖在 561 列時取消、747 列時截斷。漸進圖中途取消及截斷尚未產生工作列，已持有 25,165,824 位元組係數。每例結束時 live 為零，最終 Decoder 與工作者存活計數均為零。

| 取消信號至丟棄結果並歸還預扣 | Windows | Ubuntu QEMU TCG |
|---|---:|---:|
| 漸進中途，9 次最大值 | 1.573 ms | 0.597 ms |
| 循序中途 | 0.709 ms | 0.160 ms |
| 漸進末次讀取 | 18.799 ms | 198.960 ms |
| 循序末次讀取 | 70.934 ms | 738.589 ms |

末次讀取包含 EOI，兩種解碼均傳回像素，提交數為零。計時含測試觀測與釋放。TCG 時間僅供此次模擬環境參考，所有數值均為樣本觀測。客體 44.03 秒完成編譯，P3_PROBE_RESULT=jpeg:0、P3_PROBE_EXIT=0、reboot: Power down，QEMU 離開 0。原始紀錄 target/jpeg-win.log SHA-256 為 `3ab191e4169c611bee62bb66faae122c91175d5396a719c9a38c65572bb0cdbf`，target/jpeg-ubuntu.log 為 `e239404e23b77d9bdb02611ca6daad85c7168ef178aa6f08a9cde6508cd92789`。

## JPEG 同步原型重現方式

基準 `999d996`。使用 [ADR-003](../adr/ADR-003.md) 的固定來源和 [scripts/p3-jpeg](../../scripts/p3-jpeg)。原型 Rust 2024，MSRV 1.85.0。上游 crate 為 Rust 2021、MSRV 1.61，原型只啟用 platform_independent，傳遞相依為零。工作區產品鎖定檔未納入此原型。

在專案根目錄用 PowerShell 7 執行。輸出需使用新位置，既有證據請先保留。沿用 P3-0 的五份 JFIF 與 P2 的離線工具鏈。prepare.py 核對上游封存後只取出執行所需來源、清單及兩份授權，套用同步修補及觀測點。整套輸入 28 檔的 SHA256SUMS 本身須符合 `c964c29fd545505af1e8a82e99dd5a0da8b9fec97672d22b47beda8eb0ba0d97`。Cargo.lock 的 SHA-256 為 `fdd9bb2fe69e1e60f8a58dd9e13594c525ee468eb6ce47600d87c93779926520`。

~~~powershell
$archive = (Get-Item "$env:USERPROFILE/.cargo/registry/cache/*/jpeg-decoder-0.3.2.crate").FullName
py -3.14 scripts/p3-jpeg/prepare.py $archive target/p3-preflight/review target/jpeg-data
if ($LASTEXITCODE) { throw '輸入核對失敗' }
Push-Location target/jpeg-data
try {
    cargo +1.85.0 run --release --locked --offline --target-dir ../p3-preflight/build 2>&1 | Tee-Object ../jpeg-win.log
    if ($LASTEXITCODE) { throw 'Windows 驗證失敗' }
} finally {
    Pop-Location
}
pwsh -NoProfile -File scripts/p3-jpeg/guest.ps1
if ($LASTEXITCODE) { throw '客體驗證失敗' }
py -3.14 scripts/p3-jpeg/verify.py target/jpeg-data target/jpeg-win.log target/jpeg-ubuntu.log
~~~

本次 Windows 初次準備時，Cargo 把路徑相依當成工作區成員，離線解析缺少上游開發用 criterion。已在原型工作區排除 codec 成員，僅使用其函式庫。Windows 從 target/jpeg-check 執行，與客體媒體 target/jpeg-data 的 28 份輸入逐一比對相同。重現時可共用後者。客體腳本沿用 P3-0 的 adr-seed/user-data，改為核對輸入後執行 JPEG Release。既有 QEMU 使用 TCG、4 vCPU、4096 MiB、無網卡、guest-runtime.qcow2 暫存快照、唯讀媒體和 /usr/bin/gcc。客體安裝僅在快照內，程式以 nobody 在 2 GiB 工作限制下執行。序列紀錄的網路等待逾時及停用 serial-getty 與離線、專用序列輸出的設定相符。

Windows 原型 rustfmt 檢查通過。stable Clippy 使用 --no-deps --release --offline --locked -- -D warnings 檢查原型，固定版路徑相依另有 8 則舊 asmjs 條件警告。cargo-audit 0.22.2 以本機 RustSec `e6a4960f44887d97ef7978baf51dbfcb12c89ef2` 對含原版 jpeg-decoder 的 scripts/p3-review/Cargo.lock 執行 --no-fetch --deny warnings，1651 則通報，零命中。此項只涵蓋 registry 控制組及該快照，修補差異由本次原始碼複審涵蓋。

## 以下為 P3-0 歷史矩陣

2026-12-16。基準 92d54ac，正式產品 9b18f85，產品 Cargo.lock SHA-256 為 5DC0E917F17A7371CD31768F3E6DC77D0B6D81994D5F3651CC5B9360AC1FAB25。原型 [scripts/p3-review](../../scripts/p3-review) 是獨立、禁止發布的 Rust 2024 工作區。兩平台均使用 rustc 1.85.0 (4d91de4e4)、相同的鎖定圖，無需調高 MSRV。

| 環境 | 鎖定離線建置 | 實際執行 |
|---|---|---|
| Windows x64 MSVC 1.85.0 | 通過 | 主程式、獨立 DOCX 讀回、三次獨立程序量測、5 項契約測試通過。另以 Release 驗證最後一次讀取取消。 |
| Ubuntu 24.04.5 x86_64 GNU 1.85.0 | 通過 | 執行主程式，無 Office、Python 讀回、Windows 專屬量測及額外契約測試。 |
| Windows stable Cargo 1.100.1 | fmt --check 與 Clippy 全目標全旗標 -D warnings 離開 0 | Cargo 另提示 quick-xml 未直接使用。刻意保留以模擬根套件相依圖，原型 XML 固定。未執行 stable 產品驗收。 |

前輪單項原型與 image 0.25.10 的雙平台失敗對照見[複審歷史附件](P3-ARCHITECTURE-REVIEW.md)。本輪新增 jpeg-decoder 及整合執行。P2 測試與候選未重建。

## Windows 觀測

| 合成 JPEG | 原始 → 解碼 | 輸出位元組 | PeakWorkingSet64 位元組 | Debug 解碼 |
|---|---|---:|---:|---:|
| Gray | 32×16 → 32×16 | 512 | 未量測 | 257.7 µs |
| 4:4:4 | 64×32 → 64×32 | 6144 | 4,276,224 | 750.4 µs |
| 4:2:2 | 3001×8 → 1501×4 | 18012 | 未量測 | 3.8457 ms |
| 4:2:0 漸進 | 4096×2048 → 2048×1024 | 6291456 | 40,570,880 | 876.541 ms |
| 4:2:0 循序 | 6000×6000 → 3000×3000 | 27000000 | 51,838,976 | 2.207551 s |

量測每個模式啟動獨立程序，約每 5 ms 讀取程序峰值，三者離開 0。此值含執行檔與程序其他配置，可能漏掉結束前峰值，無法證明堆積或受管上限。原始紀錄位於 target/p3-preflight 下的 peak.log、large.log、progressive.log、rgb.log。主程式另驗證四種字型、遮罩、描邊、透明度、JPEG、逐列 PNG、輸出超額、取消、像素回讀及 DOCX 封裝。完整結果及限制見[報告](P3-ARCHITECTURE-REVIEW.md)。

## 重現

在專案根目錄使用 PowerShell。下例使用新產物目錄及共用編譯快取。需預先備妥鎖定套件。Python 3.14、Pillow 13.0.0 僅製作自有合成測資及獨立驗證輸出，未連入 Rust，也不參與 JPEG 解碼。字型是最小測試表，不作字型散布。

~~~powershell
$manifest='scripts/p3-review/Cargo.toml'
$build='target/p3-preflight/build'
$dest='target/p3-preflight/reproduce'
py -3.14 scripts/p3-review/fixtures.py $dest
cargo +1.85.0 build --manifest-path $manifest --locked --offline --target x86_64-pc-windows-msvc --target-dir $build
$exe=(Resolve-Path "$build/x86_64-pc-windows-msvc/debug/review.exe").Path
$env:P3_INPUT=(Resolve-Path $dest).Path
$env:PROBE_DOCX='review.docx'
Push-Location $dest
try {
    & $exe
    & $exe large
} finally {
    Pop-Location
    Remove-Item Env:PROBE_DOCX
}
py -3.14 scripts/p3-review/verify.py "$dest/review.docx"
cargo +1.85.0 test --manifest-path $manifest --locked --offline --target x86_64-pc-windows-msvc --target-dir $build --test contracts -- --nocapture
cargo +1.85.0 test --release --manifest-path $manifest --locked --offline --target x86_64-pc-windows-msvc --target-dir $build --test contracts post_decode -- --nocapture
cargo audit --no-fetch --deny warnings --file scripts/p3-review/Cargo.lock --json
~~~

## 相依與授權

cargo-audit 0.22.2 使用本輪已更新的 RustSec 快照 e6a4960f44887d97ef7978baf51dbfcb12c89ef2，共 1651 則，原型嚴格檢查 0 漏洞、0 警告、未忽略通報。JSON 本身未記錄 commit，搭配本機資料庫版本查核。此為已知通報比對，未執行正式產品安全驗收。核心與原型禁止自有 unsafe。jpeg-decoder 的 platform_independent 啟用 forbid(unsafe_code)，無傳遞相依。其他第三方的轉型、SIMD、容器、同步及壓縮實作範圍見歷史附件。metadata 無 links，建置腳本為 proc-macro2、quote、crc32fast。GNU gcc 用於連結 Rust，無原生圖片或 PDF 後端。

按實際套件授權檔評估，可採 MIT 選項的項目使用 MIT。arrayref 採 BSD-2-Clause、tiny-skia 及 tiny-skia-path 採 BSD-3-Clause，保留 Google 與 Yevhenii Reizner 聲明。unicode-ident 另需 Unicode-3.0，adler2 可採 0BSD。原型未散布，產品清單未變。各階段納入前依 D:/licenses/README.md 保留原始聲明與條文，更新 THIRD-PARTY-NOTICES.md。

鎖定 31 個第三方套件版本，以下 Windows normal,build 樹實際 30 個。zlib-rs 0.6.10 僅列在鎖定檔，未啟用。png 合併 flate2 的 default、runtime_detection，沿用 rust_backend，兩版 miniz_oxide 並存。無旗標的行表示空集合。

~~~text
adler2 v2.0.1
arrayref v0.3.9
arrayvec v0.7.9
bitflags v2.13.2
bytemuck v1.25.2 aarch64_simd,bytemuck_derive,derive,min_const_generics
bytemuck_derive v1.12.1 (proc-macro)
cfg-if v1.0.5
crc32fast v1.5.6 default,std
fdeflate v0.3.7
flate2 v1.1.10 any_impl,default,miniz_oxide,runtime_detection,rust_backend
font-types v0.12.7 bytemuck,std
jpeg-decoder v0.3.2 platform_independent
log v0.4.35
memchr v2.8.4 alloc,default,std
miniz_oxide v0.8.9 default,simd,simd-adler32,with-alloc
miniz_oxide v0.9.1 default,simd,simd-adler32,with-alloc
once_cell v1.21.4 alloc,race
png v0.18.1
proc-macro2 v1.0.107 default,proc-macro
quick-xml v0.41.0 default
quote v1.0.47 default,proc-macro
rawzip v0.5.3 alloc,default,std
read-fonts v0.41.0 std
simd-adler32 v0.3.10 const-generics,default,std
skrifa v0.44.0 std
strict-num v0.1.1
syn v3.0.10 clone-impls,default,derive,parsing,printing,proc-macro
tiny-skia v0.12.0 std
tiny-skia-path v0.12.0 std
unicode-ident v1.0.27
~~~

## Ubuntu 離線執行

重用 P2 QEMU TCG 快照、唯讀工具鏈與離線套件媒體，4 vCPU、4096 MiB、無網卡，客體僅 lo。於主機用 cargo +1.85.0 vendor --locked --offline --versioned-dirs 為原型準備 vendor，連同 Cargo.toml、Cargo.lock、review.rs 與合成輸入放在唯讀 P3DATA。客體以 nobody 執行，暫存與目標位於 1400 MiB tmpfs，MemoryMax=2G，連結器 /usr/bin/gcc。從 /mnt/p3 執行以下命令，PROBE_DOCX 未設定。

~~~sh
cargo --config 'source.crates-io.replace-with="vendor"' --config 'source.vendor.directory="/mnt/p3/vendor"' run --locked --offline
~~~

客體 Cargo.lock 與下表一致。建置 3 分 41 秒，執行摘要如下。模擬器耗時不作原生效能或延遲標準。

~~~text
gray 32x16 512 45.1334ms
half 1501x4 18012 56.3525ms
progressive 2048x1024 6291456 12.879155s
cancel progressive 1.6666ms
test.ttf scratch=125
test.otf scratch=0
rgb 64x32 6144 9.8566ms
DOCX 2369 bytes
PASS PNG 855 bytes
P3_PROBE_RESULT=review:0
P3_PROBE_EXIT=0
[  605.118082] reboot: Power down
~~~

QEMU 離開 0，已確認程序結束。target/p3-preflight/adr.log SHA-256 為 269B23C9B0CFD96C90A117D3F44C0278B057FD6DD567CCA5558C2E5234F79341。6000² 解碼及晚取消量測只在 Windows 執行。

## 本輪 SHA-256

原型 Cargo.lock、合成輸入、Windows 輸出與稽核紀錄。樣本由 fixtures.py 產生，無外部字型或圖片。僅保留產生器和驗證程式於 Git。

~~~text
E8BFF1FD532F843D7DEF88C4C11480F20C18868F5D217597A18E5897A9BEEE87  Cargo.lock
73A694AD1849F4D12B14AE73F5621E90F53293245FC4D417241DC6635593CF39  gray.jpg
76A58A8683313BA6B5360371E42D253D4D79F8B2AED7C773D02D8C700234895C  half.jpg
C8220A946E138C78A34A23F4CC48ED39ED0859FC3E5B910A5F45838D880BD075  large.jpg
F4E71EE1E9AF768456C092E4DB390E8E7D03A2D48C85A641F51A141BC61118A6  progressive.jpg
B2562C4A2B7074C4DEC0E2E7E1D9526B65CF051EA2C98E7E9BA33E90ED0B27B8  rgb.jpg
BF4D3C86C66CC2C417AA4DEA7A6CC2FAFDAB12BA3B519C15415695260A7B005D  cid.cff
EDE1B9B3F0ECCDEF5A0FC022035E9406ADD0012C1816F7E92C5C746E1D5DCF8A  simple.cff
97AD54F59413F3554D0DE3AF425790EC80BFD2D11E8AD990BA584DCA18A074CD  test.otf
D736A162236D257A71B4C5E6AC62019757F27645D2E9FD524880BDD6173980CB  test.ttf
DC229E95A8BA6D8920EB3F35DA7E88C00AAF3C4C1FCB9BF76F025E46DDD65951  review.docx
C4E9EE8A9C3CBABDCD82CE3E922CA4676760D1919076AEF1B420B48ED0D2282C  adr-audit.json
~~~
