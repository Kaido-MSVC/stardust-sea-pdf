//! 只取文字的頁面內容。規則見 ADR-033。

use crate::Result;
use crate::buffers::{Lease, ManagedVec};
use crate::content::Scene;

/// 一頁的文字事件與字身範圍。
///
/// 與 [`PdfDocument::read_scene`](crate::document::PdfDocument::read_scene) 的差別：文字沒有輪廓，
/// 圖片以相同範圍的白色路徑代表，而且不執行 Type 3 字形的內容。不可用於渲染。
#[derive(Debug)]
pub struct TextScene {
    pub scene: Scene,
    pub(crate) cells: ManagedVec<Cell>,
}

impl TextScene {
    /// 每個文字事件的字身，依事件索引遞增排列。
    #[must_use]
    pub fn cells(&self) -> &[Cell] {
        &self.cells
    }

    /// 由文件的緩衝區上限扣除 `bytes`，保留到回傳值釋放為止。
    ///
    /// # Errors
    ///
    /// 超過上限。
    pub fn reserve(&self, bytes: usize) -> Result<Reserved> {
        Lease::reserve(self.cells.pool(), bytes).map(Reserved)
    }
}

/// 為引擎以外的配置保留的額度，釋放時歸還。
#[derive(Debug)]
pub struct Reserved(#[expect(dead_code, reason = "只在釋放時歸還額度")] Lease);

/// 一個字碼的字身。座標是套用裁切框與旋轉之前的頁面座標。
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Cell {
    /// [`Scene::events`] 的索引。
    pub event: usize,
    /// 依書寫方向排列：起點上方、終點上方、終點下方、起點下方。直排的上方是右側。
    pub corners: [[f64; 2]; 4],
    /// 基線上的起點。直排在字身中央。
    pub origin: [f64; 2],
    /// 由起點沿書寫方向前進一個字級的位置，只用來判斷方向。
    pub toward: [f64; 2],
}
