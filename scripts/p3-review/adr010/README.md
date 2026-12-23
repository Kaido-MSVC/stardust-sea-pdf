# ADR-010　重現與判讀

只在 Windows 本機處理既有六份私人 PDF。從專案根目錄執行，使用全新輸出目錄。未提交原始文件、輪廓、影像及含檔名的診斷。測試工具限可信的本機驗收資料，不作為公開解析入口。

## 重放

~~~powershell
$env:P3_PDF_FIXTURES = 'D:/projects/pdfword/pdf-test'
$run = (New-Item -ItemType Directory -Path "target/check-$([guid]::NewGuid())").FullName
$env:P3_OFFSET_DIR = (New-Item -ItemType Directory "$run/bands").FullName
$env:P3_RGBA_OUTPUT = (New-Item -ItemType Directory "$run/small").FullName
$env:P3_PRODUCT_OUTPUT = (New-Item -ItemType Directory "$run/prod").FullName
$env:P3_FULL_BANDS = '1'
cargo +1.85.0 test -p stardust-sea-pdf-engine --lib --release --locked --offline -- --ignored --nocapture --test-threads=1 real_indexed_paints real_product_dimensions real_document_replay_inventory
~~~

每次清點十頁及十六組，須查看所有 result。失敗頁仍在 [replay.txt](replay.txt)。診斷列的 peak 是文件池高水位，live 為特定時點增量。bands 的 last 依序為像素 x、y、最後完整細分層的面積下界分子、上界分子、分母。cells 只計開始分類的格子。roots 只計 Job::classify 內的工作。輸出檔案使用 create_new。三個 ignored 測試是盤點用途，不能由程序退出碼推定達標。

## 獨立參考

重算 C1 用 python -B scripts/p3-review/oracle/indexed.py "$run/bands"。若控制點與既有驗證相同，可依 [indexed.txt](../budget/indexed.txt) 對照展回全頁的 A8 雜湊。內部見證與雙側取界為兩個獨立測試模式。若需要內部見證，另開新的 P3_OFFSET_DIR，移除目前 PowerShell 行程的 P3_FULL_BANDS，單獨執行 real_indexed_paints，再以 ink.py 檢查新目錄。勿把局部見證當作完整描邊。

以下工具以公開 Scene 取得指定事件的裝置映射。先使用相同工具鏈建置引擎，選取該次 Cargo 回報的 rlib。事件索引和文件順序僅用於重現失敗，產品不依賴這些值。

~~~powershell
$artifact = cargo +1.85.0 build -p stardust-sea-pdf-engine --release --locked --offline --message-format=json |
    ForEach-Object { $_ | ConvertFrom-Json } |
    Where-Object { $_.reason -eq 'compiler-artifact' -and $_.target.name -eq 'stardust_sea_pdf_engine' }
$rlib = $artifact.filenames | Where-Object { $_ -like '*.rlib' }
rustc +1.85.0 -O --edition 2024 scripts/p3-review/adr010/export_event.rs -L dependency=target/release/deps --extern "stardust_sea_pdf_engine=$rlib" -o "$run/event.exe"
$files = [string[]](Get-ChildItem -LiteralPath $env:P3_PDF_FIXTURES -Filter '*.pdf').FullName
[Array]::Sort($files, [StringComparer]::Ordinal)
& "$run/event.exe" $files[0] 0 34 "$run/fill.path"
python -B scripts/p3-review/oracle/fill_region.py "$run/fill.path" "$run/prod/file-0-page-0.rgba"
$events = @{1=268;2=249;3=1;5=0}
foreach ($i in 1,2,3,5) {
    & "$run/event.exe" $files[$i] 0 $events[$i] "$run/$i.matrix"
    python -B scripts/p3-review/oracle/band_bound.py "$run/bands/$i-4096/ink.txt" "$run/$i.matrix"
    python -B scripts/p3-review/oracle/band_bound.py "$run/bands/$i-4096/ink.txt"
}
~~~

fill_region.py 只用於外框內沒有其他可見墨色的黑色不透明填色。該程式檢查每格 RGBA，包括透明格。band_bound.py 使用同一事件不隨解析度變動的使用者空間曲段。傳第二參數時以正式尺寸矩陣替換第一行，並檢查半徑。未傳時使用 4096² 映射。見 [bounds.txt](bounds.txt) 和[證明限制](../../../docs/history/P3-ARCHITECTURE-REVIEW.md)。檔 2 與檔 1 的 4096² 曲段檔 SHA-256 和正式尺寸矩陣相同，保留一份證明。輸出的 work_min 是理論下界，不是實際允許扣款。

Rust 版本微型原型與命令另見 [版本評估](../../../docs/history/RUST-EVALUATION.md)。
