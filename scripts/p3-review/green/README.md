# ADR-011　離線重現方式

Windows x64、Rust 1.85.0、Release，從專案根目錄執行。只讀取已核對順序的六份本機文件。不得提交私人 PDF、檔名、輪廓及輸出像素。探針與 Python 只接受本機驗收資料。

~~~powershell
$run = (New-Item -ItemType Directory -Path "target/green-$([guid]::NewGuid())").FullName
$env:P3_PDF_FIXTURES = 'D:/projects/pdfword/pdf-test'
cargo +1.85.0 test -p stardust-sea-pdf-engine --lib --release --locked --offline -- --ignored --nocapture --test-threads=1 real_green_events > "$run/replay.log"
if ($LASTEXITCODE) { throw '實檔探針失敗' }
Get-Content "$run/replay.log" | ForEach-Object {
    if ($_ -match '(green gid=.*)$') { $Matches[1] }
} | Set-Content -Encoding ascii "$run/events.txt"
cargo +1.85.0 test -p stardust-sea-pdf-engine --lib --release --locked --offline -- --nocapture --test-threads=1 green::tests > "$run/test.log"
if ($LASTEXITCODE) { throw '合成測試失敗' }
Get-Content "$run/test.log" | ForEach-Object {
    if ($_ -match '(curve x=\d+ y=1 lo=.*|cancel_ns=\d+|mask=\[\[.*)$') { $Matches[1] }
} | Set-Content -Encoding ascii "$run/synthetic.txt"
python -B scripts/p3-review/green/check.py $run
~~~

已有 [events.txt](events.txt) 及 [synthetic.txt](synthetic.txt) 時，省略最後命令的 $run 即檢查版控證據。合成紀錄取自本輪 Windows 全量回歸。測試名 real_green_events 的成功只代表在指定事件拒絕且文件池歸還。探針選取檔 1、3、5 第一頁的事件 268、1、0，檔 2 與檔 1 的同一字形不重複當作獨立案例。

每兩行依序是獨立平端帶診斷、實際重放從頁首到 mode 2 填色合成後的描邊入口。後者經同一 reserve 取額，再以探針取代正式描邊，無條件拒絕交付。未另領 B。比較 [ADR-010 紀錄](../adr010/replay.txt) 的十二筆正方形填色消耗，加上本次餘額均為 196,608。正式尺寸三筆為本輪直接量得。

- used = build + integral + refine + other。build 含來源掃描、分類、端點、搬移，integral 為實際積分節點數，refine 為二分時另計的中點求值。other 包含列索引、列暫存、搬移、片格走訪、結算等其餘扣款。refine 不重計子節點。build 內含單射分類二分，不屬於積分中點。
- pairs 為需走訪的片格對數。cells 和 resolved 只記到完整列內已進入結算的格子，以及其中已證片子集可以同階的格子。uncertain 是未解分類葉與常值段數。任一未決片都使結果不可交付。工作耗盡只列失敗前實耗，完整成本未知。
- peak 是該份文件重新開啟後至印出該行的池高水位，單位位元組。第二行包括先前獨立量測可能留下的歷史峰值，不相加。不是整個行程的記憶體。cancel_ns 是在合成曲線第一個格子結算回呼設旗到 scan 回傳取消的單次觀察，非最大反應時間。
- 僅在預算寬鬆的診斷條件下試算完整餘額，不套用正式三角形管線的五分配額來宣稱通過。沒有將未算的接角、裁切、遮罩寫入、後續合成或交付記為零成本。

## 獨立面積檢核

[check.py](check.py) 不呼叫 Rust。合成中心線 B=(3t,3t²/2)，半徑 1/8，裝置映射 (x+1/2,y/4+5/4)。嚴格單調且 r|κ|≤1/24。x=t 的三倍加偏移，裝置 y 恆在第二列，x 落在前四格。對 x≤(c+1)/2 的界線，t>0 時法向座標 s≥(3−c/(2t))√(1+t²)。以 2¹⁹ 個 t 子區間及 2⁴⁸ 固定尺度、整數平方根向外取界。每段內含與外包的 s 區間分別積分正 Jacobian (3√(1+t²)−s/(1+t²))/4。累加上下界後，檢查四個非零格真值區間均在 Rust 輸出界內，且兩端 A8 相同，再比較含所有透明格的 6×3 遮罩。見 [results.txt](results.txt)。

[鏡射剪切案例](../../../crates/stardust-sea-pdf-engine/src/render/stroke/scene/offset_probe/union/green.rs) 的水平中心線長 3，映射 (−x+y+9/4,2y+1)，半徑 1/8。畫布左側裁去負 x，兩列各高 1/4，前兩欄每格面積 1/4，第三欄分別為 3/64、5/64，故 A8 為 64、12、20。其他格為零。這是解析式回歸，未測任意 PDF 裁切鏈。

## 實檔重疊及工作見證

沿用 [ADR-010 的 bands 輸出](../adr010/README.md)。本輪重讀三個 4096² 的 ink.txt 並以 [bounds.txt](../adr010/bounds.txt) 逐檔驗 SHA-256。重現命令為 python -B scripts/p3-review/oracle/green_pairs.py "$run/bands"。見 [pairs.txt](pairs.txt) 與 [數學限制](../../../docs/adr/ADR-011.md)。舊來源檔與新探針分開使用，未把實檔見證當成實檔完整真值。
