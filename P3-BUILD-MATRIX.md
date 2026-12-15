# P3-0 建置與執行矩陣

2026-12-16。基準 92d54ac，正式產品 9b18f85，產品 Cargo.lock SHA-256 為 5DC0E917F17A7371CD31768F3E6DC77D0B6D81994D5F3651CC5B9360AC1FAB25。原型 [scripts/p3-review](scripts/p3-review) 是獨立、禁止發布的 Rust 2024 工作區。兩平台均使用 rustc 1.85.0 (4d91de4e4)、相同的鎖定圖，無需調高 MSRV。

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
