//! 註解與表單欄位的外觀串流，在頁面內容之後依 `Annots` 的順序繪製。
//!
//! 只畫檔案內現有的外觀，不自行排版。畫不出來的可見內容一律記入 [`Warning`]。

use std::fmt::{self, Write as _};
use std::ops::Range;
use std::rc::Rc;

use super::pattern::matrix;
use super::{Event, Graphics, Interpreter, Matrix, PathSegment, bounds, numbers};
use crate::font::{lookup, name as name_field, with_value};
use crate::render::numeric::{Id, State};
use crate::syntax::object::{Dict, ObjectRef, Value, cancelled, field, push, required};
use crate::syntax::resolver::Object;
use crate::{Error, Geometry, Result, Rotation};

/// 單頁註解數上限。
const MAX_ANNOTATIONS: usize = 1 << 16;
/// 欄位的上層深度上限。
const MAX_FIELD_DEPTH: usize = 32;
/// 警告種類上限，超過時併入最後一種。
const MAX_WARNINGS: usize = 64;

/// 連結位址的長度上限。
const MAX_ADDRESS: usize = 2048;

const INVISIBLE: i64 = 1;
pub(crate) const HIDDEN: i64 = 1 << 1;
const NO_ROTATE: i64 = 1 << 4;
pub(crate) const NO_VIEW: i64 = 1 << 5;
const PUSH_BUTTON: i64 = 1 << 16;

/// 註解的類型。表單欄位另依欄位種類區分。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AnnotationKind {
    TextField,
    ButtonField,
    ChoiceField,
    SignatureField,
    /// 沒有有效種類的表單欄位。
    Field,
    Text,
    Link,
    FreeText,
    Line,
    Square,
    Circle,
    Polygon,
    PolyLine,
    Highlight,
    Underline,
    Squiggly,
    StrikeOut,
    Stamp,
    Caret,
    Ink,
    Popup,
    FileAttachment,
    Redact,
    Watermark,
    Other,
}

impl AnnotationKind {
    fn from_subtype(name: &[u8]) -> Self {
        match name {
            b"Widget" => Self::Field,
            b"Text" => Self::Text,
            b"Link" => Self::Link,
            b"FreeText" => Self::FreeText,
            b"Line" => Self::Line,
            b"Square" => Self::Square,
            b"Circle" => Self::Circle,
            b"Polygon" => Self::Polygon,
            b"PolyLine" => Self::PolyLine,
            b"Highlight" => Self::Highlight,
            b"Underline" => Self::Underline,
            b"Squiggly" => Self::Squiggly,
            b"StrikeOut" => Self::StrikeOut,
            b"Stamp" => Self::Stamp,
            b"Caret" => Self::Caret,
            b"Ink" => Self::Ink,
            b"Popup" => Self::Popup,
            b"FileAttachment" => Self::FileAttachment,
            b"Redact" => Self::Redact,
            b"Watermark" => Self::Watermark,
            _ => Self::Other,
        }
    }

    /// 是否為表單欄位。
    #[must_use]
    pub fn is_field(self) -> bool {
        matches!(
            self,
            Self::TextField
                | Self::ButtonField
                | Self::ChoiceField
                | Self::SignatureField
                | Self::Field
        )
    }
}

impl fmt::Display for AnnotationKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::TextField => "文字欄位",
            Self::ButtonField => "按鈕、核取或單選欄位",
            Self::ChoiceField => "選單欄位",
            Self::SignatureField => "簽章欄位",
            Self::Field => "表單欄位",
            Self::Text => "便箋（Text）",
            Self::Link => "連結（Link）",
            Self::FreeText => "文字方塊（FreeText）",
            Self::Line => "直線（Line）",
            Self::Square => "矩形（Square）",
            Self::Circle => "橢圓（Circle）",
            Self::Polygon => "多邊形（Polygon）",
            Self::PolyLine => "折線（PolyLine）",
            Self::Highlight => "螢光筆（Highlight）",
            Self::Underline => "底線（Underline）",
            Self::Squiggly => "波浪底線（Squiggly）",
            Self::StrikeOut => "刪除線（StrikeOut）",
            Self::Stamp => "印章（Stamp）",
            Self::Caret => "插入符號（Caret）",
            Self::Ink => "手繪（Ink）",
            Self::Popup => "彈出視窗（Popup）",
            Self::FileAttachment => "附件（FileAttachment）",
            Self::Redact => "遮蓋（Redact）",
            Self::Watermark => "浮水印（Watermark）",
            Self::Other => "其他類型的註解",
        })
    }
}

/// 內容沒有如實畫出，或輸出與要求不同的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum WarningCause {
    /// 有可見內容，但檔案沒有提供對應的外觀。
    MissingAppearance,
    /// 文件要求重建外觀，畫出的是檔案內現有而與欄位值不同的外觀。
    StaleAppearance,
    /// 外觀損壞、循環引用或使用未支援的功能，整個註解沒有畫出。
    BrokenAppearance,
    /// 檔案的交叉引用損壞，索引由物件重建。屬於整份文件，與註解無關。
    Rebuilt,
    /// 頁面長邊超過上限，改用較低的解析度輸出。屬於整頁，沒有註解類型與數量。
    ReducedDpi { requested: u16, actual: u16 },
    /// 檔案的權限設定禁止複製內容。屬於整份文件，沒有註解類型與數量。
    CopyingProhibited,
    /// 以使用者密碼開啟，而檔案設有使用限制。內容照常輸出。屬於整份文件。
    UsageRestricted,
    /// 檔案的權限設定前後不一致或無法驗證，採用較嚴格的設定。屬於整份文件。
    PermissionsMismatch,
    /// 內容無法解讀，該處已略過。
    SkippedContent,
    /// 內容使用未支援的效果，以近似方式表示。
    ApproximatedContent,
    /// 引用的字型、圖片或其他資源不存在。
    MissingResource,
    /// 圖片無法解碼，只保留空白的位置。
    BlankImage,
    /// 圖片資料不完整，缺少的部分留白。
    PartialImage,
    /// 內容串流的資料不完整，只有前面的部分。
    PartialContent,
    /// 頁面無法完整解讀，只有已取得的內容。屬於整頁。
    PartialPage,
    /// 頁面沒有有效的尺寸，採用 Letter。屬於整頁。
    DefaultPageSize,
    /// 旋轉角度不是 90 的倍數，視為不旋轉。屬於整頁。
    IgnoredRotation,
    /// 字型缺少字形，該字沒有畫出。
    MissingGlyphs,
    /// 網格漸層的資料不完整，只畫出可讀取的部分。
    PartialShading,
}

impl WarningCause {
    /// 與註解或表單欄位有關。
    #[must_use]
    pub fn is_annotation(self) -> bool {
        matches!(
            self,
            Self::MissingAppearance | Self::StaleAppearance | Self::BrokenAppearance
        )
    }

    /// 屬於整份文件，不是特定頁面。
    #[must_use]
    pub fn is_document_wide(self) -> bool {
        matches!(
            self,
            Self::Rebuilt
                | Self::CopyingProhibited
                | Self::UsageRestricted
                | Self::PermissionsMismatch
        )
    }
}

/// 同一頁內原因、類型與功能名稱都相同的彙總，或整份文件的問題。不含欄位值。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Warning {
    pub cause: WarningCause,
    pub kind: AnnotationKind,
    /// 未支援的功能、不存在的資源或無法執行的運算子。
    pub feature: Option<String>,
    pub count: usize,
}

impl Warning {
    pub(crate) fn copying_prohibited() -> Self {
        Self::of(WarningCause::CopyingProhibited)
    }

    pub(crate) fn reduced(requested: u16, actual: u16) -> Self {
        Self::of(WarningCause::ReducedDpi { requested, actual })
    }

    pub(crate) fn rebuilt() -> Self {
        Self::of(WarningCause::Rebuilt)
    }

    pub(crate) fn of(cause: WarningCause) -> Self {
        Self {
            cause,
            kind: AnnotationKind::Other,
            feature: None,
            count: 1,
        }
    }
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.count;
        let reason = match self.cause {
            WarningCause::Rebuilt => {
                return f.write_str("檔案結構損壞，已重建，請核對內容");
            }
            WarningCause::CopyingProhibited => {
                return f.write_str("檔案的權限設定禁止複製內容，使用輸出的圖片前請確認已獲授權");
            }
            WarningCause::UsageRestricted => {
                return f.write_str("此檔案設有使用限制，請確認你有權使用其內容");
            }
            WarningCause::PermissionsMismatch => {
                return f.write_str("檔案的權限設定前後不一致或無法驗證，採用較嚴格的設定");
            }
            WarningCause::ReducedDpi { requested, actual } => {
                return write!(f, "頁面太大，解析度由 {requested} DPI 降為 {actual} DPI");
            }
            WarningCause::PartialContent => {
                return f.write_str("頁面的內容資料不完整，只有前面的部分");
            }
            WarningCause::PartialPage => {
                f.write_str("頁面無法完整解讀，只保留已取得的內容")?;
                return self.write_feature(f);
            }
            WarningCause::DefaultPageSize => {
                return f.write_str("頁面沒有有效的尺寸，採用 Letter（612×792 點）");
            }
            WarningCause::IgnoredRotation => {
                return f.write_str("頁面的旋轉角度不是 90 的倍數，視為不旋轉");
            }
            WarningCause::SkippedContent => {
                write!(f, "{count} 處內容無法解讀，已略過")?;
                return self.write_feature(f);
            }
            WarningCause::ApproximatedContent => {
                write!(f, "{count} 處內容以近似方式表示")?;
                return self.write_feature(f);
            }
            WarningCause::MissingResource => {
                write!(f, "{count} 處引用了檔案中不存在的資源")?;
                return self.write_feature(f);
            }
            WarningCause::BlankImage => {
                write!(f, "{count} 張圖片無法解碼，只保留空白的位置")?;
                return self.write_feature(f);
            }
            WarningCause::PartialImage => {
                return write!(f, "{count} 張圖片的資料不完整，缺少的部分留白");
            }
            WarningCause::PartialShading => {
                return write!(f, "{count} 個漸層的資料不完整，只畫出可讀取的部分");
            }
            WarningCause::MissingGlyphs => {
                write!(f, "{count} 個字沒有字形，未畫出")?;
                return self.write_feature(f);
            }
            WarningCause::MissingAppearance => "有可見內容但檔案沒有提供外觀，未畫出",
            WarningCause::StaleAppearance => "的現有外觀與欄位值不同，畫出的是現有外觀",
            WarningCause::BrokenAppearance => "的外觀無法解譯，未畫出",
        };
        write!(f, "{count} 個{}", self.kind)?;
        f.write_str(reason)?;
        self.write_feature(f)
    }
}

impl Warning {
    fn write_feature(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(feature) = &self.feature {
            write!(f, "：{feature}")?;
        }
        Ok(())
    }
}

/// 一個已畫出的註解，以及它在 [`Scene::events`](super::Scene::events) 的範圍。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Annotation {
    pub kind: AnnotationKind,
    pub events: Range<usize>,
}

/// 指向外部位址的連結註解。
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Link {
    /// 頁面座標的範圍 `[左, 下, 右, 上]`。
    pub rect: [f64; 4],
    /// 檔案內的位址，只含 ASCII 可見字元。配置與安全性由使用者判斷。
    pub uri: String,
}

/// 文件層級的表單設定。
#[derive(Debug, Default)]
struct AcroForm {
    needs_appearances: bool,
    /// 外觀沒有自己的資源時使用。
    resources: Option<Rc<Value>>,
}

/// 欄位值。文字只用來與外觀比對，不得寫入訊息。
#[derive(Debug, Default)]
enum FieldValue {
    #[default]
    None,
    Name(Vec<u8>),
    /// 無法解碼的文字為 `None`。
    Text(Option<String>),
    Other,
}

/// 由欄位與其上層合併的屬性。
#[derive(Debug, Default)]
struct Field {
    kind: Option<Vec<u8>>,
    value: Option<FieldValue>,
    flags: Option<i64>,
}

/// `N` 選出的外觀。
enum Look<'pdf> {
    Stream(Object<'pdf>),
    /// 目前狀態刻意不畫任何內容。
    Blank,
    Absent,
}

/// 解譯註解前的進度，失敗時還原。
pub(super) struct Mark {
    events: usize,
    clips: usize,
    masks: usize,
    missing: usize,
    installable: bool,
    substitutions: usize,
}

/// 只影響單一註解或單一運算子的錯誤。取消與資源上限會停止整頁。
pub(super) fn recoverable(code: Error) -> bool {
    code.is_recoverable()
}

/// 解讀文字字串。`PDFDocEncoding` 只接受與 Latin-1 相同的部分。
fn text_string(bytes: &[u8]) -> Option<String> {
    if let Some(units) = bytes.strip_prefix(b"\xfe\xff") {
        let units = units
            .chunks(2)
            .map(|pair| u16::from_be_bytes([pair[0], pair.get(1).copied().unwrap_or(0)]));
        return char::decode_utf16(units)
            .collect::<std::result::Result<_, _>>()
            .ok();
    }
    if let Some(text) = bytes.strip_prefix(b"\xef\xbb\xbf") {
        return std::str::from_utf8(text).ok().map(str::to_owned);
    }
    bytes
        .iter()
        .map(|&byte| (!(0x7f..=0xa0).contains(&byte)).then(|| char::from(byte)))
        .collect()
}

/// 位址規定為 ASCII。非 ASCII 的位元組改以百分號編碼。
pub(crate) fn address(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.len() > MAX_ADDRESS {
        return None;
    }
    let mut output = String::new();
    for &byte in bytes {
        if byte.is_ascii_graphic() {
            output.push(char::from(byte));
        } else if byte.is_ascii() {
            return None;
        } else {
            // 寫入 `String` 不會失敗。
            let _ = write!(output, "%{byte:02X}");
        }
    }
    Some(output)
}

fn squeezed(text: impl Iterator<Item = char>) -> impl Iterator<Item = char> {
    text.filter(|ch| !ch.is_whitespace() && !ch.is_control())
}

impl<'pdf> Interpreter<'_, 'pdf> {
    /// 依序繪製頁面的註解。
    pub(super) fn annotations(
        &mut self,
        page: ObjectRef,
        resources: &Dict,
        geometry: Geometry,
    ) -> Result<()> {
        self.current = None;
        let page = self.resolver.resolve(page)?;
        let Some(value) = field(page.value.dict()?, b"Annots") else {
            return Ok(());
        };
        if self.undefined(value) {
            return Ok(());
        }
        let direct = match self.resolver.direct_value(value) {
            Err(code) if recoverable(code) => {
                return self.warn(WarningCause::BrokenAppearance, AnnotationKind::Other, None);
            }
            direct => direct?,
        };
        let items = match direct.as_deref().unwrap_or(value) {
            Value::Array(items) => items.as_slice(),
            Value::Null => return Ok(()),
            _ => return self.warn(WarningCause::BrokenAppearance, AnnotationKind::Other, None),
        };
        if items.len() > MAX_ANNOTATIONS {
            return Err(Error::Limit);
        }
        if items.is_empty() {
            return Ok(());
        }
        let form = match self.acro_form() {
            Err(code) if recoverable(code) => AcroForm::default(),
            form => form?,
        };
        for item in items {
            cancelled(self.cancel)?;
            if matches!(item, Value::Null) || self.undefined(item) {
                continue;
            }
            let mark = self.mark();
            let mut kind = AnnotationKind::Other;
            // 先前頁面內容留下的名稱不屬於這個註解。
            self.resolver.take_feature();
            match self.annotation(item, &form, resources, geometry, &mut kind) {
                Ok(None) => {}
                Ok(Some(cause)) => self.warn(cause, kind, None)?,
                Err(code) if recoverable(code) => {
                    self.rollback(&mark);
                    self.current = None;
                    let feature = self.resolver.take_feature();
                    self.warn(
                        WarningCause::BrokenAppearance,
                        kind,
                        feature.filter(|_| code == Error::Unsupported),
                    )?;
                }
                Err(code) => return Err(code),
            }
        }
        Ok(())
    }

    /// 指向不存在的物件，依規格視為 null。
    pub(super) fn undefined(&self, value: &Value) -> bool {
        matches!(value, Value::Ref(id) if self.resolver.offset(*id).is_none())
    }

    pub(super) fn warn(
        &mut self,
        cause: WarningCause,
        kind: AnnotationKind,
        feature: Option<String>,
    ) -> Result<()> {
        let known = self.warnings.iter_mut().find(|warning| {
            warning.cause == cause && warning.kind == kind && warning.feature == feature
        });
        if let Some(warning) = known {
            warning.count += 1;
        } else if self.warnings.len() < MAX_WARNINGS {
            push(
                &mut self.warnings,
                Warning {
                    cause,
                    kind,
                    feature,
                    count: 1,
                },
            )?;
        } else if let Some(last) = self.warnings.last_mut() {
            last.kind = AnnotationKind::Other;
            if last.cause != cause {
                last.cause = WarningCause::SkippedContent;
            }
            last.feature = None;
            last.count += 1;
        }
        Ok(())
    }

    pub(super) fn mark(&self) -> Mark {
        Mark {
            events: self.events.len(),
            clips: self.clips.len(),
            masks: self.masks.len(),
            missing: self.missing.len(),
            installable: self.installable,
            substitutions: self.substitutions.len(),
        }
    }

    /// 移除失敗的註解或運算子已送出的事件，以及指向它們的快取。
    pub(super) fn rollback(&mut self, mark: &Mark) {
        self.events.truncate(mark.events);
        if let Some(cells) = &mut self.cells {
            let kept = cells.partition_point(|cell| cell.event < mark.events);
            cells.truncate(kept);
        }
        self.clips.truncate(mark.clips);
        self.masks.truncate(mark.masks);
        self.forget_fonts(mark);
        self.painting.forget(mark.events, mark.clips, mark.masks);
    }

    /// 移除只用於未顯示內容的字型紀錄。
    pub(super) fn forget_fonts(&mut self, mark: &Mark) {
        self.missing.truncate(mark.missing);
        self.installable = mark.installable;
        self.substitutions.truncate(mark.substitutions);
    }

    fn acro_form(&mut self) -> Result<AcroForm> {
        let root = self.resolver.root();
        let catalog = self.resolver.dereference(root)?;
        let Some(value) = field(catalog.value.dict()?, b"AcroForm") else {
            return Ok(AcroForm::default());
        };
        with_value(self.resolver, value, |resolver, value| {
            let dict = value.dict()?;
            let needs = lookup(resolver, dict, b"NeedAppearances", |value| {
                Ok(matches!(value, Value::True))
            })?;
            let resources = match field(dict, b"DR") {
                Some(value) => Some(match resolver.direct_value(value)? {
                    Some(direct) => direct,
                    None => Rc::new(value.clone()),
                }),
                None => None,
            };
            Ok(AcroForm {
                needs_appearances: needs.unwrap_or(false),
                resources,
            })
        })
    }

    /// 繪製一個註解。回傳需要告知的原因。
    fn annotation(
        &mut self,
        item: &Value,
        form: &AcroForm,
        resources: &Dict,
        geometry: Geometry,
        kind: &mut AnnotationKind,
    ) -> Result<Option<WarningCause>> {
        let direct = self.resolver.direct_value(item)?;
        let dict = direct.as_deref().unwrap_or(item).dict()?;
        let subtype = name_field(self.resolver, dict, b"Subtype")?.ok_or(Error::Malformed)?;
        *kind = AnnotationKind::from_subtype(&subtype);
        let flags = lookup(self.resolver, dict, b"F", Value::int)?.unwrap_or(0);
        if *kind == AnnotationKind::Popup
            || flags & (HIDDEN | NO_VIEW) != 0
            || (*kind == AnnotationKind::Other && flags & INVISIBLE != 0)
        {
            return Ok(None);
        }
        if !self.is_shown(dict)? {
            return Ok(None);
        }
        let mut entry = Field::default();
        if kind.is_field() {
            entry = self.form_field(dict)?;
            *kind = match entry.kind.as_deref() {
                Some(b"Tx") => AnnotationKind::TextField,
                Some(b"Btn") => AnnotationKind::ButtonField,
                Some(b"Ch") => AnnotationKind::ChoiceField,
                Some(b"Sig") => AnnotationKind::SignatureField,
                _ => AnnotationKind::Field,
            };
        }
        let [a, b, c, d] = lookup(self.resolver, dict, b"Rect", |value| {
            numbers::<4>(value.array()?)
        })?
        .ok_or(Error::Malformed)?;
        let rect = [a.min(c), b.min(d), a.max(c), b.max(d)];
        let (wide, tall) = (rect[2] > rect[0], rect[3] > rect[1]);
        if !wide && !tall {
            return Ok(None);
        }
        if *kind == AnnotationKind::Link {
            if let Some(uri) = self.link_target(dict)? {
                push(&mut self.links, Link { rect, uri })?;
            }
        }
        let look = self.appearance(dict, &entry)?;
        let first = self.events.len();
        let drawn = match &look {
            Look::Blank => return Ok(None),
            Look::Stream(object) if wide && tall => {
                let fallback = if kind.is_field() {
                    form.resources.as_deref()
                } else {
                    None
                };
                let resources = match fallback {
                    Some(value) => value.dict()?,
                    None => resources,
                };
                let rotation = if flags & NO_ROTATE == 0 {
                    Rotation::R0
                } else {
                    geometry.rotation
                };
                self.draw_appearance(object, resources, geometry, rect, rotation)?
            }
            _ => false,
        };
        if !drawn {
            let seen = rect[0] < geometry.visible[2]
                && rect[2] > geometry.visible[0]
                && rect[1] < geometry.visible[3]
                && rect[3] > geometry.visible[1];
            let omitted = seen && self.has_content(dict, *kind, &entry)?;
            return Ok(omitted.then_some(WarningCause::MissingAppearance));
        }
        let events = first..self.events.len();
        push(
            &mut self.drawn,
            Annotation {
                kind: *kind,
                events: events.clone(),
            },
        )?;
        Ok(self.compare_value(events, *kind, &entry, form))
    }

    /// 連結動作的外部位址。文件內的目的地與其他動作為 `None`。
    fn link_target(&mut self, dict: &Dict) -> Result<Option<String>> {
        let Some(value) = field(dict, b"A") else {
            return Ok(None);
        };
        let found = with_value(self.resolver, value, |resolver, value| {
            let Value::Dict(action) = value else {
                return Ok(None);
            };
            if name_field(resolver, action, b"S")?.as_deref() != Some(b"URI") {
                return Ok(None);
            }
            lookup(resolver, action, b"URI", |value| {
                Ok(match value {
                    Value::Bytes(bytes) => address(bytes),
                    _ => None,
                })
            })
        });
        match found {
            Err(code) if recoverable(code) => Ok(None),
            found => Ok(found?.flatten()),
        }
    }

    /// 合併欄位與上層的種類、值與旗標。
    fn form_field(&mut self, dict: &Dict) -> Result<Field> {
        let mut output = Field::default();
        let mut owner: Option<Rc<Value>> = None;
        for _ in 0..MAX_FIELD_DEPTH {
            let dict = match &owner {
                Some(owner) => owner.dict()?,
                None => dict,
            };
            if output.kind.is_none() {
                output.kind = name_field(self.resolver, dict, b"FT")?;
            }
            if output.flags.is_none() {
                output.flags = lookup(self.resolver, dict, b"Ff", Value::int)?;
            }
            if output.value.is_none() {
                output.value = match field(dict, b"V") {
                    Some(value) if !self.undefined(value) => Some(self.field_value(value)?),
                    _ => None,
                };
            }
            let Some(parent) = field(dict, b"Parent") else {
                return Ok(output);
            };
            owner = Some(
                self.resolver
                    .direct_value(parent)?
                    .ok_or(Error::Malformed)?,
            );
        }
        Err(Error::Malformed)
    }

    fn field_value(&mut self, value: &Value) -> Result<FieldValue> {
        // 較長的文字可存成串流。
        let object = match value {
            Value::Ref(id) => Some(self.resolver.dereference(*id)?),
            _ => None,
        };
        if object.as_ref().is_some_and(Object::has_stream) {
            return Ok(FieldValue::Text(None));
        }
        Ok(
            match object.as_ref().map_or(value, |object| &object.value) {
                Value::Null => FieldValue::None,
                Value::Bytes(bytes) if bytes.is_empty() => FieldValue::None,
                Value::Bytes(bytes) => {
                    let text = text_string(bytes);
                    if text.as_deref().is_some_and(|text| text.trim().is_empty()) {
                        FieldValue::None
                    } else {
                        FieldValue::Text(text)
                    }
                }
                Value::Name(name) => FieldValue::Name(name.clone()),
                Value::Array(items) if items.is_empty() => FieldValue::None,
                _ => FieldValue::Other,
            },
        )
    }

    /// 依 `AP` 的 `N` 與目前狀態選出外觀。
    fn appearance(&mut self, dict: &Dict, entry: &Field) -> Result<Look<'pdf>> {
        let Some(value) = field(dict, b"AP").filter(|value| !self.undefined(value)) else {
            return Ok(Look::Absent);
        };
        let direct = self.resolver.direct_value(value)?;
        let dictionary = direct.as_deref().unwrap_or(value).dict()?;
        let Some(normal) = field(dictionary, b"N").filter(|value| !self.undefined(value)) else {
            return Ok(Look::Absent);
        };
        let object = match normal {
            Value::Ref(id) => Some(self.resolver.dereference(*id)?),
            _ => None,
        };
        if let Some(object) = object.as_ref().filter(|object| object.has_stream()) {
            return Ok(Look::Stream(object.clone()));
        }
        let states = match object.as_ref().map_or(normal, |object| &object.value) {
            Value::Null => return Ok(Look::Absent),
            states => states.dict()?,
        };
        let state = match name_field(self.resolver, dict, b"AS")? {
            Some(state) => state,
            None => match &entry.value {
                Some(FieldValue::Name(name)) if states.contains_key(name) => name.clone(),
                _ => b"Off".to_vec(),
            },
        };
        match field(states, &state).filter(|value| !self.undefined(value)) {
            Some(value) => {
                let object = self.resolver.dereference(value.reference()?)?;
                match &*object.value {
                    Value::Null => Ok(Look::Absent),
                    _ if object.has_stream() => Ok(Look::Stream(object)),
                    _ => Err(Error::Malformed),
                }
            }
            None if state == b"Off" => Ok(Look::Blank),
            None => Ok(Look::Absent),
        }
    }

    /// 將外觀的 `BBox` 經 `Matrix` 轉換後的外接矩形對應到 `rect`，再執行內容。
    ///
    /// 外觀沒有面積時回傳 `false`。
    fn draw_appearance(
        &mut self,
        object: &Object<'pdf>,
        resources: &Dict,
        geometry: Geometry,
        rect: [f64; 4],
        rotation: Rotation,
    ) -> Result<bool> {
        let dict = object.value.dict()?;
        let direct = self.resolver.settled(required(dict, b"BBox")?)?;
        let bbox = direct
            .as_deref()
            .unwrap_or(required(dict, b"BBox")?)
            .array()?;
        let local = matrix(self.resolver, dict)?;
        let [l, b, r, t] = bounds(local, numbers(bbox)?)?;
        if !(l < r && b < t) {
            return Ok(false);
        }
        let scale = [(rect[2] - rect[0]) / (r - l), (rect[3] - rect[1]) / (t - b)];
        let fit = Matrix([
            scale[0],
            0.,
            0.,
            scale[1],
            rect[0] - l * scale[0],
            rect[1] - b * scale[1],
        ]);
        let graphics = Graphics {
            transform: upright(rotation, [rect[0], rect[3]])?.compose(fit)?,
            clip: Some(geometry.visible),
            exact: State {
                ctm: [Id::MISSING; 6],
                clip: self.trace.view(),
                ..State::default()
            },
            ..Graphics::default()
        };
        self.form(object, resources, graphics)?;
        Ok(true)
    }

    /// 沒有外觀時，畫面上是否本來會有內容。
    fn has_content(&mut self, dict: &Dict, kind: AnnotationKind, entry: &Field) -> Result<bool> {
        if !kind.is_field() {
            return Ok(kind != AnnotationKind::Link);
        }
        let push_button = entry.flags.unwrap_or(0) & PUSH_BUTTON != 0;
        let filled = match (&entry.value, kind) {
            // 核取方塊與單選鈕看目前狀態，選項的值屬於整組。
            (None | Some(FieldValue::None), _) | (Some(_), AnnotationKind::ButtonField) => false,
            (Some(FieldValue::Name(name)), _) => name != b"Off",
            (Some(_), _) => true,
        };
        if filled {
            return Ok(true);
        }
        if kind == AnnotationKind::ButtonField && !push_button {
            let state = name_field(self.resolver, dict, b"AS")?;
            let state = match (&state, &entry.value) {
                (Some(state), _) => Some(state),
                (None, Some(FieldValue::Name(name))) => Some(name),
                _ => None,
            };
            if state.is_some_and(|state| state != b"Off") {
                return Ok(true);
            }
        }
        let Some(style) = field(dict, b"MK").filter(|value| !self.undefined(value)) else {
            return Ok(false);
        };
        with_value(self.resolver, style, |resolver, style| {
            let style = style.dict()?;
            for key in [b"BC", b"BG"] {
                let painted = lookup(resolver, style, key, |value| Ok(!value.array()?.is_empty()))?;
                if painted == Some(true) {
                    return Ok(true);
                }
            }
            if !push_button {
                return Ok(false);
            }
            let caption = lookup(resolver, style, b"CA", |value| {
                Ok(!value.bytes()?.is_empty())
            })?;
            Ok(caption == Some(true) || field(style, b"I").is_some())
        })
    }

    /// 比對文字欄位的值與畫出的文字。
    fn compare_value(
        &self,
        events: Range<usize>,
        kind: AnnotationKind,
        entry: &Field,
        form: &AcroForm,
    ) -> Option<WarningCause> {
        if !matches!(
            kind,
            AnnotationKind::TextField | AnnotationKind::ChoiceField
        ) {
            return None;
        }
        let value = match &entry.value {
            None | Some(FieldValue::None) => return None,
            Some(value) => value,
        };
        let events = self.events.get(events)?;
        let mut texts = events
            .iter()
            .filter_map(|event| match event {
                Event::Text(text) => Some(text.cluster.text.as_str()),
                _ => None,
            })
            .peekable();
        if texts.peek().is_none() {
            // 文字也可能以外框或圖片表示，只有邊框或底色時才算缺少。
            let outlined = events.iter().any(|event| match event {
                Event::Image(_) => true,
                Event::Path(path) => path
                    .segments
                    .iter()
                    .any(|segment| matches!(segment, PathSegment::Cubic(_))),
                _ => false,
            });
            return (!outlined).then_some(WarningCause::MissingAppearance);
        }
        if !form.needs_appearances {
            return None;
        }
        let same = match value {
            FieldValue::Text(Some(value)) => {
                squeezed(value.chars()).eq(squeezed(texts.flat_map(str::chars)))
            }
            _ => false,
        };
        (!same).then_some(WarningCause::StaleAppearance)
    }
}

/// 抵銷頁面旋轉，以矩形左上角為支點。
fn upright(rotation: Rotation, [x, y]: [f64; 2]) -> Result<Matrix> {
    // 頁面順時針旋轉，內容逆時針轉回。
    let [cos, sin] = match rotation {
        Rotation::R0 => return Ok(Matrix::IDENTITY),
        Rotation::R90 => [0., 1.],
        Rotation::R180 => [-1., 0.],
        Rotation::R270 => [0., -1.],
    };
    Matrix([cos, sin, -sin, cos, x, y]).compose(Matrix::translate(-x, -y))
}
