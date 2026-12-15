# P3-0 架構複審需求

## Astra 決策

**P3-0 尚未通過。** 本輪停在相依預檢，產品工作區維持 P2 正式受測內容。下列決策適用於相容 DOCX、圖片解碼及嵌入字型。

1. **以直接 PNG 編碼修訂規格 §06。** §06 所述的應用層 `image 0.25.10` 與全工作區 MSRV 1.85.0 衝突。僅開 `png` 並以 Rust 1.85.0 對鎖定圖實際建置，Cargo 離開碼 101，指出該版要求 1.88.0。建議在根套件直接採用 `png 0.18.1`，使用自有像素資料、裁圖座標與受管輸出，沿用 ADR-001。以 P2 鎖定的 `flate2 1.1.10` 實測往返後，半透明像素的四個直通 RGBA8 通道均保持原值。PNG 的 `miniz_oxide 0.8.9` 與既有路徑的 `0.9.1` 共存，`flate2` 加入 `runtime_detection`，實際應用整合仍須複核統一後的功能圖、PNG 預算與取消。 [image 發行清單](https://docs.rs/crate/image/0.25.10/source/Cargo.toml) · [PNG 編碼 API](https://docs.rs/png/0.18.1/png/struct.Writer.html)
2. **確認 3,000 px 目標的 JPEG 解碼方案。** 正式規格分列 3,600 萬來源像素上限、每頁 2,400 萬目標像素上限、3,000 px 解碼長邊。歷史唯讀參考的 `target_image_size` 會將超過 3,000 px 的來源按比例縮到上限。合成 3,001 × 8 JPEG 在 `zune-jpeg 0.5.15` 可讀取標頭，但把寬高上限設為 3,000 時會拒絕同一份來源。該版 `decode_into` 依原始尺寸要求輸出空間，沒有可指定目標尺寸的 API。若先完整解碼，須考量逐行處理、漸進式係數及 RGBA 工作緩衝區，不能假設僅有呼叫者提供的輸出配置，也不能用縮放後的尺寸低估配置。 [zune-jpeg 0.5.15 解碼器](https://docs.rs/crate/zune-jpeg/0.5.15/source/src/decoder.rs)
3. **評估單一縮放解碼器。** 備選 `jpeg-decoder 0.3.2` 關閉預設平行功能且啟用 `platform_independent`。Windows Rust 1.85.0 離線測試確認合成樣本從 3,001 × 8 在解碼階段縮至 1,501 × 4，輸出 18,012 位元組。該專案目前為維護模式，且輸出緩衝上限無法單獨證明其內部係數配置和取消延遲。建議複審准許評估此備案，再以灰階、RGB、漸進式、小尺寸、臨界尺寸及代表性真實 JPEG 驗證預算、縮放、顏色、取消及診斷。仍保留原三項尺寸限制。備案測試和 audit 只涵蓋最小原型。 [維護狀態](https://github.com/image-rs/jpeg-decoder) · [縮放及輸出上限 API](https://docs.rs/jpeg-decoder/0.3.2/jpeg_decoder/struct.Decoder.html)

4. **優先驗證仍受維護的 Fontations 路徑。** 本輪 RustSec 回報 `ttf-parser 0.25.1` 的停止維護通報。Windows Rust 1.85.0 已離線建置 `skrifa 0.44.0`。同一相依圖的 `read-fonts 0.41.0` 可由 `CffFontRef` 直接解析裸 CFF1。合成測試取得兩段預期線段及 500 字型單位的前進量。建議以 skrifa 處理 SFNT TrueType／OpenType，以同一份 read-fonts 處理裸 CFF，驗證 CID-keyed 字型、子字型、PDF 字寬覆寫、長度、工作預算與取消。 [停止維護通報 RUSTSEC-2026-0192](https://rustsec.org/advisories/RUSTSEC-2026-0192.html) · [Fontations](https://github.com/googlefonts/fontations)

請 Astra 核定上述規格及選型決策。規格與 ADR-001 仍以 P2 交接版本為準。

## Windows Rust 1.85.0 鎖定原型

下表以獨立、極小 Cargo 清單執行 `cargo +1.85.0 build --locked --offline --target x86_64-pc-windows-msvc`，使用同一份建置快取。PNG／JPEG 對照另以相同目標執行 `cargo test --locked --offline`。

| 候選 | 功能與完整的鎖定相依 | 結果與適用範圍 |
|---|---|---|
| ttf-parser 0.25.1 | 關閉預設。開 `std,glyph-names`，無傳遞相依。MIT 或 Apache-2.0。 | 建置通過。上游 crate 本身 `forbid(unsafe_code)`。TrueType/OpenType `Face` 與裸 CFF `cff::Table` 可提供輪廓。裸 CID CFF 由 GID 查 CID，反查須建有界索引並套用 PDF W／DW 度量。輪廓回呼不能中途傳回錯誤。上游停止維護，建議保留為選型對照。 |
| skrifa 0.44.0 | 關閉預設。開 `std`。bytemuck 1.25.2、bytemuck_derive 1.12.1、font-types 0.12.7、once_cell 1.21.4、proc-macro2 1.0.107、quote 1.0.47、read-fonts 0.41.0、syn 3.0.10、unicode-ident 1.0.27。 | 建置通過。裸 CFF 原型通過，建議優先評估。額外相依含型別轉換、緩衝轉型、proc-macro 與快取同步實作中的 unsafe。授權表示式涵蓋 MIT／Apache-2.0、可選 Zlib 及 unicode-ident 所需 Unicode-3.0。 |
| tiny-skia 0.12.0 | 關閉預設。開 `std`。tiny-skia-path 0.12.0、arrayref 0.3.9、arrayvec 0.7.9、bytemuck 1.25.2、cfg-if 1.0.5、log 0.4.35、strict-num 0.1.1。 | 建置通過。授權涵蓋 BSD-3-Clause、BSD-2-Clause 與 MIT 選項。原始碼有型別轉型、容器及 SIMD 的 unsafe。實際依目標編譯 `cfg` 查核。可用呼叫端像素緩衝區包裝預乘 RGBA。裁切遮罩、點陣化暫存及單次呼叫的工作量仍需量測，分段查取消。 |
| zune-jpeg 0.5.15 | 關閉預設。開 `std`，傳遞 zune-core 0.5.5 `std`。兩者可選 MIT。 | 建置通過，並確認尺寸選項是來源上限。x86、neon、portable_simd 未啟用，unsafe SIMD 原始碼仍須依目標 `cfg` 納入稽核。漸進式解碼會配置係數陣列。公開 API 未提供掃描／列取消回呼。 |
| png 0.18.1 | 無額外旗標。adler2 2.0.1、bitflags 2.13.2、cfg-if 1.0.5、crc32fast 1.5.6、fdeflate 0.3.7、flate2 1.1.11、miniz_oxide 0.8.9／0.9.1、simd-adler32 0.3.10、zlib-rs 0.6.10。第二個原型明確固定 P2 的 flate2 1.1.10，同時移除 zlib-rs。 | 兩個原型均建置通過，固定 P2 flate2 的原型通過一項 RGBA 往返測試。PNG 本身原始碼未找到 unsafe 區塊。掃描涵蓋傳遞的 CRC、SIMD Adler 及壓縮路徑。採列式輸入與受限輸出寫入器才可在實際應用測試限制與取消。 |
| image 0.25.10 | 關閉預設。僅開 `png`。 | Rust 1.85.0 拒絕建置。 |

原型 `cargo metadata` 無原生 `links`。五個通過建置的原型中，建置腳本出現在 skrifa 傳遞圖的 proc-macro2、quote，以及 PNG 傳遞圖的 crc32fast。Windows `-vv` 日誌未發現額外的原生連結指令。預檢原始碼的 unsafe 掃描含未啟用的目標分支，最終審查仍須將實際編譯路徑、unsafe 用途與安全前提逐項對上。上游版本與維護資訊可由套件發行資料及專案紀錄查驗。 [ttf-parser](https://github.com/harfbuzz/ttf-parser) · [skrifa](https://github.com/googlefonts/fontations) · [tiny-skia](https://github.com/linebender/tiny-skia) · [zune-jpeg](https://github.com/etemesi254/zune-image) · [png](https://github.com/image-rs/image-png)

補充的 Windows Rust 1.85.0 測試使用同一鎖定集合。skrifa 使用第三方套件隨附的 `demo.ttf`（SHA-256 `cb40a3b0aed56dbd2465355ff5ac53ea5e6b567877132844d8f780fd600bdade`）驗證 TrueType 前進量 540 及輪廓輸出，並由呼叫端提供預先計算尺寸的暫存緩衝區。tiny-skia 將兩次裁切取交集，使用呼叫端 RGBA 緩衝區比對半透明填色的預乘通道與裁切區外像素。成功案例涵蓋各函式庫最小入口，完整 PDF 資產、預算與取消驗證仍屬實作階段。

cargo-audit 0.22.2 使用本輪更新的 RustSec 快照 `e6a4960f44887d97ef7978baf51dbfcb12c89ef2`。產品鎖定檔、五個規格候選原型、PNG 固定 P2 flate2 原型、JPEG 備案及 Fontations 裸 CFF 原型的漏洞計數均為 0。以 `--deny warnings` 重驗，產品和 Fontations 原型通過，`ttf-parser` 原型因停止維護警告離開 1。現有 notices 仍對應 P2 鎖定圖。已依 `D:/licenses/README.md` 核對候選涉及的本機條文類別。產品選型通過後依最終版 crate 著作權與條文更新聲明。

## Ubuntu 24.04.5 x64 離線建置

沿用 P2 的 QEMU 快照、唯讀工具鏈及套件媒體，客體僅有 loopback。第一輪 `ttf-parser` 通過，`skrifa` 的 Rust 建置腳本找不到 `cc`，客體正常關機。重試指定 P2 使用的 `/usr/bin/gcc`，五個候選原型以 Rust 1.85.0 通過鎖定離線建置，`image 0.25.10` 因相同 MSRV 限制離開 101。六份客體 Cargo.lock 雜湊均與主機原型相符。客體輸出 `P3_PROBE_EXIT=0` 後正常關機，QEMU 離開 0。重試序列日誌 `ubuntu-gcc-retry.log` SHA-256 為 `dd0b2a75bf5ca07ecea354efede8ca048528c45337b441e1c01facbb187683b`。額外的 PNG、JPEG、字型及點陣化行為測試本輪僅在 Windows 執行。

## 證據及後續

原型、鎖定檔、Windows 詳細建置與功能圖、metadata、稽核 JSON、Ubuntu 序列紀錄保存於本機 `target/p3-preflight`。合成 JPEG 由 Windows 影像編碼器產生，只有固定尺寸與顏色，編碼器僅供產生測資。合成 JPEG SHA-256 為 `025f171d6bcc413eb587d24acfea2a84dd3c8a9c402ec77fc81365a66ac445d7`。

歷史圖文混排候選 `D:/projects/pdfword/tests/fixtures/image.pdf` SHA-256 為 `b080dbc3ef1314e73ecf8b10b11912385883fa2913939549f92f8f8bda7d929d`。同目錄 README 佐證它來自專案的合成 HTML，原稿內含 PNG 與 SVG。歷史相容 DOCX 驗收有兩張帶 alpha 的 PNG，並在 Word、Writer 調寬後另存重開。P3 沿用原位置進行本機回歸，素材與內嵌字型的再散布權須依各自來源確認。
