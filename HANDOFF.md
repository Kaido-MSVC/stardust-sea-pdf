# 交接紀錄

2027-01-01，版本 1.0.0。P3 階段的舊紀錄在 [docs/history/HANDOFF.md](docs/history/HANDOFF.md)，內容已不反映現況。

## 目前狀態

- PDF 可轉成 JPG、PNG、結構 DOCX、ODT 與 Markdown。架構與判定規則見 [ADR-023](docs/adr/ADR-023.md)，加密檔案見 [ADR-024](docs/adr/ADR-024.md) 與 [ADR-027](docs/adr/ADR-027.md)，不標準的檔案見 [ADR-025](docs/adr/ADR-025.md)，JBIG2 與圖片上限見 [ADR-026](docs/adr/ADR-026.md)，JPEG 2000 見 [ADR-028](docs/adr/ADR-028.md)，Markdown 見 [ADR-029](docs/adr/ADR-029.md)，輸入密碼、清單續行與跨頁儲存格見 [ADR-030](docs/adr/ADR-030.md)，輸出解密後的 PDF 見 [ADR-031](docs/adr/ADR-031.md)，CMap 與合成粗體見 [ADR-032](docs/adr/ADR-032.md)，文字 API 與文件資訊見 [ADR-033](docs/adr/ADR-033.md)，頁面操作見 [ADR-034](docs/adr/ADR-034.md)，其餘漸層、合成斜體與表單外觀見 [ADR-035](docs/adr/ADR-035.md)，1.0 的公開介面見 [ADR-036](docs/adr/ADR-036.md)，工作量上限見 [ADR-038](docs/adr/ADR-038.md)，支援範圍見 [README](README.md)。
- 純 Rust，MSRV 1.85.0，`forbid(unsafe_code)`，不新增相依套件，不修改 `vendor`。
- 標籤 v0.1.0 至 v0.16.0，候選版 v1.0.0-rc.1 與 v1.0.0-rc.2，以及 v1.0.0 已公開，不可移動。沒有建立 GitHub Release。

## 1.0.0 的變更

程式邏輯與公開介面都和 1.0.0-rc.2 相同，只更改版本與文件。pdfword 只需要把標籤換成 `v1.0.0`。

- 相容性承諾由這一版起生效，1.x 不移除或改變已公開的項目，範圍見 [README](README.md#相容性)。
- 下方「發布 1.0.0 的條件」都已符合：pdfword 已換用 1.0.0-rc.2，使用者試用沒有問題，`docs/public-api.txt` 與 `v1.0.0-rc.1` 相同。

## 1.0.0-rc.2 的變更

公開介面與 1.0.0-rc.1 相同，只需要更換標籤。範圍與量測見 [ADR-038](docs/adr/ADR-038.md)。

- 12 pt 文字加 6 pt 描邊、小圓配粗線、手繪筆跡配粗線等內容，原本會超過工作量上限，整頁不輸出，DOCX 則遺失圖形。現在超過上限的部分改以取樣重算，可以輸出。
- 一頁 50 個加外框的標籤，300 DPI 約 2.2 秒。
- 原本能輸出的檔案不受影響，27 份測試檔的輸出、訊息與結束代碼相同。
- 原本約 0.5 秒就因超限失敗的頁面，內容仍然過多時可能要 3 至 5 秒才失敗，DOCX 約為兩倍。最差情況的時間沒有增加。

## 1.0.0-rc.1 的變更

只整理公開介面，輸出與 0.16.0 逐位元組相同。範圍與理由見 [ADR-036](docs/adr/ADR-036.md)，使用者要修改的地方見[升級對照表](docs/upgrading-to-1.0.md)。

- 使用者只需要主套件。引擎的型別由主套件重新匯出，`engine` 路徑、版面模型 `model` 與內部模組都不再公開。
- 命令列程式需要而不屬於介面的項目標示 `doc(hidden)`。
- 磁碟不支援硬連結時，改為建立新檔再複製內容，仍不覆寫。

### 發布 1.0.0 的條件

1. pdfword 換用候選版，依對照表修改。
2. 使用者以換用後的 pdfword 試用，沒有問題。
3. 期間沒有再改變公開介面，也就是 `docs/public-api.txt` 與 `v1.0.0-rc.1` 相同。1.0.0-rc.2 符合這一項。

需要改變公開介面時，另外發布下一個候選版，重新試用。

### 公開介面的清單

[docs/public-api.txt](docs/public-api.txt) 列出主套件的所有公開項目，包含重新匯出的引擎型別、欄位、方法、特徵與 `non_exhaustive`。發布前先比對：

```text
python -X utf8 scripts/api/public.py
```

- 沒有改變時顯示「公開介面沒有改變」。有差異時列出內容，結束代碼為 1。
- 1.x 只能新增。確認差異符合預期後，以 `--write` 更新清單，並在 `tests/public_api.rs` 使用新增的項目，否則測試會失敗。
- 需要 nightly 工具鏈與 Python 3.10 以上，不需要其他工具。它使用 rustdoc 的 JSON 輸出，格式仍不穩定，更換 nightly 後腳本可能要調整。這次使用的是 `rustc 1.102.0-nightly (781473635 2026-12-17)`，格式版本 61。
- 不更換程式而只更換 nightly 時，先確認清單沒有改變，再開始修改介面。

## 0.16.0 的變更

補齊類型 1、4、5、6、7 的漸層，已安裝字型沒有斜體時合成斜體，並由欄位值產生缺少或過期的表單外觀。規則與比較結果見 [ADR-035](docs/adr/ADR-035.md)。

27 份測試檔的 996 個輸出與 0.15.0 逐位元組相同，時間與峰值記憶體也相同。執行檔由 5,969,920 增加為 6,173,696 位元組（約 199 KiB）。

### 架構

- 引擎 `appearance`：只負責排版，輸入欄位的樣式與 `Faces`（可用的字型），輸出 form `XObject` 的內容、字型、`BBox` 與 `Matrix`。日後填寫表單時可將同一份結果寫入檔案。
- 引擎 `content/widget`：讀取欄位屬性、選擇字型並執行產生的內容。`content/annotation` 決定保留、補充或取代現有的外觀。
- 引擎 `content/mesh` 解析網格，`render/page/layer/mesh` 繪製。
- 引擎 `font/slant` 傾斜輪廓，`font/marks` 是核取符號的輪廓。
- `scripts/gaps` 產生與 PDFium 的對照圖，輸出到 `target/gaps`，不提交。

### 公開介面的變化

| 項目 | 內容 |
|---|---|
| `FontSubstitution` | 新增 `synthetic_italic` |
| `WarningCause` | 新增 `PartialShading` |
| `Gradient` | 新增 `Function` 與 `Mesh`。這個列舉沒有標記 `non_exhaustive`，逐一比對所有變體的程式需要補上 |
| `Shading` | 新增 `average` |

沒有移除或改變既有的函式。

### pdfword 升級時要注意的地方

標籤改為 `v0.16.0`，既有的轉換程式不必修改。

1. 沒有外觀的欄位以前只有警告，現在會出現在圖片與文字中，`MissingAppearance` 與 `StaleAppearance` 因此變少。
2. 顯示替代字型時，`synthetic_italic` 為 `true` 的項目可標示為合成斜體，兩者都為 `true` 時是合成粗斜體。
3. 密碼欄位只輸出星號。

## 0.15.0 的變更

新增合併、分割、刪除、重排、重複與旋轉頁面。規則見 [ADR-034](docs/adr/ADR-034.md)，範例見 [README](README.md)。

27 份測試檔的 DOCX、ODT、Markdown 與 JPG（預設與 `--system-fonts`，共 996 個檔案）與 0.14.0 逐位元組相同，`--decrypt` 的輸出也相同。

### 架構

- 引擎 `writer`：由 `decrypt` 抽出的寫出層，兩者共用。
- 引擎 `edit`：`Assembler` 逐一複製來源的物件。`copy` 處理物件、頁面與註解，`form` 處理欄位，`navigate` 處理目的地、動作與書籤，`parts` 處理其他文件層級的資料，`names` 處理改名與名稱樹。
- 主套件 `edit`：來源、頁面清單與頁碼的寫法。`output` 負責提交檔案。

### 公開介面的變化

| 項目 | 內容 |
|---|---|
| `edit` | `Source`、`Sources`、`PageItem`、`Warning`、`EditWarning`、`Rotation`、`parse_pages`、`PageListError`、`without_pages`、`rotate_pages`、`split_every`、`read_pdf`、`MAX_SOURCES`、`MAX_OUTPUT_PAGES` |
| `output` | `write_pages`、`commit_pages`、`commit_parts` |
| `Error` | `NoPages`、`NoSuchSource`、`Input`、`Source`、`SourceChanged` |
| 引擎 | `Assembler`、`Placement`、`Profile`、`EditError`、`EditWarning`、`PdfDocument::check_editable`、`PdfDocument::profile`、`Rotation::from_degrees`、`MAX_EDITED_BYTES`、`MAX_OUTPUT_PAGES` |
| 命令列 | `--merge`、`--split`、`--pages`、`--rotate` |

沒有移除或改變既有的函式。

### pdfword 可以如何使用

標籤改為 `v0.15.0`，既有的轉換程式不必修改。

1. `Sources::open` 會檢查所有來源，適合在使用者加入檔案時呼叫，並以 `Error::Source` 指出需要密碼的檔案。
2. 頁面縮圖的拖曳、刪除與旋轉只需要修改 `Vec<PageItem>`，按下儲存才輸出。
3. 輸出時使用 `write_pages`，由 pdfword 以自己的暫存檔流程寫入。`commit_pages` 與 `commit_parts` 使用硬連結，在 exFAT 會失敗。
4. 使用者編輯頁面清單的期間，來源可能被其他程式修改。寫出時會得到 `Error::SourceChanged`（包在 `Error::Source` 內），請提示重新開啟，不要沿用原本的頁面清單。
5. 警告有來源的索引，請逐一顯示，尤其是簽章失效與限制移除。

### 效能

合成檔，內容為不可壓縮的資料，含程式啟動：

| 操作 | 時間 | 峰值工作集 |
|---|---:|---:|
| 合併 3 個 200 MiB、共 1,200 頁 | 1.3 至 1.8 s | 207 MiB |
| 合併 4 個 19 MiB、共 4,000 頁 | 0.5 s | 28 MiB |
| 旋轉 4,096 頁（9 MiB） | 0.2 s | 24 MiB |
| 1,000 頁分成 1,000 個檔案 | 8.7 s | 29 MiB |

峰值取決於最大的來源，不隨檔案數增加。執行檔由 5,507,072 增加為 5,969,920 位元組（約 452 KiB，兩者都以 1.85.0 建置）。

## 0.14.0 的變更

新增文字 API 與文件資訊。規則見 [ADR-033](docs/adr/ADR-033.md)，範例見 [README](README.md)。

27 份測試檔的 DOCX、ODT、Markdown 與 JPG（預設與 `--system-fonts`，共 996 個檔案）與 0.13.0 逐位元組相同。

### 公開介面的變化

主套件新增：

| 項目 | 內容 |
|---|---|
| `reader::Reader` | `open`、`page_count`、`allows_copying`、`warnings`、`page_text`、`info`、`links`、`read_attachment`、`write_attachment` |
| `text::PageText` | `number`、`size`、`chars`、`unmapped`、`warnings`、`text`、`text_in`、`find`、`quads`、`nearest`、`select`、`to_pixels` |
| `text` 的其他型別 | `Options`、`Invisible`、`Query`、`QueryTooLong`、`Char`、`Quad`、`Span`、`Nearest`、`Mapping`、`PageWarning`、`PageWarningCause`、`AnnotationKind` |
| `info` | `Info`、`Bookmark`、`Target`、`Destination`、`View`、`ActionKind`、`PageLink`、`PageLinks`、`Attachment`、`Date`、`DateTime`、`Warning`、`Part`、`Cause` |
| `output` | `write_text`、`commit_text` |
| `Error` | `NoSuchPage(usize)` |
| `WarningCause` | `UnmappedText { count }` |
| 命令列 | `--text`、`--info` |

引擎新增 `info` 模組、`text::TextScene` 與 `PdfDocument` 的 `read_text_scene`、`info`、`links`、`read_attachment`。

沒有移除既有的公開函式。可以察覺的變化：

- `Error::CopyingProhibited` 的訊息加上「也不能取出文字與附件」。以錯誤型別判斷的程式不受影響。
- 引擎的 `Mapping` 新增 `Copy`。

### pdfword 可以如何使用

標籤改為 `v0.14.0`，既有的轉換程式不必修改。

1. **預覽頁的搜尋與選取**：為開啟中的檔案建立一個 `Reader`，它借用 PDF 的位元組，因此兩者要放在同一個工作執行緒。`page_text` 的結果擁有自己的資料，可以傳給介面執行緒並快取。
2. **反白**：以 `PageText::to_pixels(corner, [寬, 高])` 換算，傳入目前顯示的圖片大小。每個 `Quad` 有四個角，請畫成多邊形，旋轉的文字才會正確。
3. **滑鼠選取**：把滑鼠位置換算回 pt（除以圖片寬高，再乘以 `size()`），交給 `select`。複製時使用 `Span::text`。
4. **搜尋整份文件**：逐頁呼叫 `page_text` 與 `find`，在兩頁之間更新進度。以 `cancel` 取消。同一頁可以反覆讀取，不會用完整份文件的額度。
5. **目錄與連結**：`Info::bookmarks` 直接對應樹狀清單，`Destination::page` 由 1 起算。位置為 `None` 時只換頁。
6. **附件**：先以 `read_attachment` 讀取，再由使用者在存檔對話方塊決定位置。檔名只能當作顯示與建議名稱，必須先移除路徑與不合法的字元。
7. **外部連結**：開啟 `Target::Uri` 前檢查通訊協定，只允許 `http`、`https` 與 `mailto`，並先顯示位址。
8. `allows_copying` 為 `false` 時停用搜尋、選取與附件，書籤與標題仍可使用。
9. 匯出純文字時使用 `write_text`。`commit_text` 與其他 `commit_*` 一樣使用硬連結，在 exFAT 會失敗。

### 與 PDFium 的比較

文字比對 27 份檔案：本專案 60,989 字，PDFium 61,034 字，位置相符的有 60,513 字。差異的原因：

- PDFium 的字框在少數字型採用遠大於字寬的字形外框，本專案使用字身，因此位置對不起來。這是最大的一項，占兩份檔案共約 400 字。
- 連字：本專案保留 U+FB01 等字元，PDFium 拆成 fi。
- 行尾的連字號：PDFium 改為控制字元，本專案保留原字元。
- 沒有對照的字：PDFium 會猜測，本專案不猜測，只回報數量（共 177 字）。
- 順序：圖表與表格內，PDFium 依內容順序，本專案依版面由上而下、依欄與表格。

書籤（5 份檔案各 1 個）、連結的數量與標題等欄位都相同，差異如下：

- XMP 與 `Info` 的日期寫法不同（一份 PDF 1.5 檔案），本專案保留採用一方的原字串，時間相同。
- 以 `Named` 動作換頁的連結，PDFium 不提供種類，本專案列為 `ActionKind::Named`。
- 一個連結的目的地 PDFium 沒有解析，本專案解析到第 1 頁。

這 27 份檔案都沒有頁面標籤與附件。兩者以合成檔測試，並以 qpdf 12.4.2 產生的檔案核對清單、標籤與附件的位元組，包含中文檔名與 AES-256 加密（`scripts/info/fixtures.py`）。

### 效能

27 份測試檔，每份取三次中最快的一次，含程式啟動：

| 輸出 | 0.12.0 | 0.13.0 | 0.14.0 | 峰值工作集（最大的一份） |
|---|---|---|---|---|
| DOCX | 4.03 s | 3.94 s | 3.95 s | 50.2 MiB，相同 |
| JPG 144 DPI | 9.06 s | 9.26 s | 9.34 s | 43.5 MiB，相同 |

0.13 的 JPG 變慢是真的，但只有約 2%。以處理器週期交錯量測 9 次，相同執行檔的誤差約 1%，0.13 多 2% 至 3%，0.14 多約 4%，集中在 7 份檔案。原因是機器碼的位置：三個版本都以強制對齊重建後，這些檔案的差異落在 −3.7% 至 +1.1%，沒有變慢的趨勢。程式沒有多做工作，因此沒有修改。強制對齊會讓執行檔增加約 12%，而且旗標不會傳給引用本專案的程式，所以沒有採用。

執行檔由 5,121,024 增加為 5,453,824 位元組（約 325 KiB）。

## 0.13.0 的變更

支援預先定義與內嵌的 CMap，並以一般字型合成粗體。規則、資料來源與加粗量的依據見 [ADR-032](docs/adr/ADR-032.md)。

| 項目 | 0.12.0 | 0.13.0 |
|---|---|---|
| ISO 32000-1 表 118 的 CMap（例如 ETen-B5-H） | 文字全部略過 | 支援全部 59 個 |
| `Encoding` 是內嵌的 CMap 串流 | 文字全部略過 | 支援，含上層與 notdef 範圍 |
| 沒有 `ToUnicode` 的 Adobe-GB1、CNS1、Japan1、Korea1 字型 | 文字遺失 | 由字碼或 CID 得知文字 |
| 未嵌入的「標楷體,Bold」，使用已安裝字型 | 略過並警告 | 有粗體時使用粗體，否則由一般字型合成 |
| 未嵌入、描述子宣告粗體，找到的字型不是粗體 | 以一般粗細繪製 | 合成粗體 |

27 份測試檔沒有使用這些功能，DOCX、ODT、Markdown 與 JPG（預設與 `--system-fonts`）與 0.12.0 逐位元組相同。

### 公開介面的變化

- `FontSubstitution` 新增 `synthetic_bold: bool`。這個型別是 `non_exhaustive`，既有的程式可照常編譯。
- 命令列的「替代字型」一行在合成時加上「（合成粗體）」。
- 沒有移除或改變既有的函式。

行為的變化：

- `Cluster::code` 可能是 1 至 4 個位元組，先前複合字型固定為 2 個。
- `Cluster::cid` 是真正的 CID，可能與字碼不同。
- 由編碼或字集得知的文字，`Mapping` 為 `Encoding`。

### pdfword 升級時要改的地方

1. 標籤改為 `v0.13.0`。既有的轉換程式不必修改。
2. 第三方授權須加入 Adobe 的兩份 BSD-3-Clause 聲明，全文在 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) 的「Adobe CMap resources」與「Adobe mapping resources for PDF」。內嵌資料會編入執行檔，因此散布執行檔時必須附上。
3. 顯示替代字型時，`synthetic_bold` 為 `true` 的項目可標示為合成粗體。
4. 執行檔約增加 0.5 MB。
5. 先前文字遺失而須改用其他方式處理的中文檔案，可以重新轉換。

### 效能

27 份測試檔，每份取三次中最快的一次，含程式啟動：

| 輸出 | 0.12.0 | 0.13.0 | 峰值工作集（最大的一份） |
|---|---|---|---|
| DOCX | 4.05 s | 4.07 s | 50.2 MiB，相同 |
| JPG 144 DPI | 9.36 s | 9.77 s | 43.5 MiB，相同 |

2,000 個不同的標楷體字轉成 JPG，一般為 0.62 秒，合成粗體為 1.34 秒，峰值都在 37 MiB 以內。

工具：`scripts/cmap` 產生內嵌資料並核對 Adobe 原始檔，`scripts/bold/compare.py` 與 PDFium 並排比較合成粗體。

## 0.12.0 的變更

還原圖片遮罩的 Matte，並新增輸出解密後的 PDF。規則見 ADR-019 與 [ADR-031](docs/adr/ADR-031.md)。

| 項目 | 0.11.0 | 0.12.0 |
|---|---|---|
| 圖片的軟遮罩含 `Matte` | 遮罩沒有套用，透明處變黑 | 還原顏色並套用遮罩。無法還原時仍套用遮罩並警告 |
| 加密檔案 | 只能轉換 | 可另存為沒有加密的 PDF |

27 份測試檔都沒有 `Matte`，DOCX、ODT、Markdown 與 JPG 與 0.11.0 逐位元組相同。

### 公開介面的變化

主套件 `stardust-sea-pdf`，都在 `output`：

```rust
pub fn commit_decrypted(
    target: &Path, input: &[u8], password: Option<&Password>, cancel: &AtomicBool,
    on_progress: impl FnMut(Progress),
) -> crate::Result<Vec<DecryptWarning>>;

pub fn write_decrypted<W: Write>(
    input: &[u8], out: W, password: Option<&Password>, cancel: &AtomicBool,
    on_progress: impl FnMut(Progress),
) -> crate::Result<(W, Vec<DecryptWarning>)>;
```

- `Error` 新增 `NotEncrypted` 與 `RestrictionsNeedPassword`（`non_exhaustive`）。
- 新增 `DecryptWarning::{RestrictionsRemoved, SignaturesInvalidated}`（`non_exhaustive`）。
- `Progress` 在輸出解密檔時計算物件數。
- 命令列新增 `--decrypt <PDF 路徑> <輸出 PDF 路徑> [--password-stdin]`。

引擎新增 `PdfDocument::check_decryptable`、`PdfDocument::decrypt`、`DecryptError`、`DecryptWarning` 與 `MAX_DECRYPTED_BYTES`。沒有移除或改變既有的函式。

### pdfword 升級時要改的地方

1. 標籤改為 `v0.12.0`。既有的轉換程式不必修改。
2. 要提供解密功能時，使用 `output::write_decrypted`，由 pdfword 以自己的暫存檔流程寫入。不要用 `output::commit_decrypted`：它以硬連結提交，而 exFAT 不支援硬連結，輸出到這類磁碟會失敗。
   - 拒絕、失敗或取消時，暫存檔可能是空的或只有部分內容，須由 pdfword 刪除。函式成功後才能改成正式檔名，而且不可覆寫既有檔案。
   - `Error::Write` 的路徑是空的，錯誤訊息要顯示的路徑由 pdfword 提供。
3. 收到 `PasswordRequired`、`IncorrectPassword` 或 `RestrictionsNeedPassword` 時詢問密碼後重試。後者在輸入錯誤的密碼時也相同。
4. 顯示回傳的警告。使用者密碼輸出設有限制的檔案靠它提醒。
5. 能轉成 DOCX 的檔案不一定能輸出解密檔：以空密碼開啟時，任何一項限制都會拒絕，不只是禁止複製。

### 效能

合成檔，含 40 萬個小物件與合計 400 MiB 的串流，輸入 490 MiB，輸出 498 MiB。峰值工作集約為輸入加上最大的單一串流（100 MiB）。

| 加密方式 | 時間 | 峰值工作集 |
|---|---|---|
| AES-256 | 8.9 s | 608 MiB |
| AES-128 | 7.1 s | 608 MiB |
| RC4 | 4.0 s | 608 MiB |

工具：`scripts/encryption/compare.py` 逐物件比較兩份 PDF，`measure.py` 產生大型檔案並量測。qpdf 12.4.2 不處理 `EFF`，只加密附件的檔案不能用它比較。

## 0.11.0 的變更

修正三項版面問題，並新增輸入密碼開啟 PDF。規則見 ADR-030。

| 項目 | 0.10.0 | 0.11.0 |
|---|---|---|
| 清單項目的續行與項目文字沒有對齊，或以括號開頭 | 自成一段，整份清單因此放棄 | 併入同一項 |
| 一個儲存格跨頁，句子未完 | 兩列 | 能確定時合併為一列，否則維持兩列 |
| Markdown 文字之間的圖片 | `![名稱](路徑)`，以原始像素顯示 | `<img … width="N">`，依原稿的寬度 |
| 需要密碼的檔案 | `PasswordRequired` | 可輸入使用者或擁有者密碼 |

沒有輸入密碼時，加密檔案的行為與 0.10.0 相同。

### 公開介面的變化

主套件 `stardust-sea-pdf`：

```rust
pub struct Password; // Clone，Debug 只顯示遮蔽文字
impl Password {
    pub const MAX_BYTES: usize = 1_024;
    pub fn new(text: impl Into<String>) -> Result<Self, PasswordTooLong>;
}

// convert::Options 與 pages::Options 各新增
pub password: Option<Password>,
```

- `Error` 新增 `IncorrectPassword`（`non_exhaustive`）。`PasswordRequired` 改為只表示沒有輸入密碼。
- 命令列的所有模式新增 `--password-stdin`。

引擎 `stardust-sea-pdf-engine`：

```rust
pub fn open_with_password(
    input: &[u8], limits: Limits, cancel: &AtomicBool, password: Option<&Password>,
) -> Result<PdfDocument, ReadError>;
pub fn access(&self) -> Access; // Unencrypted、Owner、User、Empty
```

- `PdfDocument::open` 的簽章不變，等同沒有輸入密碼。
- `Error` 新增 `IncorrectPassword`。這個列舉不是 `non_exhaustive`，完整列出所有情況的 `match` 需要補上。
- `content::WarningCause` 新增 `UsageRestricted`（`non_exhaustive`），屬於整份文件。
- `PdfDocument::allows_copying` 的意義改變：由「權限位元允許複製」改為「可以輸出可編輯的內容」。以輸入的密碼開啟時一律為 `true`，即使檔案禁止複製。只有空密碼開啟的檔案仍依權限位元。要得知檔案有沒有限制，請看 `warnings`。

### pdfword 升級時要改的地方

1. 標籤改為 `v0.11.0`。
2. 完整列出欄位來建立 `convert::Options` 或 `pages::Options` 的程式，補上 `password`，或改用 `..Options::default()`。
3. 收到 `Error::PasswordRequired` 時詢問密碼，以 `Password::new` 建立後重試。收到 `Error::IncorrectPassword` 時請使用者重新輸入。`Password::new` 本身也可能因為太長而失敗。
4. 收到 `Error::CopyingProhibited` 時，也可以詢問擁有者密碼後重試。密碼不正確時仍回傳 `CopyingProhibited`，不會是 `IncorrectPassword`。
5. 顯示文件層級的警告。轉換結果是 `convert::Warning` 的 `page` 為 0，JPG 在第一頁的 `warnings`。以使用者密碼開啟而設有限制的檔案靠它提醒。
6. 不要記錄或儲存密碼。密碼以標準輸入傳給命令列程式，不寫在參數裡。
7. 顯示 Markdown 的元件須支援 `<img>` 標籤。

## 0.10.0 的變更

新增 Markdown 輸出，供人離線閱讀與編輯。規則見 ADR-029。版面分析沒有修改，27 份測試檔（64 頁）的 DOCX、ODT 與 JPG 與 0.9.1 逐位元組相同。

公開介面新增三個函式，都在 `output`：

```rust
pub fn commit_markdown(target: &Path, document: &Prepared, cancel: &AtomicBool) -> crate::Result<()>;

pub fn write_markdown<W: Write>(
    document: &Prepared,
    out: W,
    pictures: &str,
    cancel: &AtomicBool,
) -> io::Result<W>;

pub fn markdown_pictures(document: &Prepared) -> Vec<(String, &Picture)>;
```

- `commit_markdown` 的副檔名須為 `.md`。圖片存到旁邊的 `<檔名>.files`，`.md` 最後提交。兩者任一已存在時回傳 `Error::AlreadyExists`，內含已存在的那個路徑。失敗或取消時只刪除這次建立的檔案。
- `write_markdown` 的 `pictures` 是圖片資料夾的相對路徑，以 `/` 分隔，不需要編碼，空字串表示同一個資料夾。它不寫出圖片，請以 `markdown_pictures` 取得檔名（例如 `image-001.png`）與內容。
- 命令列新增 `--markdown <PDF 路徑> <MD 路徑> [--dpi 144|200|300] [--system-fonts]`。

行為的變化：

- `Error::CopyingProhibited` 的訊息改為「不能轉成 DOCX、ODT 或 Markdown」。錯誤種類不變。
- 控制字元會使 DOCX 與 ODT 失敗，Markdown 則略過並照常輸出。整合時不可假設三種格式同時成功或失敗。

限制：

- 沒有框線的表格不會變成表格，欄位以全形空白分開。
- 掃描檔只有圖片，沒有文字。
- 頁首、頁尾與頁碼省略。沒有被辨識為頁首頁尾的文字仍留在正文。
- 側欄與固定位置的文字依上緣插在最接近的段落之間，可能落在小標題與內文中間。印章旁的文字可能與內文交錯。

27 份測試檔的結果：GFM 表格 10 個、HTML 表格 38 個、圖片 353 個，與 DOCX 的本文相比沒有缺字。

## 0.9.1 的變更

有失真的 JPEG 2000 圖片在 DOCX 與 ODT 內改存 JPEG，並提早回報圖片合計放不下的文件。規則與理由見 ADR-028。JPG 輸出不變，27 份測試檔（64 頁）的 DOCX、ODT 與 JPG 與 0.9.0 逐位元組相同。

| 項目 | 0.9.0 | 0.9.1 |
|---|---|---|
| 有失真、不透明的 8 位元 JPEG 2000 圖片 | PNG | 品質 90、4:4:4 的 JPEG，PNG 較小時仍為 PNG |
| 圖片合計會超過 512 MiB 的文件 | 超過時才失敗 | 由前面的頁面估計，提早失敗，並建議分割檔案 |

100 頁各不相同、含雜訊的 300 DPI 彩色掃描檔（104 MB，合成）：

| 輸出 | 時間 | 峰值工作集 | 大小 |
|---|---|---|---|
| DOCX | 109 s | 339 MiB | 146 MiB |
| ODT | 108 s | 339 MiB | 146 MiB |
| JPG 144 DPI | 88 s | 195 MiB | 45 MiB |
| JPG 300 DPI | 122 s | 194 MiB | 140 MiB |

Word 16 與 LibreOffice 都能開啟，各 100 頁、100 張圖片。與 0.9.0 的解碼結果相比，彩色掃描頁的最大差為 31，平均差 0.93，PSNR 42.4 dB。

放不下的例子：400 頁同類的檔案合計約 584 MiB，在第 182 頁（約 3 分鐘）回報。超出越多，回報越早，最早在第 8 頁。

公開介面只有引擎新增：

- `ImageAsset::is_lossy`：來源確定是有失真的 8 位元 JPEG 2000。
- `PdfDocument::page_images` 與 `document::StoredImage`：列出頁面資源內的壓縮圖片，不解碼。

工具：`scripts/jpx/quality.py` 比較嵌入圖片與原本的解碼結果，`pages.py <資料夾> <頁數>` 產生各頁不同的掃描檔。

`convert` 模糊測試光是重播既有語料就需要約 100 秒，時間設為 60 秒時不會產生新的輸入，建議至少 240 秒。

## 0.9.0 的變更

支援 AES-256 與 JPEG 2000。範圍、限制與驗證結果見 ADR-027 與 ADR-028。27 份測試檔（64 頁）的 DOCX、ODT 與 JPG 與 0.8.0 逐位元組相同。

| 項目 | 0.8.0 | 0.9.0 |
|---|---|---|
| 不需密碼的 AES-256（R5、R6） | `UnsupportedEncryption` | 可以開啟，並核對 `Perms` 與 `P` |
| 需要密碼的 AES-256 | `UnsupportedEncryption` | `PasswordRequired` |
| JPEG 2000 圖片 | 空白框 | 解碼，長邊超過 4,096 像素時依解析度層級縮小 |

公開介面的變化：

- `WarningCause` 新增 `PermissionsMismatch`。
- JPEG 2000 圖片的 `ImageAsset` 尺寸以檔內的記載為準，可能與字典不同。
- 沒有增減其他函式或型別。

不支援：需要密碼的檔案、公開金鑰加密、自訂的安全處理程式、JPEG 2000 的高通量編碼（HTJ2K）與第 2 部分延伸、超過 16 位元的樣本，以及沒有 `ColorSpace` 的 CIELab 圖片。

300 DPI A4 掃描頁（2480×3508，9/7，合成樣本，本機發布版，單執行緒）的時間與峰值工作集：

| 檔案 | JPG 144 DPI | JPG 300 DPI | DOCX |
|---|---|---|---|
| 彩色，1.1 MB | 0.86 s，90 MiB | 1.19 s，90 MiB | 1.90 s，90 MiB |
| 灰階，0.7 MB | 0.46 s，56 MiB | 0.87 s，73 MiB | 0.92 s，57 MiB |
| 彩色無失真，14 MB | 3.36 s，102 MiB | 3.71 s，102 MiB | 4.85 s，102 MiB |
| 灰階無失真，4.7 MB | 1.16 s，60 MiB | 1.58 s，77 MiB | 1.41 s，60 MiB |
| 彩色 100 頁 | 80 s，194 MiB | 126 s，194 MiB | 174 s，222 MiB |
| 灰階 100 頁 | 47 s，126 MiB | 88 s，143 MiB | 91 s，141 MiB |

已知的情況：

- Word 與 LibreOffice 不能直接顯示 JPEG 2000，DOCX 與 ODT 改嵌入無失真的 PNG，彩色頁一頁約 6 MB。上表的 100 頁重複使用 5 種頁面，相同的圖片只存一份。
- 100 頁各不相同的彩色掃描檔轉成 DOCX 時，圖片合計超過 512 MiB 而整份失敗（0.9.1 已改善）。
- 600 DPI A4 彩色、只有一個解析度層級的圖片會碰到記憶體上限，留下空白框並警告。

工具：`scripts/jpx` 的 `compare.py` 與 PDFium 比較樣本，`pages.py` 產生掃描頁，`measure.py` 量測時間與記憶體。測試樣本見 `crates/stardust-sea-pdf-engine/tests/fixtures/jpx`。

## 0.8.0 的變更

| 項目 | 0.7.0 | 0.8.0 |
|---|---|---|
| 比內容寬度 20% 更窄的側欄 | 依高度混入正文的段落 | 固定在原位置的可編輯文字框 |
| 縮排的摘要與引文 | 在短行處切開，可能誤判為置中 | 一段，靠左 |
| 文字框內的連結（ODT） | LibreOffice 不顯示 | 正常顯示 |
| 嵌入的 PNG | 一律 RGBA | 1 位元、灰階、調色盤、RGB 或 RGBA |

判定門檻與格式選擇見 ADR-023。100 頁 300 DPI 的 JBIG2 掃描檔轉成 DOCX，由約 42 秒降為約 16 秒，峰值記憶體維持約 49 MiB。樣本重複使用 5 種頁面，輸出由 1.41 MB 降為 0.90 MB。

公開介面的變化：`model::Figure` 新增 `blocks`，內容是固定位置的文字框。自行建立 `Figure` 的程式需要補上這個欄位。

## 0.7.0 的變更

支援 JBIG2，並放寬幾項上限，範圍見 ADR-026。原本可以轉換的檔案輸出不變，只有非 JPEG 的長圖例外（原本失敗）。

| 項目 | 0.6.1 | 0.7.0 |
|---|---|---|
| JBIG2 | 空白框 | 支援一般、文字、精修與半色調區域，算術、霍夫曼與 MMR 編碼，以及共用區段 |
| 圖形狀態與標記內容的巢狀 | 256 層，超過時整份失敗 | 65,536 層 |
| 反覆套用相同的非矩形裁切 | 超過 16 層時失敗 | 與最近 16 層之一相同時不再累積 |
| JPEG 附加資料 | 超過 1 MiB 時失敗 | 解碼時略過，沒有總量限制 |
| 單一串流或圖片解壓縮後 | 64 MiB | 128 MiB |
| 非 JPEG 圖片長邊超過 4,096 像素 | 失敗 | 縮小為 1/2、1/4 或 1/8 |

公開介面沒有增減函式，引擎有以下變化：

- `Limits::default().stream` 由 64 MiB 改為 128 MiB，這也是可設定的最大值。
- `ImageAsset` 的 `width` 與 `height` 在長邊超過 4,096 時小於字典的尺寸，不再只限 JPEG。
- `content::ClipPath` 實作 `PartialEq`。
- 超過單一串流上限的訊息改為「單一圖片或串流解壓縮後超過 128 MiB」。

JBIG2 的測試樣本與編碼器在 `crates/stardust-sea-pdf-engine/tests/fixtures/jbig2`，內容全部合成。T.88 附錄 H 的測試資料禁止轉載，不在倉庫內。要重跑這兩項測試時，自行由規格抄出 `h1.jb2`、`h2.bin` 與 `h5.txt`，以環境變數 `STARDUST_T88_ANNEX_H` 指定資料夾，再加上 `--ignored`。

## 0.6.1 的變更

補齊 0.6.0 的容錯，規則見 ADR-025。標準檔案的輸出不變。

| 項目 | 0.6.0 | 0.6.1 |
|---|---|---|
| `ToUnicode` 內容損壞 | 回報超過上限，整份失敗 | 略過無效的項目，其餘由編碼推得文字 |
| `stream` 後只有 CR | 該物件無法讀取 | 視為換行 |
| 標頭版本號無效 | 整份失敗 | 忽略版本號 |
| JPEG 尺寸與字典不符 | 空白框，或回報超過上限 | 以 JPEG 的尺寸解碼並鋪滿指定範圍 |
| 圖片的遮罩不存在或損壞 | 空白框 | 圖片照常繪製並警告 |
| `Kids` 內有 null 或不存在的物件 | 產生空白頁 | 略過 |
| 循環參照與不合理的宣告數量 | 部分回報超過上限 | 視為格式錯誤，只影響該處 |

公開介面沒有增減，行為有以下變化：

- `FileStructure::version` 在標頭版本號無效時為 `[0, 0]`。
- `PdfDocument::pages` 不含 `Kids` 內的 null 與不存在的物件，頁數可能比 0.6.0 少。
- `ImageAsset` 的尺寸以 JPEG 本身為準，可能與字典的 `Width` 與 `Height` 不同。
- 遮罩沒有套用時的警告是 `ApproximatedContent`，`feature` 為「無法解讀的圖片遮罩」。
- 索引漏列頁面物件的檔案會嘗試重建，成功取回頁面時有 `Rebuilt` 警告。

## 0.6.0 的變更

| 項目 | 0.5.0 | 0.6.0 |
|---|---|---|
| 內容、資源、圖片、字型或結構的小瑕疵 | 整份或整頁失敗 | 只影響該處，有遺漏時警告 |
| 無法讀取的頁面 | 整份 DOCX 與 ODT 不輸出 | 以空白頁保留位置並警告 |
| Lab | 報錯 | 支援 |
| JPEG 2000、JBIG2 | 報錯 | 以空白框保留位置並警告 |
| 200 DPI 彩色掃描檔 | 第 47 頁超過累計上限 | 300 頁、247 MiB 可轉換，峰值約 540 MiB |
| 超過上限的訊息 | 只說超過 | 指出項目與頁碼 |

### 公開介面的變化

主套件 `stardust-sea-pdf`：

- `convert::WarningCause` 新增 `Content(content::Warning)`，表示檔案的瑕疵影響了該頁。這個列舉是 `non_exhaustive`。
- `convert::prepare` 與 `pages::export` 遇到瑕疵時由回傳錯誤改為成功。呼叫端必須顯示警告，否則使用者不會知道有遺漏。
- `Prepared::pages` 可能含有空白頁。`PageReport::warnings` 可能含有 `content::WarningCause` 的新項目。
- `Error::LimitExceeded` 的 `Problem::feature` 是超過的項目，訊息也改寫。以訊息文字判斷的程式要調整。

引擎 `stardust-sea-pdf-engine`：

- `MAX_INPUT_BYTES` 由 128 MiB 改為 512 MiB。
- `Limits::expanded` 由整份文件改為每頁的解碼上限。
- 新增 `Error::is_recoverable`、`PdfDocument::blank_scene`、`Page::blank`、`Image::skipped` 與 `Image::warnings`。
- `content::WarningCause` 新增 `SkippedContent`、`ApproximatedContent`、`MissingResource`、`BlankImage`、`PartialImage`、`PartialContent`、`PartialPage`、`DefaultPageSize`、`IgnoredRotation` 與 `MissingGlyphs`（`non_exhaustive`），並新增 `is_annotation`。
- `PdfDocument::read_scene` 只在整頁無法讀取、超過上限或取消時回傳錯誤，其餘瑕疵列於 `Scene::warnings`。
- `Page::render` 略過無法繪製的內容，請檢查 `Image::warnings`。啟用已安裝字型就可能補上字形時，仍回傳錯誤。
- 頁面數以實際走訪的頁面為準，不再要求與 `Count` 相同。

## 0.5.0 的變更

| 項目 | 0.4.0 | 0.5.0 |
|---|---|---|
| 不齊右的英文段落 | 長單字之前較短的行被當成段落結尾 | 下一個詞放不下時視為正常換行 |
| 標記後只有空白的清單 | 續行可能自成一段 | 併入同一項 |
| 加密的 PDF | 一律報錯 | 不需密碼的 RC4（40 至 128 位元）與 AES-128 可開啟 |
| 長邊超過 4,096 像素的 JPG | 該頁失敗 | 以可輸出的最大 DPI 輸出並警告 |

仍不支援需要密碼的檔案、AES-256 與公開金鑰加密。已加密且交叉引用損壞的檔案不重建。禁止複製內容的檔案不輸出 DOCX 與 ODT，JPG 照常輸出並警告。

### 公開介面的變化

主套件 `stardust-sea-pdf`：

- `Error` 新增 `UnsupportedEncryption` 與 `CopyingProhibited`。`Error` 是 `non_exhaustive`，既有的 `match` 可照常編譯。
- `Error::PasswordRequired` 只表示需要密碼，先前包含所有加密的檔案。已加密且損壞的檔案改為 `Error::Damaged`。
- `convert::prepare` 對禁止複製內容的檔案回傳 `CopyingProhibited`，請提示使用者改用 JPG。
- `pages::export` 遇到過大的頁面不再失敗，改為降低 DPI，並在 `PageReport::warnings` 警告。

引擎 `stardust-sea-pdf-engine`：

- `Error` 新增 `Encryption`。這個列舉不是 `non_exhaustive`，完整列出所有情況的 `match` 需要補上。
- 新增 `PdfDocument::allows_copying`。直接使用引擎取出文字的程式須自行檢查。
- 新增 `ImageAsset::jpeg_data`。加密檔案的 `ImageAsset::jpeg` 為 `None`，因為輸入中沒有可用的範圍。
- 新增 `Page::read_to_fit` 與 `Image::reduced_dpi`。`Page::read` 不變，頁面過大時仍報錯。
- `content::WarningCause` 新增 `ReducedDpi` 與 `CopyingProhibited`（`non_exhaustive`），並新增 `is_document_wide`，可分辨整份文件的警告。

## 0.4.0 的變更

修正整合 pdfword 時發現的問題。判定規則與門檻見 ADR-023。

| 項目 | 0.3.2 | 0.4.0 |
|---|---|---|
| 圖形區域的遮罩與圖樣 | 遮罩內容被略過，光暈、陰影與白色線條遺漏 | 與同範圍的頁面繪製結果相同 |
| 以定位點排列、格內有兩行的列 | 後面數列誤併成一段 | 依左欄基線各自成段 |
| 交叉引用損壞 | 報錯 | 由物件標頭重建一次，文件層級警告 |
| 整個標誌做成一個字形 | 變成一般字型的字母 | 以圖片輸出並警告 |
| 左右並列的圖片 | 上下排成兩段，可能多出一頁 | 固定在原本位置 |
| 大部分透明的大圖 | 整張編碼 | 裁切並分開輸出，218 張圖的測試檔時間約為三分之一 |

公開介面的相容性：

- 新增 `PdfDocument::warnings`、`Image::alpha`、`Image::part`。
- 引擎的 `content::WarningCause` 新增 `Rebuilt`；`convert::WarningCause` 新增 `Rebuilt` 與 `ShapesAsPicture`。兩者都是 `non_exhaustive`，既有的 `match` 可照常編譯。
- `convert::Warning::page` 可能為 0，表示整份文件。以頁碼索引陣列的程式要先檢查。
- `pages::PageReport::warnings` 的第一頁可能多出文件層級的警告。
- 交叉引用損壞的檔案由回傳錯誤改為成功，呼叫端應顯示警告。

## 0.3.2 的變更

| 項目 | 0.3.1 | 0.3.2 |
|---|---|---|
| 跨頁段落 | 不檢查位置與行寬，不相關的兩頁可能接成一段 | 上一頁寫滿到底部、下一頁由頂端開始才接續 |
| 清單標記 | 沒有指定字型，項目為中文字型時符號很小 | 指定字型與字級 |

## 0.3.1 的變更

| 項目 | 0.3.0 | 0.3.1 |
|---|---|---|
| 標記後為定位點的清單 | 一般段落 | 原生清單，續行併入同一項 |
| 標題層級 | 依與內文的固定比例 | 依整份文件的標題字級排序 |
| 內嵌字型的粗體 | 只看 `macStyle` | 有 `OS/2` 字重時以字重為準 |
| 白色頁底與多餘閉合點的矩形裁切 | 整頁併成一張圖片 | 不輸出頁底，表格維持原生 |
| 圖片的透明像素 | 黑色，縮放時出現灰邊 | 沿用相鄰的顏色 |
| 長填空旁的上下並排選項 | 可能錯序 | 順序正確 |

## 驗證方式

```text
cargo +1.85.0 test --workspace --locked
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo fmt --all --check
python -X utf8 scripts/api/public.py
pwsh -File scripts/fuzz.ps1 -Target convert -Seconds 240
pwsh -File scripts/fuzz.ps1 -Target jbig2 -Seconds 180
pwsh -File scripts/fuzz.ps1 -Target open_encrypted -Seconds 60
pwsh -File scripts/fuzz.ps1 -Target decrypt -Seconds 180
pwsh -File scripts/fuzz.ps1 -Target cmap -Seconds 180
pwsh -File scripts/fuzz.ps1 -Target reader -Seconds 180
pwsh -File scripts/fuzz.ps1 -Target edit -Seconds 420
pwsh -File scripts/fuzz.ps1 -Target generated -Seconds 240
```

Visual Studio 正在更新時，腳本會找不到 AddressSanitizer 的執行環境，可用 `-AsanDir` 指定。

比較版本速度時，請用程式印出的階段耗時或處理器週期。剛建立的執行檔每次啟動可能多出約 60 ms，與程式碼無關。

測試只用合成檔。真實 PDF 與轉換結果屬於私人資料，不提交，也不寫進報告。

## 已知限制

- 未嵌入的直排字型不替代。表 118 以外的 CMap（例如 UTF-8 與 `UniJIS2004`）、Adobe-KR 與 Adobe-Manga1 不支援。
- 字集為 Identity 或不明，而且沒有 `ToUnicode` 的字型仍取不出文字。
- 合成斜體固定為 12°，不採用描述子的 `ItalicAngle`。
- 產生的欄位外觀不處理由右到左與需要組字的文字，也不套用 JavaScript 的格式。
- 曲面漸層（類型 6、7）的填補位元依 Adobe TN5600 處理，與 PDFium 不同。沒有填補的資料在少數長度下無法分辨，見 ADR-035 第 2 節。
- 網格漸層的邊緣沒有反鋸齒，Lab、CMYK 與多分量 DeviceN 的中間色是近似值。
- 合成粗體的筆畫交叉處沒有保留空白的規則，筆畫極密的字在小字級仍可能糊在一起。
- 輸出解密檔時，不保留增量更新的舊版本、trailer 的自訂項目與無法到達的物件。數位簽章會失效。可到達的物件有任何一個無法讀取時整份失敗。
- 只加密附件的檔案，開啟時仍要求密碼。
- 頁面操作：由物件重建的檔案不能輸出。標記結構只在頁面沒有增減與重排時保留。分割時每一份都包含文件附件。單選按鈕群組跨頁而只輸出一部分時，匯出值可能對不上。
- 重建的檔案可能缺內容。
- JPEG 2000 不支援高通量編碼（HTJ2K）、第 2 部分延伸與超過 16 位元的樣本，只保留空白的位置。
- 600 DPI 的 A4 漸進式 JPEG 沒有色度縮減（4:4:4）時，需要的記憶體超過 256 MiB，整份失敗。基線式與 4:2:0 可以轉換。
- 單張圖片超過 3,600 萬像素時整份失敗，例如 600 DPI 的 A3 掃描。
- 疊加超過 16 種不同的非矩形裁切時失敗。
- 描邊遠比頁面粗的曲線，或一頁有數百個粗外框的小字時，仍可能超過工作量上限而整頁不輸出，見 ADR-038 第 5 節。
- 掃描檔上看不見的辨識文字不納入 DOCX、ODT 與 Markdown，可由文字 API 取得。
- 文字 API 不支援跨頁搜尋與模糊比對，由右到左的文字依畫面位置排列。
- 由物件重建的檔案沒有 `Info` 的標題與作者，XMP 仍可使用。
- 以 Big5 等編碼加密的 RC4 與 AES-128 檔案可能無法以密碼開啟，也不做 SASLprep 正規化。
- 手動換行後才接說明的清單項目仍會切開。版面模型不能表達段落內的換行。
- 跨頁的儲存格在句子結束處分頁、只有一行或無法確定時，維持兩列。
- 圖片的軟遮罩含 `Matte`，但尺寸與圖片不同、已縮小解碼或使用索引色時，遮罩會套用，顏色則保留預先混入的底色並警告。
- 側欄的判定不明確時仍與正文接成單欄，例如正文不到 3 行、側欄基線與正文逐行對齊且沒有底色。側欄內不建立標題與清單格式。
- 齊右的窄欄字距拉得很開時，該行可能被當成以定位點分開的欄位，段落因此切開。
- 段落之間沒有間距與縮排，而且上一段的末行接近寫滿時，可能與下一段合併。
- 直排的圖片字形夾在文字之間時，LibreOffice 的繞排會使列距不均、文字重疊。Word 顯示正常。
- 多欄接成單欄，沒有框線的表格以定位點排列，表單中上下並排的選項接成一行。
- 不內嵌字型，電腦缺少字型時換行與頁數可能改變。掃描檔只有圖片。
- 頁首頁尾不在頁面上下 8% 的範圍內時留在正文，跨頁段落因此不會接續。
- 標題依字級與粗細判定，與內文同字級的標題不會被辨識。

## 後續順序

依下表的版本規劃進行。這是長期專案，沒有期限，各版可獨立完成。

| 版本 | 內容 |
|---|---|
| 0.13 | 預先定義的 CMap、合成粗體（已發布） |
| 0.14 | 文字 API（逐字座標、搜尋、選取、反白矩形）、文件資訊（書籤、內部連結、標題與作者、頁面標籤、附件）（已發布） |
| 0.15 | 合併、分割、刪除、重排、旋轉頁面（已發布） |
| 0.16 | 其餘漸層類型、合成斜體、產生缺少的表單外觀（已發布） |
| 1.0 | 不加新功能，只整理並凍結公開介面（已發布） |
| 1.1 | 處理下方「延到 1.1 的項目」 |
| 1.x | 表單填寫、新增註解、註解平面化，之後再評估頁面內容編輯 |

### 1.0 的條件（都已符合）

- 上述 0.13 至 0.16 完成。
- pdfword 已實際使用一段時間（已完成）。
- 主套件的公開介面已整理，不需要 `engine` 路徑，見 ADR-036（已完成）。
- 已發布候選版，並符合「發布 1.0.0 的條件」（已完成）。
- 0.15 設計修改 PDF 的架構時，已考慮日後的表單填寫與內容編輯。

### 延到 1.1 的項目

後兩項不影響一般檔案，量測結果見 [ADR-038](docs/adr/ADR-038.md)。

- **CMYK 顏色**：目前以簡單公式換算，與 PDFium 的顏色有差異。改用查色表的做法已在本機分支 `cmyk-table` 完成，尚未合併，也沒有推送。會改變使用 CMYK 的檔案的輸出顏色，不改變公開介面。合併時要先整合 1.0.0 的變更，散布時須多附 PDFium 的 BSD 聲明，pdfword 也要加入。
- **線寬遠大於頁面的曲線**：例如 24 pt 的頁面使用 590,000 的線寬。邊數超過上限（2¹⁷）時整頁不輸出。可考慮依頁面範圍先裁切輪廓，只展開看得見的部分。
- **刻意構造的多頁檔**：工作量上限以頁計算，多頁會累加，10 頁約需 30 秒。大量畫面外的寬曲線在單頁也可能超過 18 秒，因為建立邊的成本高於計入的工作量。可以隨時取消。可考慮增加整份文件的上限，以及依實際時間調整建立邊的工作量。調整後原本能輸出的檔案不可改為失敗。

### 不做

JavaScript、XFA、數位簽章的簽署與驗證、C API、與 PDFium 逐像素相同。
