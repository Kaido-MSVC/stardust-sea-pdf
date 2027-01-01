# 由 0.16 升級到 1.0

1.0 整理並固定公開介面。除了原本因描邊超過工作量上限而無法輸出的內容（見 [ADR-038](adr/ADR-038.md)），輸出與 0.16.0 相同，不需要重新驗收轉換結果。理由見 [ADR-036](adr/ADR-036.md)，完整的介面見 [public-api.txt](public-api.txt)。

相依套件的寫法不變，只需要把標籤換成 `v1.0.0`。由候選版 `v1.0.0-rc.1` 或 `v1.0.0-rc.2` 升級時不必修改程式。相容性承諾由 1.0.0 起生效，範圍見 [README](../README.md#相容性)。`engine` 路徑已移除，所有型別都由 `stardust_sea_pdf` 取得。

## 路徑與名稱

| 0.16 | 1.0 |
|---|---|
| `engine::candidate::Dpi` | `Dpi` |
| `engine::InstalledFonts` | `InstalledFonts` |
| `engine::FontSubstitution` | `pages::FontSubstitution` |
| `engine::content::Warning`、`text::PageWarning` | `PageWarning` |
| `engine::content::WarningCause`、`text::PageWarningCause` | `PageWarningCause` |
| `engine::content::AnnotationKind`、`text::AnnotationKind` | `AnnotationKind` |
| `jpg::Quality` | `pages::Quality` |
| `model::Picture`、`model::PictureFormat` | `output::Picture`、`output::PictureFormat` |
| `convert::WarningCause::Rebuilt` | `convert::WarningCause::Document`，包含所有屬於整份文件的警告 |
| `edit::EditWarning` | `edit::WarningCause` |
| `info::Cause`、`info::Part` | `info::WarningCause`、`info::WarningPart` |

索引是否重建過，仍由 `PageWarningCause::Rebuilt` 判斷。

## 型別與參數

| 項目 | 0.16 | 1.0 |
|---|---|---|
| `convert::Warning::page` | `usize`，0 代表整份文件 | `Option<usize>`，`None` 代表整份文件 |
| `write_docx`、`write_odt`、`write_markdown` 的錯誤 | `io::Error` | `Error` |
| `write_text`、`commit_text` | | 最後多一個 `on_progress`，不需要時傳入 `\|_\| {}` |
| `Error::Write` 的 `path` | `PathBuf`，`write_*` 失敗時是空的 | `Option<PathBuf>`，`write_*` 失敗時為 `None` |
| `PageWarning::kind` | `AnnotationKind`，與註解無關時是 `Other` | `Option<AnnotationKind>`，與註解無關時為 `None` |
| `PageWarning::count` | `usize`，沒有數量時是 1 | `Option<usize>`，沒有數量時為 `None` |
| `info::Bookmark::title`、`info::Attachment::name` | `String`，沒有時是空的 | `Option<String>` |
| `edit::Sources::name`、`page_count` | 沒有這個來源時是空的路徑與 0 | `Option<&Path>`、`Option<usize>` |
| `Dpi::ALL` | `[Dpi; 3]` | `&'static [Dpi]` |
| `PageWarningCause::is_annotation`、`is_document_wide` | 傳入值 | 傳入參考 |
| `PageItem`、`edit::Warning`、`edit::WarningCause`、`info::Warning`、`info::WarningCause`、`info::Destination`、`info::View`、`info::ActionKind`、`PageWarningCause`、`DecryptWarning` | 有 `Copy` | 沒有，需要時使用 `clone` |

`write_docx`、`write_odt` 與 `write_markdown` 的錯誤分類：

| 0.16 的 `io::ErrorKind` | 1.0 |
|---|---|
| `Interrupted` | `Error::Cancelled` |
| `InvalidData` | `Error::Unsupported` |
| `FileTooLarge` | `Error::LimitExceeded` |
| 其他 | `Error::Write`，原本的錯誤在 `source` |

## 比對與建立

- 新增 `non_exhaustive` 的型別：`Mapping`、`Invisible`、`Picture`、`PictureFormat`、`PasswordTooLong`、`QueryTooLong`。比對時需要 `_`。
- 具名欄位的變體也不能列出所有欄位，要寫成 `Error::Write { source, .. }` 或 `WarningCause::Redrawn { count, .. }`。
- 上面這些變體不能由外部建立，例如 `WarningCause::UnmappedText { count }`。程式自己的警告請用自己的型別。
- 三個 `Options` 一律以 `..Options::default()` 結尾。

## 移除的項目

| 項目 | 替代 |
|---|---|
| `engine` | 上面的新路徑 |
| `model` 與 `Prepared` 的 `pages`、`body_size` | 每頁的非空白字數與圖片數由 `Prepared::summaries` 取得，邏輯與 pdfword 原本的統計相同。版面的細節不再公開 |
| `Prepared::pictures` | `output::markdown_pictures` |
| `engine::document::PdfDocument::blank_scene` | `Reader::unread_page_warnings` 提供無法讀取的頁面的警告 |
| `From<engine::document::ReadError> for Error` | 不再需要。主套件的函式都回傳 `Error` |
| `edit::read_pdf` | `std::fs::read`，或以 `Source::from_path` 開啟 |
| `output::commit` | 沒有。這是與 PDF 無關的寫檔工具 |
| `jpg::write`、`extract`、`layout`、`raw_page` | 沒有。請使用 `pages::export`、`convert::prepare` 與 `Reader` |
| `pages::render`，以及 `Written` 的 `blanks`、`work`、`parse_time`、`render_time`、`write_time` | 仍可編譯，但只供命令列使用，不保證相容 |

## 行為的變化

- 磁碟不支援硬連結時（例如 exFAT 與 FAT32），`commit_*` 與 `pages::export` 改為建立新檔再複製內容，以前會失敗。同樣不會覆寫，差別見 `output` 模組的說明。
- 讀寫檔案失敗與版面無法轉換的訊息改為中文。請以變體判斷，不要比對文字。

## pdfword 2.3.0 試改的結果

在暫存的副本中，由 v0.14.0 直接改到這個版本，編譯與測試都通過，而且沒有使用任何引擎路徑。實際修改的每一處：

| 檔案 | 修改 |
|---|---|
| `Cargo.toml` | 相依套件的來源 |
| `src/stardust.rs` 的匯入 | `engine::InstalledFonts` 改為 `InstalledFonts`，`engine::content::WarningCause` 改為 `PageWarningCause`，移除 `model` |
| `src/stardust.rs` 的 `convert`、`write_temp` | 寫出的閉包由 `io::Result<()>` 改為 `Result<(), Error>` |
| `src/stardust.rs` 的 `write_error` | 拆成兩個：引擎回傳的 `Error`（`Unsupported` 是無法表示的內容，`Write` 取 `source`），以及 pdfword 自己寫檔時的 `io::Error` |
| `src/stardust.rs` 的 `diagnostic`、`blank_images` | 頁碼改為 `Option<usize>`。`PageWarning::count` 已經是 `Option`，不再包一層 `Some` |
| `src/stardust.rs` 的 `is_rebuilt`、`is_incomplete` | `WarningCause::Rebuilt` 改為 `WarningCause::Document` |
| `src/stardust.rs` 的 `outcome`、`nearly_empty` | 改用 `Prepared::summaries`，刪除走訪版面的 8 個函式 |
| `src/stardust.rs` 的測試 | 外部不能再建立 `Prepared` 與版面。計算側欄文字與圖片的 2 個測試移到本專案，另外以數字測試 `nearly_empty`。外部也不能建立 `Error::Unsupported` 與 `Error::Write`，寫入失敗的測試改用 pdfword 自己的錯誤，「無法表示為 DOCX」等訊息因此不再有單元測試 |
| `src/markdown.rs` | `write_error` 的參數。測試的寫出閉包改用 `write_temp_with` |
| `src/text.rs` 的 `extract` | 移除 `PdfDocument` 與 `Limits`，改用 `Reader::unread_page_warnings` |
| `src/text.rs` 的 `Flaw` | 警告的型別改為 `PageWarning`，頁碼改為 `Option<usize>`。`WarningCause::UnmappedText` 不能由外部建立，因此 `cause` 改為 `Option`，以 `None` 表示 |
| `tests/txt.rs` | `write_text` 多傳入 `\|_\| {}`，頁碼的 `0` 改為 `None` |

`src/text.rs` 仍自己逐頁讀取，因為它需要字數。只需要進度時，可以直接改用 `write_text`。

由 0.14 直接升級時，0.15 與 0.16 的行為變化見 [HANDOFF.md](../HANDOFF.md)。
