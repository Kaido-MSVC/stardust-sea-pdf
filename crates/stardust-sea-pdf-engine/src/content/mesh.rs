//! 網格漸層（ISO 32000-1 §8.7.4.5.5 至 §8.7.4.5.8）的解析。
//!
//! 只整理成三角形與曲面，繪製時才依裝置大小細分。資料損壞時保留已讀到的部分。

use super::pattern::{Tone, array};
use crate::buffers::{BufferPool, ManagedVec};
use crate::font::with_value;
use crate::function::MAX_COMPONENTS;
use crate::syntax::object::{Dict, Value, cancelled, required};
use crate::syntax::resolver::{Object, Resolver};
use crate::{Error, Result};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

/// 單一漸層的頂點數上限。
const MAX_VERTICES: usize = 1 << 20;
/// 單一漸層的曲面數上限。
const MAX_PATCHES: usize = 1 << 17;
/// 每處理這麼多個頂點或曲面檢查一次取消。
const CHECK: usize = 1024;

/// 三角形的頂點，座標屬於漸層空間。
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Vertex {
    pub(crate) point: [f64; 2],
    /// RGB。以查色表求色時，第一項是 0 至 1 的位置。
    pub(crate) color: [f64; 3],
}

/// 張量積曲面。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Patch {
    /// 控制點 `p[i][j]` 依序存放，`i` 沿 u、`j` 沿 v。
    pub(crate) points: [[f64; 2]; 16],
    /// `(u, v)` 為 `(0, 0)`、`(0, 1)`、`(1, 1)` 與 `(1, 0)` 的顏色。
    pub(crate) colors: [[f64; 3]; 4],
}

#[derive(Debug)]
pub(crate) enum Mesh {
    Triangles {
        vertices: ManagedVec<Vertex>,
        faces: ManagedVec<[u32; 3]>,
    },
    Patches(ManagedVec<Patch>),
}

impl Mesh {
    /// 所有頂點顏色的平均。沒有頂點時為 `None`。
    pub(super) fn average(&self) -> Option<[f64; 3]> {
        let mut total = [0.; 3];
        let mut count = 0_u32;
        let mut add = |color: &[f64; 3]| {
            for (total, level) in total.iter_mut().zip(color) {
                *total += level;
            }
            count += 1;
        };
        match self {
            Self::Triangles { vertices, .. } => vertices.iter().for_each(|v| add(&v.color)),
            Self::Patches(patches) => patches.iter().flat_map(|p| &p.colors).for_each(add),
        }
        (count > 0).then(|| total.map(|level| level / f64::from(count)))
    }
}

/// 由高位元開始讀取的資料。
struct Bits<'a> {
    data: &'a [u8],
    position: usize,
}

impl Bits<'_> {
    /// 讀取至多 32 位元，換算為 0 至 1。
    fn ratio(&mut self, count: usize) -> Option<f64> {
        let value = self.take(count)?;
        let full = (1_u64 << count) - 1;
        Some(f64::from(value) / f64::from(u32::try_from(full).ok()?))
    }

    fn take(&mut self, count: usize) -> Option<u32> {
        let end = self.position.checked_add(count)?;
        if end > self.data.len().checked_mul(8)? {
            return None;
        }
        let mut value = 0_u64;
        for byte in self.data.get(self.position / 8..end.div_ceil(8))? {
            value = value << 8 | u64::from(*byte);
        }
        value >>= end.next_multiple_of(8) - end;
        self.position = end;
        u32::try_from(value & ((1_u64 << count) - 1)).ok()
    }

    fn align(&mut self) {
        self.position = self.position.next_multiple_of(8);
    }

    /// 略過指定的位元數。資料不足時傳回 `None`。
    fn skip(&mut self, count: usize) -> Option<()> {
        let end = self.position.checked_add(count)?;
        if end > self.data.len().checked_mul(8)? {
            return None;
        }
        self.position = end;
        Some(())
    }

    /// 是否只剩不足一個位元組的填補，以及寫入串流時常見的換行。
    fn is_finished(&self) -> bool {
        let rest = self.data.get(self.position.div_ceil(8)..).unwrap_or(&[]);
        rest.len() <= 2 && rest.iter().all(|byte| matches!(byte, b'\r' | b'\n'))
    }
}

/// 資料的格式。
struct Layout {
    coordinate: usize,
    component: usize,
    /// 沒有邊旗標的格狀網格為 `None`。
    flag: Option<usize>,
    /// x、y 與各分量的範圍。
    decode: Vec<[f64; 2]>,
}

impl Layout {
    fn read(
        resolver: &mut Resolver<'_>,
        dict: &Dict,
        components: usize,
        kind: i64,
    ) -> Result<Self> {
        let mut bits = |key: &[u8], allowed: &[usize]| {
            let count = with_value(resolver, required(dict, key)?, |_, value| value.unsigned())?;
            if allowed.contains(&count) {
                Ok(count)
            } else {
                Err(Error::Malformed)
            }
        };
        let coordinate = bits(b"BitsPerCoordinate", &[1, 2, 4, 8, 12, 16, 24, 32])?;
        let component = bits(b"BitsPerComponent", &[1, 2, 4, 8, 12, 16])?;
        let flag = if kind == 5 {
            None
        } else {
            Some(bits(b"BitsPerFlag", &[2, 4, 8])?)
        };
        let decode = required(dict, b"Decode")?;
        let direct = resolver.settled(decode)?;
        let decode = direct.as_deref().unwrap_or(decode).array()?;
        if decode.len() < 2 * (components + 2) {
            return Err(Error::Malformed);
        }
        let decode = decode
            .chunks_exact(2)
            .take(components + 2)
            .map(|pair| Ok([pair[0].number()?, pair[1].number()?]))
            .collect::<Result<_>>()?;
        Ok(Self {
            coordinate,
            component,
            flag,
            decode,
        })
    }

    fn point(&self, bits: &mut Bits<'_>) -> Option<[f64; 2]> {
        let mut point = [0.; 2];
        for (value, [low, high]) in point.iter_mut().zip(&self.decode) {
            *value = low + bits.ratio(self.coordinate)? * (high - low);
        }
        Some(point)
    }

    fn color(&self, bits: &mut Bits<'_>, tone: &Tone<'_>) -> Result<Option<[f64; 3]>> {
        let mut levels = [0.; MAX_COMPONENTS];
        let ranges = &self.decode[2..];
        for (level, [low, high]) in levels.iter_mut().zip(ranges) {
            let Some(ratio) = bits.ratio(self.component) else {
                return Ok(None);
            };
            // 查色表已依範圍取樣，只需要位置。
            *level = if tone.is_ramp() {
                ratio
            } else {
                low + ratio * (high - low)
            };
        }
        tone.color(&levels[..ranges.len()]).map(Some)
    }

    fn vertex(&self, bits: &mut Bits<'_>, tone: &Tone<'_>) -> Result<Option<Vertex>> {
        let Some(point) = self.point(bits) else {
            return Ok(None);
        };
        let Some(color) = self.color(bits, tone)? else {
            return Ok(None);
        };
        // 每個頂點補足到整數位元組。
        bits.align();
        Ok(Some(Vertex { point, color }))
    }
}

/// `Decode` 中第一個分量的範圍，供建立查色表。
pub(super) fn first_range(resolver: &mut Resolver<'_>, dict: &Dict) -> Result<[f64; 2]> {
    let decode = required(dict, b"Decode")?;
    let direct = resolver.settled(decode)?;
    match direct.as_deref().unwrap_or(decode).array()? {
        [_, _, _, _, low, high, ..] => Ok([low.number()?, high.number()?]),
        _ => Err(Error::Malformed),
    }
}

/// 讀取類型 4 至 7 的資料。第二項表示資料不完整，只有前面的部分。
pub(super) fn parse<'a>(
    resolver: &mut Resolver<'a>,
    object: &Object<'a>,
    kind: i64,
    components: usize,
    tone: &Tone<'_>,
) -> Result<(Mesh, bool)> {
    if !object.has_stream() {
        return Err(Error::Malformed);
    }
    let dict = object.value.dict()?;
    let layout = Layout::read(resolver, dict, components, kind)?;
    let columns = if kind == 5 {
        let count = with_value(
            resolver,
            required(dict, b"VerticesPerRow")?,
            |_, value: &Value| value.unsigned(),
        )?;
        if count < 2 {
            return Err(Error::Malformed);
        }
        count
    } else {
        0
    };
    resolver.take_partial();
    let data = resolver.decode(object)?;
    let truncated = resolver.take_partial();
    let mut reader = Reader {
        bits: Bits {
            data: &data,
            position: 0,
        },
        layout,
        tone,
        pool: resolver.pool(),
        cancel: resolver.cancel_flag(),
    };
    // 每一種都回傳最後一個完整項目之後的位置。
    let parsed = match kind {
        4 => reader.free(),
        5 => reader.lattice(columns),
        _ => reader.patches(if kind == 7 { &INTERIOR } else { &[] }),
    };
    let (mesh, end) = match parsed {
        Err(Error::Limit) => return Err(resolver.exceed("漸層的網格過大")),
        parsed => parsed?,
    };
    let empty = match &mesh {
        Mesh::Triangles { faces, .. } => faces.is_empty(),
        Mesh::Patches(patches) => patches.is_empty(),
    };
    if empty {
        return Err(Error::Malformed);
    }
    reader.bits.position = end;
    Ok((mesh, truncated || !reader.bits.is_finished()))
}

/// 曲面邊界上依資料順序的控制點位置。
const PERIMETER: [usize; 12] = [0, 1, 2, 3, 7, 11, 15, 14, 13, 12, 8, 4];
/// 類型 7 的內部控制點位置。
const INTERIOR: [usize; 4] = [5, 6, 10, 9];

/// 曲面資料的排列方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Packing {
    /// 每個曲面補足到整數位元組。
    Padded,
    /// 曲面之間沒有填補位元。
    Tight,
}

struct Reader<'a> {
    bits: Bits<'a>,
    layout: Layout,
    tone: &'a Tone<'a>,
    pool: Rc<BufferPool>,
    cancel: &'a AtomicBool,
}

impl Reader<'_> {
    fn flag(&mut self) -> Option<u32> {
        self.bits.take(self.layout.flag?)
    }

    fn check(&self, count: usize, limit: usize) -> Result<()> {
        if count >= limit {
            return Err(Error::Limit);
        }
        if count % CHECK == 0 {
            cancelled(self.cancel)?;
        }
        Ok(())
    }

    /// 類型 4：以邊旗標相接的三角形。
    fn free(&mut self) -> Result<(Mesh, usize)> {
        let mut vertices = ManagedVec::new(&self.pool);
        let mut faces: ManagedVec<[u32; 3]> = ManagedVec::new(&self.pool);
        let end = loop {
            let end = self.bits.position;
            let Some(flag) = self.flag() else {
                break end;
            };
            let kept = match (flag, faces.last()) {
                (0, _) => None,
                (1, Some(&[_, b, c])) => Some([b, c]),
                (2, Some(&[a, _, c])) => Some([a, c]),
                _ => break end,
            };
            let start = u32::try_from(vertices.len()).map_err(|_| Error::Limit)?;
            let mut added = 0;
            for index in 0..if kept.is_some() { 1 } else { 3 } {
                // 新三角形的第二、三個頂點仍有邊旗標，但沒有意義。
                if index > 0 && self.flag().is_none() {
                    break;
                }
                self.check(vertices.len(), MAX_VERTICES)?;
                let Some(vertex) = self.layout.vertex(&mut self.bits, self.tone)? else {
                    break;
                };
                vertices.push(vertex)?;
                added += 1;
            }
            faces.push(match (kept, added) {
                (Some([a, b]), 1) => [a, b, start],
                (None, 3) => [start, start + 1, start + 2],
                _ => break end,
            })?;
        };
        Ok((Mesh::Triangles { vertices, faces }, end))
    }

    /// 類型 5：排成格狀的頂點。
    fn lattice(&mut self, columns: usize) -> Result<(Mesh, usize)> {
        let mut vertices = ManagedVec::new(&self.pool);
        let mut end = 0;
        while let Some(vertex) = self.layout.vertex(&mut self.bits, self.tone)? {
            self.check(vertices.len(), MAX_VERTICES)?;
            vertices.push(vertex)?;
            if vertices.len() % columns == 0 {
                end = self.bits.position;
            }
        }
        let mut faces = ManagedVec::new(&self.pool);
        let at = |index: usize| u32::try_from(index).map_err(|_| Error::Limit);
        for index in 0..vertices.len() {
            let Some(last) = index.checked_add(columns + 1) else {
                break;
            };
            if last >= vertices.len() {
                break;
            }
            if (index + 1) % columns != 0 {
                let [a, b, c, d] = [at(index)?, at(index + 1)?, at(last - 1)?, at(last)?];
                faces.push([a, b, c])?;
                faces.push([b, d, c])?;
            }
        }
        Ok((Mesh::Triangles { vertices, faces }, end))
    }

    /// 類型 6 與 7：以邊旗標相接的曲面。`interior` 是資料提供的內部控制點。
    fn patches(&mut self, interior: &[usize]) -> Result<(Mesh, usize)> {
        let packing = self.packing(PERIMETER.len() + interior.len())?;
        let mut patches: ManagedVec<Patch> = ManagedVec::new(&self.pool);
        let end = loop {
            let end = self.bits.position;
            let Some(flag) = self.flag() else {
                break end;
            };
            let Some(patch) = self.patch(flag, patches.last(), interior)? else {
                break end;
            };
            self.check(patches.len(), MAX_PATCHES)?;
            patches.push(patch)?;
            if packing == Packing::Padded {
                self.bits.align();
            }
        };
        Ok((Mesh::Patches(patches), end))
    }

    /// 判斷曲面之間有沒有填補位元。
    ///
    /// Adobe TN5600 規定要填補，但 `PDFium` 等程式不略過填補，也有檔案依此產生。只有依填補
    /// 讀取不完整，而不填補時完整，才視為沒有填補。依據見 ADR-035。
    fn packing(&self, points: usize) -> Result<Packing> {
        let layout = &self.layout;
        let colors = layout.component * (layout.decode.len() - 2);
        // 不含邊旗標。相連的曲面沿用 4 個控制點與 2 個顏色。
        let whole = 2 * layout.coordinate * points + 4 * colors;
        let joined = whole - 8 * layout.coordinate - 2 * colors;
        let flag = layout.flag.ok_or(Error::Malformed)?;
        let aligned = [whole, joined].iter().all(|size| (flag + size) % 8 == 0);
        if aligned
            || self.is_complete(whole, joined, Packing::Padded)?
            || !self.is_complete(whole, joined, Packing::Tight)?
        {
            Ok(Packing::Padded)
        } else {
            Ok(Packing::Tight)
        }
    }

    /// 每個曲面的邊旗標都有效，而且資料剛好用完。只讀取邊旗標，不保留曲面。
    fn is_complete(&self, whole: usize, joined: usize, packing: Packing) -> Result<bool> {
        let flag = self.layout.flag.ok_or(Error::Malformed)?;
        let mut bits = Bits {
            data: self.bits.data,
            position: 0,
        };
        let mut count = 0;
        loop {
            let end = bits.position;
            let size = match bits.take(flag) {
                Some(0) => Some(whole),
                Some(1..=3) if count > 0 => Some(joined),
                _ => None,
            };
            if size.and_then(|size| bits.skip(size)).is_none() {
                bits.position = end;
                return Ok(count > 0 && bits.is_finished());
            }
            self.check(count, MAX_PATCHES)?;
            count += 1;
            if packing == Packing::Padded {
                bits.align();
            }
        }
    }

    /// 旗標無效或資料不足時為 `None`。
    fn patch(
        &mut self,
        flag: u32,
        previous: Option<&Patch>,
        interior: &[usize],
    ) -> Result<Option<Patch>> {
        let mut patch = Patch {
            points: [[0.; 2]; 16],
            colors: [[0.; 3]; 4],
        };
        let (points, colors) = match (flag, previous) {
            (0, _) => (0, 0),
            (1..=3, Some(previous)) => {
                let side = usize::try_from(flag).map_err(|_| Error::Malformed)?;
                for index in 0..4 {
                    patch.points[PERIMETER[index]] =
                        previous.points[PERIMETER[(3 * side + index) % 12]];
                }
                patch.colors[0] = previous.colors[side];
                patch.colors[1] = previous.colors[(side + 1) % 4];
                (4, 2)
            }
            _ => return Ok(None),
        };
        for &slot in PERIMETER[points..].iter().chain(interior) {
            let Some(point) = self.layout.point(&mut self.bits) else {
                return Ok(None);
            };
            patch.points[slot] = point;
        }
        if interior.is_empty() {
            fill_interior(&mut patch.points);
        }
        for slot in &mut patch.colors[colors..] {
            let Some(color) = self.layout.color(&mut self.bits, self.tone)? else {
                return Ok(None);
            };
            *slot = color;
        }
        Ok(Some(patch))
    }
}

/// 由邊界求出內部控制點，使張量積曲面與 Coons 曲面相同（ISO 32000-1 §8.7.4.5.8）。
fn fill_interior(p: &mut [[f64; 2]; 16]) {
    // 每列依序為：結果、近角、兩鄰點、兩鄰角、對邊兩點與對角。
    const TERMS: [[usize; 9]; 4] = [
        [5, 0, 1, 4, 3, 12, 13, 7, 15],
        [6, 3, 2, 7, 0, 15, 14, 4, 12],
        [9, 12, 13, 8, 15, 0, 1, 11, 3],
        [10, 15, 14, 11, 12, 3, 2, 8, 0],
    ];
    for [slot, corner, a, b, c, d, e, f, far] in TERMS {
        for axis in 0..2 {
            let at = |index: usize| p[index][axis];
            p[slot][axis] = (-4. * at(corner) + 6. * (at(a) + at(b)) - 2. * (at(c) + at(d))
                + 3. * (at(e) + at(f))
                - at(far))
                / 9.;
        }
    }
}

/// 類型 1 的定義域，沒有指定時為單位正方形。
pub(super) fn domain(resolver: &mut Resolver<'_>, dict: &Dict) -> Result<[f64; 4]> {
    let domain = crate::syntax::object::field(dict, b"Domain")
        .map_or(Ok([0., 1., 0., 1.]), |value| array(resolver, value))?;
    if domain[0] < domain[1] && domain[2] < domain[3] {
        Ok(domain)
    } else {
        Err(Error::Malformed)
    }
}
