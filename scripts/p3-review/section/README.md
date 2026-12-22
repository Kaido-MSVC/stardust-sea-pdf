# ADR-014 重現與資料字典

[ADR-014](../../../ADR-014.md) 的檔名以 scheduled 開頭。[數學範圍](BOUNDS.md) 列出探針前提。下方舊資料說明保留 ADR-013 的歷史基準。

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
        cargo +1.85.0 test -p pdfword-engine --lib --release --locked --offline -- --ignored --nocapture --test-threads=1 real_green_events > "$run/$mode-$part.log"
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
