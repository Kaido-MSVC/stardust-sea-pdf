//! 離屏圖層、軟遮罩、漸層與重複圖樣的重放。
//!
//! 圖層只涵蓋可見範圍並計入文件池。巢狀深度、圖樣磚數與重放事件數均有上限。
use std::rc::Rc;

use super::{Clip, FillRule, PathSegment, Pixel, Replay, Run, Window, inverse, meet};
use crate::buffers::{BufferPool, ManagedVec};
use crate::content::pattern::Surface;
use crate::content::{Event, Gradient, Group, Matrix, Shade, Shading, Tile};
use crate::render::pixel::{self, Paint};
use crate::syntax::object::cancelled;
use crate::{Error, Result};
use std::sync::atomic::AtomicBool;

mod mesh;

/// 圖層的巢狀上限。
pub(super) const MAX_LAYERS: usize = 16;
/// 整頁因圖樣而重放的事件數上限。
const MAX_REPLAYS: usize = 1 << 20;
/// 單次填色的圖樣磚數上限。
const MAX_TILES: f64 = 262_144.;
/// 同時保留的軟遮罩數。相鄰物件多半使用同一個遮罩。
const KEPT_MASKS: usize = 4;
/// 保留供沿用的緩衝數。
const KEPT_BUFFERS: usize = 2;
/// 圖樣磚與間距的相對差距在此範圍內時，視為相接。
const CONTIGUOUS: f64 = 1e-3;

/// 一塊畫布，座標沿用整頁的裝置像素。
pub(super) struct Layer {
    pub(super) pixels: ManagedVec<Pixel>,
    /// 群組自身的 alpha。只有起始內容含背景的群組需要。
    shape: Option<ManagedVec<u8>>,
    /// 左上角與寬高。
    origin: [usize; 2],
    size: [usize; 2],
    /// 畫過的範圍 `[左, 上, 右, 下]`。
    dirty: Option<[usize; 4]>,
}

/// 已算好的軟遮罩，範圍之外為 `outside`。
pub(super) struct Mask {
    values: ManagedVec<u8>,
    origin: [usize; 2],
    size: [usize; 2],
    outside: u8,
}

impl Mask {
    pub(super) fn at(&self, x: usize, y: usize) -> u8 {
        let offset = |value: usize, axis: usize| {
            value
                .checked_sub(self.origin[axis])
                .filter(|&offset| offset < self.size[axis])
        };
        match (offset(x, 0), offset(y, 1)) {
            (Some(x), Some(y)) => self.values[y * self.size[0] + x],
            _ => self.outside,
        }
    }
}

/// 目前座標系中已算好的遮罩，最近使用的在最後。
pub(super) type Masks = Vec<(usize, Rc<Mask>)>;

fn index(value: f64) -> Result<usize> {
    super::super::flat::cell(value)
}

fn position(value: usize) -> Result<f64> {
    u32::try_from(value)
        .map(f64::from)
        .map_err(|_| Error::Limit)
}

/// 涵蓋 `window` 的整數像素範圍，回傳左上角與寬高。
fn frame([left, top, right, bottom]: Window) -> Result<([usize; 2], [usize; 2])> {
    if !(left < right && top < bottom) {
        return Ok(([0; 2], [0; 2]));
    }
    let origin = [index(left)?, index(top)?];
    let end = [index(right.ceil())?, index(bottom.ceil())?];
    Ok((origin, [end[0] - origin[0], end[1] - origin[1]]))
}

impl Layer {
    pub(super) fn new(
        origin: [usize; 2],
        size: [usize; 2],
        pool: &Rc<BufferPool>,
        cancel: &AtomicBool,
    ) -> Result<Self> {
        let count = size[0].checked_mul(size[1]).ok_or(Error::Limit)?;
        let mut pixels = ManagedVec::new(pool);
        pixels.reserve_total(count)?;
        while pixels.len() < count {
            cancelled(cancel)?;
            pixels.resize(count.min(pixels.len() + 65536), [0; 4])?;
        }
        Ok(Self::reuse(pixels, origin, size))
    }

    /// `pixels` 須全為零，且不少於 `size` 的面積。
    fn reuse(pixels: ManagedVec<Pixel>, origin: [usize; 2], size: [usize; 2]) -> Self {
        Self {
            pixels,
            shape: None,
            origin,
            size,
            dirty: None,
        }
    }

    /// 整頁座標中一列的起訖位置在緩衝中的範圍。
    fn range(&self, y: usize, start: usize, end: usize) -> Result<std::ops::Range<usize>> {
        let inside = |value: usize, axis: usize| {
            value
                .checked_sub(self.origin[axis])
                .filter(|&offset| offset <= self.size[axis])
                .ok_or(Error::InvalidGeometry)
        };
        let row = inside(y, 1)?;
        if row >= self.size[1] {
            return Err(Error::InvalidGeometry);
        }
        let row = row * self.size[0];
        Ok(row + inside(start, 0)?..row + inside(end, 0)?)
    }

    fn touch(&mut self, y: usize, start: usize, end: usize) {
        let [left, top, right, bottom] = self.dirty.unwrap_or([start, y, end, y + 1]);
        self.dirty = Some([
            left.min(start),
            top.min(y),
            right.max(end),
            bottom.max(y + 1),
        ]);
    }

    /// 將 `paint` 給出的來源疊到一列。引數是欄位置，回傳來源與覆蓋率。
    #[inline]
    pub(super) fn blend(
        &mut self,
        y: usize,
        [start, end]: [usize; 2],
        mut paint: impl FnMut(usize) -> Result<Option<(Paint, u8)>>,
    ) -> Result<()> {
        let range = self.range(y, start, end)?;
        self.touch(y, start, end);
        let pixels = self.pixels[range.clone()].iter_mut();
        if let Some(shape) = &mut self.shape {
            for ((x, pixel), alpha) in (start..).zip(pixels).zip(&mut shape[range]) {
                if let Some((paint, coverage)) = paint(x)? {
                    *pixel = paint.over(*pixel, coverage);
                    *alpha = paint.union(*alpha, coverage);
                }
            }
            return Ok(());
        }
        for (x, pixel) in (start..).zip(pixels) {
            if let Some((paint, coverage)) = paint(x)? {
                *pixel = paint.over(*pixel, coverage);
            }
        }
        Ok(())
    }

    /// 以單一顏色填滿一段區間。
    pub(super) fn fill(&mut self, run: &Run, paint: Paint, mask: Option<&Mask>) -> Result<()> {
        if mask.is_some() || self.shape.is_some() {
            return self.blend(run.y, [run.start, run.end], |x| {
                Ok(Some((paint, masked(run.alpha, mask, x, run.y))))
            });
        }
        let range = self.range(run.y, run.start, run.end)?;
        self.touch(run.y, run.start, run.end);
        // 區間內的目的像素多半相同，沿用上一次的結果。
        let mut last = None;
        for pixel in &mut self.pixels[range] {
            let result = match last {
                Some((before, result)) if before == *pixel => result,
                _ => paint.over(*pixel, run.alpha),
            };
            last = Some((*pixel, result));
            *pixel = result;
        }
        Ok(())
    }

    fn get(&self, x: usize, y: usize) -> Option<usize> {
        let range = self.range(y, x, x + 1).ok()?;
        Some(range.start)
    }
}

impl Replay<'_> {
    /// 依序重放 `start` 至 `end` 的事件。
    pub(super) fn span(&mut self, start: usize, end: usize) -> Result<()> {
        let scene = self.scene;
        let mut next = start;
        while next < end {
            if self.skip.get(next).copied().unwrap_or(false) {
                next += 1;
                continue;
            }
            self.current = next;
            let event = scene.events.get(next).ok_or(Error::InvalidGeometry)?;
            let index = next;
            let drawn = match event {
                Event::Hidden(after) => {
                    next = (*after).max(next + 1);
                    continue;
                }
                Event::Group(group) if !group.direct => {
                    next = group.end.max(next + 1);
                    self.group(index, group)
                }
                _ => {
                    next += 1;
                    self.event(index, event)
                }
            };
            match drawn {
                // 啟用已安裝字型就可能畫出，由使用者決定。
                Err(code) if code.is_recoverable() && !scene.installable => {
                    self.current = index;
                    self.skipped += 1;
                }
                drawn => drawn?,
            }
        }
        Ok(())
    }

    /// 裁切後可能有墨色的裝置範圍，只看矩形。
    fn reach(&self, clip: Clip) -> Result<Window> {
        let mut window = self.whole;
        if let Some([l, b, r, t]) = clip.rect {
            if !(l < r && b < t) {
                return Ok([0.; 4]);
            }
            window = meet(window, self.rectangle([l, b], [r, t])?);
        }
        Ok(window)
    }

    /// 換上新的圖層執行 `draw`，再換回原本的圖層並交出結果。
    fn layered(
        &mut self,
        layer: Layer,
        window: Window,
        draw: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<Layer> {
        if self.depth >= MAX_LAYERS {
            return Err(Error::Limit);
        }
        self.depth += 1;
        let outer = std::mem::replace(&mut self.layer, layer);
        let whole = std::mem::replace(&mut self.whole, window);
        let result = draw(self);
        self.whole = whole;
        self.depth -= 1;
        let layer = std::mem::replace(&mut self.layer, outer);
        result.map(|()| layer)
    }

    fn blank(&mut self, window: Window) -> Result<(Layer, Window)> {
        let (origin, size) = frame(window)?;
        self.raster.meter.next();
        let count = size[0].saturating_mul(size[1]);
        let layer = if let Some(at) = self.spares.iter().position(|spare| spare.len() >= count) {
            self.raster.meter.pay(1)?;
            Layer::reuse(self.spares.swap_remove(at), origin, size)
        } else {
            // 不夠大的緩衝不保留，避免占用文件池。清除記憶體遠快於逐像素混色。
            self.spares.clear();
            self.raster.meter.pay(count / 8)?;
            Layer::new(origin, size, self.pool, self.raster.meter.cancel_flag())?
        };
        // 邊界取整數像素，內容在邊緣的覆蓋率才不會被圖層範圍截斷兩次。
        let [left, top] = [position(origin[0])?, position(origin[1])?];
        let [width, height] = [position(size[0])?, position(size[1])?];
        Ok((layer, [left, top, left + width, top + height]))
    }

    /// 將用完的圖層清為零後保留。
    fn release(&mut self, mut layer: Layer) -> Result<()> {
        if self.spares.len() >= KEPT_BUFFERS {
            return Ok(());
        }
        if let Some([left, top, right, bottom]) = layer.dirty {
            for y in top..bottom {
                let row = layer.range(y, left, right)?;
                layer.pixels[row].fill([0; 4]);
            }
        }
        self.spares.push(layer.pixels);
        Ok(())
    }

    fn group(&mut self, index: usize, group: &Group) -> Result<()> {
        let window = self.reach(Clip {
            rect: group.clip,
            node: group.clip_id,
        })?;
        if !(window[0] < window[2] && window[1] < window[3]) {
            return Ok(());
        }
        let mask = group.mask.map(|mask| self.mask(mask)).transpose()?;
        let (mut layer, window) = self.blank(window)?;
        // 非隔離群組的混合模式會與背景作用，因此由背景的副本開始畫。
        let backed = !group.isolated && group.blended;
        if backed {
            let mut shape = ManagedVec::new(self.pool);
            shape.resize(layer.size[0] * layer.size[1], 0_u8)?;
            layer.shape = Some(shape);
            let [left, top] = layer.origin;
            layer.dirty = Some([left, top, left + layer.size[0], top + layer.size[1]]);
            self.raster.meter.pay(layer.size[0] * layer.size[1])?;
            for y in layer.origin[1]..layer.origin[1] + layer.size[1] {
                let [left, right] = [layer.origin[0], layer.origin[0] + layer.size[0]];
                let source = self.layer.range(y, left, right)?;
                let target = layer.range(y, left, right)?;
                layer.pixels[target].copy_from_slice(&self.layer.pixels[source]);
            }
        }
        let layer = self.layered(layer, window, |replay| replay.span(index + 1, group.end))?;
        self.current = index;
        self.raster.meter.next();
        let Some([left, top, right, bottom]) = layer.dirty else {
            return self.release(layer);
        };
        // 相鄰像素多半相同，沿用上一次換算的來源。
        let mut last: Option<(Pixel, Paint)> = None;
        for y in top..bottom {
            self.raster.meter.pay(right - left)?;
            let row = layer.range(y, left, right)?;
            let behind = self.layer.range(y, left, right)?;
            // 移除背景需要原本的像素，逐列複製即可。
            self.row.truncate(0);
            if backed {
                self.row.extend_from_slice(&self.layer.pixels[behind])?;
            }
            let backdrop = &self.row;
            self.layer.blend(y, [left, right], |x| {
                let at = row.start + x - left;
                let pixel = layer.pixels[at];
                let texel = match &layer.shape {
                    Some(shape) => pixel::without_backdrop(pixel, backdrop[x - left], shape[at]),
                    None if pixel[3] == 0 => return Ok(None),
                    None => {
                        let coverage = mask.as_ref().map_or(255, |mask| mask.at(x, y));
                        let paint = match last {
                            Some((before, paint)) if before == pixel => paint,
                            _ => {
                                let texel = pixel.map(|level| f64::from(level) / 255.);
                                Paint::premultiplied(texel, group.alpha, group.blend_mode)?
                            }
                        };
                        last = Some((pixel, paint));
                        return Ok(Some((paint, coverage)));
                    }
                };
                if texel[3] <= 0. {
                    return Ok(None);
                }
                let coverage = mask.as_ref().map_or(255, |mask| mask.at(x, y));
                let paint = Paint::premultiplied(texel, group.alpha, group.blend_mode)?;
                Ok((coverage > 0).then_some((paint, coverage)))
            })?;
        }
        self.release(layer)
    }

    /// 取得軟遮罩。範圍是整頁，因此不受目前圖層影響。
    pub(super) fn mask(&mut self, id: usize) -> Result<Rc<Mask>> {
        if let Some(at) = self.masks.iter().position(|(kept, _)| *kept == id) {
            let found = self.masks.remove(at);
            let mask = Rc::clone(&found.1);
            self.masks.push(found);
            return Ok(mask);
        }
        let scene = self.scene;
        let source = scene.masks.get(id).ok_or(Error::InvalidGeometry)?;
        let Some(&Event::Hidden(end)) = scene.events.get(source.cell) else {
            return Err(Error::InvalidGeometry);
        };
        let whole = std::mem::replace(&mut self.whole, self.page);
        let window = self.reach(Clip {
            rect: source.clip,
            node: None,
        });
        self.whole = whole;
        let current = self.current;
        let (layer, window) = self.blank(window?)?;
        let layer = self.layered(layer, window, |replay| replay.span(source.cell + 1, end))?;
        self.current = current;
        let mut values = ManagedVec::new(self.pool);
        let count = layer.size[0] * layer.size[1];
        values.reserve_total(count)?;
        for row in layer.pixels[..count].chunks(layer.size[0].max(1)) {
            self.raster.meter.pay(row.len())?;
            for &pixel in row {
                values.push(match source.luminosity {
                    Some(backdrop) => pixel::luminosity(pixel, backdrop),
                    None => pixel[3],
                })?;
            }
        }
        let mask = Rc::new(Mask {
            values,
            origin: layer.origin,
            size: layer.size,
            outside: source
                .luminosity
                .map_or(0, |backdrop| pixel::luminosity([0; 4], backdrop)),
        });
        self.release(layer)?;
        if self.masks.len() >= KEPT_MASKS {
            self.masks.remove(0);
        }
        self.masks.push((id, Rc::clone(&mask)));
        Ok(mask)
    }

    /// 將裁切範圍本身存入 `runs`。
    fn cover_clip(&mut self, clip: Clip) -> Result<()> {
        self.compose(|replay| {
            let window = replay.clip(clip)?;
            if replay.raster.is_empty() && window[0] < window[2] && window[1] < window[3] {
                let [left, top, right, bottom] = window;
                replay.raster.layer(FillRule::NonZero)?;
                let corners = [
                    PathSegment::Move([left, top]),
                    PathSegment::Line([right, top]),
                    PathSegment::Line([right, bottom]),
                    PathSegment::Line([left, bottom]),
                    PathSegment::Close,
                ];
                replay.raster.path(&corners, Ok)?;
            }
            Ok(window)
        })
    }

    pub(super) fn shade(&mut self, shade: &Shade) -> Result<()> {
        self.cover_clip(Clip {
            rect: shade.clip,
            node: shade.clip_id,
        })?;
        if self.runs.is_empty() {
            return Ok(());
        }
        let shading = &*shade.shading;
        match &shading.surface {
            Surface::Ramp => {}
            Surface::Function(field) => return self.shade_field(shade, field),
            Surface::Mesh(mesh) => return self.shade_mesh(shade, mesh),
        }
        // 矩陣沒有面積時沒有可見的漸層。
        let Ok(back) = inverse(self.map.compose(shade.matrix)?) else {
            return Ok(());
        };
        for run in self.runs.iter() {
            self.raster.meter.pay(4 * (run.end - run.start))?;
            let y = position(run.y)? + 0.5;
            self.layer.blend(run.y, [run.start, run.end], |x| {
                let point = back.point([position(x)? + 0.5, y])?;
                let color = match locate(shading, point) {
                    Some(at) => shading.color(at).ok_or(Error::InvalidGeometry)?,
                    None => match shade.background {
                        Some(background) => background,
                        None => return Ok(None),
                    },
                };
                let source = Paint::new(color, shade.alpha, shade.blend_mode)?;
                let coverage = masked(run.alpha, self.applied.as_deref(), x, run.y);
                Ok(Some((source, coverage)))
            })?;
        }
        Ok(())
    }

    /// 圖樣先畫在自己的圖層，再依裁切範圍的覆蓋率疊上。
    pub(super) fn tile(&mut self, tile: &Tile) -> Result<()> {
        let clip = Clip {
            rect: tile.clip,
            node: tile.clip_id,
        };
        self.cover_clip(clip)?;
        let Some([left, top, right, bottom]) = self.extent() else {
            return Ok(());
        };
        let window = [
            position(left)?,
            position(top)?,
            position(right)?,
            position(bottom)?,
        ];
        let (layer, window) = self.blank(window)?;
        let current = self.current;
        let applied = self.applied.take();
        let map = self.map;
        let layer = self.layered(layer, window, |replay| replay.tiles(tile, window));
        self.current = current;
        self.applied = applied;
        self.map = map;
        let layer = layer?;
        // 重放圖樣磚時覆寫了區間，須重算。
        self.cover_clip(clip)?;
        for run in self.runs.iter() {
            self.raster.meter.pay(1 + run.end - run.start)?;
            self.layer.blend(run.y, [run.start, run.end], |x| {
                let at = layer.get(x, run.y).ok_or(Error::InvalidGeometry)?;
                let pixel = layer.pixels[at];
                if pixel[3] == 0 {
                    return Ok(None);
                }
                let texel = pixel.map(|level| f64::from(level) / 255.);
                let coverage = masked(run.alpha, self.applied.as_deref(), x, run.y);
                let paint = Paint::premultiplied(texel, tile.alpha, tile.blend_mode)?;
                Ok(Some((paint, coverage)))
            })?;
        }
        self.release(layer)
    }

    /// 重放所有與 `window` 相交的圖樣磚。
    fn tiles(&mut self, tile: &Tile, window: Window) -> Result<()> {
        let Some(&Event::Hidden(end)) = self.scene.events.get(tile.cell) else {
            return Err(Error::InvalidGeometry);
        };
        let start = tile.cell + 1;
        let map = self.map;
        let forward = map.compose(tile.matrix)?;
        let Ok(back) = inverse(forward) else {
            return Ok(());
        };
        let Some([columns, rows]) = grid(tile, back, window)? else {
            return Ok(());
        };
        let snap = Snap::new(tile, forward);
        // 遮罩依座標系計算，每一磚各自重算。
        let kept = std::mem::take(&mut self.masks);
        for row in rows[0]..=rows[1] {
            for column in columns[0]..=columns[1] {
                self.raster.meter.next();
                self.raster.meter.pay(64)?;
                self.replays = self
                    .replays
                    .checked_sub(end - tile.cell)
                    .ok_or(Error::Limit)?;
                let [x, y] = [
                    f64::from(column) * tile.step[0],
                    f64::from(row) * tile.step[1],
                ];
                self.map = if let Some(snap) = &snap {
                    snap.place([f64::from(column), f64::from(row)])?
                        .compose(map)?
                } else {
                    let Matrix(m) = tile.matrix;
                    let shift = [m[0] * x + m[2] * y, m[1] * x + m[3] * y];
                    map.compose(Matrix([1., 0., 0., 1., shift[0], shift[1]]))?
                };
                self.masks.clear();
                self.span(start, end)?;
            }
        }
        self.masks = kept;
        Ok(())
    }
}

pub(super) const REPLAYS: usize = MAX_REPLAYS;

/// 覆蓋率乘上遮罩。
#[inline]
pub(super) fn masked(coverage: u8, mask: Option<&Mask>, x: usize, y: usize) -> u8 {
    let Some(mask) = mask else {
        return coverage;
    };
    let product = u32::from(coverage) * u32::from(mask.at(x, y));
    u8::try_from((product + 127) / 255).unwrap_or(u8::MAX)
}

/// 圖樣磚的欄與列範圍。沒有相交的磚時為 `None`。
fn grid(tile: &Tile, back: Matrix, [l, t, r, b]: Window) -> Result<Option<[[i32; 2]; 2]>> {
    let mut low = [f64::INFINITY; 2];
    let mut high = [f64::NEG_INFINITY; 2];
    for corner in [[l, t], [r, t], [r, b], [l, b]] {
        let point = back.point(corner)?;
        for axis in [0, 1] {
            low[axis] = low[axis].min(point[axis]);
            high[axis] = high[axis].max(point[axis]);
        }
    }
    let mut ranges = [[0; 2]; 2];
    let mut count = 1.;
    for axis in [0, 1] {
        // 容許微小誤差，恰好相接的磚不重複繪製。
        let first = ((low[axis] - tile.bbox[axis + 2]) / tile.step[axis] + 1e-9).ceil();
        let last = ((high[axis] - tile.bbox[axis]) / tile.step[axis] - 1e-9).floor();
        if !(first.is_finite() && last.is_finite()) {
            return Err(Error::InvalidGeometry);
        }
        if last < first {
            return Ok(None);
        }
        count *= last - first + 1.;
        if count > MAX_TILES || first.abs().max(last.abs()) > 1e9 {
            return Err(Error::Limit);
        }
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            reason = "已確認絕對值不超過十億"
        )]
        let range = [first as i32, last as i32];
        ranges[axis] = range;
    }
    Ok(Some(ranges))
}

/// 相接的圖樣磚對齊整數像素，避免磚與磚之間出現細縫。
struct Snap {
    /// 圖樣空間兩軸各自對應的裝置軸。
    axes: [usize; 2],
    /// 第零磚的起點與每磚的位移，以裝置軸為準。
    start: [f64; 2],
    step: [f64; 2],
}

impl Snap {
    fn new(tile: &Tile, forward: Matrix) -> Option<Self> {
        let Matrix([a, b, c, d, ..]) = forward;
        let axes = if b.abs().max(c.abs()) < 1e-9 {
            [0, 1]
        } else if a.abs().max(d.abs()) < 1e-9 {
            [1, 0]
        } else {
            return None;
        };
        let size = [tile.bbox[2] - tile.bbox[0], tile.bbox[3] - tile.bbox[1]];
        if (0..2).any(|axis| (size[axis] - tile.step[axis]).abs() > CONTIGUOUS * tile.step[axis]) {
            return None;
        }
        let origin = forward.point([tile.bbox[0], tile.bbox[1]]).ok()?;
        let scale = [[a, b], [c, d]];
        let mut step = [0.; 2];
        for axis in [0, 1] {
            step[axes[axis]] = scale[axis][axes[axis]] * tile.step[axis];
        }
        // 小於一個像素的磚對齊後會消失。
        step.iter().all(|step| step.abs() >= 1.).then_some(Self {
            axes,
            start: origin,
            step,
        })
    }

    /// 第零磚的裝置座標到指定磚的位移與縮放。
    fn place(&self, cell: [f64; 2]) -> Result<Matrix> {
        let mut scale = [0.; 2];
        let mut shift = [0.; 2];
        for axis in [0, 1] {
            let device = self.axes[axis];
            let (start, step) = (self.start[device], self.step[device]);
            let low = (start + cell[axis] * step).round();
            let high = (start + (cell[axis] + 1.) * step).round();
            scale[device] = (high - low) / step;
            shift[device] = low - start * scale[device];
        }
        let matrix = Matrix([scale[0], 0., 0., scale[1], shift[0], shift[1]]);
        if matrix.0.iter().all(|value| value.is_finite()) {
            Ok(matrix)
        } else {
            Err(Error::InvalidGeometry)
        }
    }
}

/// 點在漸層中的位置，0 為起點、1 為終點。漸層不涵蓋時為 `None`。
fn locate(shading: &Shading, [x, y]: [f64; 2]) -> Option<f64> {
    let [before, after] = shading.extend;
    let inside = |at: f64| (0. ..=1.).contains(&at) || (at < 0. && before) || (at > 1. && after);
    match shading.gradient {
        Gradient::Axial([x0, y0, x1, y1]) => {
            let (dx, dy) = (x1 - x0, y1 - y0);
            let at = ((x - x0) * dx + (y - y0) * dy) / (dx * dx + dy * dy);
            inside(at).then_some(at)
        }
        Gradient::Radial([x0, y0, r0, x1, y1, r1]) => {
            let (dx, dy, dr) = (x1 - x0, y1 - y0, r1 - r0);
            let (px, py) = (x - x0, y - y0);
            // 圓心與半徑隨位置線性變化，求通過此點的最大位置。
            let square = dx * dx + dy * dy - dr * dr;
            let half = px * dx + py * dy + r0 * dr;
            let rest = px * px + py * py - r0 * r0;
            let scale = dx * dx + dy * dy + dr * dr;
            let valid = |at: &f64| inside(*at) && r0 + at * dr >= 0.;
            if square.abs() <= 1e-9 * scale {
                return Some(rest / (2. * half)).filter(valid);
            }
            let root = (half * half - square * rest).sqrt();
            let (p, q) = ((half + root) / square, (half - root) / square);
            // 沒有實根時是 NaN，不在任何範圍內。
            [p.max(q), p.min(q)].into_iter().find(valid)
        }
        // 另行繪製。
        Gradient::Function | Gradient::Mesh => None,
    }
}
