//! 頁面渲染的候選入口，供端到端驗收及效能比較。
//!
//! 含尚未支援的內容或超出資源上限時回報原因，不輸出殘缺畫面，也不改用其他核心。
//! 正式預設輸出尚未使用此入口。

use std::fmt;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use crate::buffers::BufferPool;
use crate::content::{Scene, Warning};
use crate::document::{PdfDocument, ReadError};
use crate::render::page;
use crate::{Error, FontSubstitution, Geometry, Result, Rotation};

/// 輸出解析度，單位為每英寸像素數。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Dpi {
    #[default]
    D144,
    D200,
    D300,
}

impl Dpi {
    /// 所有可選的解析度，由低至高。
    pub const ALL: [Self; 3] = [Self::D144, Self::D200, Self::D300];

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
    /// 指定解析度下的長邊超過上限。不會自動縮小。
    Oversize { dpi: Dpi, longest: f64 },
    /// 指定事件無法渲染。沒有事件時為整頁限制。
    Render {
        code: Error,
        event: Option<usize>,
        /// 未支援的功能，例如未嵌入字型的名稱。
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
        Error::Limit => "超過資源上限",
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

/// 已解析但尚未渲染的頁面。
pub struct Page {
    scene: Scene,
    size: [usize; 2],
    pool: Rc<BufferPool>,
}

/// 已完成渲染的頁面像素。
pub struct Image {
    canvas: page::Canvas,
    size: [usize; 2],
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
    let [left, bottom, right, top] = geometry.visible;
    let scale = f64::from(dpi.value()) / 72. * geometry.unit;
    let mut sides = [(right - left) * scale, (top - bottom) * scale];
    if matches!(geometry.rotation, Rotation::R90 | Rotation::R270) {
        sides.swap(0, 1);
    }
    if !sides.iter().all(|v| v.is_finite() && *v > 0.) {
        return Err(Failure::Size(Error::InvalidGeometry));
    }
    let sides = sides.map(|v| v.round().max(1.));
    let longest = sides[0].max(sides[1]);
    if longest > f64::from(page::MAX_SIDE) {
        return Err(Failure::Oversize { dpi, longest });
    }
    #[expect(
        clippy::as_conversions,
        clippy::cast_sign_loss,
        clippy::cast_possible_truncation,
        reason = "已限制於 1 至 4096"
    )]
    let size = sides.map(|v| v as usize);
    Ok(size)
}

impl Page {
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
        Ok(Self { scene, size, pool })
    }

    /// 以正式限制渲染。
    ///
    /// # Errors
    ///
    /// 含尚未支援的內容、超出資源上限，或取消。
    pub fn render(&self, cancel: &AtomicBool) -> std::result::Result<Image, Failure> {
        let canvas = page::render(&self.scene, self.size, &self.pool, cancel).map_err(
            |page::Failure { code, event }| {
                let feature = event
                    .filter(|_| code == Error::Unsupported)
                    .and_then(|event| self.scene.missing_glyphs(event));
                Failure::Render {
                    code,
                    event,
                    installable: feature.is_some() && self.scene.installable,
                    feature,
                }
            },
        )?;
        Ok(Image {
            canvas,
            size: self.size,
            pool: Rc::clone(&self.pool),
        })
    }
}

impl Page {
    /// 沒有如實畫出的註解與表單欄位。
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
    }
}
