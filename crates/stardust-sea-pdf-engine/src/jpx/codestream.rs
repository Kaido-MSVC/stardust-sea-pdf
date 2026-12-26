//! 位元流的標記（ISO/IEC 15444-1 附錄 A）。

use std::ops::Range;

use super::{Failure, Outcome};

/// 可處理的成分數。PDF 至多四個色版，另加透明度。
const MAX_COMPONENTS: usize = 32;
/// 表 A.15：解析度層級最多 33 個。
pub(super) const MAX_LEVELS: u8 = 32;

/// 一個圖磚的漸進順序變更數，以及圖磚部分數。正常的檔案遠低於此值。
const MAX_CHANGES: usize = 1024;
const MAX_PARTS: usize = 1 << 18;

/// 依序讀取大端序的數值。
#[derive(Clone)]
pub(super) struct Bytes<'a> {
    pub(super) data: &'a [u8],
    pub(super) at: usize,
}

impl<'a> Bytes<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    pub(super) fn take(&mut self, count: usize) -> Outcome<&'a [u8]> {
        let bytes = self.data.get(self.at..).and_then(|rest| rest.get(..count));
        self.at += count;
        bytes.ok_or(Failure::Malformed)
    }

    fn array<const N: usize>(&mut self) -> Outcome<[u8; N]> {
        let bytes = self.take(N)?;
        bytes.try_into().map_err(|_| Failure::Malformed)
    }

    pub(super) fn u8(&mut self) -> Outcome<u8> {
        self.array().map(u8::from_be_bytes)
    }

    pub(super) fn u16(&mut self) -> Outcome<u16> {
        self.array().map(u16::from_be_bytes)
    }

    pub(super) fn u32(&mut self) -> Outcome<u32> {
        self.array().map(u32::from_be_bytes)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.at >= self.data.len()
    }
}

/// 影像、圖磚與成分的尺寸（A.5.1）。
#[derive(Debug, Clone)]
pub(super) struct Frame {
    /// 影像在參考格線上的範圍：左、上、右、下。
    pub(super) image: [u32; 4],
    pub(super) tile: [u32; 2],
    pub(super) origin: [u32; 2],
    pub(super) components: Vec<Component>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Component {
    pub(super) depth: u8,
    pub(super) signed: bool,
    /// 參考格線上的取樣間隔。
    pub(super) step: [u32; 2],
}

impl Frame {
    fn read(mut bytes: Bytes<'_>) -> Outcome<Self> {
        bytes.u16()?;
        let mut pair = || -> Outcome<[u32; 2]> { Ok([bytes.u32()?, bytes.u32()?]) };
        let [[x1, y1], [x0, y0], tile, origin] = [pair()?, pair()?, pair()?, pair()?];
        let count = usize::from(bytes.u16()?);
        let covers = |start: u32, tile: u32, first: u32, end: u32| {
            tile > 0 && start <= first && first < end && start.saturating_add(tile) > first
        };
        if count == 0 || !covers(origin[0], tile[0], x0, x1) || !covers(origin[1], tile[1], y0, y1)
        {
            return Err(Failure::Malformed);
        }
        if count > MAX_COMPONENTS {
            return Err(Failure::Unsupported("超過 32 個成分"));
        }
        let mut components = Vec::with_capacity(count);
        for _ in 0..count {
            let [depth, across, down] = bytes.array()?;
            if across == 0 || down == 0 {
                return Err(Failure::Malformed);
            }
            let component = Component {
                depth: (depth & 127) + 1,
                signed: depth & 128 != 0,
                step: [u32::from(across), u32::from(down)],
            };
            if component.depth > 16 {
                return Err(Failure::Unsupported("超過 16 位元的樣本"));
            }
            components.push(component);
        }
        let frame = Self {
            image: [x0, y0, x1, y1],
            tile,
            origin,
            components,
        };
        let [across, down] = frame.grid();
        if u64::from(across) * u64::from(down) > 65_535 {
            return Err(Failure::Malformed);
        }
        Ok(frame)
    }

    /// 橫向與縱向的圖磚數。
    pub(super) fn grid(&self) -> [u32; 2] {
        [0, 1].map(|axis| (self.image[axis + 2] - self.origin[axis]).div_ceil(self.tile[axis]))
    }

    /// 圖磚在參考格線上的範圍。
    pub(super) fn tile(&self, index: u32) -> [u32; 4] {
        let across = self.grid()[0];
        let place = [index % across, index / across];
        let mut rect = [0; 4];
        for axis in 0..2 {
            let start =
                self.origin[axis].saturating_add(place[axis].saturating_mul(self.tile[axis]));
            rect[axis] = start.max(self.image[axis]);
            rect[axis + 2] = start
                .saturating_add(self.tile[axis])
                .min(self.image[axis + 2]);
        }
        rect
    }
}

/// 封包的漸進順序（表 A.16）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Order {
    Lrcp,
    Rlcp,
    Rpcl,
    Pcrl,
    Cprl,
}

impl Order {
    fn read(code: u8) -> Outcome<Self> {
        Ok(match code {
            0 => Self::Lrcp,
            1 => Self::Rlcp,
            2 => Self::Rpcl,
            3 => Self::Pcrl,
            4 => Self::Cprl,
            _ => return Err(Failure::Malformed),
        })
    }
}

/// 一段漸進順序涵蓋的範圍。結束值不含在內。
#[derive(Debug, Clone)]
pub(super) struct Progression {
    pub(super) order: Order,
    pub(super) levels: Range<u8>,
    pub(super) components: Range<u16>,
    pub(super) layers: u16,
}

/// 一個成分的編碼樣式（A.6.1、A.6.2）。
#[derive(Debug, Clone)]
pub(super) struct Coding {
    /// 分解層級數。
    pub(super) levels: u8,
    /// 碼塊寬與高的指數。
    pub(super) block: [u8; 2],
    pub(super) style: u8,
    pub(super) reversible: bool,
    /// 各解析度層級的分區寬與高的指數。
    pub(super) precincts: [[u8; 2]; 33],
}

impl Coding {
    fn read(bytes: &mut Bytes<'_>, has_precincts: Precincts) -> Outcome<Self> {
        let [levels, width, height, style, transform] = bytes.array()?;
        if levels > MAX_LEVELS || width > 8 || height > 8 || width + height > 8 {
            return Err(Failure::Malformed);
        }
        if style & 0xc0 != 0 {
            return Err(Failure::Unsupported("高通量編碼（HTJ2K）"));
        }
        let mut precincts = [[15; 2]; 33];
        if has_precincts == Precincts::Listed {
            for (level, size) in precincts
                .iter_mut()
                .take(usize::from(levels) + 1)
                .enumerate()
            {
                let byte = bytes.u8()?;
                *size = [byte & 15, byte >> 4];
                // 較高的層級分成四個子頻帶，寬高至少為 2。
                if level > 0 && size.contains(&0) {
                    return Err(Failure::Malformed);
                }
            }
        }
        Ok(Self {
            levels,
            block: [width + 2, height + 2],
            style,
            reversible: match transform {
                0 => false,
                1 => true,
                _ => return Err(Failure::Unsupported("第 2 部分的小波")),
            },
            precincts,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Precincts {
    Listed,
    Largest,
}

/// 一個成分的量化（A.6.4、A.6.5）。
#[derive(Debug, Clone)]
pub(super) struct Quantization {
    pub(super) guard: u8,
    kind: u8,
    /// 指數與尾數。
    steps: Vec<(u8, u16)>,
}

impl Quantization {
    fn read(bytes: &mut Bytes<'_>) -> Outcome<Self> {
        let style = bytes.u8()?;
        let mut steps = Vec::new();
        while !bytes.is_empty() && steps.len() < 97 {
            steps.push(if style.trailing_zeros() >= 5 {
                (bytes.u8()? >> 3, 0)
            } else {
                let step = bytes.u16()?;
                let [exponent, _] = (step >> 11).to_le_bytes();
                (exponent, step & 0x7ff)
            });
        }
        if style & 31 > 2 || steps.is_empty() {
            return Err(Failure::Malformed);
        }
        Ok(Self {
            guard: style >> 5,
            kind: style & 31,
            steps,
        })
    }

    /// 第 `band` 個子頻帶的指數與尾數，依 LL、HL1、LH1、HH1、HL2 的順序編號。
    pub(super) fn step(&self, band: usize) -> Option<(u8, u16)> {
        if self.kind != 1 {
            return self.steps.get(band).copied();
        }
        // 只記錄 LL，其餘依層級推導（式 E-5）。
        let (exponent, mantissa) = *self.steps.first()?;
        let level = u8::try_from(band.saturating_sub(1) / 3).ok()?;
        Some((exponent.saturating_sub(level), mantissa))
    }
}

/// 主標頭或圖磚標頭的參數。
#[derive(Debug, Clone)]
pub(super) struct Settings {
    order: Order,
    pub(super) layers: u16,
    /// 前三個成分使用色彩轉換。
    pub(super) mixes: bool,
    pub(super) coding: Vec<Option<Coding>>,
    pub(super) quantization: Vec<Option<Quantization>>,
    /// `RGN` 的位移。
    pub(super) shifts: Vec<u8>,
    changes: Vec<Progression>,
    /// 各成分的 `COC` 與 `QCC` 出現在目前的標頭，不受之後的 `COD` 與 `QCD` 影響。
    own_coding: Vec<bool>,
    own_quantization: Vec<bool>,
    /// `POC` 出現在目前的標頭。
    own_changes: bool,
}

impl Settings {
    fn new(components: usize) -> Self {
        Self {
            order: Order::Lrcp,
            layers: 0,
            mixes: false,
            coding: vec![None; components],
            quantization: vec![None; components],
            shifts: vec![0; components],
            changes: Vec::new(),
            own_coding: vec![false; components],
            own_quantization: vec![false; components],
            own_changes: false,
        }
    }

    /// 圖磚標頭由主標頭的參數開始，並可全部覆寫。
    fn inherited(&self) -> Self {
        let mut settings = self.clone();
        settings.own_coding.fill(false);
        settings.own_quantization.fill(false);
        settings.own_changes = false;
        settings
    }

    /// 封包的漸進順序，沒有 `POC` 時是整個圖磚的單一順序。
    pub(super) fn progressions(&self) -> Vec<Progression> {
        if !self.changes.is_empty() {
            let mut changes = self.changes.clone();
            for change in &mut changes {
                change.layers = change.layers.min(self.layers);
            }
            return changes;
        }
        vec![Progression {
            order: self.order,
            levels: 0..MAX_LEVELS + 1,
            components: 0..u16::MAX,
            layers: self.layers,
        }]
    }

    fn apply(&mut self, marker: u16, mut bytes: Bytes<'_>) -> Outcome<()> {
        match marker {
            COD => {
                let style = bytes.u8()?;
                self.order = Order::read(bytes.u8()?)?;
                self.layers = bytes.u16()?;
                self.mixes = match bytes.u8()? {
                    0 => false,
                    1 => true,
                    _ => return Err(Failure::Unsupported("第 2 部分的色彩轉換")),
                };
                if self.layers == 0 {
                    return Err(Failure::Malformed);
                }
                let coding = Coding::read(&mut bytes, listed(style))?;
                for (slot, _) in others(&mut self.coding, &self.own_coding) {
                    *slot = Some(coding.clone());
                }
            }
            COC => {
                let index = self.component(&mut bytes)?;
                let style = bytes.u8()?;
                self.coding[index] = Some(Coding::read(&mut bytes, listed(style))?);
                self.own_coding[index] = true;
            }
            QCD => {
                let quantization = Quantization::read(&mut bytes)?;
                for (slot, _) in others(&mut self.quantization, &self.own_quantization) {
                    *slot = Some(quantization.clone());
                }
            }
            QCC => {
                let index = self.component(&mut bytes)?;
                self.quantization[index] = Some(Quantization::read(&mut bytes)?);
                self.own_quantization[index] = true;
            }
            RGN => {
                let index = self.component(&mut bytes)?;
                if bytes.u8()? != 0 {
                    return Err(Failure::Malformed);
                }
                self.shifts[index] = bytes.u8()?;
            }
            POC => {
                if !std::mem::replace(&mut self.own_changes, true) {
                    self.changes.clear();
                }
                while !bytes.is_empty() {
                    if self.changes.len() >= MAX_CHANGES {
                        return Err(Failure::Malformed);
                    }
                    let [first, component] = bytes.array()?;
                    let layers = bytes.u16()?;
                    let [level, end, order] = bytes.array()?;
                    self.changes.push(Progression {
                        order: Order::read(order)?,
                        levels: first..level,
                        // 只有一個位元組，0 代表 256。
                        components: u16::from(component)..if end == 0 { 256 } else { end.into() },
                        layers,
                    });
                }
            }
            // MCT、MCC、MCO、NLT、DFS、ADS、ATK、CBD 等第 2 部分的標記。
            0xff70..=0xff79 => return Err(Failure::Unsupported("第 2 部分的延伸")),
            _ => {}
        }
        Ok(())
    }

    fn component(&self, bytes: &mut Bytes<'_>) -> Outcome<usize> {
        // 成分數少於 257 時，編號為一個位元組。
        let index = usize::from(bytes.u8()?);
        (index < self.coding.len())
            .then_some(index)
            .ok_or(Failure::Malformed)
    }
}

fn listed(style: u8) -> Precincts {
    if style & 1 == 0 {
        Precincts::Largest
    } else {
        Precincts::Listed
    }
}

/// 沒有個別指定的成分。
fn others<'a, T>(
    slots: &'a mut [T],
    own: &'a [bool],
) -> impl Iterator<Item = (&'a mut T, &'a bool)> {
    slots.iter_mut().zip(own).filter(|(_, own)| !**own)
}

const SOC: u16 = 0xff4f;
const SIZ: u16 = 0xff51;
const COD: u16 = 0xff52;
const COC: u16 = 0xff53;
const QCD: u16 = 0xff5c;
const QCC: u16 = 0xff5d;
const RGN: u16 = 0xff5e;
const POC: u16 = 0xff5f;
const PPM: u16 = 0xff60;
const PPT: u16 = 0xff61;
const SOT: u16 = 0xff90;
const SOD: u16 = 0xff93;
const EOC: u16 = 0xffd9;

/// 位元流的開頭：SOC 與 SIZ。
pub(super) const START: [u8; 4] = [0xff, 0x4f, 0xff, 0x51];

/// 一個圖磚部分。範圍以整個位元流為準。
#[derive(Debug, Clone)]
pub(super) struct Part {
    pub(super) tile: u16,
    header: Range<usize>,
    pub(super) body: Range<usize>,
    /// `PPM` 內屬於此部分的封包標頭。
    packed: Vec<Range<usize>>,
}

/// 主標頭與各圖磚部分的位置。
#[derive(Debug)]
pub(super) struct Codestream<'a> {
    data: &'a [u8],
    pub(super) frame: Frame,
    main: Settings,
    /// 依圖磚編號排列，同一圖磚維持檔案內的順序。
    pub(super) parts: Vec<Part>,
    /// 所有圖磚與成分中最少的分解層級數。
    pub(super) levels: u8,
    /// 有圖磚使用色彩轉換。
    pub(super) mixes: bool,
    /// 資料在宣告的結尾之前就中斷。
    pub(super) is_cut: bool,
    has_packed: bool,
}

/// 一個圖磚的參數與封包資料。
pub(super) struct Tile {
    pub(super) settings: Settings,
    pub(super) bodies: Vec<Range<usize>>,
    /// 另外存放的封包標頭。
    pub(super) headers: Option<Vec<Range<usize>>>,
}

impl<'a> Codestream<'a> {
    pub(super) fn read(data: &'a [u8]) -> Outcome<Self> {
        let mut bytes = Bytes::new(data);
        if bytes.u16()? != SOC || bytes.u16()? != SIZ {
            return Err(Failure::Malformed);
        }
        let frame = Frame::read(segment(&mut bytes)?.1)?;
        let mut main = Settings::new(frame.components.len());
        let mut packed = Vec::new();
        loop {
            let marker = bytes.u16()?;
            match marker {
                SOT => break,
                EOC | SOD => return Err(Failure::Malformed),
                _ => {}
            }
            let (range, content) = segment(&mut bytes)?;
            if marker == PPM {
                packed.push(range);
            } else {
                main.apply(marker, content)?;
            }
        }
        bytes.at -= 2;
        let mut stream = Self {
            data,
            frame,
            levels: MAX_LEVELS,
            mixes: main.mixes,
            main,
            parts: Vec::new(),
            is_cut: false,
            has_packed: !packed.is_empty(),
        };
        stream.is_cut = stream.locate(&mut bytes).is_err();
        if stream.parts.is_empty() {
            return Err(Failure::Malformed);
        }
        stream.distribute(&mut packed)?;
        stream.parts.sort_by_key(|part| part.tile);
        stream.survey()?;
        Ok(stream)
    }

    /// 找出所有圖磚部分。遇到無效的標記時停止，保留已找到的部分。
    fn locate(&mut self, bytes: &mut Bytes<'_>) -> Outcome<()> {
        let [across, down] = self.frame.grid();
        loop {
            let start = bytes.at;
            match bytes.u16()? {
                SOT => {}
                EOC => return Ok(()),
                _ => return Err(Failure::Malformed),
            }
            let mut content = segment(bytes)?.1;
            let tile = content.u16()?;
            let length = content.u32()?;
            if u32::from(tile) >= across * down || self.parts.len() >= MAX_PARTS {
                return Err(Failure::Malformed);
            }
            let header = bytes.at;
            let mut end = header;
            loop {
                if bytes.u16()? == SOD {
                    break;
                }
                segment(bytes)?;
                end = bytes.at;
            }
            let body = bytes.at;
            // 0 表示直到位元流的結尾。
            let stated = match length {
                0 => self
                    .data
                    .len()
                    .saturating_sub(if self.data.ends_with(&[0xff, 0xd9]) {
                        2
                    } else {
                        0
                    }),
                _ => start.saturating_add(usize::try_from(length).unwrap_or(usize::MAX)),
            };
            if stated < body {
                return Err(Failure::Malformed);
            }
            let stop = stated.min(self.data.len());
            self.parts.push(Part {
                tile,
                header: header..end,
                body: body..stop,
                packed: Vec::new(),
            });
            if stop < stated {
                return Err(Failure::Malformed);
            }
            if length == 0 {
                return Ok(());
            }
            bytes.at = stated;
        }
    }

    /// 將 `PPM` 的內容依檔案順序分給各圖磚部分（A.7.4）。
    fn distribute(&mut self, packed: &mut [Range<usize>]) -> Outcome<()> {
        // 第一個位元組是編號。
        packed.sort_by_key(|range| self.data[range.start.min(self.data.len() - 1)]);
        let mut ranges = packed
            .iter()
            .map(|range| range.start.saturating_add(1).min(range.end)..range.end)
            .collect::<Vec<_>>()
            .into_iter();
        let mut current = 0..0;
        // 內容可以跨越標記區段。
        let mut next = |wanted: usize| -> Option<Vec<Range<usize>>> {
            let mut found = Vec::new();
            let mut left = wanted;
            while left > 0 {
                if current.is_empty() {
                    current = ranges.next()?;
                    continue;
                }
                let taken = left.min(current.len());
                found.push(current.start..current.start + taken);
                current.start += taken;
                left -= taken;
            }
            Some(found)
        };
        if !self.has_packed {
            return Ok(());
        }
        for part in &mut self.parts {
            let Some(length) = next(4) else {
                self.is_cut = true;
                break;
            };
            let bytes = length.into_iter().flat_map(|range| &self.data[range]);
            let length = bytes.fold(0_usize, |length, &byte| length << 8 | usize::from(byte));
            if length > self.data.len() {
                return Err(Failure::Malformed);
            }
            part.packed = next(length).unwrap_or_default();
        }
        Ok(())
    }

    /// 解碼前先讀過所有圖磚標頭，決定能縮小的倍數。
    fn survey(&mut self) -> Outcome<()> {
        let mut levels = MAX_LEVELS;
        let mut at = 0;
        while let Some(first) = self.parts.get(at) {
            let count = self.parts[at..]
                .iter()
                .take_while(|part| part.tile == first.tile)
                .count();
            // 沿用主標頭的圖磚不需要逐一複製參數。
            let parts = &self.parts[at..at + count];
            if at == 0 || parts.iter().any(|part| !part.header.is_empty()) {
                let settings = match self.tile(first.tile) {
                    Ok(tile) => tile.settings,
                    // 解碼時略過這個圖磚。
                    Err(Failure::Malformed) => {
                        at += count;
                        continue;
                    }
                    Err(failure) => return Err(failure),
                };
                self.mixes |= settings.mixes;
                for coding in settings.coding.iter().flatten() {
                    levels = levels.min(coding.levels);
                }
            }
            at += count;
        }
        self.levels = levels;
        Ok(())
    }

    /// 第一個不早於 `tile` 的圖磚部分。
    fn first(&self, tile: u16) -> usize {
        self.parts.partition_point(|part| part.tile < tile)
    }

    pub(super) fn tile(&self, tile: u16) -> Outcome<Tile> {
        let parts = self.parts[self.first(tile)..]
            .iter()
            .take_while(|part| part.tile == tile);
        let mut settings = self.main.inherited();
        let mut bodies = Vec::new();
        let mut headers = Vec::new();
        let mut has_headers = self.has_packed;
        for part in parts {
            let mut bytes = Bytes::new(&self.data[..part.header.end]);
            bytes.at = part.header.start;
            headers.extend(part.packed.iter().cloned());
            let mut packed = Vec::new();
            while !bytes.is_empty() {
                let marker = bytes.u16()?;
                let (range, content) = segment(&mut bytes)?;
                if marker == PPT {
                    packed.push(range);
                } else {
                    settings.apply(marker, content)?;
                }
            }
            has_headers |= !packed.is_empty();
            packed.sort_by_key(|range| self.data.get(range.start).copied());
            headers.extend(
                packed
                    .into_iter()
                    .map(|range| (range.start + 1).min(range.end)..range.end),
            );
            bodies.push(part.body.clone());
        }
        Ok(Tile {
            settings,
            bodies,
            headers: has_headers.then_some(headers),
        })
    }
}

/// 讀取標記區段，回傳內容的範圍。`bytes` 移到區段之後。
fn segment<'a>(bytes: &mut Bytes<'a>) -> Outcome<(Range<usize>, Bytes<'a>)> {
    let length = usize::from(bytes.u16()?);
    let count = length.checked_sub(2).ok_or(Failure::Malformed)?;
    let start = bytes.at;
    let content = bytes.take(count)?;
    Ok((start..start + count, Bytes::new(content)))
}
