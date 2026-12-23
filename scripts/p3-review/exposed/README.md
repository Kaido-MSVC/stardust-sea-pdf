# ADR-012　重現與證據

Windows x64，Rust 1.85.0，從專案根目錄執行。只讀本機既有六份驗收檔。檔號沿用 Ordinal 排序，取檔 5、3、1 的第 0 頁、事件 0、1、268。私人文件、輪廓和 RGBA 檔不加入版本控制。

## 最小實驗

~~~powershell
$run = (New-Item -ItemType Directory -Path "target/exposed-$([guid]::NewGuid())").FullName
$env:P3_PDF_FIXTURES = 'D:/projects/pdfword/pdf-test'
foreach ($part in 'priority','rest') {
    $env:P3_EXPOSED = $part
    cargo +1.85.0 test -p stardust-sea-pdf-engine --lib --release --locked --offline -- --ignored --nocapture --test-threads=1 real_green_events > "$run/$part.log"
    if ($LASTEXITCODE) { throw '描邊探針執行失敗' }
}
Remove-Item Env:P3_EXPOSED
Get-Content "$run/priority.log","$run/rest.log" | ForEach-Object {
    if ($_ -match '(exposed gid=.*)$') { $Matches[1] }
} | Set-Content -Encoding ascii "$run/events.txt"
cargo +1.85.0 test -p stardust-sea-pdf-engine --lib --release --locked --offline -- exposed::tests --nocapture --test-threads=1 > "$run/tests.log"
if ($LASTEXITCODE) { throw '合成測試失敗' }
Get-Content "$run/tests.log" | ForEach-Object {
    if ($_ -match '(visible_.*)$') { $Matches[1] }
} | Set-Content -Encoding ascii "$run/synthetic.txt"
python -B scripts/p3-review/exposed/check.py $run
~~~

P3_EXPOSED 只作用於 ignored 測試。未設定時維持 ADR-011。priority 先驗兩個 4096² 事件，rest 排除已測組合。兩輪使用相同分類及工作計量。首輪後只補充分離的合成測試、成功路徑的像素證據及輸出結束取消檢查。實檔無一通過聯集門檻，均不會執行這段成功路徑。

[events.txt](events.txt) 每兩筆先獨立、再取真實事件餘額。後者由頁首正常重放到填色合成後，先扣事件尚可用的幾何額度，攔截該筆描邊做量測，拒絕交付。前次獨立執行不向後傳遞任何幾何成果。測試結束檢查池存量回到 Scene 基線及釋放後歸零。ignored 測試成功只表示符合探針的拒絕及歸還預期。

- used = build + visibility + local + sweep + output。若一次預扣不足，Work 將剩餘額度清零，故 used 為已扣額度，沒有將失敗扣款外推成完成成本。
- build 含路徑、映射、來源與包圍盒樹。visibility 含單射證明、鄰段查詢與原始候選邊判定。local 只計二分後的外露判定子樹。新增邊及舊容量搬移歸於執行當層。
- sweep 含 C1 活動索引、區間差分、列結算、Green 積分與中點。green、midpoint 是其中的兩個子計數。active 為進入沿列積分的邊引用數，visits 為已結算的格數。未決時只作部分積分診斷，不能視為完整聯集或遮罩。
- removed 是若將單射分類葉各自封閉會多出的兩份截線乘切點數。edges 是留下的可證外露片段，hidden 為已證遮蔽，unknown 混合單射未證來源及交會未解葉，不能當作像素或真正交點數。
- output 為同階判定與寫入區間的扣款，runs 為區間筆數。未進入該階段時不具備完整成本資訊。peak 是該次開啟文件以來的池高水位，第二行包含先前獨立執行的歷史高水位。每組尺寸各自重新開啟文件。

## 獨立檢核

使用版控證據直接執行 python -B scripts/p3-review/exposed/check.py。以 [ADR-011 參數域有理數積分](../green/results.txt) 重新比對本版完整拋物線遮罩與所有非零格誤差界。兩個不相交的水平帶映射後為 x′=25/4+s−x、y′=1+2s。每半帶的格內寬度對 s 為一次式，以端寬精確積分。Python 比對 14 格面積界及 A8，Rust 比對含透明區的 24 格陣列。[synthetic.txt](synthetic.txt) 依序包含雙帶、首次輸出取消、拋物線。取消案例的兩行只記錄取消前的量化，不能計入完整結果。[對帳與預算試算](results.txt)

使用 [ADR-010 來源](../adr010/README.md) 的 1-4096 目錄，執行 python -B scripts/p3-review/oracle/exposed_cell.py "$run/bands/1-4096"。本輪重用既有檔案，以舊 bounds.txt 確認 ink.txt 雜湊，另記 glyph.path 雜湊。檢查該格位於矩形裁切內。沿用有理數曲段判定，四角法向足端點異號及距離上界涵蓋整個閉子格。在 16 個子格上各自選參數見證，證明來源 13 已覆蓋整格。第 2 段額外重疊不再加墨。[結果](cell.txt) 只聲明指定像素的描邊遮罩，沒有聲明已驗證整個字形或最終 RGBA。

## 正式重放回歸

C1 活動列與差分抽成共用函式，重測原有兩尺寸。沿用 [ADR-010 命令](../adr010/README.md) 的 real_document_replay_inventory 和 real_product_dimensions，使用新輸出目錄且不設 P3_EXPOSED。逐頁比對原先 end21-small、end21-prod 的檔數與 SHA-256。見 [清冊](pages.txt) 和 [12 個相符雜湊](hashes.txt)。舊輸出的相等性與獨立真值驗收分開判讀。
