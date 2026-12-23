# ADR-014 至 ADR-017 重現及資料字典

## 正式整合後的核對

~~~powershell
$env:P3_PDF_FIXTURES = 'D:/projects/pdfword/pdf-test'
$dir = 'scripts/p3-review/section'
python -B "$dir/source_check.py"
python -B "$dir/source_check.py" --pages
python -B "$dir/scene_check.py"
python -B "$dir/cancel.py"
python -B "$dir/nested.py"
python -B "$dir/clip_layers.py"
python -B "$dir/affine_source.py"
python -B "$dir/page_timing.py" <Release 測試執行檔> "$dir/page-timing.csv"
~~~

- scene_check.py 以固定種子產生 480 份 PDF，約 35 秒。輸出的 undetermined 是參考程式無法判定的半階像素，不算通過。
- cancel.py 量測正式帶來源流程的整頁取消。
- page_timing.py 比較同一執行檔的帶來源與 binary64 流程，五輪交錯，約 6 分鐘。它不是規格 T09。
- 實檔整頁使用測試 `document::replay_tests::real_product_dimensions`，預設走帶來源流程。設定 `P3_BINARY64` 時走原流程。

**只能在提交 `21e10aa` 重現的歷史工具**：page_budget.py、timing.py、profile_sweep.py。它們把程式片段注入舊的測試候選模組，該模組的正式版本已移至 render/stroke/section.rs。

## ADR-016、ADR-017 及受控計時

~~~powershell
$env:P3_PDF_FIXTURES = 'D:/projects/pdfword/pdf-test'
python -B "$dir/arc_fan.py"
python -B "$dir/source_check.py"
python -B "$dir/source_check.py" --pages
python -B "$dir/page_budget.py" --assume-unembedded-space
python -B "$dir/timing.py" 8
~~~

source-results.txt 前四行是各構造的精確、拒絕及像素數，其餘是十頁的節點、參照、事件、位元組、深度、缺少來源的事件數、像素差上界，以及一般與追蹤讀取的中位微秒。controlled-timing.csv 有兩組，兩組的版本名稱意義不同。第一組的 base 是無分支捨入，branchy 是正式樹採用的分支捨入，pending 是無分支捨入加封口，both 是分支捨入加封口。第二組的 base 是當時的正式樹，pending 加上封口，select 改用比較選取乘法。封口併入候選後，現行 timing.py 的 base 已含封口，unsealed 才是停用封口的對照。兩組欄位為字形、版本、結果、總工作、建立加精化、最小、中位及最大微秒。timing.py 平行編譯，但每次只執行一個版本。

後續輪次局部封口已併入測試限定候選，page_budget.py 的 --pending 等模式不再另外注入。下節與封口前後對照有關的檔案為歷史紀錄。

## ADR-015 重現

本輪 bounded 檔案對應受限測試入口，pending 檔案對應局部封口試算。先依下方流程建立 $run、$dir 與 $run/ref.exe 並完成兩種模式。bounded-ledger 與 pending-ledger 的 path_lines 改為同一子路徑跨輪最大值，paths 是各輪走訪子路徑數之和。B_left 仍為舊 196,608 扣除填色，tier_preview 才檢查新檔位。profile_sweep.py 對照 bounded-cost.csv。decimals.py 仍重現舊 Scene 的資訊遺失。另執行以下命令，任一失敗均應停止。

~~~powershell
python -B "$dir/source_check.py"
python -B "$dir/affine_source.py"
python -B "$dir/arc_bounds.py"
python -B "$dir/page_budget.py"
python -B "$dir/page_budget.py" --pending
python -B "$dir/page_budget.py" --empty
python -B "$dir/page_budget.py" --matrix "$run/pruned" $run
python -B "$dir/cost.py" "$run/pruned/standalone.log" "$run/pruned/event.log" > "$run/pruned/cost.csv"
python -B "$dir/ledger.py" "$run/pruned/cost.csv" "$run/pruned/standalone.log" "$run/pruned/event.log" > "$run/pruned/ledger.csv"
python -B "$dir/page_budget.py" --timing "$run/timing" $run
python -B "$dir/page_budget.py" --witness "$run/prefix"
python -B "$dir/verify.py" --witness "$run/prefix" "$run/prefix/standalone" "$run/prefix/event" "$run/ref.exe"
~~~

page_budget.py 用 Rust 測試執行檔讀取實檔，未修改專案程式。無參數時試算原先失敗的四頁各兩尺寸，--pending 只試算正式尺寸三個阻擋案例，--empty 只試算檔案 2 已知零段輪廓。--matrix 核對新增封口的兩種重放共 90 個輸出。--timing 單獨執行 event，使用 pruned 的 standalone.log 與 timing 的 event.log 對帳。--witness 僅截取事件 0 至 13，避開稍後相同 GID 的輸出檔名衝突，保留事件 13 的前景及背景。填色與獨立描邊以 ink.txt 的固定雜湊驗證輸入。各模式使用新的空目錄，禁止把診斷畫布列入正式整頁通過數。

[ADR-014](../../../docs/adr/ADR-014.md) 的檔名以 scheduled 開頭。[數學範圍](BOUNDS.md) 列出探針前提。下方舊資料說明保留 ADR-013 的歷史基準。

在專案根目錄使用 PowerShell 7、Rust 1.85.0、Python 3。使用 [既有 ADR-010 中心線匯出](../adr010/README.md) 的本機目錄。原始 PDF、ink.txt、逐格資料、編譯產物和完整主控台紀錄留在本機。請在可信工作樹內執行，勿開啟 Python 最佳化或關閉 assert。

~~~powershell
$ErrorActionPreference = 'Stop'
$env:P3_PDF_FIXTURES = 'D:/projects/pdfword/pdf-test'
$bands = 'target/end21-bands'
$dir = 'scripts/p3-review/section'
$run = (New-Item -ItemType Directory "target/section-$([guid]::NewGuid())").FullName
foreach ($mode in 'standalone','event') {
    $null = New-Item -ItemType Directory "$run/$mode"
}
Remove-Item Env:P3_EXPOSED -ErrorAction SilentlyContinue
foreach ($part in 'formal','rest') {
    $env:P3_SECTION_CASES = if ($part -eq 'formal') {
        '1-1191,3-1191,5-1191'
    } else {
        '1-128,1-512,1-2048,1-4096,3-128,3-512,3-2048,3-4096,5-128,5-512,5-2048,5-4096'
    }
    foreach ($mode in 'standalone','event') {
        $env:P3_SECTION = $mode
        $env:P3_SECTION_OUT = "$run/$mode"
        cargo +1.85.0 test -p stardust-sea-pdf-engine --lib --release --locked --offline -- --ignored --nocapture --test-threads=1 real_green_events > "$run/$mode-$part.log"
        if ($LASTEXITCODE) { throw "$part $mode" }
    }
}
Remove-Item Env:P3_SECTION,Env:P3_SECTION_OUT,Env:P3_SECTION_CASES
foreach ($mode in 'standalone','event') {
    Get-Content "$run/$mode-formal.log","$run/$mode-rest.log" | Set-Content "$run/$mode.log"
}
python "$dir/cost.py" "$run/standalone.log" "$run/event.log" > "$run/cost.csv"
if ($LASTEXITCODE) { throw '成本未對帳' }
rustc +1.85.0 --edition 2024 -O "$dir/reference.rs" -o "$run/ref.exe"
if ($LASTEXITCODE) { throw '參考器編譯失敗' }
python "$dir/verify.py" $bands "$run/standalone" "$run/event" "$run/ref.exe"
if ($LASTEXITCODE) { throw '描邊或合成不一致' }
python -B "$dir/fill.py" $bands "$run/event"
if ($LASTEXITCODE) { throw '填色不一致' }
python -B "$dir/nested.py"
if ($LASTEXITCODE) { throw '巢狀方形反例失敗' }
python "$dir/roots.py" $bands
if ($LASTEXITCODE) { throw '臨界點未隔離' }
foreach ($probe in 'interval_check','profile_sweep','cancel') {
    python -B "$dir/$probe.py" "$run/standalone"
    if ($LASTEXITCODE) { throw $probe }
}
python -B "$dir/ledger.py" "$run/cost.csv" "$run/standalone.log" "$run/event.log" > "$run/ledger.csv"
if ($LASTEXITCODE) { throw '子配額未對帳' }
rustc +1.85.0 --edition 2024 --test -O "$dir/reference.rs" -o "$run/reference-tests.exe"
if ($LASTEXITCODE) { throw '參考器測試編譯失敗' }
& "$run/reference-tests.exe"
if ($LASTEXITCODE) { throw '半階測試失敗' }
python -B "$dir/alpha.py" "$run/event"
if ($LASTEXITCODE) { throw '異色合成失敗' }
foreach ($probe in 'clip_layers','decimals') {
    python -B "$dir/$probe.py"
    if ($LASTEXITCODE) { throw $probe }
}
~~~

scheduled-ledger.csv 中 lines 累計所有輪次，peak_lines 是單輪最大值，path_lines 是單一子路徑單輪最大值。outline_floor 和 scratch_floor 是必要條件，tier_preview 只試算有列出資料的候選限制。scheduled-timing.csv 在 Ubuntu 關機後單獨重放 event，沿用相同參數和獨立遮罩。build_us、sort_us、sweep_us 為事件內部分階段耗時，並未涵蓋所有操作。scheduled-decimals.txt 成功重現資訊遺失即通過反例測試。

- cost.csv、passes.txt、stroke.txt、fill.txt 保留暫停時的證據。optimized.csv、optimized-passes.txt、check.txt 是改版結果。兩次重放皆需成功，實際費用加總與各輪進度需相同。時間為微秒，峰值為位元組，時間與峰值不參與正確性比較。G_left 是重放到目標事件後的餘額。
- roots.txt 是已匯出中心線的有理數根表。資料列的上下界分子共用分母 16,777,216。正式尺寸沿用 ADR-010 以同一批使用者座標及獨立裝置矩陣產生的參考。
- 額外探針共用 probe_build.py，以 Cargo 回報的工作區 Release rlib 及 stdin 建立暫時測試執行檔。interval.txt 記錄數值前提檢查和逐檔比對。profile.csv 對照每筆 S 及 A8，額外計數不得加進 S。radix_moves 為散佈寫入，active_moves 和 insert_moves 為活動陣列壓縮與插入位移，未含後備分割內的插入排序。reused 是 pair_checks 減 rechecks。root_attempts 是求交比例計算，splits 包含中點替代。integrals 包含連續區間結清及後備分割的局部積分。cancel.txt 的五點量測只供診斷。
- 本次改版以 sec14-standalone 與 sec14-event 內全部檔案對照 sec-full 與 sec-evt 的 SHA-256。兩側各有 15 張 A8，事件目錄另有 60 份合成資料。由於填色輸入相同，沿用 fill.txt。check.txt 由新參考器重新產生。受限於本機測試資料，未提供通用 PDF 驗證服務。
