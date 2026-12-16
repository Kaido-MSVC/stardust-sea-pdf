# ADR-006 可重現實驗

從專案根目錄以 PowerShell 7 執行。只在 target 暫存產生的原型，不直接在本目錄建置。先備條件為既有 P2/QEMU、P3 preflight、Rust 1.85.0、Windows stable 格式與 Clippy，以及鎖定封存。首次備料可用 cargo +1.85.0 fetch --locked --manifest-path scripts/p3-review/raster-c/Cargo.toml。所有驗收命令使用離線模式。

~~~powershell
$c='scripts/p3-review/raster-c'
$env:CARGO_TARGET_DIR="$pwd/target"
& "$c/stage.ps1"
$m='target/raster-c/Cargo.toml'
rustfmt --edition 2024 --check --config skip_children=true "$c/probe.rs" "$c/live.rs" "$c/measure.rs"
cargo clippy --all-features --all-targets --release --locked --offline --manifest-path $m -- -D warnings
cargo +1.85.0 run --release --locked --offline --manifest-path $m | Tee-Object target/raster-c/windows.txt
& "$c/inventory.ps1"
foreach($t in 'x86_64-pc-windows-msvc','x86_64-unknown-linux-gnu'){
    cargo +1.85.0 tree --locked --offline --manifest-path $m --target $t -e features
    cargo +1.85.0 tree --locked --offline --manifest-path $m --target $t -e normal,build
}
git -C "$HOME/.cargo/advisory-db" log -1 --format="%h %ci"
cargo audit --file "$c/Cargo.lock" --no-fetch --stale --json
& "$c/live.ps1" | Tee-Object target/raster-c/live.txt
Compare-Object (Get-Content "$c/live.txt") (Get-Content target/raster-c/live.txt) -SyncWindow 0
pwsh -NoProfile -File "$c/guest.ps1"
~~~

每步檢查退出碼。guest.ps1 重用 raster 的 cloud-init、快照與無網路 QEMU，獨立供應這次 28 個鎖定封存的離線來源。以輸出的新客體紀錄路徑執行下列檢查。保留必要統計後可清理該次唯一識別碼的 data、seed 暫存目錄及兩個 ISO。請勿覆寫舊有腳本、映像、客體紀錄與 P2 證據。

~~~powershell
& "$c/verify.ps1" -GuestLog $GuestLog -WindowsLog target/raster-c/windows.txt
~~~

verify.ps1 驗證五列統計可重現與正常關機，無法替代逐像素驗證。主原型直接比較每一個 RGBA8 位元組，預期觀察到失敗。windows.txt 和 ubuntu.txt 是摘要，live.txt 是額外的 Windows 幾何及同池診斷。程式的 PASS-C subset 僅代表受測斷言通過。輸出、參考陣列和對照渲染器屬測試裝置，未納入候選內部配置保證。

stage.ps1 從 B 讀取固定測例與未修補的參考流程，從產品讀取 buffers.rs。live.ps1 在 target 產生測試入口，將文件池存取器附於暫存 document 模組，其他產品邏輯沿用既有原始碼，Rust 根模組保留 forbid(unsafe_code)。以 Cargo 指定的兩個鎖定組建置，透過對應的 rlib 執行單獨 rustc 量測。依檔名排序唯讀開啟原有六份 PDF，輸出僅含索引與計數。受管容量不含借用的來源、未經池計量的事件及 zeno 暫存。scene=0 只代表當時文件池讀數。成功欄位 combined 取每次外層配置完成時的最大存活讀數，不含拒絕測試預扣的空間。不是程序記憶體峰值。

## 來源及稽核範圍

- [zeno 0.3.3](https://docs.rs/zeno/0.3.3/zeno/) 與 [0.2.3](https://docs.rs/zeno/0.2.3/zeno/) 的封存含 Chad Brokaw 2020 的 MIT 聲明及 Apache-2.0。Context7 的 zeno 查詢未找到相符套件，改查原版文件與固定封存。
- [vello_cpu 0.0.1](https://docs.rs/crate/vello_cpu/0.0.1) 和 vello_common 的 MIT 聲明為 the Vello Authors 2020，原始碼另有 2025 檔頭，保留兩者。依上游 lib.rs 的 alpha 限制評估維護成本，未將新版文件當作舊版保證。
- inventory.csv 由 cargo metadata 針對各目標列出版本、features、相依邊、SPDX、授權檔名、首筆著作權或作者、links、建置腳本、原生檔和 unsafe 文字位置行數。封存 SHA-256 均在 Cargo.lock。未散布套件或新增產品授權。正式候選需保留上游完整授權、NOTICE 和檔頭，包含 unicode-ident 的 Unicode-3.0，不能以表內摘要取代。
- 兩目標的 links 均空白。三個建置腳本為 num-traits、proc-macro2、quote。檢視鎖定來源未找到 rustc-link、原生 link 屬性或掃描的 C/C++、組合語言及預編譯連結檔。include_bytes! 命中 unicode-ident 測試資料。沒有新增原生 PDF 或繪圖後端。平台標準函式庫和工具鏈連結器仍存在。
- unsafeLines 是 src 文字盤點，含條件編譯和測試，無法證明全部執行可達性。zeno 0.3.3 raster.rs:817 有未檢查的浮點轉整數，正式入口須證明每個轉換後與展開後的值有限且乘 256 可表示。舊版另含 MaybeUninit，僅試路徑量測。vello_cpu 和此組態的 vello_common 禁用 unsafe，傳遞的 bytemuck、color、字型元件和 smallvec 仍含 unsafe。tiny-skia 僅當對照。未做每個 unsafe 區塊的形式驗證。
- cargo-audit 0.22.2 使用本機 advisory-db e6a4960f（2026-12-15），1,651 則通報，鎖定組 29 個套件含原型，0 命中、0 警告。這是離線相依掃描，同一份鎖定檔涵蓋兩個目標，沒有在客體另裝掃描工具。未執行 Cloudflare Quick、動態記憶體分析或完整安全稽核。更新任何版本均需重新盤點、掃描與重跑雙平台矩陣。
