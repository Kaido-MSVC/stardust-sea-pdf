//! 頁面渲染的候選入口，供端到端驗收及效能比較。
//!
//! 超出資源上限，或缺少的字型可由已安裝字型補上時回報原因。其他無法繪製的內容只略過該處，
//! 並列於 [`Image::warnings`]。不改用其他核心。
//! 正式預設輸出尚未使用此入口。

use std::fmt;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use crate::buffers::BufferPool;
use crate::content::{Scene, Warning, WarningCause};
use crate::document::{PdfDocument, ReadError};
use crate::render::page;
use crate::{Error, FontSubstitution, Geometry, Result, Rotation};

/// 輸出解析度，單位為每英寸像素數。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Dpi {
    /// 144 DPI。
    #[default]
    D144,
    /// 200 DPI。
    D200,
    /// 300 DPI。
    D300,
}

impl Dpi {
    /// 所有可選的解析度，由低至高。
    pub const ALL: &[Self] = &[Self::D144, Self::D200, Self::D300];

    /// 每英寸像素數。
    #[must_use]
    pub fn value(self) -> u16 {
        match self {
            Self::D144 => 144,
            Self::D200 => 200,
            Self::D300 => 300,
        }
    }
}

/// 失敗的階段與位置，不含文件內容。
#[derive(Debug)]
#[non_exhaustive]
pub enum Failure {
    /// 頁面內容無法解析。
    Scene(ReadError),
    /// 頁框無法換算為輸出尺寸。
    Size(Error),
    /// 指定解析度下的長邊超過上限。[`Page::read_to_fit`] 會自動降低解析度。
    Oversize { dpi: Dpi, longest: f64 },
    /// 指定事件無法渲染，且不可略過。沒有事件時為整頁限制。
    Render {
        code: Error,
        event: Option<usize>,
        /// 未支援的功能，例如未嵌入字型的名稱。超過資源上限時為超過的項目。
        feature: Option<String>,
        /// 缺少的字型可能可由已安裝字型補上，見 [`PdfDocument::use_installed_fonts`]。
        installable: bool,
    },
}

impl Failure {
    /// 是否因取消而中止。
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        let code = match self {
            Self::Scene(error) => error.code,
            Self::Size(code) | Self::Render { code, .. } => *code,
            Self::Oversize { .. } => return false,
        };
        code == Error::Cancelled
    }
}

fn reason(code: Error) -> &'static str {
    match code {
        Error::Unsupported => "尚未支援的內容",
        Error::Limit => "內容過於複雜，超過處理上限",
        Error::InvalidGeometry => "座標或數值無效",
        Error::Cancelled => "已取消",
        _ => "內部錯誤",
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Scene(error) => error.fmt(f),
            Self::Size(code) => write!(f, "頁框無效（{code:?}）"),
            Self::Oversize { dpi, longest } => write!(
                f,
                "{} DPI 時長邊為 {longest:.0} 像素，超過上限 {}，請改用較低的 DPI",
                dpi.value(),
                page::MAX_SIDE
            ),
            Self::Render {
                code,
                event,
                feature,
                installable,
            } => {
                match event {
                    Some(event) => write!(f, "事件 {event} ")?,
                    None => f.write_str("整頁")?,
                }
                write!(f, "渲染失敗：{}", reason(*code))?;
                if let Some(feature) = feature {
                    write!(f, "：{feature}")?;
                }
                write!(f, "（{code:?}）")?;
                if *installable {
                    f.write_str("，可啟用已安裝字型的選項後重試（命令列為 --system-fonts）")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for Failure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Scene(error) => Some(error),
            Self::Size(_) | Self::Oversize { .. } | Self::Render { .. } => None,
        }
    }
}

/// 頁面的一部分，供區域轉圖。
#[derive(Debug, Clone, Copy)]
pub struct Area<'a> {
    /// 顯示座標的範圍 `[左, 上, 右, 下]`，單位為 pt，原點在左上角。
    pub bounds: [f64; 4],
    /// 每英寸像素數。
    pub dpi: f64,
    /// 與 [`Scene::events`] 對應，為 `true` 的事件不繪製。可短於事件數。
    ///
    /// 群組與隱藏內容的開頭不可略過，否則其內容會改變意義。
    pub skip: &'a [bool],
}

impl PdfDocument<'_> {
    /// 以透明背景渲染頁面的一部分，回傳像素與實際涵蓋的範圍。
    ///
    /// 範圍向外取整至像素邊界，並限制在頁面內。`scene` 須由同一份文件讀取。
    ///
    /// # Errors
    ///
    /// 範圍為空或過大、需要啟用已安裝字型、超出資源上限，或取消。
    pub fn render_area(
        &self,
        scene: &Scene,
        area: &Area<'_>,
    ) -> std::result::Result<(Image, [f64; 4]), Failure> {
        let scale = area.dpi / 72.;
        let page = sides(scene.geometry, scale)?;
        let mut origin = [0; 2];
        let mut size = [0; 2];
        let mut bounds = [0.; 4];
        for axis in [0, 1] {
            // 頁面尺寸已取整，換算比例與整頁渲染相同。
            let limit = page[axis].round().max(1.);
            let ratio = limit / (page[axis] / scale);
            let start = (area.bounds[axis] * ratio).floor().clamp(0., limit);
            let end = (area.bounds[axis + 2] * ratio).ceil().clamp(0., limit);
            if !(end > start && ratio.is_finite()) {
                return Err(Failure::Size(Error::InvalidGeometry));
            }
            if end - start > f64::from(page::MAX_SIDE) || limit > f64::from(u32::MAX) {
                return Err(Failure::Size(Error::Limit));
            }
            origin[axis] = whole(start);
            size[axis] = whole(end - start);
            bounds[axis] = start / ratio;
            bounds[axis + 2] = end / ratio;
        }
        let view = page::View {
            page: page.map(|side| whole(side.round().max(1.))),
            origin,
            size,
            skip: area.skip,
        };
        let pool = self.pool();
        let canvas = page::render_part(scene, view, &pool, self.cancel_flag())
            .map_err(|failure| rejected(scene, &pool, failure))?;
        let image = Image {
            canvas,
            size,
            reduced_dpi: None,
            pool,
        };
        Ok((image, bounds))
    }
}

/// 已驗證為有限且不為負的整數。
#[expect(
    clippy::as_conversions,
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    reason = "呼叫端已限制於 0 至 u32::MAX"
)]
fn whole(value: f64) -> usize {
    value as usize
}

fn rejected(
    scene: &Scene,
    pool: &BufferPool,
    page::Failure { code, event }: page::Failure,
) -> Failure {
    let exceeded = pool.take_exceeded();
    let feature = match code {
        Error::Unsupported => event.and_then(|event| scene.missing_glyphs(event)),
        Error::Limit => exceeded.map(str::to_owned),
        _ => None,
    };
    Failure::Render {
        code,
        event,
        installable: code == Error::Unsupported && feature.is_some() && scene.installable,
        feature,
    }
}

/// 頁面在指定比例下的寬與高，已套用旋轉與單位。
fn sides(geometry: Geometry, scale: f64) -> std::result::Result<[f64; 2], Failure> {
    let [left, bottom, right, top] = geometry.visible;
    let scale = scale * geometry.unit;
    let mut sides = [(right - left) * scale, (top - bottom) * scale];
    if matches!(geometry.rotation, Rotation::R90 | Rotation::R270) {
        sides.swap(0, 1);
    }
    if sides.iter().all(|v| v.is_finite() && *v > 0.) {
        Ok(sides)
    } else {
        Err(Failure::Size(Error::InvalidGeometry))
    }
}

/// 已解析但尚未渲染的頁面。
pub struct Page {
    scene: Scene,
    size: [usize; 2],
    reduced_dpi: Option<u16>,
    pool: Rc<BufferPool>,
}

/// 已完成渲染的頁面像素。
pub struct Image {
    canvas: page::Canvas,
    size: [usize; 2],
    reduced_dpi: Option<u16>,
    pool: Rc<BufferPool>,
}

impl fmt::Debug for Page {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Page")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Image")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

/// 依解析度計算輸出尺寸。長邊超過上限時拒絕，不自動縮小。
fn dimensions(geometry: Geometry, dpi: Dpi) -> std::result::Result<[usize; 2], Failure> {
    let sides = sides(geometry, f64::from(dpi.value()) / 72.)?.map(|v| v.round().max(1.));
    let longest = sides[0].max(sides[1]);
    if longest > f64::from(page::MAX_SIDE) {
        return Err(Failure::Oversize { dpi, longest });
    }
    Ok(sides.map(whole))
}

/// 長邊不超過上限的最大整數 DPI。連 1 DPI 也超過時為 `None`。
fn largest_dpi(geometry: Geometry, requested: u16) -> Option<u16> {
    let fits = |dpi: u16| {
        sides(geometry, f64::from(dpi) / 72.)
            .is_ok_and(|sides| sides.iter().all(|v| v.round() <= f64::from(page::MAX_SIDE)))
    };
    // 尺寸隨 DPI 遞增，最多檢查 300 次。
    (1..requested).rev().find(|&dpi| fits(dpi))
}

impl Page {
    /// 無法讀取的頁面以空白頁代替，並附上警告。長邊超過上限時的處理與 [`Self::read_to_fit`] 相同。
    ///
    /// # Errors
    ///
    /// 頁碼無效，或 1 DPI 仍超過尺寸上限。
    pub fn blank(
        doc: &PdfDocument<'_>,
        index: usize,
        dpi: Dpi,
    ) -> std::result::Result<Self, Failure> {
        let scene = doc.blank_scene(index).map_err(Failure::Scene)?;
        Self::fit(scene, dpi, doc.pool())
    }

    /// 解析一頁並決定輸出尺寸。
    ///
    /// # Errors
    ///
    /// 頁碼超出範圍、內容無法解析、輸出尺寸過大、超限或取消。
    pub fn read(
        doc: &mut PdfDocument<'_>,
        index: usize,
        dpi: Dpi,
    ) -> std::result::Result<Self, Failure> {
        let pool = doc.pool();
        let scene = doc.read_scene(index).map_err(Failure::Scene)?;
        let size = dimensions(scene.geometry, dpi)?;
        Ok(Self {
            scene,
            size,
            reduced_dpi: None,
            pool,
        })
    }

    /// 與 [`Self::read`] 相同，但長邊超過上限時改用可輸出的最大整數 DPI，
    /// 並加上 [`WarningCause::ReducedDpi`] 警告。
    ///
    /// # Errors
    ///
    /// 與 [`Self::read`] 相同。1 DPI 仍超過上限時才回報尺寸過大。
    pub fn read_to_fit(
        doc: &mut PdfDocument<'_>,
        index: usize,
        dpi: Dpi,
    ) -> std::result::Result<Self, Failure> {
        let pool = doc.pool();
        let scene = doc.read_scene(index).map_err(Failure::Scene)?;
        Self::fit(scene, dpi, pool)
    }

    fn fit(mut scene: Scene, dpi: Dpi, pool: Rc<BufferPool>) -> std::result::Result<Self, Failure> {
        let mut reduced_dpi = None;
        let size = match dimensions(scene.geometry, dpi) {
            Err(error @ Failure::Oversize { .. }) => {
                let requested = dpi.value();
                let actual = largest_dpi(scene.geometry, requested).ok_or(error)?;
                reduced_dpi = Some(actual);
                scene.warnings.push(Warning::reduced(requested, actual));
                sides(scene.geometry, f64::from(actual) / 72.)?.map(|v| whole(v.round().max(1.)))
            }
            size => size?,
        };
        Ok(Self {
            scene,
            size,
            reduced_dpi,
            pool,
        })
    }

    /// 以正式限制渲染。
    ///
    /// # Errors
    ///
    /// 需要啟用已安裝字型、超出資源上限，或取消。
    pub fn render(&self, cancel: &AtomicBool) -> std::result::Result<Image, Failure> {
        let canvas = page::render(&self.scene, self.size, &self.pool, cancel)
            .map_err(|failure| rejected(&self.scene, &self.pool, failure))?;
        Ok(Image {
            canvas,
            size: self.size,
            reduced_dpi: self.reduced_dpi,
            pool: Rc::clone(&self.pool),
        })
    }
}

impl Page {
    /// 解析時遇到的瑕疵、沒有如實畫出的註解與表單欄位，以及降低的解析度。
    #[must_use]
    pub fn warnings(&self) -> &[Warning] {
        &self.scene.warnings
    }

    /// 以已安裝字型替代的未嵌入字型。
    #[must_use]
    pub fn font_substitutions(&self) -> &[FontSubstitution] {
        &self.scene.substitutions
    }
}

impl Image {
    /// 寬與高，單位為像素。
    #[must_use]
    pub fn size(&self) -> [usize; 2] {
        self.size
    }

    /// 略過而沒有畫出的內容數。
    #[must_use]
    pub fn skipped(&self) -> usize {
        self.canvas.skipped + self.canvas.blank_glyphs
    }

    /// 繪製時略過的內容。
    #[must_use]
    pub fn warnings(&self) -> Vec<Warning> {
        [
            (WarningCause::MissingGlyphs, self.canvas.blank_glyphs),
            (WarningCause::SkippedContent, self.canvas.skipped),
        ]
        .into_iter()
        .filter(|&(_, count)| count > 0)
        .map(|(cause, count)| Warning {
            count: Some(count),
            ..Warning::of(cause)
        })
        .collect()
    }

    /// 因尺寸上限而降低後的 DPI。依指定解析度渲染時為 `None`。
    #[must_use]
    pub fn reduced_dpi(&self) -> Option<u16> {
        self.reduced_dpi
    }

    /// 以合成空白處理、沒有原始輪廓的文字事件數。
    #[must_use]
    pub fn substitutions(&self) -> usize {
        self.canvas.substitutions
    }

    /// 這一頁用去的工作量，供核對資源上限的餘裕。
    #[must_use]
    pub fn work(&self) -> usize {
        self.canvas.work
    }

    /// 第 `y` 列疊在白底上的 RGB，由上往下編號。超出範圍時為 `None`。
    pub fn over_white(&self, y: usize) -> Option<impl Iterator<Item = [u8; 3]> + '_> {
        self.canvas.over_white(y)
    }

    /// 由上而下逐列交付直通 alpha 的 RGBA8。
    ///
    /// # Errors
    ///
    /// 取消、配置失敗，或 `sink` 回報的錯誤。
    pub fn rows(self, cancel: &AtomicBool, sink: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
        self.canvas.rows(&self.pool, cancel, sink)
    }

    /// 第 `y` 列各像素的不透明度，由上往下編號。超出範圍時為 `None`。
    pub fn alpha(&self, y: usize) -> Option<impl DoubleEndedIterator<Item = u8> + '_> {
        self.canvas.alpha(y)
    }

    /// 與 [`Self::rows`] 相同，只交付像素範圍 `[左, 上, 右, 下]`。
    ///
    /// # Errors
    ///
    /// 範圍超出圖片，或與 [`Self::rows`] 相同。
    pub fn part(
        &self,
        bounds: [usize; 4],
        cancel: &AtomicBool,
        sink: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        self.canvas.part(bounds, &self.pool, cancel, sink)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry(visible: [f64; 4], unit: f64, rotation: Rotation) -> Geometry {
        Geometry {
            visible,
            unit,
            rotation,
        }
    }

    #[test]
    fn output_size_follows_the_resolution() {
        let a4 = [0., 0.028, 595.275, 841.889];
        for (visible, unit, rotation, dpi, size) in [
            (a4, 1., Rotation::R0, Dpi::D144, [1191, 1684]),
            (a4, 1., Rotation::R90, Dpi::D144, [1684, 1191]),
            (a4, 1., Rotation::R0, Dpi::D200, [1654, 2339]),
            (a4, 1., Rotation::R0, Dpi::D300, [2480, 3508]),
            (
                [0., 0., 100., 50.],
                2.,
                Rotation::R180,
                Dpi::D144,
                [400, 200],
            ),
            (
                [0., 0., 2048., 1e-3],
                1.,
                Rotation::R0,
                Dpi::D144,
                [4096, 1],
            ),
        ] {
            let result = dimensions(geometry(visible, unit, rotation), dpi);
            assert_eq!(result.expect("尺寸"), size);
        }
        let empty = dimensions(geometry([0., 0., 0., 50.], 1., Rotation::R0), Dpi::D144);
        assert!(matches!(empty, Err(Failure::Size(Error::InvalidGeometry))));
    }

    #[test]
    fn oversize_pages_are_refused_instead_of_shrunk() {
        let page = geometry([0., 0., 3000., 1500.], 1., Rotation::R0);
        let error = dimensions(page, Dpi::D144).expect_err("過大");
        assert!(!error.is_cancelled());
        assert_eq!(
            error.to_string(),
            "144 DPI 時長邊為 6000 像素，超過上限 4096，請改用較低的 DPI"
        );
        assert_eq!(largest_dpi(page, 144), Some(98));
        let exact = geometry([0., 0., 4096., 10.], 1., Rotation::R90);
        assert_eq!(largest_dpi(exact, 300), Some(72));
        let endless = geometry([0., 0., 1e6, 10.], 1., Rotation::R0);
        assert_eq!(largest_dpi(endless, 144), None);
    }
}
