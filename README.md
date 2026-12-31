# Stardust Sea PDF

Stardust Sea PDF is a pure-Rust library and command-line tool that renders PDF pages to JPG and converts PDFs to editable DOCX, ODT and Markdown files.
It can also merge, split, reorder and rotate pages, and save an encrypted PDF without encryption when you have the password.
It has its own parser and renderer, uses no native PDF library, and forbids `unsafe` code in its own crates.
This is a release candidate for 1.0, made for personal use: the public API is settled, and content that cannot be read is skipped with a warning instead of being guessed.

## 現況

- 用途：供其他 Rust 專案引用的函式庫，另附命令列程式。
- 1.0 的候選版（1.0.0-rc.1），公開介面已整理完成，由 1.0.0 起遵守語意化版本，見[相容性](#相容性)。沒有發佈到 crates.io。
- 由 0.16 升級時有部分路徑與型別不同，見[升級對照表](docs/upgrading-to-1.0.md)。
- JPG：可處理多數含文字、向量圖與圖片的 PDF，未支援的項目見下方清單。
- 表單與註解：畫出檔案內現有的外觀，包括已填寫的欄位。欄位沒有外觀時依欄位值產生，密碼欄位只顯示遮罩符號。
- DOCX 與 ODT：文字與表格保留為可編輯內容，圖形、漸層與圖表轉成圖片並列為警告。版面只求接近原稿，不保證相同。
- Markdown：供離線閱讀與編輯，只保留文字、結構、表格與圖片，不保留版面。
- 文字：逐字座標、搜尋、選取與反白，包含掃描檔的辨識文字。
- 文件資訊：標題與作者、書籤、連結、頁面標籤與附件。
- 加密的 PDF：可另存為內容相同、沒有加密的 PDF。
- 頁面：合併、分割、刪除、重排、重複與旋轉，不重新壓縮。
- 只在 Windows 11 x64（MSVC）建置與測試過。

檔案的小瑕疵只影響該處，其餘內容照常輸出，有遺漏時會警告。無法讀取的頁面以空白頁保留位置，所有頁面都無法讀取時才報錯。密碼不符、禁止複製（JPG 以外的格式）與超過資源上限的檔案仍會報錯。

## 整合到 Rust 專案

在 `Cargo.toml` 以標籤固定版本。目前是候選版，1.0.0 之前仍可能依試用結果調整：

```toml
[dependencies]
stardust-sea-pdf = { git = "https://github.com/Kaido-MSVC/stardust-sea-pdf", tag = "v1.0.0-rc.1" }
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
use stardust_sea_pdf::Dpi;
use stardust_sea_pdf::pages::{self, Options, Quality};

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

單頁失敗不會使函式回傳錯誤，請檢查每頁的 `result` 與 `warnings`。整份文件的警告列在第一頁。長邊超過 4,096 像素的頁面會改用可輸出的最大 DPI，並警告實際的 DPI。每處理完一頁會呼叫一次最後的參數，可用於更新進度。

### 未嵌入的字型

PDF 沒有內嵌字型時，JPG 預設回報錯誤並指出字型名稱。若要改用電腦上已安裝的字型（找不到相符的字型時，略過這些字並警告）：

```rust
use std::sync::Arc;
use stardust_sea_pdf::InstalledFonts;
use stardust_sea_pdf::pages::Options;

let options = Options {
    installed_fonts: Some(Arc::new(InstalledFonts::system())),
    ..Options::default()
};
```

- 只使用名稱相同的字型，另外接受標準 14 字型與常用中文字型的固定對照。不會挑選相近的字型。
- 每頁的 `substitutions` 列出替代了哪些字型。
- 同一個 `InstalledFonts` 可以給多份文件共用，只掃描一次。
- 結果會隨電腦上的字型而異。只在 Windows 有預設的字型資料夾，其他系統請用 `InstalledFonts::from_folders`。

### 轉成 DOCX、ODT 與 Markdown

版面只分析一次，可以寫成其中任何幾種格式。

```rust,no_run
use std::path::Path;
use std::sync::atomic::AtomicBool;
use stardust_sea_pdf::{convert, output};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let pdf = std::fs::read("input.pdf")?;
    let cancel = AtomicBool::new(false);
    let document = convert::prepare(&pdf, &convert::Options::default(), &cancel, |_progress| {})?;
    output::commit_docx(Path::new("output.docx"), &document, &cancel)?;
    output::commit_odt(Path::new("output.odt"), &document, &cancel)?;
    output::commit_markdown(Path::new("output.md"), &document, &cancel)?;
    for warning in &document.warnings {
        match warning.page {
            None => eprintln!("警告：{warning}"),
            Some(page) => eprintln!("第 {page} 頁警告：{warning}"),
        }
    }
    Ok(())
}
```

- 目標檔案已存在時報錯，不覆寫。無法讀取的頁面以空白頁保留位置並警告，所有頁面都無法讀取或超過資源上限時才不輸出。
- 警告的 `page` 為 `None` 時屬於整份文件，例如檔案結構損壞而重建。
- `document.picture_pages()` 列出整頁改為圖片的頁碼。
- `convert::Options` 可設定圖形轉成圖片的解析度（預設 200 DPI），是否使用已安裝的字型，以及開啟加密檔案的密碼。
- 不寫入檔案時，可用 `output::write_docx`、`output::write_odt` 與 `output::write_markdown` 寫到任何 `Write`。

Markdown 的圖片存到旁邊的「`<檔名>.files`」，例如 `output.files/image-001.png`，搬移檔案時請一起帶走。沒有圖片時不建立資料夾。`.md` 或這個資料夾已存在時報錯，兩者都不改動。自行決定存放位置時，由 `write_markdown` 指定圖片的相對路徑，再以 `output::markdown_pictures` 取得檔名與內容。

### 文字、搜尋與選取

`Reader` 開啟一次後逐頁讀取：

```rust,no_run
use std::sync::atomic::AtomicBool;
use stardust_sea_pdf::reader::Reader;
use stardust_sea_pdf::text::{Options, Query};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let pdf = std::fs::read("input.pdf")?;
let cancel = AtomicBool::new(false);
let mut reader = Reader::open(&pdf, None, &cancel)?;
let page = reader.page_text(1, &Options::default())?;

let query = Query::new("關鍵字")?.whole_words();
for found in page.find(&query) {
    println!("{:?} {}", found.range, found.text);
    for quad in &found.quads {
        // 換算成頁面圖片的像素，請傳入 JPG 的實際寬高。
        let corners = quad.0.map(|corner| page.to_pixels(corner, [1190, 1684]));
        println!("{corners:?}");
    }
}
// 由兩個座標選取文字，單位為 pt，原點在左上角。
if let Some(selected) = page.select([72., 90.], [300., 130.]) {
    println!("{}", selected.text);
}
# Ok(())
# }
```

- 頁碼由 1 起算。範圍是 `PageText::chars` 的索引，每個索引是一個 Unicode 字元，不是位元組或 UTF-16 位置。
- 每個字元有四個角的座標、書寫方向、字級、來源與是否可見。補上的空白與換行以 `Char::is_generated` 分辨。
- 看不見的文字預設包含在內，可以排除：

```rust,no_run
use std::sync::atomic::AtomicBool;
use stardust_sea_pdf::reader::Reader;
use stardust_sea_pdf::PageWarning;
use stardust_sea_pdf::text::{Invisible, Mapping, Options};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let pdf = std::fs::read("input.pdf")?;
let cancel = AtomicBool::new(false);
let mut reader = Reader::open(&pdf, None, &cancel)?;
let options = Options {
    invisible: Invisible::Exclude,
    ..Options::default()
};
let page = reader.page_text(1, &options)?;
let replaced = page.chars().iter().filter(|found| found.source == Mapping::ActualText);
println!("{} 個字來自替代文字", replaced.count());
let warnings: &[PageWarning] = page.warnings();
for warning in warnings.iter().chain(reader.warnings()) {
    eprintln!("警告：{warning}");
}
# Ok(())
# }
```

- 可以反覆讀取同一頁，不會耗用整份文件的解碼總量。
- 搜尋預設不區分大小寫，可以跨行。全形與半形、簡繁、異體字視為不同。全字匹配不限制中日韓文字。
- 未嵌入的字型不必啟用已安裝字型。沒有文字對照的字不猜測，數量見 `PageText::unmapped`。
- 整份輸出成純文字時使用 `output::commit_text` 或 `output::write_text`，每完成一頁回報一次進度。

### 書籤、連結與附件

```rust,no_run
use std::sync::atomic::AtomicBool;
use stardust_sea_pdf::{info::Target, reader::Reader};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let pdf = std::fs::read("input.pdf")?;
let cancel = AtomicBool::new(false);
let mut reader = Reader::open(&pdf, None, &cancel)?;
let info = reader.info()?;
println!("{:?}", info.title);
for bookmark in &info.bookmarks {
    if let Some(Target::Page(place)) = &bookmark.target {
        let title = bookmark.title.as_deref().unwrap_or("沒有標題");
        println!("{title} → 第 {} 頁 {:?}", place.page, place.y);
    }
}
for file in &info.attachments {
    // 最多 10 MiB。檔名不可直接當作路徑。
    let bytes = reader.read_attachment(file, 10 << 20)?;
    let name = file.name.as_deref().unwrap_or("沒有名稱");
    println!("{name:?} {}", bytes.len());
}
let links = reader.links(1)?.links;
println!("{}", links.len());
# Ok(())
# }
```

- 位置是左上原點、單位 pt 的顯示座標，與文字相同。
- `GoToR`、`Launch`、`JavaScript` 等動作不執行，只列出種類。
- 附件的檔名原樣回傳，可能含有路徑或控制字元。不提供自動存檔。
- 禁止複製的檔案仍可取得標題、書籤、連結、頁面標籤與附件清單，文字與附件的內容則為 `Error::CopyingProhibited`。

規則見 [ADR-033](docs/adr/ADR-033.md)。

### 取消與錯誤

處理途中可由其他執行緒把 `cancel` 設為 `true` 來取消，函式會回傳 `Error::Cancelled`。已寫出的頁面會保留。

錯誤的型別是 `stardust_sea_pdf::Error`，可區分取消、需要密碼、密碼不正確、尚不支援的加密方式、禁止複製內容、沒有加密、設有限制而需要密碼、檔案損壞、未支援、超過上限、檔案已存在與寫入失敗：

```rust
use stardust_sea_pdf::Error;

fn explain(error: &Error) -> String {
    match error {
        Error::Cancelled => "使用者取消".into(),
        Error::PasswordRequired => "請輸入密碼".into(),
        Error::IncorrectPassword => "密碼不正確，請重新輸入".into(),
        Error::CopyingProhibited => "檔案禁止複製內容，只能輸出 JPG".into(),
        Error::Unsupported(problem) if problem.try_installed_fonts => {
            format!("{problem}。可改用電腦上的字型重試")
        }
        // 日後可能增加種類，因此需要這一項。
        other => other.to_string(),
    }
}
```

### 加密的 PDF

不需密碼即可開啟的檔案會自動解密，不必另外設定。

| 檔案 | JPG | DOCX、ODT 與 Markdown |
|---|---|---|
| RC4（40 至 128 位元）、AES-128 或 AES-256（R5、R6），不需密碼 | 輸出 | 輸出 |
| 同上，但權限設定禁止複製內容 | 輸出並警告 | `Error::CopyingProhibited` |
| 需要密碼，已輸入正確的擁有者密碼 | 輸出 | 輸出 |
| 需要密碼，已輸入正確的使用者密碼 | 輸出，設有限制時警告 | 輸出，設有限制時警告 |
| 需要密碼，沒有輸入 | `Error::PasswordRequired` | `Error::PasswordRequired` |
| 需要密碼，輸入的不正確 | `Error::IncorrectPassword` | `Error::IncorrectPassword` |
| 公開金鑰加密與自訂的安全處理程式 | `Error::UnsupportedEncryption` | `Error::UnsupportedEncryption` |
| 已加密且交叉引用損壞 | `Error::Damaged` | `Error::Damaged` |

AES-256 檔案的權限會與加密的副本（`Perms`）核對。兩者不一致時採較嚴格的設定，並附上 `PageWarningCause::PermissionsMismatch` 警告。

輸入密碼：

```rust,no_run
use std::sync::atomic::AtomicBool;
use stardust_sea_pdf::{Password, convert::{self, Options}};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let pdf = std::fs::read("input.pdf")?;
let options = Options {
    password: Some(Password::new("使用者輸入的密碼")?),
    ..Options::default()
};
let document = convert::prepare(&pdf, &options, &AtomicBool::new(false), |_| {})?;
# Ok(())
# }
```

- 擁有者密碼與使用者密碼都可以。`pages::Options` 也有相同的欄位。
- 本軟體信任輸入正確密碼的人。以使用者密碼開啟而檔案設有限制時，仍會輸出並警告「此檔案設有使用限制，請確認你有權使用其內容」，請把警告顯示給使用者。
- 不需密碼就能開啟、但禁止複製的檔案，只有輸入正確的擁有者密碼才能轉成 DOCX、ODT 與 Markdown。沒有略過權限的選項。
- `Password` 不會在 `Debug`、錯誤或警告中顯示內容。長度上限為 1,024 位元組。

規則與理由見 [ADR-030](docs/adr/ADR-030.md)。

### 輸出解密後的 PDF

另存為內容相同、沒有加密的 PDF。串流只解密，不重新壓縮。

```rust,no_run
use std::path::Path;
use std::sync::atomic::AtomicBool;
use stardust_sea_pdf::{Password, output};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let pdf = std::fs::read("input.pdf")?;
let password = Password::new("使用者輸入的密碼")?;
let cancel = AtomicBool::new(false);
let target = Path::new("output.pdf");
let warnings = output::commit_decrypted(target, &pdf, Some(&password), &cancel, |_progress| {})?;
for warning in warnings {
    eprintln!("警告：{warning}");
}
# Ok(())
# }
```

| 開啟方式 | 結果 |
|---|---|
| 正確的擁有者密碼 | 輸出 |
| 正確的使用者密碼 | 輸出，設有限制時警告輸出檔不再有原本的限制 |
| 不需密碼，沒有任何限制 | 輸出 |
| 不需密碼，但設有任何一項限制，或輸入的密碼不正確 | `Error::RestrictionsNeedPassword` |
| 檔案沒有加密 | `Error::NotEncrypted` |

- 不覆寫既有檔案。失敗或取消時不留下任何檔案。
- 含數位簽章時照常輸出並警告簽章會失效。
- 只保留目前版本可到達的內容，不保留增量更新的舊版本。任何一個可到達的物件無法讀取時整份失敗，不會默默遺漏。
- 寫到任何 `Write` 時使用 `output::write_decrypted`。規則見 [ADR-031](docs/adr/ADR-031.md)。

### 合併、分割與重排頁面

用一份頁面清單描述輸出，每一項是來源、頁碼與額外的旋轉角度。合併、分割、刪除、重排與重複頁面都由它組成：

```rust,no_run
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use stardust_sea_pdf::edit::{self, Rotation, Source, Sources};
use stardust_sea_pdf::output;

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let cancel = AtomicBool::new(false);

// 合併。加密的檔案以 `with_password` 指定密碼。
let files = vec![Source::from_path("a.pdf"), Source::from_path("b.pdf")];
let mut sources = Sources::open(files, &cancel)?;
let pages = sources.all_pages();
let warnings = output::commit_pages(Path::new("merged.pdf"), &mut sources, &pages, |_progress| {})?;
for warning in warnings {
    let name = sources.name(warning.source).unwrap_or("".as_ref());
    eprintln!("{}：{warning}", name.display());
}

// 刪除第 2 頁，並將第 3 頁起順時針旋轉 90 度。
let mut sources = Sources::open(vec![Source::from_path("a.pdf")], &cancel)?;
let mut pages = edit::without_pages(sources.pages(0), 0, &[2]);
let turned = edit::parse_pages("3-", sources.page_count(0).unwrap_or(0))?;
edit::rotate_pages(&mut pages, 0, &turned, Rotation::R90);
output::commit_pages(Path::new("edited.pdf"), &mut sources, &pages, |_| {})?;

// 每 10 頁一份。任何一份失敗時，刪除這次已建立的檔案。
let parts = edit::split_every(sources.pages(0), 10).into_iter().enumerate();
let parts: Vec<_> = parts
    .map(|(index, pages)| (PathBuf::from(format!("part-{:03}.pdf", index + 1)), pages))
    .collect();
output::commit_parts(&mut sources, &parts, |_| {})?;
# Ok(())
# }
```

- 頁面內容、字型與圖片原樣複製，不重新壓縮。同一來源共用的字型與圖片只寫一次，沒有用到的頁面內容不會帶入。
- 書籤、內部連結與具名目的地隨頁面更新，目標不在輸出中時移除。同名的目的地與表單欄位改名，不會互相連動。
- 頁面標籤、圖層與附件保留或合併。標題與作者採用第一個來源。
- 移除 JavaScript、自動執行的動作、XFA 與簽章值。標記結構只在頁面沒有增減與重排時保留。
- 沒有保留的內容都會回傳 `edit::Warning`，請顯示給使用者。
- 權限的規則與「輸出解密後的 PDF」相同，合併時逐一檢查每個來源，錯誤以 `Error::Source` 指出是哪一個檔案。輸出一律不加密。
- 需要由物件重建的損壞檔案無法確認內容完整，因此拒絕。
- `without_pages` 與 `rotate_pages` 的第二個參數是來源的索引，只影響該來源的頁面。
- 以路徑指定的檔案在 `Sources::open` 之後被修改或替換時，寫出會失敗，並以 `Error::Source` 內的 `Error::SourceChanged` 指出是哪一個檔案，請重新開啟。能偵測的範圍見 ADR-034 第 8 節。
- 不修改來源，也不覆寫既有檔案。以路徑指定的來源用到時才讀入，合併時同時只有一個在記憶體。寫到任何 `Write` 時使用 `output::write_pages`。

逐項的規則見 [ADR-034](docs/adr/ADR-034.md)。

## 命令列

```text
stardust-sea-pdf --inspect <PDF 路徑> [--password-stdin]
stardust-sea-pdf --convert <PDF 路徑> <DOCX 路徑> [--dpi 144|200|300] [--system-fonts] [--password-stdin]
stardust-sea-pdf --odt <PDF 路徑> <ODT 路徑> [--dpi 144|200|300] [--system-fonts] [--password-stdin]
stardust-sea-pdf --markdown <PDF 路徑> <MD 路徑> [--dpi 144|200|300] [--system-fonts] [--password-stdin]
stardust-sea-pdf --jpg <PDF 路徑> <既有資料夾> [--dpi 144|200|300] [--quality 1-100] [--system-fonts] [--password-stdin]
stardust-sea-pdf --render-candidate <PDF 路徑> <既有資料夾> [--dpi 144|200|300] [--system-fonts] [--password-stdin]
stardust-sea-pdf --text <PDF 路徑> <TXT 路徑> [--password-stdin]
stardust-sea-pdf --info <PDF 路徑> [--password-stdin]
stardust-sea-pdf --decrypt <PDF 路徑> <輸出 PDF 路徑> [--password-stdin]
stardust-sea-pdf --merge <PDF 路徑> <PDF 路徑>... <輸出 PDF 路徑> [--password-stdin]
stardust-sea-pdf --split <PDF 路徑> <既有資料夾> [--every 頁數 | --ranges 頁碼/頁碼/...] [--password-stdin]
stardust-sea-pdf --pages <PDF 路徑> <輸出 PDF 路徑> <頁碼> [--delete] [--password-stdin]
stardust-sea-pdf --rotate <PDF 路徑> <輸出 PDF 路徑> <90|180|270> [--pages 頁碼] [--password-stdin]
```

- `--inspect` 檢查結構與內容串流，列出版本與頁數。
- `--convert`、`--odt` 與 `--markdown` 的 `--dpi` 只影響由圖形轉成的圖片，預設 200。
- `--jpg` 預設 144 DPI、品質 90。
- `--render-candidate` 輸出 PNG，供驗收比對。
- `--text` 輸出 UTF-8 純文字，包含看不見的文字，頁與頁之間空一行。不覆寫既有檔案。
- `--info` 列出標題與作者、書籤、頁面標籤與附件。
- `--decrypt` 輸出沒有加密的 PDF。
- `--merge` 依序合併。使用 `--password-stdin` 時，標準輸入每行對應一個 PDF，沒有密碼的留空行。
- `--split` 預設每頁一份，檔名為 `<原檔名>-001.pdf`。
- `--pages` 依列出的順序輸出頁面，因此可以選取、重排與重複。加上 `--delete` 則刪除列出的頁面。
- `--rotate` 順時針旋轉，與原有的角度相加，預設所有頁面。
- 頁碼寫成 `1-3,5,8-` 的形式。`8-` 表示到最後一頁，`3-1` 表示反向。
- `--password-stdin` 由標準輸入讀取一行 UTF-8 文字作為密碼，前後空白會保留。
- `--system-fonts` 以已安裝的同名字型繪製未嵌入的字型，並列出替代的字型，合成粗體與合成斜體另外標示。預設關閉。
- 每頁的警告會列在結果中，例如沒有畫出的表單欄位。警告不影響結束代碼。
- 任何一頁未能輸出時，結束代碼不是 0。

在 PowerShell 7 輸入密碼：

```powershell
Read-Host '密碼' -MaskInput | & $ssp --markdown 輸入.pdf 輸出.md --password-stdin
```

`$ssp` 是執行檔的路徑。不提供把密碼寫在參數裡的選項，因為參數會留在命令記錄與行程清單。

## 支援範圍

| 項目 | 支援 | 未支援 |
|---|---|---|
| 檔案結構 | 傳統與串流 xref、物件串流、混合與增量更新。交叉引用損壞時由物件重建一次並警告。常見的瑕疵只略過該處，不存在的頁面物件不算頁面 | 所有頁面都損壞的檔案 |
| 加密 | RC4（40 至 128 位元）、AES-128 與 AES-256（R5、R6），可輸入密碼，也可輸出解密後的 PDF | 公開金鑰加密、自訂的安全處理程式 |
| 字型 | 內嵌的 TrueType、CFF、OpenType、Type 1、Type 3，ISO 32000-1 表 118 的 CMap 與內嵌的 CMap。未嵌入的字型可選用已安裝的字型，沒有粗體或斜體時由一般字型合成 | 無法得知文字的未嵌入字型、未嵌入的直排字型、表 118 以外的 CMap |
| 色彩空間 | Device 系列、ICCBased（只依通道數）、CalGray、CalRGB、Indexed、Separation、DeviceN、Lab | |
| 圖片壓縮 | Flate、LZW、JPEG、CCITT G3 與 G4、JBIG2、JPEG 2000、RunLength、ASCII85、ASCIIHex | JPEG 2000 的高通量編碼、第 2 部分延伸與超過 16 位元的樣本，JBIG2 的 12 個 AT 像素範本與色彩延伸（保留空白的位置並警告） |
| 圖樣 | 類型 1 至 7 的漸層、重複圖樣 | 漸層圖樣的 `ExtGState`（略過並警告） |
| 透明度 | 透明群組、軟遮罩、規格的 16 種混合模式 | 含半透明重疊的 knockout 群組（以一般疊加表示並警告） |
| 表單與註解 | 檔案內現有的外觀，含核取方塊與單選鈕的狀態、印章、螢光筆、手繪與文字框。沒有外觀或外觀過期的文字、核取、單選、下拉與清單欄位由欄位值產生 | 按下式按鈕、簽章與其他註解缺少的外觀（列為警告）、填寫、JavaScript 與自動計算 |
| 圖層 | 依文件預設設定顯示，含基本的圖層組合 | `VE` 運算式（一律顯示並警告）、依列印或螢幕自動切換 |
| 文字 | 逐字座標、搜尋、選取與反白，含直排、旋轉與看不見的文字 | 跨頁搜尋、模糊比對、由右到左文字的重排 |
| 頁面操作 | 合併、分割、刪除、重排、重複、旋轉，連同書籤、連結、表單、圖層、頁面標籤與附件 | 由物件重建的檔案、合併標記結構、輸出加密的檔案 |
| 文件資訊 | Info 與 XMP、書籤、目的地、連結、頁面標籤、附件 | 執行動作、`AF` 關聯檔案、文件集 |

DOCX 與 ODT 的內容：

| 項目 | 可編輯 | 以圖片表達或未支援 |
|---|---|---|
| 文字 | 段落、標題、清單、對齊、縮排、字級、顏色、粗斜體、底線、刪除線、底色、超連結 | 沒有 Unicode 對照的字形、做成單一字形的標誌 |
| 表格 | 有框線的表格，含合併儲存格、底色與跨頁延續 | 沒有框線的表格以定位點排列 |
| 版面 | 頁面大小與方向、頁首、頁尾、頁碼 | 側欄放在固定位置的可編輯文字框，一般多欄依閱讀順序接成單欄 |
| 圖片 | 保留位置、旋轉與透明度，相同圖片只存一份 | |
| 圖形 | 圖表內的短文字 | 向量圖、漸層、圖樣、透明群組、註解圖形 |

Markdown 的內容（CommonMark 加上 GFM 表格）：

| 項目 | 輸出 | 省略或限制 |
|---|---|---|
| 文字 | 標題、段落、清單、連結、粗體、斜體、刪除線，底線與上下標使用 HTML 標籤 | 顏色、字級、字型、對齊、縮排 |
| 表格 | 簡單的表格用 GFM 語法，有合併儲存格、圖片或一格多段時用 HTML | 沒有框線的表格不會變成表格，欄位以全形空白分開 |
| 圖片 | 存成 PNG 或 JPG，相同圖片只存一份。文字之間的圖片以 `<img>` 指定原稿的寬度 | 掃描檔只有圖片，沒有文字 |
| 版面 | 側欄與固定位置的圖片插在最接近的段落之間 | 頁首、頁尾、頁碼與分頁 |

已知限制：

- CMYK 以簡單公式換算，沒有色彩管理，也不模擬疊印。
- 產生的欄位外觀需要字型。沒有加上 `--system-fonts` 而檔案沒有嵌入字型時，圖片只有邊框、底色與核取符號，並警告缺少字形。DOCX、ODT 與 Markdown 仍有文字。
- DOCX 與 ODT 記錄原本的字型名稱，不內嵌字型。電腦上沒有該字型時，換行與頁數可能改變。
- 表單中上下並排的選項會接成一行，內容與順序不變，位置會不同。
- 重建的檔案可能缺少內容，請與原稿核對。只有字型或圖片的位移錯誤、頁面結構仍可讀取時不會重建，這些字型或圖片會略過並警告。
- 有失真的 8 位元 JPEG 2000 圖片，在 DOCX、ODT 與 Markdown 內改存為品質 90 的 JPEG，會多一次輕微的失真。無失真、有透明度、1 位元或使用調色盤的圖片維持 PNG。
- 圖片合計超過 512 MiB 的文件不能轉成 DOCX、ODT 或 Markdown。由前面的頁面估計放不下時會提早回報，請先分割 PDF。
- 頁面長邊超過 2,048 pt 時，JPG 低於 144 DPI。`--render-candidate` 的 PNG 不降低解析度，仍會報錯。
- 齊右的窄欄字距拉得很開時，該行可能被當成以定位點分開的欄位，段落因此切開。
- 段落之間沒有間距與縮排，而且上一段的末行接近寫滿時，可能與下一段合併。
- 手動換行後才接說明的清單項目可能自成一段。
- 跨頁的儲存格只在能確定文字未完時才合併成一列，否則維持兩列。
- 密碼不做 SASLprep 正規化。以 Big5 等編碼加密的 RC4 與 AES-128 檔案可能無法以密碼開啟。
- 側欄依文字的位置判斷，不明確時仍與正文接成單欄。側欄內不建立標題與清單格式。
- 掃描的 PDF 轉換後只會得到圖片。本軟體不做文字辨識，檔案原有的辨識文字可由文字 API 或 `--text` 取得。
- 很多層整頁半透明群組重疊時會很慢。

完整說明見 [ADR-021](docs/adr/ADR-021.md)、[ADR-022](docs/adr/ADR-022.md)、[ADR-023](docs/adr/ADR-023.md)、[ADR-024](docs/adr/ADR-024.md)、[ADR-025](docs/adr/ADR-025.md)、[ADR-026](docs/adr/ADR-026.md)、[ADR-027](docs/adr/ADR-027.md)、[ADR-028](docs/adr/ADR-028.md)、[ADR-029](docs/adr/ADR-029.md)、[ADR-030](docs/adr/ADR-030.md)、[ADR-031](docs/adr/ADR-031.md)、[ADR-032](docs/adr/ADR-032.md)、[ADR-033](docs/adr/ADR-033.md) 與 [ADR-034](docs/adr/ADR-034.md)。

## 資源上限

超過時報錯並指出項目，不會無限制使用記憶體或時間。300 頁、約 250 MB 的彩色掃描檔轉成 DOCX 時，峰值記憶體約 540 MiB。

| 項目 | 上限 |
|---|---:|
| 輸入檔案 | 512 MiB |
| 頁數 | 4,096 |
| 單一串流／一頁解碼後 | 128 MiB／512 MiB |
| 整份文件解碼後的總量 | 4 GiB 加檔案大小的 1,024 倍，最多 128 GiB |
| 同時存活的受管緩衝區 | 256 MiB |
| 每頁內容運算子 | 2,000,000 |
| 輸出圖片長邊 | 4,096 像素 |
| 單張圖片 | 3,600 萬像素，長邊超過 4,096 時縮小解碼 |
| 一頁的 JBIG2 工作量 | 約 5.3 億像素 |
| 一頁的 JPEG 2000 工作量 | 約 21 億個係數（各編碼階段合計） |
| 圖形狀態與標記內容的巢狀 | 各 65,536 層 |
| 每頁圖片合計 | 2,400 萬像素（縮減後） |
| 單頁 JPG | 64 MiB |
| DOCX、ODT 或 Markdown 的圖片合計 | 512 MiB |
| DOCX、ODT 或 Markdown 的文字 | 300 萬字 |
| DOCX 或 ODT 檔案，以及其中的 XML 原文 | 各 512 MiB |
| Markdown 與圖片合計 | 512 MiB |
| 解密後的 PDF | 1 GiB |
| 頁面操作的來源／輸出 | 1,024 個／4,096 頁、2 GiB |
| 單一已安裝的字型檔 | 48 MiB |
| 附件的內容 | 128 MiB |
| 書籤 | 65,536 個，64 層 |

大尺寸頁面用 300 DPI 可能超過長邊上限，JPG 會自動降低該頁的 DPI 並警告。

## 相容性

由 1.0.0 起遵守語意化版本，1.x 不移除或改變已公開的項目。以下不在承諾範圍：

- `stardust-sea-pdf-engine`，以及標示 `doc(hidden)` 的項目，包括 `Options` 的 `__more`。
- 錯誤、警告與 `Debug` 的文字。請以變體與欄位判斷。
- 輸出檔的位元組內容，以及版面、顏色與文字的判定結果。改善會列在版本說明。
- 資源上限的數值。只會在次版本調整。
- 命令列的輸出文字。選項的名稱與意義則會維持。
- 為修正安全問題或明顯違反規格的行為所做的改變。

標示 `non_exhaustive` 的型別與變體可能在次版本增加內容，比對時請保留 `_` 與 `..`。`Options` 請以 `..Options::default()` 建立。

最低版本是 Rust 1.85。修訂版本（1.x.y）不提高，次版本可以提高到已發布至少 6 個月的版本，並列在版本說明。提高最低版本不視為破壞性改動。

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
- [由 0.16 升級到 1.0](docs/upgrading-to-1.0.md)
- 更新紀錄以 Git 提交為準。

## 授權

採用 [MIT 授權](LICENSE)。第三方元件的聲明見 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)。
JPG 輸出部分採用 Independent JPEG Group 的成果。
