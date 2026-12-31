//! 內容串流的容錯。
//!
//! 標準的內容不經過這裡。運算子執行失敗後才還原狀態，能合理補救就重試，
//! 否則只略過該處並警告。取消與資源上限不在補救範圍。

use std::rc::Rc;

use super::annotation::{AnnotationKind, Mark, WarningCause, recoverable};
use super::pattern::{Pattern, Tally};
use super::{Frame, Interpreter, Marked, Matrix};
use crate::font::Font;
use crate::image::{ImageAsset, Interpolation};
use crate::syntax::is_pdf_whitespace;
use crate::syntax::object::{Dict, Parser, Value, field, required};
use crate::syntax::resolver::printable;
use crate::{Error, Result, Source};

/// 運算子的運算元數。數量不固定或不認得時為 `None`。
fn arity(op: &[u8]) -> Option<usize> {
    Some(match op {
        b"q" | b"Q" | b"BT" | b"ET" | b"T*" | b"EMC" | b"W" | b"W*" | b"h" | b"n" | b"f" | b"F"
        | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"s" | b"S" | b"BX" | b"EX" => 0,
        b"w" | b"J" | b"j" | b"M" | b"i" | b"ri" | b"gs" | b"Do" | b"sh" | b"cs" | b"CS"
        | b"Tc" | b"Tw" | b"Tz" | b"TL" | b"Ts" | b"Tr" | b"Tj" | b"TJ" | b"'" | b"g" | b"G"
        | b"BMC" | b"MP" => 1,
        b"m" | b"l" | b"Td" | b"TD" | b"Tf" | b"d" | b"BDC" | b"DP" => 2,
        b"\"" | b"rg" | b"RG" => 3,
        b"re" | b"v" | b"y" | b"k" | b"K" => 4,
        b"c" | b"cm" | b"Tm" => 6,
        _ => return None,
    })
}

/// 需要文字物件的運算子。
fn needs_text(op: &[u8]) -> bool {
    matches!(
        op,
        b"Tm" | b"Td" | b"TD" | b"T*" | b"Tj" | b"TJ" | b"'" | b"\""
    )
}

/// 找不到時可指出名稱的資源：類別、說明與名稱。
fn named<'a>(op: &[u8], args: &'a [Value]) -> Option<(&'static [u8], &'static str, &'a [u8])> {
    let (group, title, value): (&[u8], _, _) = match op {
        b"Do" => (b"XObject", "圖片或表單", args.first()),
        b"gs" => (b"ExtGState", "圖形狀態", args.first()),
        b"sh" => (b"Shading", "漸層", args.first()),
        b"cs" | b"CS" => (b"ColorSpace", "色彩空間", args.first()),
        b"scn" | b"SCN" => (b"Pattern", "圖樣", args.last()),
        b"Tf" => (b"Font", "字型", args.first()),
        _ => return None,
    };
    Some((group, title, value?.name().ok()?))
}

/// 運算子執行前的進度。
pub(super) struct Checkpoint {
    mark: Mark,
    tally: Tally,
    clip_id: Option<usize>,
}

impl Interpreter<'_, '_> {
    pub(super) fn checkpoint(&self, frame: &Frame) -> Checkpoint {
        Checkpoint {
            mark: self.mark(),
            tally: self.painting.tally,
            clip_id: frame.graphics.clip_id,
        }
    }

    /// 移除失敗的運算子已送出的事件，以及指向它們的狀態。
    fn undo(&mut self, before: &Checkpoint, frame: &mut Frame) {
        self.rollback(&before.mark);
        self.painting.tally = before.tally;
        frame.graphics.clip_id = before.clip_id;
        if let Some(text) = &mut frame.text {
            let events = self.events.len();
            let kept = text.clip_glyphs.partition_point(|&index| index < events);
            text.clip_glyphs.truncate(kept);
        }
    }

    /// 記錄頁面內容的瑕疵。隱藏圖層內的內容本來就不顯示，不必警告。
    pub(super) fn lose(&mut self, cause: WarningCause, feature: Option<String>) -> Result<()> {
        if self.muted > 0 {
            return Ok(());
        }
        self.warn(cause, AnnotationKind::Other, feature)
    }

    /// 錯誤可略過時記錄並繼續，否則往外傳。
    pub(super) fn excuse(&mut self, code: Error, cause: WarningCause, feature: &str) -> Result<()> {
        if !recoverable(code) {
            return Err(code);
        }
        let detail = self.resolver.take_feature();
        self.lose(cause, detail.or_else(|| Some(feature.to_owned())))
    }

    /// 解碼時遺漏資料的串流已保留能解出的部分。
    pub(super) fn note_partial(&mut self, cause: WarningCause) -> Result<()> {
        if self.resolver.take_partial() {
            self.lose(cause, None)?;
        }
        Ok(())
    }

    /// 補救執行失敗的運算子。無法補救時略過並警告。
    pub(super) fn recover(
        &mut self,
        code: Error,
        (op, args): (&[u8], &[Value]),
        resources: &Dict,
        frame: &mut Frame,
        source: Source,
        before: &Checkpoint,
    ) -> Result<()> {
        if !recoverable(code) {
            return Err(code);
        }
        let feature = self.resolver.take_feature();
        self.undo(before, frame);
        if needs_text(op) && frame.text.is_none() {
            self.apply(b"BT", &[], resources, frame, source)?;
            return self.attempt(op, args, resources, frame, source);
        }
        let count = arity(op);
        if let Some(extra) = count.and_then(|count| args.len().checked_sub(count)) {
            if extra > 0 {
                return self.attempt(op, &args[extra..], resources, frame, source);
            }
        }
        match op {
            // 多餘的結束運算子沒有對應的開始，標記點只提供附加資訊，都不影響結果。
            b"Q" | b"EX" | b"ET" | b"h" | b"MP" | b"DP" => return Ok(()),
            b"EMC" if frame.marked.is_empty() && code == Error::Malformed => return Ok(()),
            b"BT" => {
                self.attempt(b"ET", &[], resources, frame, source)?;
                return self.attempt(op, args, resources, frame, source);
            }
            // 標記只提供附加資訊，仍須與之後的 `EMC` 成對。
            b"BMC" | b"BDC" => {
                frame.marked.push(Marked::Plain)?;
                return Ok(());
            }
            b"Tr" => {
                if let Some(Ok(mode @ 0..=7)) = args.first().map(Value::int) {
                    frame.graphics.text.rendering = u8::try_from(mode).unwrap_or(0);
                    return Ok(());
                }
            }
            b"Tf" => {
                if let [font @ Value::Name(name), size] = args {
                    let size = size.number().unwrap_or(0.);
                    let known = self.has_resource(resources, b"Font", name);
                    let usable = !known || self.is_simple_font(resources, font)?;
                    let style = &mut frame.graphics.text;
                    style.size = size;
                    style.font = None;
                    if usable {
                        let fallback = self.fallback_font()?;
                        let style = &mut frame.graphics.text;
                        style.font_name = Rc::from(fallback.name.as_slice());
                        style.font = Some(fallback);
                    }
                }
            }
            b"sc" | b"SC" | b"scn" | b"SCN" => {
                let stroke = op[0].is_ascii_uppercase();
                if matches!(args.last(), Some(Value::Name(_))) {
                    // 沿用先前的顏色會蓋住其他內容，因此不塗色。
                    let slot = if stroke {
                        &mut frame.graphics.stroke_pattern
                    } else {
                        &mut frame.graphics.fill_pattern
                    };
                    *slot = Some(Pattern::missing());
                } else if let Some(op) = device_operator(args.len(), op) {
                    // 色彩空間無法解讀時，由分量數推斷。
                    if args.iter().all(|value| value.number().is_ok()) {
                        self.lose(
                            WarningCause::ApproximatedContent,
                            Some("分量數不符的顏色".to_owned()),
                        )?;
                        return self.attempt(op, args, resources, frame, source);
                    }
                }
            }
            _ => {}
        }
        let (cause, feature) = self.explain((op, args), resources, count, feature);
        self.lose(cause, feature)
    }

    /// 以調整後的運算元再執行一次。
    fn attempt(
        &mut self,
        op: &[u8],
        args: &[Value],
        resources: &Dict,
        frame: &mut Frame,
        source: Source,
    ) -> Result<()> {
        let before = self.checkpoint(frame);
        match self.apply(op, args, resources, frame, source) {
            Err(code) => self.recover(code, (op, args), resources, frame, source, &before),
            Ok(()) => Ok(()),
        }
    }

    fn explain(
        &mut self,
        (op, args): (&[u8], &[Value]),
        resources: &Dict,
        count: Option<usize>,
        feature: Option<String>,
    ) -> (WarningCause, Option<String>) {
        if let Some((group, title, name)) = named(op, args) {
            if !self.has_resource(resources, group, name) {
                let name = printable(name);
                return (
                    WarningCause::MissingResource,
                    Some(format!("{title} {name}")),
                );
            }
        }
        let known = count.is_some() || matches!(op, b"sc" | b"SC" | b"scn" | b"SCN");
        let feature = feature.filter(|_| known).unwrap_or_else(|| {
            // 不認得的名稱可能只是雜訊，不逐一列出。
            if known {
                format!("運算子 {}", printable(op))
            } else {
                "不認得的運算子".to_owned()
            }
        });
        (WarningCause::SkippedContent, Some(feature))
    }

    fn has_resource(&mut self, resources: &Dict, group: &[u8], name: &[u8]) -> bool {
        let Some(group) = field(resources, group) else {
            return false;
        };
        let Ok(direct) = self.resolver.direct_value(group) else {
            return false;
        };
        let group = direct.as_deref().unwrap_or(group);
        let value = group.dict().ok().and_then(|group| field(group, name));
        value.is_some_and(|value| !self.undefined(value))
    }

    /// 一個位元組對應一個字碼的字型。複合字型的字碼無法以其他字型解讀。
    fn is_simple_font(&mut self, resources: &Dict, font: &Value) -> Result<bool> {
        let subtype = super::resource(
            self.resolver,
            resources,
            b"Font",
            font.name()?,
            |resolver, value| {
                crate::font::with_value(resolver, value, |resolver, value| {
                    crate::font::name(resolver, value.dict()?, b"Subtype")
                })
            },
        );
        match subtype {
            Err(code) if !recoverable(code) => Err(code),
            subtype => Ok(!matches!(subtype.ok().flatten().as_deref(), Some(b"Type0"))),
        }
    }

    /// 替代無法使用的字型，字碼視為 `WinAnsiEncoding`。
    pub(super) fn fallback_font(&mut self) -> Result<Rc<Font>> {
        if let Some(font) = &self.fallback {
            return Ok(Rc::clone(font));
        }
        let name = |text: &[u8]| Value::Name(text.to_vec());
        let dict = Dict::from([
            (b"Type".to_vec(), name(b"Font")),
            (b"Subtype".to_vec(), name(b"Type1")),
            (b"BaseFont".to_vec(), name(b"Helvetica")),
            (b"Encoding".to_vec(), name(b"WinAnsiEncoding")),
        ]);
        let font = Rc::new(Font::load(self.resolver, &Value::Dict(Rc::new(dict)))?);
        self.fallback = Some(Rc::clone(&font));
        Ok(font)
    }

    /// 內容結束時補上缺少的結束運算子。
    pub(super) fn close(
        &mut self,
        resources: &Dict,
        frame: &mut Frame,
        source: Source,
    ) -> Result<()> {
        while let Some(marked) = frame.marked.last_mut() {
            // 沒有結束位置的替代文字會吃掉後面所有文字，改保留原本的字。
            if matches!(marked, Marked::Text(..)) {
                *marked = Marked::Plain;
            }
            self.attempt(b"EMC", &[], resources, frame, source)?;
        }
        if frame.text.is_some() {
            self.attempt(b"ET", &[], resources, frame, source)?;
        }
        Ok(())
    }

    /// 無法解碼的圖片以透明的空白保留位置。
    pub(super) fn blank_image(
        &mut self,
        code: Error,
        graphics: &super::Graphics,
        source: Source,
    ) -> Result<()> {
        if !recoverable(code) {
            return Err(code);
        }
        self.resolver.take_partial();
        let feature = self.resolver.take_feature();
        let asset = Rc::new(ImageAsset::blank(&self.resolver.pool())?);
        self.commit_image(asset, graphics, source, Interpolation::Off)?;
        self.lose(WarningCause::BlankImage, feature)
    }

    /// 只取文字時，以相同範圍的白色路徑代表圖片，不解碼。半透明的圖片不會遮住文字。
    pub(super) fn outline_image(
        &mut self,
        dict: &Dict,
        graphics: &super::Graphics,
        source: Source,
    ) -> Result<()> {
        let mut is_opaque = true;
        for key in [b"SMask".as_slice(), b"Mask", b"SMaskInData"] {
            is_opaque &= matches!(field(dict, key), None | Some(Value::Null | Value::Int(0)));
        }
        let stencil = crate::font::lookup(self.resolver, dict, b"ImageMask", |value| {
            Ok(matches!(value, Value::True))
        });
        is_opaque &= crate::tolerate(stencil)?.flatten() != Some(true);
        let mut shape = super::PathBuilder::default();
        shape.rectangle(graphics.transform, [0., 0., 1., 1.], None)?;
        let event = super::Event::Path(super::Path {
            source,
            stroke_ctm: graphics.transform,
            blend_mode: graphics.blend_mode,
            glyph_path: false,
            segments: shape.pieces,
            stroke: None,
            fill: Some(([1.; 3], super::FillRule::NonZero)),
            line_width: 0.,
            line_cap: 0,
            line_join: 0,
            miter_limit: 10.,
            dash: super::DashPattern::default(),
            dash_phase: 0.,
            clip: graphics.clip,
            clip_id: self.masked_clip(graphics)?,
            fill_alpha: graphics.fill_alpha * if is_opaque { 1. } else { 0.5 },
            stroke_alpha: 0.,
        });
        self.event(event, graphics.exact, &[])
    }

    /// 移到內嵌圖片的 `EI` 之後。找不到時視為內容到此結束。
    pub(super) fn skip_inline_image(
        parser: &mut Parser<'_, '_, '_>,
        stream: &[u8],
        start: usize,
    ) -> Result<()> {
        let blank = |at: usize| stream.get(at).copied().is_none_or(is_pdf_whitespace);
        let found = (start.max(1)..stream.len()).find(|&at| {
            stream[at..].starts_with(b"EI")
                && blank(at - 1)
                && blank(at + 2)
                // 二進位資料也可能含有 EI，其後應是一般文字。
                && stream[at + 2..]
                    .iter()
                    .take(16)
                    .all(|&byte| is_pdf_whitespace(byte) || (0x20..0x7f).contains(&byte))
        });
        parser.pos = start;
        parser.advance(found.map_or(stream.len(), |at| at + 2) - start)
    }

    /// 表單的外框。缺少或無效時不裁切。
    pub(super) fn form_box(&mut self, dict: &Dict) -> Result<Option<Vec<Value>>> {
        let read = |resolver: &mut crate::syntax::resolver::Resolver<'_>| {
            let bbox = required(dict, b"BBox")?;
            let direct = resolver.settled(bbox)?;
            let bbox = direct.as_deref().unwrap_or(bbox).array()?;
            super::numbers::<4>(bbox)?;
            Ok(bbox.to_vec())
        };
        match read(self.resolver) {
            Err(code) if !recoverable(code) => Err(code),
            bbox => Ok(bbox.ok()),
        }
    }
}

/// 分量數對應的裝置色彩運算子。
fn device_operator(count: usize, op: &[u8]) -> Option<&'static [u8]> {
    let stroke = op.first().is_some_and(u8::is_ascii_uppercase);
    Some(match (count, stroke) {
        (1, false) => b"g",
        (1, true) => b"G",
        (3, false) => b"rg",
        (3, true) => b"RG",
        (4, false) => b"k",
        (4, true) => b"K",
        _ => return None,
    })
}

/// 可用於圖形的矩陣，否則為單位矩陣。
pub(super) fn usable(matrix: Result<Matrix>) -> Result<Matrix> {
    match matrix {
        Err(code) if recoverable(code) => Ok(Matrix::IDENTITY),
        matrix => matrix,
    }
}
