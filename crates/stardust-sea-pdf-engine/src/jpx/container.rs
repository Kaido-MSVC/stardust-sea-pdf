//! JP2 外框（ISO/IEC 15444-1 附錄 I）。

use super::codestream::{Bytes, START};
use super::{Failure, Outcome};

/// 檔內標示的色彩。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FileColor {
    Gray,
    Rgb,
    Ycc,
    Cmyk,
    /// 有標示，但不是支援的種類。
    Other,
}

/// 調色盤與成分對應（I.5.3.4、I.5.3.5）。
#[derive(Debug)]
pub(super) struct Palette {
    /// 各欄的位元數。
    pub(super) depths: Vec<u8>,
    /// 逐項排列。
    pub(super) values: Vec<u16>,
}

/// 一個色版的來源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Channel {
    pub(super) component: usize,
    /// 經由調色盤的哪一欄。
    pub(super) column: Option<usize>,
}

/// 色版的用途（I.5.3.6）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    /// 第幾個色彩，由 0 開始。
    Color(usize),
    Opacity,
    Other,
}

#[derive(Debug, Default)]
pub(super) struct Container<'a> {
    pub(super) stream: &'a [u8],
    pub(super) color: Option<FileColor>,
    pub(super) palette: Option<Palette>,
    mapping: Vec<Channel>,
    roles: Vec<(u16, Role)>,
}

impl<'a> Container<'a> {
    pub(super) fn read(data: &'a [u8]) -> Outcome<Self> {
        let mut container = Self::default();
        if data.starts_with(&START) {
            container.stream = data;
            return Ok(container);
        }
        // 外框損壞時，保留已讀到的資訊並直接尋找位元流。
        let _ = container.boxes(data);
        if !container.stream.starts_with(&START) {
            let start = data
                .windows(START.len())
                .position(|bytes| bytes == START)
                .ok_or(Failure::Malformed)?;
            container.stream = &data[start..];
        }
        Ok(container)
    }

    fn boxes(&mut self, data: &'a [u8]) -> Outcome<()> {
        let mut bytes = Bytes::new(data);
        while !bytes.is_empty() {
            let (kind, content) = next(&mut bytes)?;
            match &kind {
                b"jp2h" => self.header(content)?,
                b"jp2c" => {
                    self.stream = content;
                    return Ok(());
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn header(&mut self, data: &[u8]) -> Outcome<()> {
        let mut bytes = Bytes::new(data);
        while !bytes.is_empty() {
            let (kind, content) = next(&mut bytes)?;
            let mut content = Bytes::new(content);
            match &kind {
                // 有多個時採用第一個能解讀的。
                b"colr" if matches!(self.color, None | Some(FileColor::Other)) => {
                    self.color = Some(color(&mut content)?);
                }
                b"pclr" => self.palette = Some(palette(&mut content)?),
                b"cmap" => {
                    while !content.is_empty() {
                        let component = usize::from(content.u16()?);
                        let is_mapped = content.u8()? == 1;
                        let column = usize::from(content.u8()?);
                        self.mapping.push(Channel {
                            component,
                            column: is_mapped.then_some(column),
                        });
                    }
                }
                b"cdef" => {
                    for _ in 0..content.u16()? {
                        let [channel, kind, target] =
                            [content.u16()?, content.u16()?, content.u16()?];
                        let role = match (kind, target) {
                            (0, 1..=4) => Role::Color(usize::from(target) - 1),
                            (1 | 2, _) => Role::Opacity,
                            _ => Role::Other,
                        };
                        self.roles.push((channel, role));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// 解碼後的色版，展開調色盤。
    pub(super) fn channels(&self, components: usize) -> Vec<Channel> {
        let plain = |component| Channel {
            component,
            column: None,
        };
        match &self.palette {
            None => (0..components).map(plain).collect(),
            Some(palette) if self.mapping.is_empty() => (0..palette.depths.len())
                .map(|column| Channel {
                    component: 0,
                    column: Some(column),
                })
                .collect(),
            Some(_) => self.mapping.clone(),
        }
    }

    /// 第 `channel` 個色版的用途。沒有標示時，前 `colors` 個是色彩，下一個是透明度。
    pub(super) fn role(&self, channel: usize, colors: usize) -> Role {
        if self.roles.is_empty() {
            return match channel {
                _ if channel < colors => Role::Color(channel),
                _ if channel == colors => Role::Opacity,
                _ => Role::Other,
            };
        }
        let found = self
            .roles
            .iter()
            .find(|(number, _)| usize::from(*number) == channel);
        found.map_or(Role::Other, |&(_, role)| role)
    }

    /// 標示為透明度的色版數。
    pub(super) fn opacities(&self) -> usize {
        let is_opacity = |role: &&(u16, Role)| role.1 == Role::Opacity;
        self.roles.iter().filter(is_opacity).count()
    }
}

/// 讀取一個外框，回傳種類與內容。
fn next<'a>(bytes: &mut Bytes<'a>) -> Outcome<([u8; 4], &'a [u8])> {
    let start = bytes.at;
    let length = bytes.u32()?;
    let kind = bytes.take(4)?.try_into().map_err(|_| Failure::Malformed)?;
    let end = match length {
        // 直到檔案結尾。
        0 => bytes.data.len(),
        1 => {
            let [high, low] = [bytes.u32()?, bytes.u32()?];
            if high != 0 {
                return Err(Failure::Malformed);
            }
            start.saturating_add(super::index(low))
        }
        _ => start.saturating_add(super::index(length)),
    };
    // 截斷的位元流仍可解出前面的部分。
    let end = end.min(bytes.data.len());
    let content = bytes.data.get(bytes.at..end).ok_or(Failure::Malformed)?;
    bytes.at = end;
    Ok((kind, content))
}

/// 色彩規格（I.5.3.3）。
fn color(bytes: &mut Bytes<'_>) -> Outcome<FileColor> {
    let method = bytes.u8()?;
    bytes.take(2)?;
    Ok(match method {
        1 => match bytes.u32()? {
            12 => FileColor::Cmyk,
            16 | 20 => FileColor::Rgb,
            17 => FileColor::Gray,
            18 | 24 => FileColor::Ycc,
            _ => FileColor::Other,
        },
        // ICC 描述檔的色彩空間位於第 16 個位元組。
        2 | 3 => match bytes.take(20)?.get(16..) {
            Some(b"GRAY") => FileColor::Gray,
            Some(b"RGB ") => FileColor::Rgb,
            Some(b"CMYK") => FileColor::Cmyk,
            _ => FileColor::Other,
        },
        _ => FileColor::Other,
    })
}

fn palette(bytes: &mut Bytes<'_>) -> Outcome<Palette> {
    let entries = usize::from(bytes.u16()?);
    let columns = usize::from(bytes.u8()?);
    if !(1..=1024).contains(&entries) || columns == 0 {
        return Err(Failure::Malformed);
    }
    let mut depths = Vec::with_capacity(columns);
    for _ in 0..columns {
        let depth = bytes.u8()?;
        if depth & 128 != 0 || depth > 15 {
            return Err(Failure::Unsupported("超過 16 位元或有號的調色盤"));
        }
        depths.push(depth + 1);
    }
    let mut values = Vec::with_capacity(entries * columns);
    for _ in 0..entries {
        for &depth in &depths {
            values.push(if depth > 8 {
                bytes.u16()?
            } else {
                bytes.u8()?.into()
            });
        }
    }
    Ok(Palette { depths, values })
}
