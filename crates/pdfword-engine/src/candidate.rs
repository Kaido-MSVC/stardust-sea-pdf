//! 帶來源頁面渲染的候選入口，供端到端驗收及效能比較。
//!
//! 只交付已取得完整證明的頁面。無法證明或超出額度時回報原因，不改用其他精度的流程。
//! 正式預設輸出尚未使用此入口。

use std::fmt;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use crate::buffers::BufferPool;
use crate::document::{PdfDocument, ReadError};
use crate::render::{decimal::RenderScene, replay};
use crate::{Error, Geometry, Result, Rotation};

/// 輸出長邊上限，單位為像素。
const MAX_SIDE: f64 = 4096.;

/// 失敗的階段與位置，不含文件內容。
#[derive(Debug)]
#[non_exhaustive]
pub enum Failure {
    /// 頁面內容無法解析。
    Scene(ReadError),
    /// 頁框無法換算為輸出尺寸。
    Size(Error),
    /// 指定事件無法在額度內取得證明。沒有事件時為整頁限制。
    Render { code: Error, event: Option<usize> },
}

impl Failure {
    /// 是否因取消而中止。
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        let code = match self {
            Self::Scene(error) => error.code,
            Self::Size(code) | Self::Render { code, .. } => *code,
        };
        code == Error::Cancelled
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Scene(error) => error.fmt(f),
            Self::Size(code) => write!(f, "頁框無效（{code:?}）"),
            Self::Render {
                code,
                event: Some(event),
            } => write!(f, "事件 {event} 渲染失敗（{code:?}）"),
            Self::Render { code, event: None } => write!(f, "整頁渲染失敗（{code:?}）"),
        }
    }
}

impl std::error::Error for Failure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Scene(error) => Some(error),
            Self::Size(_) | Self::Render { .. } => None,
        }
    }
}

/// 已解析但尚未渲染的頁面。
pub struct Page {
    scene: RenderScene,
    size: [usize; 2],
    pool: Rc<BufferPool>,
}

/// 已完成證明的頁面像素。
pub struct Image {
    canvas: replay::Canvas,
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

/// 以頁寬兩倍計算輸出尺寸，長邊不超過 4096 像素。
fn dimensions(geometry: Geometry) -> Result<[usize; 2]> {
    let [left, bottom, right, top] = geometry.visible;
    let mut points = [
        (right - left) * geometry.unit,
        (top - bottom) * geometry.unit,
    ];
    if matches!(geometry.rotation, Rotation::R90 | Rotation::R270) {
        points.swap(0, 1);
    }
    if !points.iter().all(|v| v.is_finite() && *v > 0.) {
        return Err(Error::InvalidGeometry);
    }
    let scale = (MAX_SIDE / points[0].max(points[1])).min(2.);
    #[expect(
        clippy::as_conversions,
        clippy::cast_sign_loss,
        clippy::cast_possible_truncation,
        reason = "已限制於 1 至 4096"
    )]
    let size = points.map(|v| (v * scale).round().clamp(1., MAX_SIDE) as usize);
    Ok(size)
}

impl Page {
    /// 解析一頁並保留座標的數值來源。
    ///
    /// # Errors
    ///
    /// 頁碼超出範圍、內容無法解析、超限或取消。
    pub fn read(doc: &mut PdfDocument<'_>, index: usize) -> std::result::Result<Self, Failure> {
        let pool = doc.pool();
        let scene = RenderScene::read(doc, index).map_err(Failure::Scene)?;
        let size = dimensions(scene.parts().0.geometry).map_err(Failure::Size)?;
        Ok(Self { scene, size, pool })
    }

    /// 以正式限制渲染。
    ///
    /// # Errors
    ///
    /// 含尚未支援或無法證明的內容、超出額度，或取消。
    pub fn render(&self, cancel: &AtomicBool) -> std::result::Result<Image, Failure> {
        let settings = replay::Settings::product(self.size);
        let canvas = replay::render_scene(&self.scene, settings, &self.pool, cancel)
            .map_err(|replay::Failure { code, event }| Failure::Render { code, event })?;
        Ok(Image {
            canvas,
            size: self.size,
            pool: Rc::clone(&self.pool),
        })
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

    /// 以精確座標重算後才確定的遮罩數。
    #[must_use]
    pub fn rechecks(&self) -> usize {
        self.canvas.rechecks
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
    fn output_size_follows_the_product_rule() {
        let a4 = [0., 0.028, 595.275, 841.889];
        for (visible, unit, rotation, size) in [
            (a4, 1., Rotation::R0, [1191, 1684]),
            (a4, 1., Rotation::R90, [1684, 1191]),
            ([0., 0., 3000., 1500.], 1., Rotation::R0, [4096, 2048]),
            ([0., 0., 100., 50.], 2., Rotation::R180, [400, 200]),
        ] {
            assert_eq!(dimensions(geometry(visible, unit, rotation)), Ok(size));
        }
        assert_eq!(
            dimensions(geometry([0., 0., 0., 50.], 1., Rotation::R0)),
            Err(Error::InvalidGeometry)
        );
    }
}
