# Stardust Sea PDF

Stardust Sea PDF is a pure-Rust library and command-line tool that renders PDF pages to JPG and converts simple PDFs to editable DOCX files.
It has its own parser and renderer, uses no native PDF library, and forbids `unsafe` code in its own crates.
This is an early version for personal use: APIs may change, and unsupported features are reported as errors instead of being guessed.

## 現況

- 用途：供其他 Rust 專案引用的函式庫，另附命令列程式。
- 早期版本（0.1.0），介面仍可能變動。沒有發佈到 crates.io。
- JPG：可處理多數含文字、向量圖與圖片的 PDF，未支援的項目見下方清單。
- DOCX：適合以文字、線條與表格為主的 PDF。**含圖片的 PDF 目前無法轉換**，漸層、圖樣與需要離屏合成的透明群組也不行。
- ODT 尚未完成。
- 只在 Windows 11 x64（MSVC）建置與測試過。

遇到無法正確處理的內容時會報錯：JPG 略過該頁，DOCX 整份不輸出。錯誤訊息會盡可能指出功能名稱，例如「未嵌入的字型 標楷體」。

## 整合到 Rust 專案

在 `Cargo.toml` 以標籤固定版本：

```toml
[dependencies]
stardust-sea-pdf = { git = "https://github.com/Kaido-MSVC/stardust-sea-pdf", tag = "v0.1.0" }
```

倉庫為私人時，本機的 Git 必須已能存取它。若 Cargo 內建的 Git 無法使用你的登入資訊，在專案的 `.cargo/config.toml` 加上：

```toml
[net]
git-fetch-with-cli = true
```

### 輸出 JPG

逐頁寫入既有的資料夾，檔名為 `photo-001.jpg`、`photo-002.jpg`，依此類推。不覆寫既有檔案。

```rust,no_run
use std::path::Path;
use std::sync::atomic::AtomicBool;
use stardust_sea_pdf::engine::candidate::Dpi;
use stardust_sea_pdf::{jpg::Quality, pages::{self, Options}};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let pdf = std::fs::read("input.pdf")?;
    let options = Options {
        dpi: Dpi::D200,
        quality: Quality::new(90).ok_or("品質為 1 至 100")?,
        ..Options::default()
    };
    let cancel = AtomicBool::new(false);
    let pages = pages::export(
        &pdf,
        Path::new("output"),
        "photo".as_ref(),
        &options,
        &cancel,
        |_, progress| println!("{:.0}%", progress.fraction() * 100.0),
    )?;
    for page in &pages {
        match &page.result {
            Ok(written) => println!("{}", written.path.display()),
            Err(error) => eprintln!("第 {} 頁未輸出：{error}", page.number),
        }
        for warning in &page.warnings {
            eprintln!("第 {} 頁警告：{warning}", page.number);
        }
    }
    Ok(())
}
```

單頁失敗不會使函式回傳錯誤，請檢查每頁的 `result` 與 `warnings`。每處理完一頁會呼叫一次最後的參數，可用於更新進度。

### 轉成 DOCX

```rust,no_run
use std::path::Path;
use std::sync::atomic::AtomicBool;
use stardust_sea_pdf::{convert, output};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let pdf = std::fs::read("input.pdf")?;
    let cancel = AtomicBool::new(false);
    let document = convert::prepare(&pdf, &cancel, |_progress| {})?;
    output::commit_docx(Path::new("output.docx"), &document.pages, document.body_size, &cancel)?;
    for warning in &document.warnings {
        eprintln!("第 {} 頁警告：{warning}", warning.page);
    }
    Ok(())
}
```

任何一頁無法轉換時，整份都不輸出。目標檔案已存在時報錯，不覆寫。

### 取消與錯誤

處理途中可由其他執行緒把 `cancel` 設為 `true` 來取消，函式會回傳 `Error::Cancelled`。已寫出的頁面會保留。

錯誤的型別是 `stardust_sea_pdf::Error`，可區分取消、需要密碼、檔案損壞、未支援、超過上限、檔案已存在與寫入失敗：

```rust
use stardust_sea_pdf::Error;

fn explain(error: &Error) -> String {
    match error {
        Error::Cancelled => "使用者取消".into(),
        Error::Unsupported(problem) if problem.try_installed_fonts => {
            format!("{problem}。可改用電腦上的字型重試")
        }
        // 日後可能增加種類，因此需要這一項。
        other => other.to_string(),
    }
}
```

## 命令列

```text
stardust-sea-pdf --inspect <PDF 路徑>
stardust-sea-pdf --convert <PDF 路徑> <DOCX 路徑>
stardust-sea-pdf --jpg <PDF 路徑> <既有資料夾> [--dpi 144|200|300] [--quality 1-100]
stardust-sea-pdf --render-candidate <PDF 路徑> <既有資料夾> [--dpi 144|200|300]
```

- `--inspect` 檢查結構與內容串流，列出版本與頁數。
- `--jpg` 預設 144 DPI、品質 90。
- `--render-candidate` 輸出 PNG，供驗收比對。
- 任何一頁未能輸出時，結束代碼不是 0。

## 支援範圍

| 項目 | 支援 | 未支援 |
|---|---|---|
| 檔案結構 | 傳統與串流 xref、物件串流、混合與增量更新 | 加密的 PDF、修復損壞的檔案 |
| 字型 | 內嵌的 TrueType、CFF、OpenType、Type 1、Type 3，以及 Identity-H 與 Identity-V | 未嵌入的字型（輸出圖片時）、其他預先定義的 CMap |
| 色彩空間 | Device 系列、ICCBased（只依通道數）、CalGray、CalRGB、Indexed、Separation、DeviceN | Lab |
| 圖片壓縮 | Flate、JPEG、CCITT G3 與 G4、RunLength、ASCII85、ASCIIHex | LZW、JPEG 2000、JBIG2 |
| 圖樣 | 線性與放射漸層、重複圖樣 | 其他類型的漸層 |
| 透明度 | 透明群組、軟遮罩、規格的 16 種混合模式 | 含半透明重疊的 knockout 群組 |
| 其他 | | 選用內容圖層 |

已知限制：

- CMYK 以簡單公式換算，沒有色彩管理，也不模擬疊印。
- 不繪製註解與表單欄位的外觀。
- 很多層整頁半透明群組重疊時會很慢。

完整說明見 [ADR-021](docs/adr/ADR-021.md)。

## 資源上限

超過時報錯，不會無限制使用記憶體或時間。

| 項目 | 上限 |
|---|---:|
| 輸入檔案 | 128 MiB |
| 頁數 | 4,096 |
| 單一串流／整份文件解碼後 | 64 MiB／512 MiB |
| 同時存活的受管緩衝區 | 256 MiB |
| 每頁內容運算子 | 2,000,000 |
| 輸出圖片長邊 | 4,096 像素 |
| 單張圖片 | 3,600 萬像素 |
| 每頁圖片合計 | 2,400 萬像素（縮減後） |
| 單頁 JPG | 64 MiB |

大尺寸頁面用 300 DPI 可能超過長邊上限，請改用較低的 DPI。

## 從原始碼建置

需要 Rust 1.85.0 以上。不需要其他原生函式庫。

```text
git clone https://github.com/Kaido-MSVC/stardust-sea-pdf
cd stardust-sea-pdf
cargo +1.85.0 build --release --locked
cargo +1.85.0 test --workspace --release --locked
```

執行檔位於 `target/release/stardust-sea-pdf.exe`。

## 文件

- [文件索引](docs/README.md)
- 更新紀錄以 Git 提交為準。

## 授權

採用 [MIT 授權](LICENSE)。第三方元件的聲明見 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)。
JPG 輸出部分採用 Independent JPEG Group 的成果。
