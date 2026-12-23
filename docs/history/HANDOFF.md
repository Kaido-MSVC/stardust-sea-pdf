# Stardust Sea PDF 交接紀錄

2026-12-22 ｜ **P3-3 NO-GO** ｜ 已停在本輪成果，未啟動 P3-4。下一位維護者先核對 Git，再處理下列待決策事項。未授權推送、發布或切換預設入口。

## 1. 目標與版本控制

以純 Rust 建立可供自用專案共用的 PDF 核心，支援離線讀取、DOCX 轉換及有資源限制、可取消的頁面渲染。Windows 與 Ubuntu 均須可重現。計畫待完整 P3 通過後再評估公開原始碼，不發布編譯成品。

- 專案根目錄 `D:\projects\Stardust Sea PDF`，分支 `main`，HEAD `be07ad070b24688be895a4b3b54250e9d50c3a95`。
- 交接前 `git status --short --branch` 僅顯示 `## main`，無暫存、未暫存或未追蹤變更。若本文件已放入根目錄而未提交，預期另見 `?? HANDOFF.md`。未 push、未發布。
- 自 `8d6da77` 起，`9d38224` 完成字型指令、截面填色與座標誤差，`fc939fe` 加入真值核對與候選 CLI，`be07ad0` 補證據、文件、模糊測試及計時工具。雙平台受測版本為 `fc939fe`，到 HEAD 的 src 與 crates 無差異。產品 Cargo.lock 未變，fuzz/Cargo.lock 獨立。
- 接手先執行 `git status --short --branch`、`git log -3 --oneline`、`git diff --stat`、`git diff --cached --stat`。直接沿用正式目錄及快取，不回退他人改動。

## 2. 已完成

P1 解析與讀取、P2 DOCX 封裝及閱讀順序已通過。P3 保留垂直文字及 JPEG 同步解碼成果。P3-3 帶來源入口已能用正式額度完成六份十頁，CLI 須明確選用。預設 DOCX 流程維持原狀。

- 字型指令修正中文缺筆。需要指令的 1,181 個字形由 1,036 個輪廓不符降至 0。含其他 TrueType 的 FreeType 對照共 1,371 個，0 不符。十頁目視通過。
- 兩尺寸 128×128、1191×1684 各 10/10。修正前十二份輸出雜湊留作歷史證據，變更都在預期字形範圍內。20 個舊填色阻擋全數解除，最高 138,607／196,608。
- 兩份房屋稅 PDF 分別記錄 6、4 個未嵌入空白替代事件。保留文字位移及診斷，不將缺失輪廓當成合法空輪廓。

## 3. 設計決定及已排除的做法

| 依據 | 決定與原因 |
|---|---|
| ADR-008～014 | 折返處直接以有向輪廓相消會讓 A8 255 變成 0。四分樹、逐片逐格及外露邊界方案成本超額。採單調列帶截面聯集，增量活動集合與局部精化。填色另保留 Nonzero／Even-Odd、孔洞與方向，不能直接套描邊聯集。 |
| ADR-010、014 | 整頁初始化、合成與輸出按頁計量，頁面上限 10 億，文件池 256 MiB。普通填色 196,608，截面備援與舊流程共用餘額。限定閉合實線文字 mode 2 依長邊 ≤2048／2049–4096 使用共同幾何 16,777,216／33,554,432，累計弦 262,144／524,288。不得以重試重置額度。 |
| ADR-015～017 | binary64 會將半階兩側十進位壓成同值。私有 RenderScene 使用有界來源圖、外包區間及 checked i128 回查。無法判定或溢位時明確拒絕。已撤回固定座標偏差及未證明的邊長假設。SyntheticBlankGlyph 獨立記錄，文字裁切 4～7 不套用此政策。 |
| ADR-018 | 特殊 TrueType 的 unhinted 與 Smooth 輪廓可能缺筆。依 skrifa 的 require_interpreter 判定，採 Interpreter 和 Mono。失敗不得回退錯誤輪廓。每字形最多 16 程式、2,048 點、暫存 1 MiB，文件累計程式數乘點數 4,194,304，時間 30 秒於呼叫間檢查。其他上限見 §4。 |
| RUST-EVALUATION.md | 新標準庫浮點寫法微測未顯示加速，保留 MSRV。未經核准不新增依賴、unsafe、外部渲染引擎或更動第三方原始碼。 |

## 4. 未完成、已知問題及待複審事項

1. **字型解譯取消**。目前只在字形之間檢查，單字形最壞約 25 秒是估計值。上游每程式 100 萬道指令限制不能保證取消延遲。依 ADR-018 §4–5 複審上限、每 1,024 道指令檢查取消及計量、fpgm／prep 嚴格錯誤傳遞。尚未修補上游。
2. **大尺寸**。正式額度下 2048² 三頁、4096² 四頁失敗。ADR-014 §7 的填色 393,216 僅為提案，未核准且無法保證全過。先核對 fill-survey.csv，分開呈現正式與診斷成本。
3. **T09**。建立同功能、同輸入、同尺寸及輸出條件的渲染比較基準，再決定門檻並重測。不可用 DOCX 時間代替渲染基準。
4. **數值與真值**。複審 ADR-017 §6.4–6.8、BOUNDS §12 及指令改變點旗標時最多 1/128 字型單位的殘餘偏差。補 CFF、顏色與透明度捨入、未判定像素、獨立內容解譯、Ubuntu 實檔驗證。私有檔案未經同意不得搬出原環境。
5. **產品切換**。候選仍拒絕圖片、虛線、開放路徑接角及一般描邊。補齊相容性、資源與效能驗收並經複審後才考慮預設切換。ADR-010／014／017 整體仍未通過。

## 5. 實際工具鏈與套件

- 回歸使用 Rust 2024 Edition，MSRV rustc 1.85.0、Cargo 1.85.0、LLVM 19.1.7，Windows x86_64-pc-windows-msvc 與 Ubuntu 24.04.5 x86_64 離線 QEMU。
- 交接環境查得 stable rustc／Cargo 1.100.1，PowerShell 7.7.0（本次殼層），Git 2.56.1.windows.2，Python 3.15.3，cargo-audit 0.22.2，Ruff 0.17.7。
- 產品 Cargo.lock v4。pdfword、pdfword-engine 各 0.1.0。直接依賴 flate2 1.1.10、quick-xml 0.41.0、rawzip 0.5.3、skrifa 0.44.0、jpeg-decoder 0.3.2（vendor 內附修補版）。
- 其餘鎖定套件 adler2 2.0.1、bytemuck 1.25.2、bytemuck_derive 1.12.1、cfg-if 1.0.5、crc32fast 1.5.6、font-types 0.12.7、memchr 2.8.4、miniz_oxide 0.9.1、once_cell 1.21.4、proc-macro2 1.0.107、quote 1.0.47、read-fonts 0.41.0、simd-adler32 0.3.10、syn 3.0.10、unicode-ident 1.0.27。

## 6. 建置、執行及測試

在已備妥工具鏈及離線相依快取的 PowerShell 執行。以下為交接重現指令，本次文件整理未重跑建置或測試。

~~~powershell
Set-Location -LiteralPath 'D:\projects\Stardust Sea PDF'
cargo +1.85.0 build --workspace --release --locked --offline
$cli = '.\target\release\pdfword-cli.exe'
$env:P3_PDF_FIXTURES = 'D:\projects\pdfword\pdf-test'
$pdf = Join-Path $env:P3_PDF_FIXTURES '填表範例(贈與稅).pdf'
$out = Join-Path $env:TEMP ('ssp-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $out | Out-Null
& $cli --inspect $pdf
& $cli --convert $pdf (Join-Path $out 'sample.docx')
& $cli --render-candidate $pdf $out
~~~

候選入口要求既有目錄，逐頁輸出 PNG。任何頁面失敗須檢查退出碼，不以部分檔案判定整份成功。

~~~powershell
cargo +1.85.0 test --workspace --all-features --release --locked --offline
cargo +stable fmt --all -- --check
cargo +stable clippy --workspace --all-targets --all-features --locked --offline -- -D warnings
cargo audit --no-fetch
.\scripts\verify-p1.ps1 -FixtureRoot $env:P3_PDF_FIXTURES -Cli $cli
cargo +1.85.0 test -p pdfword-engine --release --locked --offline --all-features real_product_dimensions -- --ignored --nocapture
~~~

Ubuntu 在既有離線快照內使用相同 cargo test 指令，預裝 1.85.0 且無 rustup 時省略 +1.85.0。進階驗證依 scripts/p3-review/outline/README.md、section/README.md 和 scripts/p3-review/t09.py。勿把舊版限定腳本套在 HEAD。

### 本機打包

目前沒有正式 MSI 或發布程序。以下僅將成功建置的 Windows CLI 壓成內部測試 ZIP，未執行，未驗證可攜部署。scripts/verify-package.py 驗的是 P2 DOCX 封裝。

~~~powershell
Compress-Archive -LiteralPath $cli -DestinationPath (Join-Path $out 'pdfword-cli-win-x64-test.zip')
~~~

## 7. 最後一次測試紀錄

依 P3-BUILD-MATRIX.md、P3-ACCEPTANCE.md、scripts/p3-review/outline/release.txt 及 scripts/p3-review/t09.csv。以下均為既有紀錄。

- Windows 及 Ubuntu 各 247 通過、0 失敗、6 忽略。Ubuntu 建置 13 分 12 秒，退出碼 0，未跑私人 PDF。Windows 另驗實檔。
- 整頁兩尺寸均 0 個已確認錯誤，分別 4、80 個像素未判定。真值程式共用 Scene，不能排除解譯錯誤。整頁取消五次最慢 1.13 ms，池歸零，未證明字型指令中可取消。
- 五尺寸描邊 15/15，11 個像素未判定。2048、4096 同事件填色使用測試額度，不計正式大尺寸通過。
- T09 五輪交錯，DOCX 時間比 0.953、記憶體比 0.455，通過。候選渲染十頁約 47 秒，對舊 DOCX 比值 112.56、0.472。工作不同，不能推論同類渲染慢 112.56 倍，亦不能放行。
- fmt、Clippy、Ruff 通過，保留第三方既有警告。離線 audit 使用 1,673 筆本機通報檢查 22 個套件，未報漏洞。Windows 模糊測試搭配 ASan，render_font 13,197 次及 open_document 300,087 次，各 60 秒無異常，只算短期回歸。

先讀 PROGRESS.md、P3-FINAL-REPORT.md、ADR-018.md，再查 ADR-014.md、ADR-017.md 及 scripts/p3-review/section/BOUNDS.md。交接後停止修改，等待下一輪指示。
