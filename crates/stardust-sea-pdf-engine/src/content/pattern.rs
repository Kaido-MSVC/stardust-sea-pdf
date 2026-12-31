//! 漸層、重複圖樣、透明群組與軟遮罩的解譯。
//!
//! 圖樣填色化為「以路徑裁切，再塗滿裁切範圍」。重複圖樣與軟遮罩的內容只解譯一次，
//! 放在 [`Event::Hidden`] 之後，由使用者以事件索引引用。

use std::cell::Cell;
use std::rc::Rc;

use super::mesh::{self, Mesh};

use super::{
    BlendMode, ClipPath, ClipShape, Event, FillRule, Graphics, Interpreter, Matrix, Path,
    PathBuilder, PathSegment, StreamKind, Text, TextClip, TextStroke, WarningCause, numbers,
};
use crate::buffers::ManagedVec;
use crate::color::ColorSpace;
use crate::font::{lookup, with_value};
use crate::function::{Function, MAX_COMPONENTS};
use crate::syntax::object::{Dict, ObjectRef, Value, field, push, required};
use crate::syntax::resolver::{Object, Resolver};
use crate::{Error, Result};

/// 漸層查色表的格數減一。相鄰兩格的色差不超過一階。
const STEPS: u16 = 1024;

/// 漸層的幾何，座標屬於漸層空間。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Gradient {
    /// 起點與終點。
    Axial([f64; 4]),
    /// 兩圓的圓心與半徑 `[x0, y0, r0, x1, y1, r1]`。
    Radial([f64; 6]),
    /// 顏色是座標的函式。
    Function,
    /// 三角網格或曲面。
    Mesh,
}

/// 軸向與放射以外的漸層資料。
#[derive(Debug)]
pub(crate) enum Surface {
    /// 顏色只取決於查色表的位置。
    Ramp,
    Function(Box<Field>),
    Mesh(Mesh),
}

/// 以座標求色的函式。
#[derive(Debug)]
pub(crate) struct Field {
    /// `[x0, x1, y0, y1]`。
    domain: [f64; 4],
    /// 定義域到漸層空間。
    pub(crate) matrix: Matrix,
    functions: Vec<Function>,
    space: ColorSpace,
    /// 求一次顏色的大略步數。
    pub(crate) cost: usize,
}

impl Field {
    /// 定義域內一點的顏色。範圍之外或無法求值時為 `None`。
    pub(crate) fn color(&self, [x, y]: [f64; 2]) -> Option<[f64; 3]> {
        let [x0, x1, y0, y1] = self.domain;
        if !((x0..=x1).contains(&x) && (y0..=y1).contains(&y)) {
            return None;
        }
        tint(&self.functions, &self.space, &[x, y]).ok()
    }
}

/// 已算好顏色的漸層。
#[derive(Debug)]
pub struct Shading {
    pub gradient: Gradient,
    pub extend: [bool; 2],
    /// 漸層範圍之外的顏色，只用於圖樣。
    background: Option<[f64; 3]>,
    bbox: Option<[f64; 4]>,
    /// 參數由起點至終點等距取樣的 RGB。直接以 RGB 內插的網格沒有查色表。
    colors: ManagedVec<[f64; 3]>,
    pub(crate) surface: Surface,
    average: [f64; 3],
    /// 資料不完整，只有前面的部分。
    partial: bool,
}

impl Shading {
    /// 位置 `position` 的顏色，0 為起點、1 為終點。
    #[must_use]
    pub fn color(&self, position: f64) -> Option<[f64; 3]> {
        let scaled = (position.clamp(0., 1.) * f64::from(STEPS)).round();
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "已限制在查色表範圍內"
        )]
        let index = scaled as usize;
        self.colors.get(index).copied()
    }

    /// 可代表整個漸層的單一顏色。軸向與放射取中點，其餘取中央或頂點的平均。
    #[must_use]
    pub fn average(&self) -> [f64; 3] {
        self.average
    }

    /// 網格的顏色存放查色表的位置，而不是 RGB。
    pub(crate) fn is_ramp(&self) -> bool {
        !self.colors.is_empty()
    }
}

/// 將分量換算為網格頂點的顏色。
pub(super) struct Tone<'a> {
    space: &'a ColorSpace,
    ramp: bool,
    /// 這一頁累計的色彩換算步數。
    work: Cell<usize>,
}

impl Tone<'_> {
    pub(super) fn is_ramp(&self) -> bool {
        self.ramp
    }

    pub(super) fn color(&self, levels: &[f64]) -> Result<[f64; 3]> {
        if self.ramp {
            return Ok([levels.first().copied().unwrap_or(0.), 0., 0.]);
        }
        let mut work = self.work.get();
        super::pay(&mut work, self.space.cost())?;
        self.work.set(work);
        self.space.rgb(levels)
    }
}

/// 依序套用函式與色彩空間。沒有函式時直接以輸入為分量。
fn tint(functions: &[Function], space: &ColorSpace, input: &[f64]) -> Result<[f64; 3]> {
    if functions.is_empty() {
        return space.rgb(input);
    }
    let mut levels = [0.; MAX_COMPONENTS];
    let mut start = 0;
    for function in functions {
        function.eval(input, levels.get_mut(start..).ok_or(Error::Malformed)?)?;
        start += function.outputs();
    }
    space.rgb(levels.get(..start).ok_or(Error::Malformed)?)
}

/// 以漸層塗滿裁切範圍。
#[derive(Debug)]
pub struct Shade {
    pub shading: Rc<Shading>,
    /// 漸層空間到頁面。
    pub matrix: Matrix,
    /// 漸層範圍之外的顏色。
    pub background: Option<[f64; 3]>,
    pub clip: Option<[f64; 4]>,
    pub clip_id: Option<usize>,
    pub alpha: f64,
    pub blend_mode: BlendMode,
}

/// 以重複圖樣塗滿裁切範圍。
#[derive(Debug)]
pub struct Tile {
    /// 圖樣內容所在的 [`Event::Hidden`]。
    pub cell: usize,
    /// 圖樣空間到頁面。內容已依此矩陣換算到頁面座標。
    pub matrix: Matrix,
    pub bbox: [f64; 4],
    pub step: [f64; 2],
    pub clip: Option<[f64; 4]>,
    pub clip_id: Option<usize>,
    pub alpha: f64,
    pub blend_mode: BlendMode,
}

/// 透明群組，內容是其後至 `end` 為止的事件。
#[derive(Debug)]
pub struct Group {
    /// 群組之後第一個事件的索引。
    pub end: usize,
    /// 內容可直接畫到背景，結果與另開緩衝相同。
    pub direct: bool,
    pub isolated: bool,
    /// 內容含有 `Normal` 以外的混合模式。
    pub blended: bool,
    /// 內容的裁切，已套用在各事件上，這裡只用來決定緩衝範圍。
    pub clip: Option<[f64; 4]>,
    pub clip_id: Option<usize>,
    pub mask: Option<usize>,
    pub alpha: f64,
    pub blend_mode: BlendMode,
}

/// 圖形狀態的軟遮罩。
#[derive(Debug)]
pub struct SoftMask {
    /// 遮罩群組內容所在的 [`Event::Hidden`]。
    pub cell: usize,
    /// 亮度遮罩的背景色。以 alpha 為遮罩時為 `None`。
    pub luminosity: Option<[f64; 3]>,
    /// 遮罩群組的外框。
    pub clip: Option<[f64; 4]>,
}

/// 描邊範圍的來源。
#[derive(Debug)]
pub enum Outline {
    /// 頁面座標的路徑。
    Path(ClipPath),
    /// 提供字形輪廓的文字事件。
    Glyph(usize),
}

/// 以描邊範圍裁切。
#[derive(Debug)]
pub struct StrokeClip {
    pub style: TextStroke,
    pub outline: Outline,
}

/// 頁面用到的一種圖樣，尚未配合所在的座標系。
#[derive(Debug)]
pub(super) enum Definition {
    Shading {
        shading: Rc<Shading>,
        matrix: Matrix,
    },
    Tiling {
        id: ObjectRef,
        matrix: Matrix,
        colored: bool,
        bbox: [f64; 4],
        step: [f64; 2],
    },
    /// 無法解讀的圖樣，不塗色。
    Missing,
}

/// 目前選用的圖樣。
#[derive(Debug, Clone)]
pub(super) struct Pattern {
    definition: Rc<Definition>,
    /// 圖樣空間到頁面。
    matrix: Matrix,
    /// 無色圖樣的顏色。
    color: [f64; 3],
}

impl Pattern {
    /// 代表無法解讀的圖樣。
    pub(super) fn missing() -> Self {
        Self {
            definition: Rc::new(Definition::Missing),
            matrix: Matrix::IDENTITY,
            color: [0.; 3],
        }
    }

    pub(super) fn is_missing(&self) -> bool {
        matches!(*self.definition, Definition::Missing)
    }
}

/// 重複圖樣內容的鍵：物件、矩陣與顏色的位元。
type CellKey = (ObjectRef, [u64; 6], [u64; 3]);

/// 解譯過程保存的圖樣、遮罩與事件統計。
#[derive(Default)]
pub(super) struct Painting {
    definitions: std::collections::HashMap<ObjectRef, Rc<Definition>>,
    cells: std::collections::HashMap<CellKey, usize>,
    /// 軟遮罩的鍵：群組物件、座標系與種類。
    masks: std::collections::HashMap<(ObjectRef, [u64; 6], bool), usize>,
    /// 由裁切與遮罩得到的裁切節點。
    masked: std::collections::HashMap<(Option<usize>, usize), usize>,
    pub(super) tally: Tally,
}

impl Painting {
    /// 移除指向已撤回事件、裁切與遮罩的快取。
    pub(super) fn forget(&mut self, events: usize, clips: usize, masks: usize) {
        self.cells.retain(|_, cell| *cell < events);
        self.masks.retain(|_, mask| *mask < masks);
        self.masked
            .retain(|&(_, mask), clip| mask < masks && *clip < clips);
    }
}

/// 判斷群組能否直接繪製所需的事件統計。
#[derive(Default, Clone, Copy)]
pub(super) struct Tally {
    /// 有墨色的事件。
    painted: usize,
    /// 混合模式不是 `Normal` 的事件。
    blended: usize,
    /// 不是完全不透明的事件。
    soft: usize,
}

fn bits<const N: usize>(values: [f64; N]) -> [u64; N] {
    values.map(f64::to_bits)
}

pub(super) fn array<const N: usize>(
    resolver: &mut Resolver<'_>,
    value: &Value,
) -> Result<[f64; N]> {
    let direct = resolver.settled(value)?;
    numbers(direct.as_deref().unwrap_or(value).array()?)
}

pub(super) fn matrix(resolver: &mut Resolver<'_>, dict: &Dict) -> Result<Matrix> {
    field(dict, b"Matrix").map_or(Ok(Matrix::IDENTITY), |value| {
        array(resolver, value).map(Matrix)
    })
}

fn flag(resolver: &mut Resolver<'_>, dict: &Dict, key: &[u8]) -> Result<bool> {
    let Some(value) = field(dict, key) else {
        return Ok(false);
    };
    with_value(resolver, value, |_, value| match value {
        Value::True => Ok(true),
        Value::False => Ok(false),
        _ => Err(Error::Malformed),
    })
}

/// 解析漸層並算好顏色。`work` 是這一頁累計的色彩換算步數。
fn parse_shading(
    resolver: &mut Resolver<'_>,
    work: &mut usize,
    value: &Value,
    resources: &Dict,
) -> Result<Rc<Shading>> {
    let object = match value {
        Value::Ref(id) => Some(resolver.dereference(*id)?),
        _ => None,
    };
    let dict = object
        .as_ref()
        .map_or(value, |object| &object.value)
        .dict()?;
    let kind = with_value(resolver, required(dict, b"ShadingType")?, |_, value| {
        value.int()
    })?;
    let gradient = match kind {
        1 => Gradient::Function,
        2 => Gradient::Axial(array(resolver, required(dict, b"Coords")?)?),
        3 => {
            let circles: [f64; 6] = array(resolver, required(dict, b"Coords")?)?;
            if circles[2] < 0. || circles[5] < 0. {
                return Err(Error::Malformed);
            }
            Gradient::Radial(circles)
        }
        4..=7 => Gradient::Mesh,
        _ => return Err(resolver.unsupported(format!("漸層類型 {kind}"))),
    };
    let space = ColorSpace::parse(resolver, required(dict, b"ColorSpace")?, resources)?;
    // 索引色與圖樣不能用於以函式求色的漸層。
    let by_function = kind < 4 || field(dict, b"Function").is_some();
    if matches!(space, ColorSpace::Pattern(_))
        || (by_function && matches!(space, ColorSpace::Indexed { .. }))
    {
        return Err(Error::Malformed);
    }
    let background = field(dict, b"Background")
        .map(|value| with_value(resolver, value, |_, value| levels(value)))
        .transpose()?
        .map(|levels| space.rgb(&levels))
        .transpose()?;
    let bbox = field(dict, b"BBox")
        .map(|value| array(resolver, value))
        .transpose()?;
    let common = |gradient, colors, surface, average| Shading {
        gradient,
        extend: [false; 2],
        background,
        bbox,
        colors,
        surface,
        average,
        partial: false,
    };
    if kind == 1 {
        let (surface, average) = parse_field(resolver, work, dict, space)?;
        let colors = ManagedVec::new(&resolver.pool());
        return Ok(Rc::new(common(gradient, colors, surface, average)));
    }
    if kind >= 4 {
        let object = object.as_ref().ok_or(Error::Malformed)?;
        let (mesh, colors, partial) = parse_mesh(resolver, work, object, kind, &space)?;
        let mut average = mesh.average().unwrap_or_default();
        let mut shading = common(gradient, colors, Surface::Mesh(mesh), average);
        if shading.is_ramp() {
            average = shading.color(average[0]).unwrap_or_default();
        }
        shading.average = average;
        shading.partial = partial;
        return Ok(Rc::new(shading));
    }
    let domain = field(dict, b"Domain").map_or(Ok([0., 1.]), |value| array(resolver, value))?;
    let extend = field(dict, b"Extend").map_or(Ok([false; 2]), |value| {
        with_value(resolver, value, |_, value| match value.array()? {
            [low, high] => Ok([low, high].map(|value| matches!(value, Value::True))),
            _ => Err(Error::Malformed),
        })
    })?;
    let functions = Function::parse_set(resolver, required(dict, b"Function")?)?;
    let colors = ramp(resolver, work, &space, &functions, domain)?;
    let mut shading = common(gradient, colors, Surface::Ramp, [0.; 3]);
    shading.extend = extend;
    shading.average = shading.color(0.5).unwrap_or_default();
    Ok(Rc::new(shading))
}

/// 類型 1：以座標求色。第二項是定義域中央的顏色。
fn parse_field(
    resolver: &mut Resolver<'_>,
    work: &mut usize,
    dict: &Dict,
    space: ColorSpace,
) -> Result<(Surface, [f64; 3])> {
    let domain = mesh::domain(resolver, dict)?;
    let matrix = matrix(resolver, dict)?;
    let functions = Function::parse_set(resolver, required(dict, b"Function")?)?;
    let outputs: usize = functions.iter().map(Function::outputs).sum();
    if outputs != space.count() || functions.iter().any(|function| function.inputs() != 2) {
        return Err(Error::Malformed);
    }
    let cost = functions.iter().map(Function::cost).sum::<usize>() + space.cost();
    super::pay(work, cost)?;
    let [x0, x1, y0, y1] = domain;
    // 中央無法求值時，其他位置仍可能有顏色。
    let average = tint(&functions, &space, &[x0.midpoint(x1), y0.midpoint(y1)]);
    let field = Field {
        domain,
        matrix,
        functions,
        space,
        cost,
    };
    Ok((
        Surface::Function(Box::new(field)),
        average.unwrap_or_default(),
    ))
}

/// 類型 4 至 7。有函式或單一分量的分色使用查色表，其餘在頂點換算為 RGB。
fn parse_mesh<'a>(
    resolver: &mut Resolver<'a>,
    work: &mut usize,
    object: &Object<'a>,
    kind: i64,
    space: &ColorSpace,
) -> Result<(Mesh, ManagedVec<[f64; 3]>, bool)> {
    let dict = object.value.dict()?;
    let functions = match field(dict, b"Function") {
        Some(function) => Function::parse_set(resolver, function)?,
        None => Vec::new(),
    };
    let single = matches!(space, ColorSpace::Tint { .. }) && space.count() == 1;
    let by_ramp = !functions.is_empty() || single;
    let colors = if by_ramp {
        let range = mesh::first_range(resolver, dict)?;
        ramp(resolver, work, space, &functions, range)?
    } else {
        ManagedVec::new(&resolver.pool())
    };
    let tone = Tone {
        space,
        ramp: by_ramp,
        work: Cell::new(*work),
    };
    let components = if by_ramp { 1 } else { space.count() };
    let (mesh, partial) = mesh::parse(resolver, object, kind, components, &tone)?;
    *work = tone.work.get();
    Ok((mesh, colors, partial))
}

/// 建立查色表。沒有函式時，色彩空間須只有一個分量。
fn ramp(
    resolver: &mut Resolver<'_>,
    work: &mut usize,
    space: &ColorSpace,
    functions: &[Function],
    [low, high]: [f64; 2],
) -> Result<ManagedVec<[f64; 3]>> {
    let outputs = if functions.is_empty() {
        1
    } else {
        functions.iter().map(Function::outputs).sum()
    };
    if outputs != space.count() || functions.iter().any(|function| function.inputs() != 1) {
        return Err(Error::Malformed);
    }
    let cost: usize = functions.iter().map(Function::cost).sum();
    let steps = usize::from(STEPS) + 1;
    super::pay(
        work,
        cost.saturating_add(space.cost()).saturating_mul(steps),
    )?;
    let mut colors = ManagedVec::new(&resolver.pool());
    for step in 0..=STEPS {
        let ratio = f64::from(step) / f64::from(STEPS);
        let input = [low + ratio * (high - low)];
        colors.push(tint(functions, space, &input)?)?;
    }
    Ok(colors)
}

impl<'pdf> Interpreter<'_, 'pdf> {
    /// 每個事件加入前統計一次，供外層群組判斷。
    pub(super) fn tally(&mut self, event: &Event) {
        let normal = |mode: BlendMode| mode == BlendMode::Normal;
        let solid = |alpha: f64| alpha >= 1.;
        let (painted, blended, soft) = match event {
            Event::Text(text) => (
                !text.char_proc && !matches!(text.mode, 3 | 7),
                !normal(text.blend_mode),
                !(solid(text.fill_alpha) && solid(text.stroke_alpha))
                    || self.is_masked(text.clip_id),
            ),
            Event::Path(path) => (
                true,
                !normal(path.blend_mode),
                !(solid(path.fill_alpha) && solid(path.stroke_alpha))
                    || self.is_masked(path.clip_id),
            ),
            Event::Image(image) => (
                true,
                !normal(image.blend_mode),
                !solid(image.alpha) || !image.asset.opaque || self.is_masked(image.clip_id),
            ),
            Event::Shade(shade) => (
                true,
                !normal(shade.blend_mode),
                !solid(shade.alpha) || self.is_masked(shade.clip_id),
            ),
            // 圖樣磚之間可能透空。
            Event::Tile(tile) => (true, !normal(tile.blend_mode), true),
            // 直接繪製的群組由內容代表，其餘群組在結束時統計。
            Event::Group(_) | Event::Hidden(_) | Event::TextClip(_) => return,
        };
        self.painting.tally.painted += usize::from(painted);
        self.painting.tally.blended += usize::from(painted && blended);
        self.painting.tally.soft += usize::from(painted && soft);
    }

    fn is_masked(&self, clip_id: Option<usize>) -> bool {
        // 遮罩節點只會是鏈的最前端。
        clip_id
            .and_then(|id| self.clips.get(id))
            .is_some_and(|node| matches!(node.shape, ClipShape::Mask(_)))
    }

    /// 含軟遮罩的裁切節點。相同組合共用同一個節點。
    pub(super) fn masked_clip(&mut self, graphics: &Graphics) -> Result<Option<usize>> {
        let Some(mask) = graphics.mask else {
            return Ok(graphics.clip_id);
        };
        let key = (graphics.clip_id, mask);
        if let Some(&id) = self.painting.masked.get(&key) {
            return Ok(Some(id));
        }
        let id = self.save_clip(graphics.clip_id, ClipShape::Mask(mask), &[])?;
        let masked = &mut self.painting.masked;
        masked.try_reserve(1).map_err(|_| Error::Limit)?;
        masked.insert(key, id);
        Ok(Some(id))
    }

    /// `scn` 與 `SCN` 選用圖樣。`args` 的最後一項是圖樣名稱。
    pub(super) fn select_pattern(
        &mut self,
        base: Option<&Rc<ColorSpace>>,
        args: &[Value],
        resources: &Dict,
        page: Matrix,
    ) -> Result<Pattern> {
        let (name, levels) = args.split_last().ok_or(Error::Malformed)?;
        let name = name.name()?;
        let id = super::resource(self.resolver, resources, b"Pattern", name, |_, value| {
            value.reference()
        })?;
        let definition = if let Some(definition) = self.painting.definitions.get(&id) {
            Rc::clone(definition)
        } else {
            let object = self.resolver.dereference(id)?;
            let definition = Rc::new(self.definition(&object, resources)?);
            let definitions = &mut self.painting.definitions;
            definitions.try_reserve(1).map_err(|_| Error::Limit)?;
            definitions.insert(id, Rc::clone(&definition));
            definition
        };
        let (local, colored) = match *definition {
            Definition::Shading { matrix, .. } => (matrix, true),
            Definition::Tiling {
                matrix, colored, ..
            } => (matrix, colored),
            Definition::Missing => return Err(Error::Malformed),
        };
        let color = match (colored, base) {
            (true, _) if levels.is_empty() => [0.; 3],
            (false, Some(base)) => self.levels(base, levels)?,
            _ => return Err(Error::Malformed),
        };
        Ok(Pattern {
            definition,
            matrix: page.compose(local)?,
            color,
        })
    }

    fn definition(&mut self, object: &Object<'pdf>, resources: &Dict) -> Result<Definition> {
        let dict = object.value.dict()?;
        let kind = with_value(
            self.resolver,
            required(dict, b"PatternType")?,
            |_, value| value.int(),
        )?;
        let matrix = matrix(self.resolver, dict)?;
        match kind {
            1 => {
                if !object.has_stream() {
                    return Err(Error::Malformed);
                }
                let bbox = array(self.resolver, required(dict, b"BBox")?)?;
                let mut number = |key: &[u8]| {
                    with_value(self.resolver, required(dict, key)?, |_, value| {
                        value.number()
                    })
                };
                let step = [number(b"XStep")?.abs(), number(b"YStep")?.abs()];
                let paint = number(b"PaintType")?;
                let [l, b, r, t]: [f64; 4] = bbox;
                let bbox = [l.min(r), b.min(t), l.max(r), b.max(t)];
                if !step.iter().all(|step| *step > 0. && step.is_finite()) {
                    return Err(Error::Malformed);
                }
                let colored = match paint {
                    1. => true,
                    2. => false,
                    _ => return Err(Error::Malformed),
                };
                Ok(Definition::Tiling {
                    id: object.id,
                    matrix,
                    colored,
                    bbox,
                    step,
                })
            }
            2 => {
                let shading = parse_shading(
                    self.resolver,
                    &mut self.tint_work,
                    required(dict, b"Shading")?,
                    resources,
                )?;
                if field(dict, b"ExtGState").is_some() {
                    return Err(self.resolver.unsupported("漸層圖樣的 ExtGState"));
                }
                self.note_shading(&shading)?;
                Ok(Definition::Shading { shading, matrix })
            }
            _ => Err(self.resolver.unsupported(format!("圖樣類型 {kind}"))),
        }
    }

    /// `sh` 運算子：以漸層塗滿目前的裁切範圍，不套用背景色。
    pub(super) fn paint_shading(
        &mut self,
        name: &[u8],
        resources: &Dict,
        graphics: &Graphics,
    ) -> Result<()> {
        let work = &mut self.tint_work;
        let shading = super::resource(
            self.resolver,
            resources,
            b"Shading",
            name,
            |resolver, value| parse_shading(resolver, work, value, resources),
        )?;
        self.note_shading(&shading)?;
        self.shade(
            &shading,
            graphics.transform,
            None,
            graphics,
            graphics.fill_alpha,
        )
    }

    fn note_shading(&mut self, shading: &Shading) -> Result<()> {
        if shading.partial {
            self.lose(WarningCause::PartialShading, None)?;
        }
        Ok(())
    }

    fn shade(
        &mut self,
        shading: &Rc<Shading>,
        matrix: Matrix,
        background: Option<[f64; 3]>,
        graphics: &Graphics,
        alpha: f64,
    ) -> Result<()> {
        let mut graphics = graphics.clone();
        if let Some(bbox) = shading.bbox {
            self.clip_box(&mut graphics, matrix, bbox)?;
        }
        let event = Event::Shade(Shade {
            shading: Rc::clone(shading),
            matrix,
            background,
            clip: graphics.clip,
            clip_id: self.masked_clip(&graphics)?,
            alpha,
            blend_mode: graphics.blend_mode,
        });
        self.event(event, graphics.exact, &[])
    }

    /// 以 `matrix` 座標系中的矩形裁切。
    pub(super) fn clip_box(
        &mut self,
        graphics: &mut Graphics,
        matrix: Matrix,
        [l, b, r, t]: [f64; 4],
    ) -> Result<()> {
        let mut rectangle = PathBuilder::default();
        rectangle.rectangle(matrix, [l, b, r - l, t - b], None)?;
        self.path_clip(graphics, &rectangle, FillRule::NonZero)
    }

    /// 先解譯圖樣內容，之後加入的事件索引才會固定。
    pub(super) fn prepare(&mut self, pattern: &Pattern) -> Result<usize> {
        let Definition::Tiling {
            id, bbox, colored, ..
        } = *pattern.definition
        else {
            return Ok(0);
        };
        let key = (id, bits(pattern.matrix.0), bits(pattern.color));
        if let Some(&cell) = self.painting.cells.get(&key) {
            return Ok(cell);
        }
        let mut graphics = Graphics {
            transform: pattern.matrix,
            base: pattern.matrix,
            uncolored: !colored,
            fill: pattern.color,
            stroke: pattern.color,
            ..Graphics::default()
        };
        self.clip_box(&mut graphics, pattern.matrix, bbox)?;
        let cell = self.hidden(id, graphics)?;
        let cells = &mut self.painting.cells;
        cells.try_reserve(1).map_err(|_| Error::Limit)?;
        cells.insert(key, cell);
        Ok(cell)
    }

    /// 解譯只供引用的內容，回傳其 [`Event::Hidden`] 的索引。
    fn hidden(&mut self, id: ObjectRef, graphics: Graphics) -> Result<usize> {
        let tally = self.painting.tally;
        let index = self.events.len();
        self.event(Event::Hidden(0), graphics.exact, &[])?;
        let object = self.resolver.dereference(id)?;
        self.nested_stream(&object, None, graphics, StreamKind::Content)?;
        self.painting.tally = tally;
        let end = self.events.len();
        self.events[index] = Event::Hidden(end);
        Ok(index)
    }

    /// 以圖樣塗滿 `graphics` 的裁切範圍。
    fn fill_pattern(
        &mut self,
        pattern: &Pattern,
        cell: usize,
        graphics: &Graphics,
        alpha: f64,
    ) -> Result<()> {
        match &*pattern.definition {
            Definition::Shading { shading, .. } => {
                self.shade(shading, pattern.matrix, shading.background, graphics, alpha)
            }
            &Definition::Tiling { bbox, step, .. } => {
                let event = Event::Tile(Tile {
                    cell,
                    matrix: pattern.matrix,
                    bbox,
                    step,
                    clip: graphics.clip,
                    clip_id: self.masked_clip(graphics)?,
                    alpha,
                    blend_mode: graphics.blend_mode,
                });
                self.event(event, graphics.exact, &[])
            }
            Definition::Missing => Ok(()),
        }
    }

    fn fill_shape(
        &mut self,
        pattern: &Pattern,
        cell: usize,
        graphics: &Graphics,
        shape: ClipShape,
        alpha: f64,
    ) -> Result<()> {
        let mut graphics = graphics.clone();
        graphics.clip_id = Some(self.save_clip(graphics.clip_id, shape, &[])?);
        self.fill_pattern(pattern, cell, &graphics, alpha)
    }

    fn copied(&self, segments: &[PathSegment]) -> Result<ManagedVec<PathSegment>> {
        let mut copy = ManagedVec::new(&self.resolver.pool());
        copy.extend_from_slice(segments)?;
        Ok(copy)
    }

    /// 路徑的填色或描邊含有圖樣。`path` 是以單色繪製時的事件，`graphics` 不含本次的裁切。
    pub(super) fn patterned_path(&mut self, mut path: Path, graphics: &Graphics) -> Result<()> {
        let exact = graphics.exact;
        let stroke = path.stroke.take();
        if let Some((_, fill_rule)) = path.fill {
            if let Some(pattern) = &graphics.fill_pattern {
                let cell = self.prepare(pattern)?;
                let segments = self.copied(&path.segments)?;
                let shape = ClipShape::Path(ClipPath {
                    fill_rule,
                    segments,
                });
                self.fill_shape(pattern, cell, graphics, shape, path.fill_alpha)?;
                path.fill = None;
            }
        }
        let Some(color) = stroke else {
            return if path.fill.is_some() {
                self.event(Event::Path(path), exact, &[])
            } else {
                Ok(())
            };
        };
        let Some(pattern) = &graphics.stroke_pattern else {
            path.stroke = Some(color);
            return self.event(Event::Path(path), exact, &[]);
        };
        let segments = self.copied(&path.segments)?;
        let alpha = path.stroke_alpha;
        if path.fill.is_some() {
            self.event(Event::Path(path), exact, &[])?;
        }
        let cell = self.prepare(pattern)?;
        let shape = ClipShape::Stroke(StrokeClip {
            style: graphics.text_stroke(),
            outline: Outline::Path(ClipPath {
                fill_rule: FillRule::NonZero,
                segments,
            }),
        });
        self.fill_shape(pattern, cell, graphics, shape, alpha)
    }

    /// 字形的填色或描邊含有圖樣。原事件保留文字資訊，只去除改由圖樣繪製的部分。
    pub(super) fn patterned_text(
        &mut self,
        mut text: Text,
        graphics: &Graphics,
        data: &[super::Id],
    ) -> Result<()> {
        let visible = text
            .outline
            .as_ref()
            .is_none_or(|outline| !outline.segments().is_empty())
            && text.synthetic_blank.is_none();
        let fill = graphics
            .fill_pattern
            .as_ref()
            .filter(|_| visible && matches!(text.mode & 3, 0 | 2));
        let stroke = graphics
            .stroke_pattern
            .as_ref()
            .filter(|_| visible && matches!(text.mode & 3, 1 | 2));
        let cells = [fill, stroke].map(|pattern| pattern.map(|pattern| self.prepare(pattern)));
        let [fill_cell, stroke_cell] = cells;
        let (alphas, clipping) = ([text.fill_alpha, text.stroke_alpha], text.mode & 4);
        let mut parts = [
            matches!(text.mode & 3, 0 | 2),
            matches!(text.mode & 3, 1 | 2),
        ];
        if let (Some(pattern), Some(cell)) = (fill, fill_cell.transpose()?) {
            parts[0] = false;
            let mut glyphs = ManagedVec::new(&self.resolver.pool());
            // 填色先於文字事件，索引須指向稍後才加入的文字事件。
            glyphs.push(self.events.len() + 1)?;
            let shape = ClipShape::Text(Rc::new(TextClip(glyphs)));
            self.fill_shape(pattern, cell, graphics, shape, alphas[0])?;
        }
        let stroke_cell = stroke_cell.transpose()?;
        parts[1] &= stroke_cell.is_none();
        text.mode = clipping
            | match parts {
                [true, false] => 0,
                [false, true] => 1,
                [true, true] => 2,
                [false, false] => 3,
            };
        let index = self.events.len();
        self.event(Event::Text(text), graphics.exact, data)?;
        if let (Some(pattern), Some(cell)) = (stroke, stroke_cell) {
            let shape = ClipShape::Stroke(StrokeClip {
                style: graphics.text_stroke(),
                outline: Outline::Glyph(index),
            });
            self.fill_shape(pattern, cell, graphics, shape, alphas[1])?;
        }
        Ok(())
    }

    /// 繪製帶有透明群組的表單。`graphics` 已套用表單的矩陣與外框。
    pub(super) fn group(
        &mut self,
        group: &Value,
        object: &Object<'pdf>,
        resources: &Dict,
        mut graphics: Graphics,
    ) -> Result<()> {
        let found = match group {
            Value::Ref(id) => Some(self.resolver.dereference(*id)?),
            _ => None,
        };
        let dict = found
            .as_ref()
            .map_or(group, |object| &object.value)
            .dict()?;
        if with_value(self.resolver, required(dict, b"S")?, |_, value| {
            Ok(value.name()? != b"Transparency")
        })? {
            return self.nested_stream(object, Some(resources), graphics, StreamKind::Content);
        }
        let isolated = flag(self.resolver, dict, b"I")?;
        let knockout = flag(self.resolver, dict, b"K")?;
        let index = self.events.len();
        let mut event = Group {
            end: 0,
            direct: false,
            isolated,
            blended: false,
            clip: graphics.clip,
            clip_id: graphics.clip_id,
            mask: graphics.mask.take(),
            alpha: graphics.fill_alpha,
            blend_mode: graphics.blend_mode,
        };
        self.event(Event::Hidden(0), graphics.exact, &[])?;
        graphics.fill_alpha = 1.;
        graphics.stroke_alpha = 1.;
        graphics.blend_mode = BlendMode::Normal;
        let before = std::mem::take(&mut self.painting.tally);
        self.nested_stream(object, Some(resources), graphics, StreamKind::Content)?;
        let inside = std::mem::replace(&mut self.painting.tally, before);
        // 後面的圖形不透明時，擠壓與一般疊加的結果相同。
        if knockout && inside.painted > 1 && inside.soft + inside.blended > 0 {
            // 以一般疊加表示，只有重疊處的顏色不同。
            self.lose(
                WarningCause::ApproximatedContent,
                Some("含半透明重疊的 knockout 群組".to_owned()),
            )?;
        }
        event.end = self.events.len();
        event.blended = inside.blended > 0;
        let plain = event.alpha >= 1. && event.blend_mode == BlendMode::Normal;
        event.direct = plain && event.mask.is_none() && !(isolated && event.blended);
        let tally = &mut self.painting.tally;
        if event.direct {
            tally.painted += inside.painted;
            tally.blended += inside.blended;
            tally.soft += inside.soft;
        } else if inside.painted > 0 {
            tally.painted += 1;
            tally.blended += usize::from(event.blend_mode != BlendMode::Normal);
            tally.soft += 1;
        }
        self.events[index] = Event::Group(event);
        Ok(())
    }

    /// 建立軟遮罩，回傳 [`super::Scene::masks`] 的索引。
    pub(super) fn soft_mask(&mut self, request: MaskRequest, graphics: &Graphics) -> Result<usize> {
        let id = request.group;
        let key = (id, bits(graphics.transform.0), request.luminosity);
        // 背景色不在鍵內，指定時不共用。
        let shared = request.backdrop.is_none();
        if let (Some(&mask), true) = (self.painting.masks.get(&key), shared) {
            return Ok(mask);
        }
        let object = self.resolver.dereference(id)?;
        let form = object.value.dict()?;
        let transform = graphics.transform.compose(matrix(self.resolver, form)?)?;
        let mut inner = Graphics {
            transform,
            base: transform,
            ..Graphics::default()
        };
        let bbox = array(self.resolver, required(form, b"BBox")?)?;
        self.clip_box(&mut inner, transform, bbox)?;
        let clip = inner.clip;
        let luminosity = match request.backdrop {
            _ if !request.luminosity => None,
            Some(levels) => Some(self.backdrop(form, &levels)?),
            None => Some([0.; 3]),
        };
        let cell = self.hidden(id, inner)?;
        let mask = self.masks.len();
        let source = SoftMask {
            cell,
            luminosity,
            clip,
        };
        push(&mut self.masks, source)?;
        if shared {
            let masks = &mut self.painting.masks;
            masks.try_reserve(1).map_err(|_| Error::Limit)?;
            masks.insert(key, mask);
        }
        Ok(mask)
    }

    /// 亮度遮罩的背景色，以群組的色彩空間表示。
    fn backdrop(&mut self, form: &Dict, levels: &[f64]) -> Result<[f64; 3]> {
        let empty = Dict::new();
        let group = required(form, b"Group")?;
        with_value(self.resolver, group, |resolver, group| {
            let space = required(group.dict()?, b"CS")?;
            ColorSpace::parse(resolver, space, &empty)?.rgb(levels)
        })
    }
}

/// `ExtGState` 的 `SMask` 字典。
pub(super) struct MaskRequest {
    luminosity: bool,
    group: ObjectRef,
    backdrop: Option<Vec<f64>>,
}

impl MaskRequest {
    pub(super) fn parse(resolver: &mut Resolver<'_>, dict: &Dict) -> Result<Self> {
        let luminosity = with_value(
            resolver,
            required(dict, b"S")?,
            |resolver, value| match value.name()? {
                b"Luminosity" => Ok(true),
                b"Alpha" => Ok(false),
                name => Err(resolver.unsupported_name("軟遮罩類型", name)),
            },
        )?;
        if let Some(transfer) = field(dict, b"TR") {
            let identity = with_value(resolver, transfer, |_, value| {
                Ok(matches!(value.name(), Ok(b"Identity")))
            })?;
            if !identity {
                return Err(resolver.unsupported("軟遮罩的轉換函式 TR"));
            }
        }
        let backdrop = lookup(resolver, dict, b"BC", levels)?;
        Ok(Self {
            luminosity,
            group: required(dict, b"G")?.reference()?,
            backdrop,
        })
    }
}

/// 顏色分量的陣列。
fn levels(value: &Value) -> Result<Vec<f64>> {
    let items = value.array()?;
    if items.len() > MAX_COMPONENTS {
        return Err(Error::Malformed);
    }
    items.iter().map(Value::number).collect()
}
