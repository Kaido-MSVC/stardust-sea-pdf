//! 函式漸層與網格漸層的繪製，見 ADR-035。
//!
//! 網格逐列取像素中心填色，不做反鋸齒。座標先對齊細格，共用邊的兩側因此算出相同的界線，
//! 不會有裂縫或重複。
use super::{Layer, Replay, index, masked, position};
use crate::content::{Matrix, Shade, Shading};
use crate::content::{
    mesh::{Mesh, Patch, Vertex},
    pattern::Field,
};
use crate::render::flat::Meter;
use crate::render::page::inverse;
use crate::render::pixel::Paint;
use crate::{Error, Result};

/// 函式漸層的步數預算。超過時以數個像素為一格求值。
const FIELD_WORK: usize = 1 << 25;
/// 座標對齊的細格，單位為像素的倒數。
const GRID: f64 = 1024.;
/// 曲面細分後每段的目標長度，單位為像素。
const SEGMENT: f64 = 4.;
/// 曲面很小時仍保留的段數，使格內的顏色接近雙線性。
const MIN_SEGMENTS: u32 = 8;
/// 曲面每邊的最多段數。
const MAX_SEGMENTS: u32 = 256;
/// 一個漸層細分後的格數上限。曲面很多時減少每個曲面的段數。
const MAX_CELLS: usize = 1 << 20;

impl Replay<'_> {
    /// 以座標求色的漸層。區間已存入 `runs`。
    pub(super) fn shade_field(&mut self, shade: &Shade, field: &Field) -> Result<()> {
        let forward = self.map.compose(shade.matrix)?.compose(field.matrix)?;
        // 矩陣沒有面積時沒有可見的漸層。
        let Ok(back) = inverse(forward) else {
            return Ok(());
        };
        let Some([left, _, right, _]) = self.extent() else {
            return Ok(());
        };
        let pixels: usize = self.runs.iter().map(|run| run.end - run.start).sum();
        let mut side = 1;
        while pixels.saturating_mul(field.cost) / (side * side) > FIELD_WORK {
            side += 1;
        }
        // 同一格的顏色只求一次，跨列時沿用。
        let mut row = None;
        let mut cells: Vec<Option<Option<[f64; 3]>>> = vec![None; (right - left) / side + 2];
        for run in self.runs.iter() {
            let meter = &mut self.raster.meter;
            meter.pay(4 * (run.end - run.start))?;
            let line = run.y / side;
            if row != Some(line) {
                cells.fill(None);
                row = Some(line);
            }
            let half = position(side)? / 2.;
            let y = position(line * side)? + half;
            self.layer.blend(run.y, [run.start, run.end], |x| {
                let column = (x - left) / side;
                let cell = cells.get_mut(column).ok_or(Error::InvalidGeometry)?;
                let color = if let Some(color) = *cell {
                    color
                } else {
                    meter.pay(field.cost)?;
                    let point = [position(left + column * side)? + half, y];
                    let color = back.point(point).ok().and_then(|point| field.color(point));
                    *cell = Some(color);
                    color
                };
                let Some(color) = color.or(shade.background) else {
                    return Ok(None);
                };
                let paint = Paint::new(color, shade.alpha, shade.blend_mode)?;
                let coverage = masked(run.alpha, self.applied.as_deref(), x, run.y);
                Ok(Some((paint, coverage)))
            })?;
        }
        Ok(())
    }

    /// 網格先畫在自己的圖層，再依裁切範圍的覆蓋率疊上。
    pub(super) fn shade_mesh(&mut self, shade: &Shade, mesh: &Mesh) -> Result<()> {
        let Some([left, top, right, bottom]) = self.extent() else {
            return Ok(());
        };
        let forward = self.map.compose(shade.matrix)?;
        let window = [
            position(left)?,
            position(top)?,
            position(right)?,
            position(bottom)?,
        ];
        let (layer, _) = self.blank(window)?;
        let mut sheet = Sheet {
            layer,
            meter: &mut self.raster.meter,
            shading: &shade.shading,
            forward,
        };
        match mesh {
            Mesh::Triangles { vertices, faces } => {
                for face in faces.iter() {
                    let mut corners = [Vertex::default(); 3];
                    for (corner, &at) in corners.iter_mut().zip(face) {
                        let at = usize::try_from(at).map_err(|_| Error::InvalidGeometry)?;
                        *corner = *vertices.get(at).ok_or(Error::InvalidGeometry)?;
                        corner.point = sheet.device(corner.point);
                    }
                    sheet.triangle(corners)?;
                }
            }
            Mesh::Patches(patches) => sheet.patches(patches)?,
        }
        let layer = sheet.layer;
        for run in self.runs.iter() {
            self.raster.meter.pay(1 + run.end - run.start)?;
            self.layer.blend(run.y, [run.start, run.end], |x| {
                let at = layer.get(x, run.y).ok_or(Error::InvalidGeometry)?;
                let pixel = layer.pixels[at];
                let color = if pixel[3] == 0 {
                    let Some(background) = shade.background else {
                        return Ok(None);
                    };
                    background
                } else {
                    let [r, g, b, _] = pixel.map(|level| f64::from(level) / 255.);
                    [r, g, b]
                };
                let paint = Paint::new(color, shade.alpha, shade.blend_mode)?;
                let coverage = masked(run.alpha, self.applied.as_deref(), x, run.y);
                Ok(Some((paint, coverage)))
            })?;
        }
        self.release(layer)
    }
}

/// 繪製網格的圖層。
struct Sheet<'a, 'm> {
    layer: Layer,
    meter: &'a mut Meter<'m>,
    shading: &'a Shading,
    forward: Matrix,
}

/// 沿一個方向的伯恩斯坦係數。
fn weights(t: f64) -> [f64; 4] {
    let s = 1. - t;
    [s * s * s, 3. * s * s * t, 3. * s * t * t, t * t * t]
}

impl Sheet<'_, '_> {
    /// 裝置座標，對齊細格。無法表示時為 NaN，由 [`Self::triangle`] 略過。
    fn device(&self, point: [f64; 2]) -> [f64; 2] {
        self.forward.point(point).map_or([f64::NAN; 2], |point| {
            point.map(|value| (value * GRID).round() / GRID)
        })
    }

    #[expect(clippy::many_single_char_names, reason = "參數對應三角形的頂點與座標")]
    fn triangle(&mut self, corners: [Vertex; 3]) -> Result<()> {
        let [a, b, c] = corners.map(|corner| corner.point);
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]);
        // 沒有面積，或座標不是有限的數值。
        if !area.is_finite() || area.abs() <= 0. {
            return Ok(());
        }
        let first = position(self.layer.origin[1])?;
        let last = position(self.layer.origin[1] + self.layer.size[1])?;
        let row = |value: f64| index((value - 0.5).ceil().clamp(first, last));
        let start = row(a[1].min(b[1]).min(c[1]))?;
        let end = row(a[1].max(b[1]).max(c[1]))?;
        self.meter.pay(4 + end.saturating_sub(start))?;
        if start >= end {
            return Ok(());
        }
        let colors = corners.map(|corner| corner.color);
        // 顏色在平面上線性變化，超出頂點範圍的捨入誤差另外限制。
        let slope: [[f64; 4]; 3] = std::array::from_fn(|i| {
            let (u, v) = (colors[1][i] - colors[0][i], colors[2][i] - colors[0][i]);
            let levels = colors.map(|color| color[i]);
            [
                (u * (c[1] - a[1]) - v * (b[1] - a[1])) / area,
                (v * (b[0] - a[0]) - u * (c[0] - a[0])) / area,
                levels[0].min(levels[1]).min(levels[2]),
                levels[0].max(levels[1]).max(levels[2]),
            ]
        });
        let edges =
            [[a, b], [b, c], [c, a]].map(|[p, q]| if p[1] <= q[1] { [p, q] } else { [q, p] });
        let left = position(self.layer.origin[0])?;
        let right = position(self.layer.origin[0] + self.layer.size[0])?;
        for y in start..end {
            let middle = position(y)? + 0.5;
            let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
            for [p, q] in edges {
                if p[1] <= middle && middle < q[1] {
                    let x = p[0] + (middle - p[1]) * (q[0] - p[0]) / (q[1] - p[1]);
                    low = low.min(x);
                    high = high.max(x);
                }
            }
            if low >= high {
                continue;
            }
            let column = |value: f64| index((value - 0.5).ceil().clamp(left, right));
            let (from, to) = (column(low)?, column(high)?);
            if from >= to {
                continue;
            }
            self.meter.pay(to - from)?;
            let range = self.layer.range(y, from, to)?;
            self.layer.touch(y, from, to);
            for (x, pixel) in (from..).zip(&mut self.layer.pixels[range]) {
                let (dx, dy) = (position(x)? + 0.5 - a[0], middle - a[1]);
                let mut color: [f64; 3] = std::array::from_fn(|i| {
                    let [run, rise, floor, ceiling] = slope[i];
                    (colors[0][i] + dx * run + dy * rise)
                        .max(floor)
                        .min(ceiling)
                });
                if self.shading.is_ramp() {
                    color = self.shading.color(color[0]).ok_or(Error::InvalidGeometry)?;
                }
                let [r, g, b] = color.map(|level| crate::color::quantize(level * 255., 255));
                *pixel = [r, g, b, 255];
            }
        }
        Ok(())
    }

    /// 所有曲面使用相同的段數，共用的邊才會有相同的頂點。
    fn patches(&mut self, patches: &[Patch]) -> Result<()> {
        let mut longest = 0_f64;
        for patch in patches {
            self.meter.pay(16)?;
            let points = patch.points.map(|point| self.device(point));
            for line in 0..4 {
                let length = |at: [usize; 4]| -> f64 {
                    at.windows(2)
                        .map(|pair| {
                            let ([x0, y0], [x1, y1]) = (points[pair[0]], points[pair[1]]);
                            (x1 - x0).hypot(y1 - y0)
                        })
                        .sum()
                };
                // NaN 不影響最大值。
                longest = longest
                    .max(length([0, 1, 2, 3].map(|k| 4 * line + k)))
                    .max(length([0, 1, 2, 3].map(|k| 4 * k + line)));
            }
        }
        let mut segments = MAX_SEGMENTS;
        while segments > 1 {
            let half = segments / 2;
            let cells = usize::try_from(segments * segments).map_err(|_| Error::Limit)?;
            let fine = half >= MIN_SEGMENTS && f64::from(half) * SEGMENT >= longest;
            if !fine && cells.saturating_mul(patches.len()) <= MAX_CELLS {
                break;
            }
            segments = half;
        }
        for patch in patches {
            self.patch(patch, segments)?;
        }
        Ok(())
    }

    fn patch(&mut self, patch: &Patch, segments: u32) -> Result<()> {
        if self.is_outside(patch) {
            return Ok(());
        }
        // v 較大的部分在上，同一列中 u 較大的部分在上。
        let mut below = self.row(patch, 0., segments);
        for step in 1..=segments {
            let above = self.row(patch, f64::from(step) / f64::from(segments), segments);
            for (low, high) in below.windows(2).zip(above.windows(2)) {
                self.triangle([low[0], low[1], high[0]])?;
                self.triangle([low[1], high[1], high[0]])?;
            }
            below = above;
        }
        Ok(())
    }

    /// 曲面在控制點的凸包內，凸包在範圍外時不必細分。
    fn is_outside(&self, patch: &Patch) -> bool {
        let points = patch.points.map(|point| self.device(point));
        (0..2).any(|axis| {
            let Ok(low) = position(self.layer.origin[axis]) else {
                return true;
            };
            let Ok(high) = position(self.layer.origin[axis] + self.layer.size[axis]) else {
                return true;
            };
            points.iter().all(|point| point[axis] < low)
                || points.iter().all(|point| point[axis] > high)
        })
    }

    /// 固定 v 時，沿 u 等分的頂點。
    fn row(&self, patch: &Patch, v: f64, segments: u32) -> Vec<Vertex> {
        let across = weights(v);
        let controls: [[f64; 2]; 4] = std::array::from_fn(|i| {
            std::array::from_fn(|axis| {
                (0..4)
                    .map(|j| patch.points[4 * i + j][axis] * across[j])
                    .sum()
            })
        });
        let mix = |low: [f64; 3], high: [f64; 3], t: f64| -> [f64; 3] {
            std::array::from_fn(|i| low[i] * (1. - t) + high[i] * t)
        };
        let near = mix(patch.colors[0], patch.colors[1], v);
        let far = mix(patch.colors[3], patch.colors[2], v);
        (0..=segments)
            .map(|step| {
                let u = f64::from(step) / f64::from(segments);
                let along = weights(u);
                let point =
                    std::array::from_fn(|axis| (0..4).map(|i| controls[i][axis] * along[i]).sum());
                Vertex {
                    point: self.device(point),
                    color: mix(near, far, u),
                }
            })
            .collect()
    }
}
