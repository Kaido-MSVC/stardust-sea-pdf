# pdfword 自研引擎開發基準

## 安全驗收政策與 P1 重評（2026-12-12 生效）

專案所有者核定採用技術規格 §07 的十項必要安全驗收。AI 平台資安存取審查阻擋了檔案盤點委派，且原生子代理程式繼承工作區寫入權限，無法完成正式 Quick 的唯讀委派。Cloudflare Quick 與 Deep 自本日起列為選用強化措施。以下各節保留當時的判定、阻塞原因及隔離證據。正式 Quick 維持未完成，先前標記 PASS 的預檢及驗證器結果各自保有原測試範圍。 [技術規格](../pdfword-Rust-Spec.md)

| 必要項目 | P1 狀態與既有證據 |
|---|---|
| 一般防禦性程式碼安全審查 | 已完成。P1 引擎、CLI 及鎖定相依的靜態審查記錄為 0 項確認漏洞。受管緩衝區改動後重新檢視相關結論，見下方防禦性審查及安全證據複查。 |
| 第三方相依套件安全性檢查 | 2026-12-13 重新掃描產品 `Cargo.lock`，`cargo-audit` 0.22.2 使用 2026-12-11 的 RustSec 快照 `9af89d8`，載入 1,641 筆通報，8 個套件、0 筆命中。獨立模糊測試 workspace 的鎖定檔在產品掃描範圍外。 |
| 輸入驗證、邊界檢查及整數運算安全性 | 已審查並驗證 P1 相關案例。包含循環、畸形長度、截斷、索引邊界、數值轉換與配置大小溢位。 |
| 資源限制、記憶體管理及取消機制 | P1 範圍已驗證。包含取消、解碼配額、緩衝區超額及釋放後計數歸還。256 MiB 是受管緩衝區上限。程序整體工作集尚未量測。 |
| 嚴格 Clippy | 2026-12-13 在 Windows x64 MSVC 對 `b924744` 的 workspace 全目標、全功能執行，`-D warnings` 通過。 |
| 單元測試與整合測試 | 2026-12-13 在 Windows x64 MSVC 以 Rust 1.100.1 重驗，25 項單元與 21 項整合測試全部通過，包含既有 P0 測試。 |
| MSRV 相容性 | 2026-12-13 在 Windows x64 MSVC 使用 Rust 1.85.0 重驗，全目標編譯及 46 項測試全部通過。 |
| cargo-fuzz 與 AddressSanitizer | `cd870b5` 的模糊測試在 Windows MSVC 執行兩目標各 300 秒，共 3,008,292 次，未回報當掉、逾時或記憶體超限。Windows 環境及短跑的涵蓋限制見下方紀錄。 |
| 真實 PDF 回歸驗收 | 2026-12-13 以 Release CLI 執行 `verify-p1.ps1`，六份共 10 頁，版本、頁數、`startxref` 及 SHA-256 均相符。 |
| 跨平台離線回歸測試 | 2026-12-13 以鎖定相依套件，在 Windows x64 MSVC 與 Ubuntu Linux x64 對 `b924744` 分別通過 46 項。 |

**P1 PASS／GO（2026-12-13）。** 階段所需的跨平台離線回歸已在候選來源 `b924744` 完成，十項必要安全驗收均具備適用證據。階段範圍為 P1 PDF 讀取與 CLI 探查。

## 2026-12-13 P1 候選版驗收紀錄

產品候選來源為 `b924744a178d1135531ba885d1690aa5f96b3129`。對照 `e4fc815`，產品原始碼、主 workspace 鎖定檔及實檔驗收腳本相同。對照 `cd870b5`，模糊測試來源及鎖定檔相同，沿用兩個 ASan 目標的 3,008,292 次測試紀錄。

Windows x64 MSVC 使用 Rust 1.100.1 與本機套件快取。下列指令均以離開碼 0 結束。

```powershell
cargo fmt --all -- --check
cargo check --workspace --all-targets --locked --offline
cargo test --workspace --locked --offline
cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings
cargo build --workspace --release --locked --offline
./scripts/verify-p1.ps1 -FixtureRoot 'D:/projects/pdfword/pdf-test' -Cli './target/release/pdfword-cli.exe'
cargo +1.85.0 check --workspace --all-targets --locked --offline
cargo +1.85.0 test --workspace --locked --offline
cargo doc --workspace --no-deps --locked --offline
cargo audit --no-fetch --stale --deny warnings
```

六份實檔依規格順序讀得 `1、2、2、1、3、1` 頁。每一份皆以唯讀方式處理，離開碼為 0。Release CLI 的 SHA-256 為 `06aa18325b0ea4e4161b4cc39bc13bec8878cd3995d370c2e09f749d082eadc5`。Cargo 依賴與功能樹顯示唯一直接第三方相依為 `flate2` 1.1.10 的 `rust_backend`，Release CLI 的 PE 匯入表也無 PDFium。引擎與 CLI 皆保有 `forbid(unsafe_code)`。

Ubuntu 24.04.5 LTS x64（`6.8.0-155-generic`、GCC 13.3.0）以 Rust／Cargo 1.100.1（`x86_64-unknown-linux-gnu`）執行 `cargo test --workspace --offline --locked`，25 項單元、21 項整合全部通過，離開碼為 0。兩個平台皆執行既有 10 項 P0 單元測試。先前 `02845ec` 的 34 項紀錄仍可在下方查閱。

Ubuntu 採用本機 QEMU 臨時虛擬機器。候選來源封存的 15 個 Git 檔案均與提交的 blob 相符，六個第三方套件由 `cargo vendor --locked --offline` 自本機快取提供。候選封存的 SHA-256 為 `7032ac95dea3e42e5167efe6357283d2ba4295c49791de81a8300f420d147045`，與客體讀取結果相符。驗收客體僅有 loopback，來源與工具鏈在測試程序內唯讀，建置寫入有容量上限的暫存區。Ubuntu 只執行內含的合成回歸，六份真實 PDF 在 Windows 本機讀取。未上傳原始碼或實檔，未使用付費運算。 [Ubuntu 映像來源](https://cloud-images.ubuntu.com/minimal/releases/noble/release/)

防禦性複查聚焦於文件與串流配額、配置失敗時的計數歸還、實檔唯讀入口，以及對照受測程式碼與鎖定檔。既有審查未有確認漏洞，這次複查未新增確認項目。256 MiB 上限適用於受管緩衝區，程序整體工作集未量測。正式 Cloudflare Full Audit `quick` 沿用下方未完成紀錄，歷史漏洞挖掘 0 輪、最終覆蓋檢查 0 次。

`zhtw-guard` 0.2.0 以 `default` 模式檢查現行規格、進度、基準、Rust 原始碼和 PowerShell 腳本。規格修正三處台灣用語。對歷史 PDFium 評估報告另有四處用語及一處混合換行提示，保留原紀錄。第三方授權、建置產物及 PDF 測試素材排除。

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
- Cloudflare Security Audit Skill 的 Full Audit Mode、`quick` profile 已完成四項唯讀來源盤點。官方 coverage 與 findings 驗證器在 Windows Node.js 缺少檔案安全開啟旗標，均離開 1。實際漏洞挖掘 0 輪，最終覆蓋檢查 0 次，稽核未完成。其結果不計入開發測試或安全通過證據。詳見 `%USERPROFILE%\security-audit-skill\stardust-sea-pdf\run-1\REPORT.md`。

## P1 Quick 稽核阻塞複查（2026-12-12）

| 查核 | 實際結果 |
|---|---|
| 本機 Node.js 26.15.0／Windows | `O_NOFOLLOW`、`O_NONBLOCK` 仍未定義。 |
| 固定版官方 `validate-coverage-ledger.cjs` | `PASS: 8 coverage units valid`，離開碼 0。8 筆資料皆為前次延後單元，涵蓋狀態未變。 |
| 固定版官方 `validate-findings.cjs` | `PASS: 0 findings valid`，離開碼 0。輸入是前次空清單，本次沒有新增漏洞判定。 |
| Linux Node.js 相容性 | 上游公開工作 `148655760773` 實際使用 Ubuntu 26.04.1、Node.js 22，兩支驗證器皆通過符號連結與 FIFO 測試。本專案未啟動 Runner。 [上游測試紀錄](https://github.com/cloudflare/security-audit-skill/actions/runs/48402506571/job/148655760773) |
| 本專案稽核沙箱 | 未驗證。標準 Hosted Runner 的 VM 隔離未涵蓋下列程序層控制。 |
| P1 Quick 補驗收 | 未完成。挖掘 0 輪、最終覆蓋檢查 0 次，P1 維持 NO-GO。 |

重驗使用 Cloudflare 原始提交 `b76cf16b6b6b9d386f37ca15dbc8b4d292c9a7f6` 的兩支驗證器、相同提交的 schema 與攻擊類別文件。官方新版在 Windows 缺少兩個旗標時，會檢查 `lstat` 和 `fstat` 指向同一個一般檔案。此路徑由上游實作。兩支驗證器的 SHA-256 分別為 `9c6390e1c181878000ffac890c9e8f58454e965db37014b70ab3e33f5a8792e3` 及 `496e1b027ad79821be7f8c331b594a443955e930e2b151f70625f092dc0396df`。 [Cloudflare 官方版本](https://github.com/cloudflare/security-audit-skill/tree/b76cf16b6b6b9d386f37ca15dbc8b4d292c9a7f6/skills/security-audit)

私人 Ubuntu Runner 預檢可採用隔絕外網的網路名稱空間、清空後依允許清單建立的環境、唯讀掛載，以及唯一可寫且有總容量上限的 scratch。需以系統機制驗證 CPU、記憶體、程序數、單檔大小、磁碟總用量和執行時間。移轉證據須等程序群組終止，由可信任父程序以目錄描述元逐層拒絕符號連結，非阻塞開啟並檢查一般檔案及硬連結數，套用單檔與累計大小限制後獨占建立目的檔。預檢應以無專案資料的合成測例證實這些控制。Hosted Runner 預設可連外且工作帳號可免密碼使用 `sudo`，外層 VM 本身無法提供上述程序層證據。 [Cloudflare 官方隔離規則](https://github.com/cloudflare/security-audit-skill/blob/b76cf16b6b6b9d386f37ca15dbc8b4d292c9a7f6/skills/security-audit/SKILL.md#universal-execution-safety) [GitHub Runner 規格](https://docs.github.com/en/actions/reference/runners/github-hosted-runners)

本次未執行專案程式、Cargo 建置或六份 PDF 的驗收回歸。技術驗收仍沿用前次的實測紀錄。

## GitHub Actions Ubuntu 隔離預檢（2026-12-12）

**預檢 PASS。** 成功工作用標準 `ubuntu-24.04`，映像版本 `20261129.29.1`，Ubuntu 24.04.5 LTS、systemd 255、Node.js 22.23.5。提交為 `19bf99a4a4d2ca011b7bfde4ad46f0c38feaec6b`，工作 ID `150608674002`，實際執行 10 秒。倉庫可見性為 `PRIVATE`，遠端樹查核只有 workflow、啟動腳本、隔離腳本、通用測例與可信任父程序的證據移轉腳本。使用者確認付費預算 $0、阻擋付費用量與額度通知均已啟用。 [成功工作日誌](https://github.com/Kaido-MSVC/ubuntu-isolation-preflight-08aa20c/actions/runs/48966910891/job/150608674002)

| 預檢項目 | 實際證據 |
|---|---|
| 官方驗證器 | Cloudflare 固定提交的兩支驗證器及 schema SHA-256 均符合。Linux Node.js 的 `O_NOFOLLOW=131072`、`O_NONBLOCK=2048`。兩支驗證器接受一般合成 JSON，並在逾時門檻前以離開碼 1 拒絕符號連結和 FIFO。 |
| 網路與程序權限 | 沙箱網路名稱空間與 Runner 不同，無外部路由，連線測例回報 `ENETUNREACH`。程序在獨立 PID 名稱空間內以 UID/GID 65534 執行，無有效 capabilities，啟用禁止取得更多程序權限的 `NoNewPrivs`。 |
| 環境與掛載 | 用 `env -i` 建立七個明列變數，核對完整集合；`HOME`、暫存及快取皆在 scratch。根目錄、來源、工具鏈及 `/proc` 均為唯讀。寫入根目錄、來源及工具鏈遭拒，scratch 可寫。 |
| 資源限額 | 核對核心 cgroup 值 `cpu.max=50000 100000`、`memory.max=100663296`、`memory.swap.max=0`、`pids.max=18`。程序 CPU 時間上限 6 秒，單檔上限 256 KiB。嘗試多寫一個位元組回傳 `EFBIG`，超過工作數限制時執行緒建立失敗，4 MiB scratch 寫滿回傳 `ENOSPC`。另一測例在 3 秒由 systemd 逾時終止，程序群組查無存活工作。 |
| 證據移轉 | 父程序在沙箱啟動前開啟並保留來源及目的目錄描述元，沙箱關閉後才依允許清單移轉。合法合成檔的內容相符，重複目的檔、來源／目的父目錄符號連結、檔案符號連結、FIFO、硬連結、目錄、路徑跳脫、未列入允許清單、單檔超額及累計超額全數遭拒。 |

首次執行已啟動 Runner 且官方驗證器通過，但 Python 啟動時自動設定 `LC_CTYPE`，環境集合檢查因此中止。將 `LC_ALL=C.UTF-8` 加入允許清單與預期集合後重新提交，第二次完整通過。 [第一次執行紀錄](https://github.com/Kaido-MSVC/ubuntu-isolation-preflight-08aa20c/actions/runs/48966835370)

預檢只使用通用合成資料。正式 P1 稽核尚未執行漏洞挖掘、候選驗證或最終覆蓋檢查，整體維持 NO-GO。P1 原始碼、真實 PDF 與既有稽核紀錄均留在本機。

## 正式 Quick Runner 離線回歸（2026-12-12）

- 在授權後將 `02845ec` 的 P1 最小來源及合成測例移至私人 `p1-quick-audit` 分支。六個鎖定套件由既有快取匯出，上傳前逐檔比對 Cargo 校驗值。真實稅務 PDF、憑證及其他專案資料未進入試跑。
- 第一輪在沙箱內啟動 Cargo，停在 `cc` 解析。第二輪使用唯讀掛載的 `/usr/bin/gcc`，在 Rust 1.100.1 Linux x64 執行 `cargo test --workspace --offline --locked`，通過 19 項單元及 15 項合成整合測試。工作耗時 32 秒，scratch 建置輸出 71 MiB。來源、工具鏈及套件皆維持唯讀，沙箱無外部路由。 [離線回歸證據](https://github.com/Kaido-MSVC/ubuntu-isolation-preflight-08aa20c/actions/runs/48968971208/job/150615177038)
- 正式 Quick 整體未完成。固定提交的原版帳本驗證器接受 9 筆規劃單元。獨立審查者的唯讀委派自我檢查尚未執行，漏洞挖掘及最終覆蓋檢查均為 0 次。Linux 離線回歸與前次 Windows 實檔結果各自保留其驗證範圍。 [官方審查者權限要求](https://github.com/cloudflare/security-audit-skill/blob/b76cf16b6b6b9d386f37ca15dbc8b4d292c9a7f6/skills/security-audit/DELEGATION.md)

## 防禦性程式碼審查（2026-12-12）

### 範圍與定位

這是主工作階段對 P1 的一般防禦性靜態審查，加上本機合成回歸測試，範圍包括 `crates/pdfword-engine/src` 全部模組、`src/bin/pdfword-cli.rs` 及鎖定的相依套件。引擎與 CLI 原始碼和 `02845ec` 相同，run-2 帳本的稽核標的仍然有效。本次只新增測試，未修改引擎程式。

審查在可寫入的工作區進行，沒有經過固定版 Cloudflare 技能要求的唯讀委派，也沒有使用該技能的挖掘、獨立驗證或覆蓋檢查流程。因此**不計入正式 Quick 稽核**，run-2 的 9 筆覆蓋單元仍為 `deferred`，挖掘 0 輪、最終覆蓋檢查 0 次。

### 結果分類

| 分類 | 數量 | 內容 |
|---|---:|---|
| `confirmed` | 0 | 未發現可實際利用的漏洞。 |
| `needs_validation` | 0 | 唯一的動態疑點（合併遞迴的堆疊深度）已以測試排除。 |
| `rejected` | 8 | 見下表。 |
| `hardening` | 3 | 見下方清單，不計入漏洞數。 |

| 排除的候選 | 位置 | 判定依據 |
|---|---|---|
| 頁樹、參照解析與語法巢狀疊加造成堆疊溢位 | `document.rs` `walk`、`resolver.rs` `resolve`／`load_stream`、`object.rs` `nested` | 三者分別限制在 64 層。新測試在 1 MiB 堆疊的執行緒上執行 Debug 組建，頁樹 63 層、32 層 ObjStm 長度鏈及 60 層陣列可成功解析。長度鏈 33 層或頁樹 64 層時回傳 `Limit`，沒有溢位。 |
| ObjStm 長度循環、互相解碼 | `resolver.rs` `compressed` | 解碼中的串流記錄在 `decoding` 堆疊，再次進入時回傳 `Malformed`。新測試涵蓋長度存放於自身 ObjStm 的情況。 |
| 預測器索引越界或位移溢位 | `filters.rs` `Predictor` | 位深限 1、2、4、8、16，列寬以 `checked_mul` 計算。TIFF 只處理完整列。PNG 原地重建時，寫入位置一定落在尚未讀取的輸入之前。 |
| ASCII85 整數溢位 | `filters.rs` `ascii85` | 五個字元的最大值為 85⁵−1，在 `u64` 範圍內，再以 `u32::try_from` 拒絕超出範圍的群組。 |
| 解壓縮炸彈 | `filters.rs` `flate`、`Output::append` | 以 8 KiB 分塊解壓，每段先扣預算再配置。單串流 64 MiB，文件解碼輸出與編碼輸入各累計 512 MiB，Vec 擴容也不超過單串流上限。既有測例已驗證。 |
| 交叉引用表項與修訂鏈放大 | `xref.rs` | 所有修訂共用 100 萬筆表項配額，修訂最多 1,024 個，位移重複時拒絕。串流資料長度必須等於列數乘以列寬。 |
| 雜湊碰撞造成阻斷服務 | `object.rs`、`xref.rs`、`resolver.rs` | 使用標準函式庫的隨機種子雜湊。 |
| 第三方相依漏洞 | `Cargo.lock` | `cargo audit --no-fetch --stale --deny warnings` 使用本機 RustSec 資料庫（`9af89d8`，2026-12-11），載入 1,641 筆通報，8 個套件 0 筆，離開碼 0。miniz_oxide 0.9.1 宣告 `forbid(unsafe_code)`。unsafe 只出現在 simd-adler32 0.3.10 的 SIMD 校驗，執行期偵測 CPU 功能，以非對齊載入讀取 `chunks_exact` 區塊。 |

另外檢查了輸入驗證、算術及錯誤處理：非測試程式的切片索引都有前置長度證明，數值轉換使用 `try_from` 或 checked 運算，配置前都先呼叫 `try_reserve`。錯誤訊息只包含階段、代碼、頁碼、物件編號及位移，不輸出文件內容。CLI 讀取最多 128 MiB 加 1 位元組，只接受一般檔案。

### 強化建議

1. **預測器的 CPU 成本與輸出量成正比。** 1 位元樣本在 64 MiB 串流最多約 5.4 億次逐樣本運算，文件總量受 512 MiB 解碼預算限制。每 4,096 個樣本檢查一次取消。進入 P2 前應量測 Release 耗時，再決定是否加入整位元組快速路徑。
2. **尚未建立模糊測試。** 建議針對 `PdfDocument::open` 及濾鏡建立模糊測試目標。（更正：原紀錄寫「本機沒有安裝 `cargo-fuzz`」，依據是當時 `cargo fuzz --version` 回報找不到指令。同日稍後複查，`~/.cargo/bin` 已有 cargo-fuzz 0.13.2，原紀錄不再成立。模糊測試已在「P1 模糊測試配置」一節建立。）
3. **規格 §05 的「同時存活受管緩衝區 256 MiB」尚未以單一計數實作。** 依目前結構推算，上限是 ObjStm 快取 64 MiB 加單次解碼的輸入及輸出各 64 MiB，不含 128 MiB 輸入本身與已解析物件。P2 加入重放及圖片緩衝前應改用統一計數。

功能面觀察（不屬於安全問題）：多頁共用的內容串流每次讀取都會重新扣除解碼預算，大量頁面共用大型內容時可能誤判為 `Limit`。數字後方的間接參照前瞻會重複計入語法位元組。兩項都會提早失敗，不會放寬上限，留待 P2 調整。

### 本次測試

| 檢查 | 實際結果 |
|---|---|
| 新增整合測例 | `combined_recursion_limits_fit_in_one_mebibyte_stack`、`object_stream_length_stored_in_itself_fails_without_recursion`、`rejects_filter_chain_longer_than_limit` |
| `cargo test --workspace --offline --locked` | Rust 1.100.1：19 項單元及 18 項整合測試全部通過，共 37 項。 |
| `cargo +1.85.0 test --workspace --locked --offline` | 37 項全部通過。 |
| `cargo clippy --workspace --offline --locked --all-targets --all-features -- -D warnings` | 通過 |
| `cargo fmt --all --check` | 通過 |
| `.\scripts\verify-p1.ps1` | 六份實檔 SHA-256 相符，頁數 1、2、2、1、3、1，共 10 頁，離開碼均為 0。只在本機讀取。CLI 執行檔仍是 652,288 位元組，SHA-256 `a9e022703d79ecd1b30ce4cf7ba95f7fda038917db8ec5ef76b911ef0bc1a10e`。 |

本次沒有使用 GitHub Actions 或其他付費資源，沒有上傳原始碼、實檔或稽核資料，也沒有修改 `D:\projects\pdfword`。

## P1 受管緩衝區補強（2026-12-12）

依規格 §05 加入每份文件共用、上限 256 MiB 的受管緩衝區計數。原有的單串流 64 MiB、文件解碼輸出 512 MiB、編碼輸入 512 MiB 與 ObjStm 快取 64 MiB 上限都保留，新計數只是額外加上的一層上限。本次沒有新增相依，`Cargo.lock` 未變更，也沒有實作 P2 的圖形、文字或 Form。

### 實作

| 項目 | 內容 |
|---|---|
| 計數單位 | `buffers.rs` 的 `BufferPool` 記錄目前用量、峰值與上限。`ManagedVec<T>` 依實際容量乘以元素大小計數，先扣預算再配置。配置失敗時歸還，配置器多給的容量也補記。 |
| 歸還 | `ManagedVec` 在 `Drop` 時歸還全部計數，所以成功、錯誤、取消及提前返回都會歸還。容量不會縮小，截斷後仍依容量計數。 |
| 成長策略 | 先嘗試倍增，但不超過單串流上限。倍增超出受管預算時，退回剛好足夠的容量。 |
| 公開介面 | `Limits.buffers` 預設為 `MAX_MANAGED_BYTES`（256 MiB），較大的值會被限縮為 256 MiB。`PdfDocument::buffer_usage()` 回傳 `BufferUsage { live, peak, limit }`。`Limits` 新增欄位後，未使用 `..Limits::default()` 的結構常值需要補上這個欄位。 |
| 錯誤 | 超額回傳既有的 `Error::Limit`，沿用原本的階段與物件資訊。 |

| 計入的緩衝區 | 生命週期 |
|---|---|
| 每個濾鏡階段的輸出 | 下一階段執行時，前一階段的輸入與本階段輸出同時計入，前一階段的輸入在換手後歸還。 |
| 交叉引用串流的解碼結果 | 表項解析完成後歸還。 |
| 內容串流的解碼結果 | 交給 `visit_page_contents` 的回呼後歸還。 |
| ObjStm 解碼位元組與位置索引 | 存在文件快取中，文件釋放時歸還。 |

沒有計入的項目都已經有其他上限：呼叫端持有的輸入（128 MiB）、交叉引用表項索引（100 萬筆）、已解析的物件值（語法 128 MiB、100 萬個語彙單元）、ObjStm 編號去重用的暫存集合（100 萬筆）、Flate 的 8 KiB 堆疊區塊，以及 flate2 解壓器的內部狀態。依目前結構推算，受管用量最多約為 ObjStm 快取 64 MiB、位置索引約 16 MiB，加上單次解碼的輸入和輸出各 64 MiB，總計低於 256 MiB。因此預設值不會改變 P1 的成功或失敗結果，主要作用是 P2 加入重放及圖片緩衝前的統一上限。

### 新增測試

| 層級 | 測試 | 驗證內容 |
|---|---|---|
| 單元 | `reserve_charges_capacity_and_drop_returns_it` | 依容量扣除、釋放歸零、保留峰值。 |
| 單元 | `element_size_is_counted_and_truncate_keeps_capacity_charge` | 依元素大小計數，截斷不歸還容量。 |
| 單元 | `exceeding_limit_fails_without_changing_live_bytes` | 多個緩衝區共用上限，超額時計數不變，前一個釋放後可再配置。 |
| 單元 | `growth_falls_back_to_exact_capacity_near_limit` | 接近上限時退回剛好的容量，滿額後回傳 `Limit` 且內容不變。 |
| 單元 | `overflowing_requests_and_hard_limit_are_rejected` | 位元組數溢位、超過 256 MiB 硬上限都在配置前拒絕。 |
| 單元 | `recorded_surplus_over_limit_is_reported_and_returned_on_release` | 已配置的超額容量回報錯誤，釋放後歸還。 |
| 整合 | `decoded_content_buffers_are_returned_after_each_visit` | 兩階段濾鏡峰值至少 8,257 加 8,192 位元組，每次讀取後用量歸零。 |
| 整合 | `managed_buffer_limit_fails_cleanly_and_keeps_document_usable` | 上限 12,000 位元組時，單一階段可容納、兩階段合計超額，連續兩次回傳 `Contents`／`Limit` 並歸零。上限 64 KiB 時成功。 |
| 整合 | `object_stream_cache_stays_charged_and_xref_stream_decode_is_counted` | ObjStm 快取在讀取內容後仍計入。上限 16 位元組時，交叉引用串流解碼在 `Xref` 階段回傳 `Limit`。 |

既有的濾鏡單元測試也改為在每次解碼後檢查受管用量歸零，成功與失敗的情況都會檢查。

### 預測器 Release 耗時

`cargo run --release --offline --locked -p pdfword-engine --example predictor_timing`。量測程式只呼叫公開 API，對每個情境建立一份合成 PDF，內容串流是 FlateDecode 加 DecodeParms。資料是固定種子的雜訊，以 `Compression::fast` 壓縮。七輪交錯執行，計時只包含 `visit_page_contents`，不含開檔與壓縮。環境為 Intel Core i5-8600K 3.60 GHz、16 GB 記憶體、Windows x64、Rust 1.100.1 預設 Release 設定（工作區沒有自訂 profile）。電源計畫因權限無法查詢。

| 情境 | DecodeParms | 解壓輸出（位元組） | 中位數 ms | 最小 ms | 最大 ms | MiB/s |
|---|---|---:|---:|---:|---:|---:|
| Flate 無預測器 | `/Predictor 1` | 67,108,864 | 204.4 | 196.7 | 211.8 | 313 |
| TIFF 1 位元 | `/Predictor 2 /BitsPerComponent 1 /Columns 65536` | 67,108,864 | 1,902.4 | 1,896.8 | 2,070.0 | 34 |
| TIFF 8 位元 | `/Predictor 2 /BitsPerComponent 8 /Columns 8192` | 67,108,864 | 425.8 | 406.6 | 493.4 | 150 |
| TIFF 16 位元 | `/Predictor 2 /BitsPerComponent 16 /Columns 4096` | 67,108,864 | 298.3 | 288.2 | 308.1 | 215 |
| PNG Up 8 位元 | `/Predictor 15 /Columns 8192` | 65,544,000 | 376.4 | 367.6 | 390.6 | 166 |
| PNG Paeth 8 位元 | `/Predictor 15 /Columns 8192` | 65,544,000 | 614.4 | 594.1 | 723.1 | 102 |

扣除 Flate 本身約 0.2 秒後，TIFF 1 位元的預測器還原約占 1.7 秒，是最差的情境。文件解碼輸出累計上限 512 MiB，同一份文件最多約 8 個這種串流，推算約 15 秒，期間每 4,096 個樣本檢查一次取消。這次只做量測，沒有修改預測器。是否加入整位元組快速路徑，留待 P2 依實際表單與圖片需求決定。

### 驗收

| 檢查 | 實際結果 |
|---|---|
| `cargo test --workspace --offline --locked` | Rust 1.100.1：25 項單元及 21 項整合測試，共 46 項全部通過。原有 37 項都在其中，沒有回歸。 |
| `cargo +1.85.0 check --workspace --all-targets --locked --offline` | 通過 |
| `cargo +1.85.0 test --workspace --locked --offline` | 46 項全部通過 |
| `cargo fmt --all --check` | 通過 |
| `cargo clippy --workspace --offline --locked --all-targets --all-features -- -D warnings` | 通過，包含量測範例 |
| `cargo build --workspace --offline --locked` | 通過 |
| `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline --locked` | 通過 |
| `.\scripts\verify-p1.ps1` | 六份實檔 SHA-256 相符，頁數 1、2、2、1、3、1，共 10 頁，離開碼均為 0。新的 `target/debug/pdfword-cli.exe` 為 660,480 位元組，SHA-256 `295b0e128a6ebac008a9bb22664d0fa18c869c774fcfdd9074bda298714a8151`。 |
| `zhtw-guard check --strictness default --fail-on warning` | 本次修改的文件、原始碼、測試及範例通過 |

### 先前安全證據的有效性

本次修改了範圍內的產品程式碼（`filters.rs`、`resolver.rs`、`xref.rs`、`document.rs`、`lib.rs`，新增 `buffers.rs`），所以 run-2 帳本的稽核標的 `02845ec` 已經不是目前程式碼。正式 Quick 開始前，必須把來源提交更新為本次提交並重建覆蓋單元。前次 Runner 的離線回歸也只代表舊程式碼。

前次防禦性審查的 8 項排除結論重新確認如下：

- 堆疊深度、ObjStm 循環及濾鏡數量上限：回歸測試在新程式碼上仍然通過。
- 解壓縮炸彈：Vec 成長邏輯改由受管緩衝區處理，已重新檢視。新程式碼沒有 unsafe，位元組數使用 checked 乘法，扣除先於配置，單串流 64 MiB 上限仍限制倍增上限，既有超額測例仍然通過。
- 交叉引用、雜湊碰撞及預測器邊界：只有參數傳遞改變，判定依據不受影響。
- 相依套件：鎖定檔沒有變更，前次 `cargo audit` 的結果仍然適用。

以上是一般審查的重新確認，不構成正式 Quick 稽核。

## P1 模糊測試配置（2026-12-12）

### Windows MSVC 支援情況

cargo-fuzz 0.13.2 的官方 README 寫明 libFuzzer 需要 LLVM sanitizer 支援，只支援類 Unix 系統，不支援 Windows。 [cargo-fuzz 0.13.2 README](https://github.com/rust-fuzz/cargo-fuzz/blob/0.13.2/README.md)

本機實測結果是**可以在非官方支援路徑上建置及執行**：

| 項目 | 實際結果 |
|---|---|
| 工具 | cargo-fuzz 0.13.2（`~/.cargo/bin`）、rustc／cargo 1.102.0-nightly（2026-12-11）。沒有安裝或更新任何工具鏈或元件，預設工具鏈仍是 stable 1.100.1，專案沒有 `rust-toolchain` 檔。 |
| 建置 | `cargo +nightly fuzz build --target-dir target/fuzz` 預設啟用 AddressSanitizer，14 秒完成。libFuzzer 由 libfuzzer-sys 0.4.13 以 MSVC 編譯。 |
| ASan 執行環境 | 需要 VS 隨附的 `clang_rt.asan_dynamic-x86_64.dll`。沒加入路徑時，執行檔以 `0xC0000135`（找不到 DLL）結束，證明 ASan 確實有連結。輔助腳本只在本程序的 PATH 前面加上 VS MSVC 14.52.37025 的 `bin\Hostx64\x64`，不修改使用者或系統 PATH。 |
| 限制 | 這不是官方支援的平台，工具鏈或 VS 更新後可能失效。Windows 結果只能當作開發期的回歸工具。 |

因為 Windows 可以執行，本次沒有使用私人 Ubuntu Runner。評估如下：Linux 是官方支援平台，適合日後交叉驗證。但現有沙箱只唯讀掛載 stable 1.100.1 與六個鎖定套件，而且沒有外部網路。若要改跑模糊測試，需要另外唯讀提供 nightly 工具鏈、libfuzzer-sys／cc／arbitrary 等 fuzz 專用套件，以及 C++ 編譯器，也需要推送新提交的授權。這些都沒有執行。

### 配置

| 檔案 | 內容 |
|---|---|
| `fuzz/Cargo.toml` | 獨立 workspace 的 `pdfword-engine-fuzz`，只依賴 `libfuzzer-sys 0.4.13` 與本地引擎。產品的 `Cargo.toml`、`Cargo.lock` 及執行期相依都沒有變更。`fuzz/Cargo.lock` 由本機快取離線產生，其中 flate2 1.1.10、miniz_oxide 0.9.1 等共用套件版本和產品一致。 |
| `fuzz_targets/open_document.rs` | 任意位元組交給 `PdfDocument::open`，再逐頁讀取內容串流，並斷言存活的受管緩衝區不超過上限。 |
| `fuzz_targets/decode_stream.rs` | 前兩個位元組選擇濾鏡組合及預測器參數（預測器 2、10–15，位深 1–16，色彩 1–4，欄數 1–32），其餘資料包成固定有效 PDF 的內容串流。斷言讀取後受管緩衝區全部歸還。 |
| `fuzz/seeds/` | 合成種子：`open_document` 有傳統表、增量更新、交叉引用串流加 ObjStm 三份，都能用 CLI 完整解析。`decode_stream` 有 6 份。不含真實 PDF。 |
| `fuzz/pdf.dict` | 55 個 PDF 語法詞彙。 |
| `scripts/fuzz.ps1` | 自動找到 ASan DLL，以種子、字典、10 秒逾時與 2 GiB RSS 上限執行指定目標。 |

兩個目標都把單串流上限縮小為 1 MiB、文件解碼累計 8 MiB、受管緩衝區 16 MiB，讓每次執行維持在毫秒級，走的仍是同一段上限判斷程式。建置輸出放在既有的 `target/fuzz`（117 MiB）。nightly 加上 sanitizer 的產物無法和 stable 快取共用，放在同一個 `target` 底下，`cargo clean` 就能一併清除。`fuzz/corpus` 與 `fuzz/artifacts` 不納入 Git。

### 本機執行結果

各執行 300 秒，使用種子、字典、`-timeout=10`、`-rss_limit_mb=2048`：

| 目標 | 執行次數 | 每秒 | 覆蓋（開始→結束） | 特徵 | 語料 | 峰值 RSS | 當掉、逾時、記憶體超限 |
|---|---:|---:|---|---:|---:|---:|---:|
| `open_document` | 2,650,818 | 8,806 | 1,527 → 2,628 | 7,127 | 1,294 筆 | 533 MiB | 0 |
| `decode_stream` | 357,474 | 1,187 | 1,270 → 1,688 | 3,877 | 716 筆 | 419 MiB | 0 |

`fuzz/artifacts` 沒有任何重現檔。`decode_stream` 的輸入長度上限在 5 分鐘內只成長到 584 位元組，大型預測器串流的探索仍然有限。這是短時間的開發期模糊測試，不代表正式 Quick 稽核，也不能證明沒有漏洞。

## 本日結束狀態與清理（2026-12-12）

### 驗收證據的適用範圍

最新功能提交是 `cd870b5`。它相對於 `e4fc815` 只新增 `fuzz/`、`scripts/fuzz.ps1` 及文件，產品原始碼、`Cargo.toml`、`Cargo.lock` 與 `verify-p1.ps1` 都沒有變更。因此 `e4fc815` 的驗收結果也適用於 `cd870b5`：

| 項目 | 結果 | 實測提交 |
|---|---|---|
| Rust 1.100.1 回歸 | 25 項單元及 21 項整合，共 46 項通過 | `e4fc815`，`cd870b5` 時主 workspace 重跑通過 |
| MSRV 1.85.0 | 編譯及 46 項測試通過 | `e4fc815` |
| 六份真實 PDF | 6/6、共 10 頁，SHA-256 與頁數相符 | `e4fc815`，CLI SHA-256 `295b0e12…8151` |
| Release 預測器 | 最差的 TIFF 1 位元單一 64 MiB 串流 1,902 ms，其餘 204–614 ms | `e4fc815` |
| 模糊測試 | 兩個目標各 300 秒，合計 3,008,292 次（2,650,818 加 357,474），0 次當掉、逾時或記憶體超限 | `cd870b5` 的 fuzz 配置 |
| Ubuntu 離線回歸 | 只對 `02845ec` 執行過（34 項）。`e4fc815` 及 `cd870b5` 尚未在 Runner 重跑 | — |

合計 3,008,292 次只計入兩次正式 300 秒執行，不包含 31 秒冒煙測試及腳本檢查的 20 秒與 5 秒短跑。

### Windows MSVC 模糊測試的補充限制

清理時精簡語料，發現 libFuzzer 在 Windows 上啟動子程序時不會替含空白的路徑加引號。用專案路徑（`D:\projects\Stardust Sea PDF`）的執行檔做 `-merge=1`，每次嘗試都回報 `'D:\projects\Stardust' is not recognized`，結果誤顯示 0 筆。改用無空白的暫存路徑啟動同一個執行檔，語料改用相對路徑後才成功。`cargo fuzz cmin` 與 `-fork` 等依賴子程序的功能也可能受影響。一般的 `cargo fuzz run` 不受影響。

### 語料保留

語料只保留有新增覆蓋價值的輸入。精簡使用既有執行檔，沒有重新編譯，輸入包含原語料與合成種子：

| 目標 | 精簡前 | 精簡後 | 容量 | 覆蓋 | 特徵 |
|---|---:|---:|---:|---:|---:|
| `open_document` | 1,354 筆 | 992 筆 | 612,808 位元組 | 2,629 | 7,089 |
| `decode_stream` | 789 筆 | 599 筆 | 25,894 位元組 | 1,698 | 3,868 |

精簡後的覆蓋數不低於 300 秒執行結束時的紀錄（2,628 與 1,688）。語料留在本機 `fuzz/corpus`，依 `fuzz/.gitignore` 不納入 Git。合成種子、字典、`fuzz/Cargo.lock` 及腳本都已在 `cd870b5` 提交。

### 清理

清理前確認沒有 cargo、rustc、測試、CLI 或模糊測試程序在執行。

| 項目 | 處置 |
|---|---|
| `target`（含 `target/fuzz`） | `cargo clean` 移除 2,141 個檔案，Cargo 回報 409.7 MiB |
| 重複語料 | 以精簡結果取代，`open_document` 減少 362 筆、`decode_stream` 減少 190 筆 |
| `fuzz/artifacts` | 沒有任何重現檔，移除空目錄 |
| 工作階段暫存 | 刪除暫存區的種子產生程式、腳本備份與 merge 用的執行檔副本 |

| 量測 | 清理前 | 清理後 | 差異 |
|---|---:|---:|---:|
| 專案檔案數（含 `.git`） | 4,445 | 1,752 | −2,693 |
| 專案目錄數 | 548 | 112 | −436 |
| 專案總容量（檔案長度合計） | 430,988,432 位元組 | 1,103,875 位元組 | −429,884,557 位元組 |
| D 槽可用空間 | 84,333,146,112 位元組 | 84,699,054,080 位元組 | +365,907,968 位元組 |
| Git 工作樹 | 乾淨 | 乾淨 | — |

D 槽實際釋放 365,907,968 位元組（約 349 MiB），比檔案長度合計少。原因是 Cargo 在 `target` 內用硬連結共用最終產物，長度合計會重複計算；期間其他程式的磁碟寫入也會影響。

保留項目：Rust stable、nightly、1.85.0、cargo-fuzz、cargo-audit、全域 Cargo 快取、`D:\projects\pdfword`、私人 GitHub 倉庫、Runner 設定與紀錄，以及 `%USERPROFILE%\security-audit-skill` 的稽核證據，都沒有更動。之後要重新建置時，會重新產生 `target`。
