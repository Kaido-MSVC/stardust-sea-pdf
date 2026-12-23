# Rust 版本評估與浮點原型　2026-12-21

**決策已接受。** 維持 Edition 2024、MSRV 1.85.0，允許使用較新的 stable 建置及最佳化。保留有實益的安全、效能與維護性改良。往後有重大收益的新版語言特性再獨立評估。本次 [C3](../adr/ADR-011.md) 未變更工具鏈或相依版本。

**維持 Rust 2024、MSRV 1.85.0。** 本次沒有足以抵銷離線工具鏈成本的升級效益。正式 Cargo 設定、鎖檔、第三方原始碼維持原狀。未提請變更 MSRV，以下版本僅作評估。P3-3 的放行判定另見 [驗收](P3-ACCEPTANCE.md)。

## 三種支援策略

| 最低版本 | 能解決的問題 | 相容性與代價 | 建議 |
|---|---|---|---|
| 1.85.0 | 已可使用 Edition 2024、checked_*、切片迭代、原地排序、Result 與受管配置。可用新版 stable 編譯同一份程式。 | Windows 與 Ubuntu 既有離線工具鏈均涵蓋此版本。自行維護相鄰浮點值函式。 | 採用 |
| 1.86.0 | 若只為簡化區間向外取界，這是第一個可用標準方法的版本。 | 本機未裝此版本，不能把 stable 編譯當成 1.86 驗收。兩平台均需另備離線工具鏈。 | 未證明有整頁效益，暫緩 |
| 1.100.1 | 本機 stable，可一次取得前述方法及 1.88 的固定長度切片與 let chains。 | Windows 通過，現有 Ubuntu 離線媒體只有 1.85.0。排除全部舊版建置端。 | 適合開發及品質檢查，無需設為最低版本 |

Windows x64 MSVC 的 rustc 1.85.0 為 4d91de4e4、LLVM 19.1.7，stable 1.100.1 為 20ddd0171、LLVM 23.1.5，依本機 rustc -Vv。兩者各自執行工作區 Release、all-features、locked、offline，皆 52 + 96 + 38 通過，4 ignored。Cargo metadata 的 22 個套件含兩個工作區成員。font-types、read-fonts、skrifa、rawzip、內附 jpeg-decoder 都宣告 1.85，未宣告的套件以鎖定建置為依據。未測未來依賴解析結果。

rust-version 是支援承諾。相同原始碼用 stable 編譯就會套用該版的前端、標準庫實作、LLVM 最佳化及機器碼生成。單改清單沒有可歸因的執行時間收益。編譯器不會減少顯式工作扣款，也無法替代折返根與面積證明。未以編譯時間或兩次測試耗時推估整頁速度。

## 候選與風險

以下路徑相對於 crates/pdfword-engine/src/render。版本依 [Rust 1.86](https://blog.rust-lang.org/2025/04/03/Rust-1.86.0/)、[f64 相鄰值文件](https://doc.rust-lang.org/stable/std/primitive.f64.html#method.next_up)、[Rust 1.88](https://blog.rust-lang.org/2025/06/26/Rust-1.88.0/) 及 [slice 文件](https://doc.rust-lang.org/stable/std/primitive.slice.html#method.as_chunks_mut)。Context7 回傳主線原始碼，穩定起始版本另以官方標記核對。

| 優先順序與位置 | 原寫法 → 候選 | 判定 |
|---|---|---|
| 優先維持正確性，interval.rs:86–100 | 手動調整 bits 與 -up(-x) → x.next_up()、x.next_down()，1.86 | 減少符號與零值分支的維護負擔。有限輸入逐位元相符。無窮與 NaN 不可直接假定等價，保留呼叫端範圍檢查。微測未加速。 |
| 低，stroke/arc.rs:63–64 | 下界位元飽和減一、上界加一 → lower.next_down().max(0.0)、upper.next_up()，1.86 | 弧長下界為零時直接 next_down 會變負，必須保留非負約束。未證明有比共用舊 helper 更大的效益。 |
| 低，replay.rs:67 | row.chunks_exact_mut(4) → row.as_chunks_mut::<4>()，1.88 | 可把輸出型別限定在四位元組陣列，須檢查餘數。既有 stride 已 checked_mul，沒有已知錯位，未據此主張加速。 |
| 不改，replay.rs:184 | 兩層 if let 及相等比較 → let chain，1.88、2024 Edition | 純語法簡化，不會省去區間展開、合成或事件計量。 |
| 已在 1.85 實作，curve.rs:473、storage.rs | 排序後統計 → 比較前可失敗的堆積排序。擴容 → 預扣既有元素搬移後才配置。 | 使用 checked_sub、Result、借用切片和既有 ManagedVec。保留錯誤及取消，不增加依賴。比較次數可能增加，已驗證實檔餘額。 |

整數上溢應沿用 checked_add、checked_mul、checked_sub 和 Error::Limit。會 panic 的嚴格運算、截斷或飽和後繼續繪製都不能替代錯誤收斂。集合即使有便利的擴容 API，仍需同時計入新舊容量並歸還文件池。迭代器更換無法消除 C3 的搜尋次數，優先保留可在每次工作前失敗的迴圈。正式程式不使用 nightly。

## Release 微型基準

[獨立程式](../../scripts/p3-review/adr010/rounding.rs) 與 [原始資料](../../scripts/p3-review/adr010/rounding.txt)。在專案根目錄執行下列命令。每輪將三組順序循環左移，九輪各自啟動新程序，每次先暖機一次。輸出為輪次、組別、有限值數、檢查碼與微秒。

~~~powershell
rustc +1.85.0 -O --edition 2024 scripts/p3-review/adr010/rounding.rs -o target/round85.exe
rustc +stable -O --edition 2024 --cfg modern scripts/p3-review/adr010/rounding.rs -o target/round100.exe
./target/round85.exe
./target/round100.exe
./target/round100.exe std
~~~

每次量測 65,513 個有限 binary64 值各取雙側相鄰值，重複 128 次。含正負零、最小次正規值、最小正規值與最大有限值。stable 另在計時前逐筆比較位元，全部一致，三組檢查碼均為 9b94f74768f7e200。

| 組別 | 中位數 μs | 最小至最大 μs |
|---|---:|---:|
| 1.85 原寫法 msrv | 41,011 | 37,192–57,499 |
| stable 原寫法 stable | 39,866 | 37,229–78,148 |
| stable 標準庫 std | 53,527 | 50,377–194,714 |

同原始碼跨工具鏈中位數降低 2.8%，同 stable 換 API 增加 34.3%。量測期間另有 QEMU 客體啟動，分散程度大。這是隨機位元分布與檢查碼迴圈，不能外推實際幾何的分支分布、整頁效能或 T09。將來若另有必須升版的相依套件，再依當時最低需求提出 ADR，分別確認兩平台、端點包含性與像素回歸。
