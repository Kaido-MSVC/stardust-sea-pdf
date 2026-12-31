//! 讀取表單欄位的屬性並產生外觀。規則見 ADR-035。

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use super::annotation::{AcroForm, AnnotationKind, Field, FieldValue, MAX_FIELD_DEPTH};
use super::{Event, Interpreter, PathSegment, StreamKind};
use crate::appearance::{
    Align, Appearance, Body, BorderStyle, Faces, Glyph, MAX_OPTIONS, MAX_TEXT, Mark, Outline,
    Resource, Widget,
};
use crate::buffers::Lease;
use crate::font::{Font, lookup, name as name_field, with_value};
use crate::info::text as decode_text;
use crate::syntax::object::{Dict, Meter, ObjectRef, Parser, Value, cancelled, field, push};
use crate::{Error, Result, tolerate};

const MULTILINE: i64 = 1 << 12;
const PASSWORD: i64 = 1 << 13;
const RADIO: i64 = 1 << 15;
const PUSH_BUTTON: i64 = 1 << 16;
const COMBO: i64 = 1 << 17;
const FILE_SELECT: i64 = 1 << 20;
const COMB: i64 = 1 << 24;

/// 單頁由 `DA` 選用的字型數上限，超過時使用替代字型。
const MAX_FACES: usize = 64;
/// 單頁產生的外觀所用的不同字元數上限，低於單一字型的輪廓數上限。
const MAX_CHARACTERS: usize = 4000;
/// 單頁產生的外觀的總字數上限，不讓欄位用盡整頁的文字額度。
const MAX_GENERATED: usize = 1 << 18;
/// 分格顯示的格數上限，超過時不分格。
const MAX_CELLS: i64 = 1000;
/// 外框式文字之外，密碼欄位的裝飾最多有多少線段。
const MAX_DECORATION: usize = 64;

/// 替代字型的名稱、編碼與字元集，依序尋找。第一個也用於沒有啟用已安裝字型時，讓沒有字形
/// 的文字仍有編碼。
const ASIAN: [(&str, &str, &str); 5] = [
    ("MicrosoftJhengHei", "UniCNS-UTF16-H", "CNS1"),
    ("PMingLiU", "UniCNS-UTF16-H", "CNS1"),
    ("MicrosoftYaHei", "UniGB-UTF16-H", "GB1"),
    ("YuGothic", "UniJIS-UTF16-H", "Japan1"),
    ("MalgunGothic", "UniKS-UTF16-H", "Korea1"),
];

/// 產生的外觀所用字型的參照。實際的物件編號遠小於此，而這個世代不會出現在使用中的物件。
fn reserved(index: usize) -> Result<ObjectRef> {
    let index = u32::try_from(index).map_err(|_| Error::Limit)?;
    Ok(ObjectRef {
        number: u32::MAX.checked_sub(index).ok_or(Error::Limit)?,
        generation: u16::MAX,
    })
}

/// 由字元查得字碼。
#[derive(Debug)]
enum Codes {
    Table(
        HashMap<char, ([u8; 2], usize)>,
        #[expect(dead_code, reason = "持有記憶體份額")] Lease,
    ),
    Utf16,
}

#[derive(Debug)]
struct Face {
    font: Rc<Font>,
    reference: ObjectRef,
    codes: Codes,
}

/// 單頁內產生外觀所用的字型。
#[derive(Debug, Default)]
pub(super) struct FaceCache {
    faces: Vec<Face>,
    /// `DA` 的字型名稱。無法使用時為 `None`。
    named: HashMap<Vec<u8>, Option<usize>>,
    /// Helvetica 與 [`ASIAN`] 的字型，用到時才載入。
    builtin: [Option<usize>; 1 + ASIAN.len()],
    known: HashMap<(Option<usize>, char), Option<Glyph>>,
    characters: usize,
    has_marks: bool,
}

/// 以欄位指定的字型優先的字型清單。
struct FieldFaces<'i, 'r, 'pdf> {
    page: &'i mut Interpreter<'r, 'pdf>,
    chosen: Option<usize>,
}

impl Faces for FieldFaces<'_, '_, '_> {
    fn glyph(&mut self, ch: char) -> Result<Option<Glyph>> {
        let cache = &mut self.page.faces;
        cache.characters += 1;
        if cache.characters > MAX_GENERATED {
            return Err(Error::Unsupported);
        }
        let key = (self.chosen, ch);
        if let Some(&known) = cache.known.get(&key) {
            return Ok(known);
        }
        if cache.known.len() >= MAX_CHARACTERS {
            return Ok(None);
        }
        let found = self.page.find_glyph(self.chosen, ch)?;
        let known = &mut self.page.faces.known;
        known.try_reserve(1).map_err(|_| Error::Limit)?;
        known.insert(key, found);
        Ok(found)
    }

    fn extent(&self, face: usize) -> [f64; 2] {
        self.page.faces.faces.get(face).map_or([0.; 2], |face| {
            [face.font.ascent / 1000., face.font.descent / 1000.]
        })
    }
}

/// `DA` 的字型、字級與顏色。
#[derive(Debug, Default, PartialEq)]
struct TextStyle {
    font: Option<Vec<u8>>,
    size: f64,
    color: Vec<f64>,
}

/// 欄位要顯示的文字。
#[derive(Debug, Default, PartialEq)]
pub(super) struct Shown {
    /// 清單的所有選項與是否選取，其他欄位只有一項。
    items: Vec<(String, bool)>,
}

/// 要產生的部分。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    Whole,
    /// 現有的外觀已有邊框或底色。
    Text,
}

/// 規格允許的顏色分量，超出範圍時取最接近的值。
fn levels(value: &Value) -> Result<Vec<f64>> {
    let items = value.array()?;
    if !matches!(items.len(), 0 | 1 | 3 | 4) {
        return Err(Error::Malformed);
    }
    items
        .iter()
        .map(|value| Ok(value.number()?.clamp(0., 1.)))
        .collect()
}

/// 遮罩符號。
fn is_mask(ch: char) -> bool {
    matches!(ch, '*' | '•' | '●' | '·' | '∙' | '⚫' | '＊' | '\u{F0B7}') || ch.is_whitespace()
}

fn is_number(value: &Value) -> bool {
    value.number().is_ok()
}

impl Field {
    fn has(&self, flag: i64) -> bool {
        self.flags.unwrap_or(0) & flag != 0
    }

    pub(super) fn is_password(&self) -> bool {
        self.has(PASSWORD)
    }
}

impl Interpreter<'_, '_> {
    /// 由欄位往上層尋找屬性。
    fn inherited(&mut self, dict: &Dict, key: &[u8]) -> Result<Option<Value>> {
        let mut owner: Option<Rc<Value>> = None;
        for _ in 0..MAX_FIELD_DEPTH {
            let dict = match &owner {
                Some(owner) => owner.dict()?,
                None => dict,
            };
            match field(dict, key) {
                Some(value) if !matches!(value, Value::Null) && !self.undefined(value) => {
                    return Ok(Some(value.clone()));
                }
                _ => {}
            }
            let Some(parent) = field(dict, b"Parent") else {
                return Ok(None);
            };
            owner = self.resolver.direct_value(parent)?;
            if owner.is_none() {
                return Ok(None);
            }
        }
        Ok(None)
    }

    /// 由欄位往上層尋找並解讀屬性。損壞時視為沒有。
    fn attribute<T>(
        &mut self,
        dict: &Dict,
        key: &[u8],
        parse: impl FnOnce(&Value) -> Result<T>,
    ) -> Result<Option<T>> {
        let Some(value) = tolerate(self.inherited(dict, key))?.flatten() else {
            return Ok(None);
        };
        let Some(direct) = tolerate(self.resolver.settled(&value))? else {
            return Ok(None);
        };
        tolerate(parse(direct.as_deref().unwrap_or(&value)))
    }

    /// 欄位值的字串。較長的文字可存成串流。
    fn value_texts(&mut self, dict: &Dict) -> Result<Vec<String>> {
        let Some(value) = self.inherited(dict, b"V")? else {
            return Ok(Vec::new());
        };
        if let Value::Ref(id) = value {
            let object = self.resolver.dereference(id)?;
            if object.has_stream() {
                let bytes = self.resolver.decode(&object)?;
                // 不完整的資料仍可顯示，不影響之後的警告。
                self.resolver.take_partial();
                return Ok(vec![decode_text(&bytes, MAX_TEXT).0]);
            }
        }
        let direct = self.resolver.settled(&value)?;
        let mut left = MAX_TEXT;
        let mut text = |value: &Value| {
            let text = decode_text(value.bytes()?, left).0;
            left -= text.chars().count().min(left);
            Ok(text)
        };
        match direct.as_deref().unwrap_or(&value) {
            Value::Array(items) => items.iter().take(MAX_OPTIONS).map(text).collect(),
            Value::Bytes(bytes) if bytes.is_empty() => Ok(Vec::new()),
            value => Ok(vec![text(value)?]),
        }
    }

    /// 選項的匯出值與顯示文字。
    fn options(&mut self, dict: &Dict) -> Result<Vec<[String; 2]>> {
        let options = self.attribute(dict, b"Opt", |value| {
            let mut left = MAX_TEXT;
            let mut text = |value: &Value| {
                let text = decode_text(value.bytes()?, left).0;
                left -= text.chars().count().min(left);
                Ok(text)
            };
            let items = value.array()?.iter().take(MAX_OPTIONS);
            items
                .map(|item| {
                    Ok(match item {
                        Value::Array(pair) => match pair.as_slice() {
                            [export, shown, ..] => [text(export)?, text(shown)?],
                            _ => return Err(Error::Malformed),
                        },
                        item => {
                            let text = text(item)?;
                            [text.clone(), text]
                        }
                    })
                })
                .collect::<Result<Vec<_>>>()
        })?;
        Ok(options.unwrap_or_default())
    }

    /// 文字與選擇欄位應該顯示的文字。無法解讀時為 `None`。
    pub(super) fn shown(
        &mut self,
        dict: &Dict,
        kind: AnnotationKind,
        entry: &Field,
    ) -> Result<Option<Shown>> {
        let Some(values) = tolerate(self.value_texts(dict))? else {
            return Ok(None);
        };
        if kind != AnnotationKind::ChoiceField {
            let text = values.into_iter().next().unwrap_or_default();
            return Ok(Some(Shown {
                items: vec![(text, true)],
            }));
        }
        let options = self.options(dict)?;
        if entry.has(COMBO) {
            let value = values.into_iter().next().unwrap_or_default();
            // 可編輯的欄位可以有選項以外的值。
            let shown = options.into_iter().find(|[export, _]| *export == value);
            let text = shown.map_or(value, |[_, shown]| shown);
            return Ok(Some(Shown {
                items: vec![(text, true)],
            }));
        }
        if options.is_empty() {
            let items = values.into_iter().map(|text| (text, true)).collect();
            return Ok(Some(Shown { items }));
        }
        let chosen = self.attribute(dict, b"I", |value| {
            let items = value.array()?.iter().take(MAX_OPTIONS);
            items.map(Value::int).collect::<Result<Vec<_>>>()
        })?;
        let mut selected = vec![false; options.len()];
        if let Some(chosen) = chosen.filter(|chosen| !chosen.is_empty()) {
            for index in chosen {
                let found = usize::try_from(index).ok();
                if let Some(selected) = found.and_then(|index| selected.get_mut(index)) {
                    *selected = true;
                }
            }
        } else {
            let values: std::collections::HashSet<_> = values.iter().map(String::as_str).collect();
            for (selected, [export, shown]) in selected.iter_mut().zip(&options) {
                *selected = values.contains(export.as_str()) || values.contains(shown.as_str());
            }
        }
        let shown = options.into_iter().map(|[_, shown]| shown);
        Ok(Some(Shown {
            items: shown.zip(selected).collect(),
        }))
    }

    /// 解讀 `DA`。損壞的部分使用預設值。
    fn text_style(&mut self, dict: &Dict, form: &AcroForm) -> Result<TextStyle> {
        let bytes = self.attribute(dict, b"DA", |value| value.bytes().map(<[u8]>::to_vec))?;
        let Some(bytes) = bytes.or_else(|| form.text.clone()) else {
            return Ok(TextStyle::default());
        };
        let mut style = TextStyle::default();
        let mut meter = Meter::new(self.cancel, 64);
        let mut parser = Parser::new(&bytes, 0, &mut meter).lenient();
        let mut args: Vec<Value> = Vec::new();
        loop {
            parser.skip()?;
            let Some(byte) = parser.peek() else {
                return Ok(style);
            };
            if matches!(
                byte,
                b'/' | b'(' | b'<' | b'[' | b'+' | b'-' | b'.' | b'0'..=b'9'
            ) {
                let Some(value) = tolerate(parser.value())? else {
                    return Ok(style);
                };
                push(&mut args, value)?;
                continue;
            }
            let Some(op) = tolerate(parser.word())? else {
                return Ok(style);
            };
            let count = match op {
                b"g" => 1,
                b"rg" => 3,
                b"k" => 4,
                b"Tf" => 2,
                _ => 0,
            };
            let used = args.len().checked_sub(count).and_then(|at| args.get(at..));
            match used {
                Some([Value::Name(name), size]) if op == b"Tf" => {
                    if let Ok(size) = size.number() {
                        (style.font, style.size) = (Some(name.clone()), size.abs());
                    }
                }
                Some(values) if op != b"Tf" && count > 0 && values.iter().all(is_number) => {
                    style.color = levels(&Value::Array(values.to_vec()))?;
                }
                _ => {}
            }
            args.clear();
        }
    }

    /// 註解本身的邊框寬度與樣式。
    fn border(&mut self, dict: &Dict) -> Result<(f64, BorderStyle)> {
        let dashes = |value: &Value| {
            let items = value.array()?.iter().take(16);
            let items = items.map(Value::number).collect::<Result<Vec<_>>>()?;
            let usable = items.iter().all(|&length| (0. ..=1e4).contains(&length))
                && items.iter().any(|&length| length > 0.);
            usable.then_some(items).ok_or(Error::Malformed)
        };
        if let Some(value) = field(dict, b"BS").filter(|value| !self.undefined(value)) {
            let found = with_value(self.resolver, value, |resolver, value| {
                let style = value.dict()?;
                let width = tolerate(lookup(resolver, style, b"W", Value::number))?.flatten();
                let kind = tolerate(name_field(resolver, style, b"S"))?.flatten();
                let kind = match kind.as_deref() {
                    Some(b"D") => {
                        let dash = tolerate(lookup(resolver, style, b"D", dashes))?.flatten();
                        BorderStyle::Dashed(dash.unwrap_or_else(|| vec![3.]))
                    }
                    Some(b"B") => BorderStyle::Beveled,
                    Some(b"I") => BorderStyle::Inset,
                    Some(b"U") => BorderStyle::Underline,
                    _ => BorderStyle::Solid,
                };
                Ok((width.unwrap_or(1.), kind))
            });
            if let Some(found) = tolerate(found)? {
                return Ok(found);
            }
        }
        let found = lookup(self.resolver, dict, b"Border", |value| {
            let items = value.array()?;
            let width = items.get(2).ok_or(Error::Malformed)?.number()?;
            let style = match items.get(3).map(dashes) {
                Some(Ok(dash)) => BorderStyle::Dashed(dash),
                _ => BorderStyle::Solid,
            };
            Ok((width, style))
        });
        Ok(tolerate(found)?
            .flatten()
            .unwrap_or((1., BorderStyle::Solid)))
    }

    /// 核取方塊與單選按鈕是否選取。無法得知時為 `None`。
    fn is_on(&mut self, dict: &Dict, entry: &Field) -> Result<Option<bool>> {
        if let Some(state) = tolerate(name_field(self.resolver, dict, b"AS"))?.flatten() {
            return Ok(Some(state != b"Off"));
        }
        Ok(match &entry.value {
            None | Some(FieldValue::None) => Some(false),
            Some(FieldValue::Name(name)) if name == b"Off" => Some(false),
            // 選項的值屬於整組，沒有外觀就不知道哪一個按鈕代表這個值。
            _ if entry.has(RADIO) => None,
            Some(FieldValue::Name(_)) => Some(true),
            _ => None,
        })
    }

    /// 排出欄位的外觀。不支援的種類、無法解讀或沒有可見內容時為 `None`。
    pub(super) fn compose_field(
        &mut self,
        dict: &Dict,
        kind: AnnotationKind,
        entry: &Field,
        form: &AcroForm,
        size: [f64; 2],
        scope: Scope,
    ) -> Result<Option<Appearance>> {
        let made = self.compose_widget(dict, kind, entry, form, size, scope);
        let made = tolerate(made)?.flatten();
        self.resolver.take_feature();
        Ok(made)
    }

    fn compose_widget(
        &mut self,
        dict: &Dict,
        kind: AnnotationKind,
        entry: &Field,
        form: &AcroForm,
        size: [f64; 2],
        scope: Scope,
    ) -> Result<Option<Appearance>> {
        let supported = match kind {
            AnnotationKind::TextField | AnnotationKind::ChoiceField => true,
            AnnotationKind::ButtonField => !entry.has(PUSH_BUTTON),
            _ => false,
        };
        if !supported || !size.iter().all(|side| (1e-3..=1e6).contains(side)) {
            return Ok(None);
        }
        let mut look = Dict::new();
        if let Some(value) = field(dict, b"MK").filter(|value| !self.undefined(value)) {
            let found = with_value(self.resolver, value, |_, value| Ok(value.dict()?.clone()));
            look = tolerate(found)?.unwrap_or_default();
        }
        let mut color = |key: &[u8]| -> Result<Vec<f64>> {
            let found = lookup(self.resolver, &look, key, levels);
            Ok(tolerate(found)?.flatten().unwrap_or_default())
        };
        let (border, background) = (color(b"BC")?, color(b"BG")?);
        let rotation = tolerate(lookup(self.resolver, &look, b"R", Value::int))?.flatten();
        let caption = tolerate(lookup(self.resolver, &look, b"CA", |value| {
            Ok(decode_text(value.bytes()?, 1).0.chars().next())
        }))?;
        let caption = caption.flatten().flatten().and_then(Mark::from_char);
        let (width, border_style) = self.border(dict)?;
        let body = match kind {
            AnnotationKind::TextField => self.text_body(dict, entry)?,
            AnnotationKind::ChoiceField => self.choice_body(dict, entry)?,
            _ => {
                let default = if entry.has(RADIO) {
                    Mark::Circle
                } else {
                    Mark::Check
                };
                match self.is_on(dict, entry)? {
                    Some(true) => Some(Body::Mark(caption.unwrap_or(default))),
                    Some(false) => Some(Body::Empty),
                    None => None,
                }
            }
        };
        let Some(body) = body else {
            return Ok(None);
        };
        let style = self.text_style(dict, form)?;
        let align = self.attribute(dict, b"Q", Value::int)?.or(form.align);
        let round = entry.has(RADIO) && matches!(caption, None | Some(Mark::Circle));
        let is_button = kind == AnnotationKind::ButtonField;
        let mut widget = Widget {
            size,
            rotation: rotation.unwrap_or(0),
            background,
            border,
            border_width: width.clamp(0., size[0].min(size[1]) / 2.),
            border_style,
            outline: if is_button && round {
                Outline::Ellipse
            } else {
                Outline::Rectangle
            },
            font_size: style.size,
            color: style.color,
            align: match align {
                Some(1) => Align::Center,
                Some(2) => Align::Right,
                _ => Align::Left,
            },
            body,
        };
        if scope == Scope::Text {
            widget.border.clear();
            widget.background.clear();
        }
        let chosen = match &style.font {
            Some(name) if !is_button => self.named_face(name, form)?,
            _ => None,
        };
        let made = widget.appearance(&mut FieldFaces { page: self, chosen })?;
        Ok(made.filter(|made| scope == Scope::Whole || !made.fonts.is_empty()))
    }

    /// 無法解讀欄位值時為 `None`。
    fn text_body(&mut self, dict: &Dict, entry: &Field) -> Result<Option<Body>> {
        let Some(shown) = self.shown(dict, AnnotationKind::TextField, entry)? else {
            return Ok(None);
        };
        let text = shown.items.into_iter().next().unwrap_or_default().0;
        if text.is_empty() {
            return Ok(Some(Body::Empty));
        }
        if entry.is_password() {
            return Ok(Some(Body::Line("*".repeat(text.chars().count()))));
        }
        if entry.has(MULTILINE) {
            return Ok(Some(Body::Paragraphs(text)));
        }
        let cells = if entry.has(COMB) && !entry.has(FILE_SELECT) {
            self.attribute(dict, b"MaxLen", Value::int)?
        } else {
            None
        };
        let cells = cells.filter(|cells| (1..=MAX_CELLS).contains(cells));
        Ok(Some(match cells.and_then(|cells| cells.try_into().ok()) {
            Some(cells) => Body::Comb(text, cells),
            None => Body::Line(text),
        }))
    }

    fn choice_body(&mut self, dict: &Dict, entry: &Field) -> Result<Option<Body>> {
        let Some(shown) = self.shown(dict, AnnotationKind::ChoiceField, entry)? else {
            return Ok(None);
        };
        let mut items = shown.items;
        if entry.has(COMBO) {
            let text = items.into_iter().next().unwrap_or_default().0;
            return Ok(Some(if text.is_empty() {
                Body::Empty
            } else {
                Body::Line(text)
            }));
        }
        let top = self.attribute(dict, b"TI", Value::int)?;
        let top = top.and_then(|top| usize::try_from(top).ok()).unwrap_or(0);
        items.drain(..top.min(items.len()));
        Ok(Some(Body::Options(items)))
    }

    /// `DA` 指定的字型。不存在、直排、Type 3 或無法讀取時為 `None`。
    fn named_face(&mut self, name: &[u8], form: &AcroForm) -> Result<Option<usize>> {
        if let Some(&known) = self.faces.named.get(name) {
            return Ok(known);
        }
        if self.faces.named.len() >= MAX_FACES {
            return Ok(None);
        }
        let found = self.load_named(name, form);
        let found = tolerate(found)?.flatten();
        self.faces.named.insert(name.to_vec(), found);
        Ok(found)
    }

    fn load_named(&mut self, name: &[u8], form: &AcroForm) -> Result<Option<usize>> {
        let Some(resources) = &form.resources else {
            return Ok(None);
        };
        let Some(fonts) = field(resources.dict()?, b"Font") else {
            return Ok(None);
        };
        let value = with_value(self.resolver, fonts, |_, fonts| {
            Ok(field(fonts.dict()?, name).cloned())
        })?;
        let Some(value) = value.filter(|value| !self.undefined(value)) else {
            return Ok(None);
        };
        let font = Self::font(self.resolver, &mut self.fonts, &mut self.font_bytes, &value)?;
        if font.is_vertical() || font.type3.is_some() {
            return Ok(None);
        }
        let mut table = HashMap::new();
        // 簡單字型只用第一個位元組，複合字型的一個位元組字碼也會在這裡讀到。
        let last: u16 = if font.is_composite() {
            u16::MAX
        } else {
            u16::from(u8::MAX)
        };
        for value in 0..=last {
            if value % 4096 == 0 {
                cancelled(self.cancel)?;
            }
            let bytes = if font.is_composite() {
                value.to_be_bytes()
            } else {
                [value.to_le_bytes()[0], 0]
            };
            let Some(code) = tolerate(font.read_code(&bytes))? else {
                continue;
            };
            let Some((text, _)) = tolerate(font.lookup(code))? else {
                continue;
            };
            let mut chars = text.chars();
            if let (Some(ch), None, 1 | 2) = (chars.next(), chars.next(), code.length) {
                table.try_reserve(1).map_err(|_| Error::Limit)?;
                table.entry(ch).or_insert((bytes, code.length));
            }
        }
        let size = table.capacity() * size_of::<(char, ([u8; 2], usize))>();
        let lease = Lease::reserve(&self.resolver.pool(), size)?;
        let reference = match value {
            Value::Ref(id) => Some(id),
            _ => None,
        };
        self.add_face(font, reference, Codes::Table(table, lease))
            .map(Some)
    }

    fn add_face(
        &mut self,
        font: Rc<Font>,
        reference: Option<ObjectRef>,
        codes: Codes,
    ) -> Result<usize> {
        let index = self.faces.faces.len();
        let reference = match reference {
            Some(id) => id,
            None => reserved(index + 1)?,
        };
        self.fonts.try_reserve(1).map_err(|_| Error::Limit)?;
        self.fonts.insert(reference, Rc::clone(&font));
        push(
            &mut self.faces.faces,
            Face {
                font,
                reference,
                codes,
            },
        )?;
        Ok(index)
    }

    /// Helvetica 為 0，之後依序是 [`ASIAN`]。
    fn builtin_face(&mut self, index: usize) -> Result<Option<usize>> {
        let Some(&known) = self.faces.builtin.get(index) else {
            return Ok(None);
        };
        if known.is_some() {
            return Ok(known);
        }
        let name = |text: &str| Value::Name(text.as_bytes().to_vec());
        let entry = |key: &str, value: Value| (key.as_bytes().to_vec(), value);
        let dict = |entries: Vec<(Vec<u8>, Value)>| Value::Dict(Rc::new(Dict::from_iter(entries)));
        let asian = index.checked_sub(1).and_then(|index| ASIAN.get(index));
        let (font, codes) = if let Some(&(face, encoding, ordering)) = asian {
            let system = dict(vec![
                entry("Registry", Value::Bytes(b"Adobe".to_vec())),
                entry("Ordering", Value::Bytes(ordering.as_bytes().to_vec())),
                entry("Supplement", Value::Int(0)),
            ]);
            let descriptor = dict(vec![
                entry("Type", name("FontDescriptor")),
                entry("FontName", name(face)),
                entry("Flags", Value::Int(4)),
                entry("Ascent", Value::Int(880)),
                entry("Descent", Value::Int(-120)),
            ]);
            let descendant = dict(vec![
                entry("Type", name("Font")),
                entry("Subtype", name("CIDFontType2")),
                entry("BaseFont", name(face)),
                entry("CIDSystemInfo", system),
                entry("FontDescriptor", descriptor),
                entry("DW", Value::Int(1000)),
            ]);
            let font = dict(vec![
                entry("Type", name("Font")),
                entry("Subtype", name("Type0")),
                entry("BaseFont", name(face)),
                entry("Encoding", name(encoding)),
                entry("DescendantFonts", Value::Array(vec![descendant])),
            ]);
            (Rc::new(Font::load(self.resolver, &font)?), Codes::Utf16)
        } else {
            let font = self.fallback_font()?;
            let mut table = HashMap::new();
            for value in 32..=u8::MAX {
                let (text, _) = font.lookup(font.read_code(&[value])?)?;
                if let Some(ch) = text.chars().next() {
                    table.entry(ch).or_insert(([value, 0], 1));
                }
            }
            let lease = Lease::reserve(&self.resolver.pool(), 0)?;
            (font, Codes::Table(table, lease))
        };
        let face = self.add_face(font, None, codes)?;
        self.faces.builtin[index] = Some(face);
        Ok(Some(face))
    }

    /// 依序尋找有字形的字型。都沒有時使用第一個能表示該字的字型。
    fn find_glyph(&mut self, chosen: Option<usize>, ch: char) -> Result<Option<Glyph>> {
        // 只取文字時不需要字形。沒有已安裝字型時，替代字型都沒有字形，只用來表示文字。
        let has_installed = self.cells.is_none() && self.resolver.uses_installed_fonts();
        let fallbacks = if has_installed { 1 + ASIAN.len() } else { 2 };
        let mut first = None;
        let mut index = 0;
        let mut candidate = chosen;
        loop {
            let face = match candidate.take() {
                Some(face) => Some(face),
                None if index < fallbacks && (has_installed || first.is_none()) => {
                    index += 1;
                    self.builtin_face(index - 1)?
                }
                None => return Ok(first),
            };
            let Some(face) = face.and_then(|face| Some((face, self.faces.faces.get(face)?))) else {
                continue;
            };
            let (number, face) = face;
            let mut buffer = [0; 4];
            let bytes = match &face.codes {
                Codes::Table(table, _) => match table.get(&ch) {
                    Some((bytes, length)) => &bytes[..*length],
                    None => continue,
                },
                Codes::Utf16 => {
                    let mut units = [0; 2];
                    let units = ch.encode_utf16(&mut units);
                    let mut length = 0;
                    for (target, unit) in buffer.chunks_exact_mut(2).zip(units.iter()) {
                        target.copy_from_slice(&unit.to_be_bytes());
                        length += 2;
                    }
                    &buffer[..length]
                }
            };
            let code = face.font.read_code(bytes)?;
            let width = face.font.advance(code).value() / 1000.;
            let glyph = Glyph::new(number, bytes, width).filter(|_| width.is_finite());
            if self.cells.is_some() && glyph.is_some() {
                return Ok(glyph);
            }
            let outline = face.font.outline(code, &self.resolver.pool(), self.cancel);
            // 字形 0 是缺字的符號。
            if tolerate(outline)?
                .flatten()
                .is_some_and(|glyph| glyph.gid != 0)
            {
                return Ok(glyph);
            }
            first = first.or(glyph);
        }
    }

    /// 執行產生的外觀。失敗時還原，回傳 `false`。
    pub(super) fn draw_generated(
        &mut self,
        made: &Appearance,
        owner: ObjectRef,
        graphics: super::Graphics,
    ) -> Result<bool> {
        let mut fonts = Dict::new();
        for &font in &made.fonts {
            let reference = match font {
                Resource::Face(face) => {
                    let face = self.faces.faces.get(face).ok_or(Error::Malformed)?;
                    face.reference
                }
                Resource::Dingbats => {
                    let reference = reserved(0)?;
                    if !self.faces.has_marks {
                        let font = Rc::new(Font::marks(self.resolver)?);
                        self.fonts.insert(reference, font);
                        self.faces.has_marks = true;
                    }
                    reference
                }
            };
            fonts.insert(font.name().into_bytes(), Value::Ref(reference));
        }
        let resources = Dict::from([(b"Font".to_vec(), Value::Dict(Rc::new(fonts)))]);
        let mark = self.mark();
        self.invocations = self.invocations.checked_add(1).ok_or(Error::Limit)?;
        self.generating = true;
        let done = self.stream(
            &made.content,
            &[(0, owner)],
            &resources,
            graphics,
            self.invocations,
            StreamKind::Content,
        );
        self.generating = false;
        self.current = None;
        if tolerate(done)?.is_none() {
            self.rollback(&mark);
            return Ok(false);
        }
        if made.skipped > 0 {
            self.lose(
                super::WarningCause::MissingGlyphs,
                Some("表單欄位".to_owned()),
            )?;
        }
        Ok(true)
    }

    /// 密碼欄位的現有外觀只有遮罩符號與簡單的裝飾。
    pub(super) fn shows_mask(&self, events: Range<usize>) -> bool {
        let mut segments = 0;
        self.events.get(events).is_some_and(|events| {
            events.iter().all(|event| match event {
                Event::Text(text) => !text.char_proc && text.cluster.text.chars().all(is_mask),
                Event::Path(path) => {
                    segments += path.segments.len();
                    segments <= MAX_DECORATION
                        && !path
                            .segments
                            .iter()
                            .any(|segment| matches!(segment, PathSegment::Cubic(_)))
                }
                Event::Image(_) => false,
                _ => true,
            })
        })
    }
}

impl Shown {
    /// 畫出的文字是否與欄位值相同。清單只看選取的項目。
    pub(super) fn matches(&self, drawn: &str, kind: AnnotationKind, entry: &Field) -> bool {
        let is_list = kind == AnnotationKind::ChoiceField && !entry.has(COMBO);
        self.items
            .iter()
            .filter(|(_, selected)| *selected)
            .all(|(text, _)| {
                let text: String = super::annotation::squeezed(text.chars()).collect();
                if is_list {
                    drawn.contains(&text)
                } else {
                    drawn == text
                }
            })
    }
}

impl Mark {
    /// `CA` 的第一個字，依 `ZapfDingbats` 的字碼或符號本身。
    fn from_char(ch: char) -> Option<Self> {
        Some(match ch {
            '✓' | '✔' => Self::Check,
            '●' | '•' => Self::Circle,
            '✕' | '✖' | '✗' | '✘' => Self::Cross,
            '◆' => Self::Diamond,
            '■' => Self::Square,
            '★' => Self::Star,
            ch => return Self::from_code(ch.into()),
        })
    }
}
