//! `stardust-sea-pdf` 的內部引擎：解析 PDF 並繪製頁面。
//!
//! **不保證穩定。** 任何版本都可能改變或移除公開的項目，請改用 `stardust-sea-pdf`。
#![forbid(unsafe_code)]
use std::sync::atomic::{AtomicBool, Ordering};

mod appearance;
mod buffers;
pub mod candidate;
mod ccitt;
mod color;
pub mod content;
mod crypto;
mod decrypt;
pub mod document;
mod edit;
mod filters;
mod font;
mod function;
pub mod image;
pub mod info;
mod jbig2;
mod jpeg;
mod jpx;
mod lzw;
mod password;
mod render;
pub mod syntax;
pub mod text;
mod writer;

pub use buffers::{Buffer, BufferUsage, MAX_MANAGED_BYTES};
pub use decrypt::{DecryptError, DecryptWarning, MAX_DECRYPTED_BYTES};
pub use edit::{
    Assembler, EditError, EditWarning, MAX_EDITED_BYTES, MAX_OUTPUT_PAGES, Placement, Profile,
};
pub use font::installed::{FontScan, FontSubstitution, InstalledFonts};
pub use password::{Access, Password, PasswordTooLong};

/// 可接受的輸入檔案上限（512 MiB）。
pub const MAX_INPUT_BYTES: usize = 512 << 20;

/// 引擎的錯誤種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// 文件需要密碼才能開啟。
    Password,
    /// 輸入的密碼不正確，不輸入密碼也不能開啟。
    IncorrectPassword,
    /// 加密方式尚未支援，例如公開金鑰加密。
    Encryption,
    /// 呼叫端要求取消。
    Cancelled,
    /// 無法配置記憶體，附上用途。
    Allocation(&'static str),
    /// 結構或內容不符合規格。
    Malformed,
    /// 合法但尚未支援的功能。
    Unsupported,
    /// 超過資源上限。
    Limit,
    /// 無法繪製或輸出。
    Render,
    /// 頁框、旋轉或座標無效。
    InvalidGeometry,
    /// 頁面索引超出範圍。
    PageIndex,
}

/// 引擎的結果型別。
pub type Result<T> = std::result::Result<T, Error>;

/// 投影到可編輯文件的模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Compatibility,
    Original,
}

impl Error {
    /// 只影響發生的地方，可以略過該處並繼續。取消、資源上限、密碼與加密不可略過。
    #[must_use]
    pub fn is_recoverable(self) -> bool {
        matches!(
            self,
            Self::Malformed | Self::Unsupported | Self::InvalidGeometry | Self::Render
        )
    }
}

/// 可略過的錯誤視為沒有值，其餘往外傳。
pub(crate) fn tolerate<T>(result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(code) if code.is_recoverable() => Ok(None),
        Err(code) => Err(code),
    }
}

/// 順時針的頁面旋轉角度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rotation {
    /// 不旋轉。
    R0,
    /// 順時針 90 度。
    R90,
    /// 180 度。
    R180,
    /// 順時針 270 度。
    R270,
}

impl Rotation {
    /// 0、90、180 與 270 度，其他角度為 `None`。
    #[must_use]
    pub fn from_degrees(degrees: u16) -> Option<Self> {
        match degrees {
            0 => Some(Self::R0),
            90 => Some(Self::R90),
            180 => Some(Self::R180),
            270 => Some(Self::R270),
            _ => None,
        }
    }
}

/// 頁面的可見範圍、單位與旋轉。
#[derive(Debug, Clone, Copy)]
pub struct Geometry {
    /// 套用 `UserUnit` 前的媒體框與裁切框交集。
    pub visible: [f64; 4],
    pub unit: f64,
    pub rotation: Rotation,
}
impl Geometry {
    /// 將 PDF 使用者座標轉為左上原點的顯示座標（pt）。
    ///
    /// # Errors
    ///
    /// 頁框、縮放或座標無效，或轉為 `f32` 時可能溢位。
    pub fn display(self, [x, y]: [f64; 2]) -> Result<[f64; 2]> {
        let [left, bottom, right, top] = self.visible;
        if ![x, y, left, bottom, right, top, self.unit]
            .into_iter()
            .all(f64::is_finite)
            || left >= right
            || bottom >= top
            || self.unit <= 0.0
        {
            return Err(Error::InvalidGeometry);
        }
        let xy = match self.rotation {
            Rotation::R0 => [x - left, top - y],
            Rotation::R90 => [y - bottom, x - left],
            Rotation::R180 => [right - x, y - bottom],
            Rotation::R270 => [top - y, right - x],
        }
        .map(|v| v * self.unit);
        if xy
            .into_iter()
            .chain([(right - left) * self.unit, (top - bottom) * self.unit])
            .all(|value| value.abs() <= f64::from(f32::MAX))
        {
            Ok(xy)
        } else {
            Err(Error::InvalidGeometry)
        }
    }
}

/// 頁面物件在 PDF 內的來源位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Source {
    pub page: u32,
    pub object: u32,
    pub generation: u16,
    pub invocation: u32,
    pub op: u32,
    pub offset: u32,
}

/// 文字內容的來源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Mapping {
    /// 字型附的 Unicode 對照。
    ToUnicode,
    /// 檔案指定的替代文字。
    ActualText,
    /// 由字型的編碼推得。
    Encoding,
    /// 檔案中沒有，由程式補上，例如空白與換行。
    Generated,
    /// 無法得知對應的文字。
    Unknown,
}

/// 一個字碼及其文字與前進寬度。
#[derive(Debug)]
pub struct Cluster {
    pub source: Option<Source>,
    pub code: Vec<u8>,
    pub cid: Option<u32>,
    pub text: String,
    pub mapping: Mapping,
    pub advance_pt: f64,
}

/// 一個 Unicode 純量及其所屬群組。
#[derive(Debug, PartialEq, Eq)]
pub struct Scalar {
    pub index: usize,
    pub cluster: usize,
    pub ch: char,
}
/// 建立連續的 Unicode 純量索引，幾何與位移保留在來源群組。
///
/// # Errors
///
/// 字碼未映射、來源不一致、超出純量上限或無法配置記憶體。
pub fn scalar_index(groups: &[Cluster], max: usize) -> Result<Vec<Scalar>> {
    let mut out = Vec::new();
    for (cluster, g) in groups.iter().enumerate() {
        if g.mapping == Mapping::Unknown || g.text.is_empty() {
            return Err(Error::Unsupported);
        }
        if !g.advance_pt.is_finite() || (g.mapping == Mapping::Generated) != g.source.is_none() {
            return Err(Error::Malformed);
        }
        for ch in g.text.chars() {
            if out.len() >= max {
                return Err(Error::Limit);
            }
            out.try_reserve(1).map_err(|_| Error::Limit)?;
            out.push(Scalar {
                index: out.len(),
                cluster,
                ch,
            });
        }
    }
    Ok(out)
}

/// 單一文件的資源上限。預設值適合一般文件。
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// 輸入位元組數。
    pub input: usize,
    /// 頁數，不超過 4,096。
    pub pages: usize,
    /// 單一串流解碼後的位元組數。
    pub stream: usize,
    /// 處理一頁時解碼後的累計位元組數，開啟文件時另計一次。整份文件的總量另依輸入大小限制。
    pub expanded: usize,
    /// 每頁的內容運算子數。
    pub ops_per_page: usize,
    /// 表單與圖樣的巢狀深度，不超過 32。
    pub form_depth: usize,
    /// 間接參照與頁面樹的深度，不超過 64。
    pub ref_depth: usize,
    /// 同時存活的受管緩衝區上限，超過 [`MAX_MANAGED_BYTES`] 時以該值為準。
    pub buffers: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            input: MAX_INPUT_BYTES,
            pages: 4096,
            stream: 128 << 20,
            expanded: 512 << 20,
            ops_per_page: 2_000_000,
            form_depth: 32,
            ref_depth: 64,
            buffers: MAX_MANAGED_BYTES,
        }
    }
}

/// 處理一頁時讀取的編碼資料上限。
const MAX_ENCODED: usize = 512 << 20;
/// 處理一頁時 JBIG2 解碼的工作量上限，約為解出的像素數。
const MAX_STEPS: usize = 1 << 29;
/// 處理一頁時 JPEG 2000 解碼的工作量上限，約為各編碼階段走訪的係數數。
const MAX_WAVES: usize = 1 << 31;

/// 解碼用量。處理完即釋放的資料只計入該頁，整份文件另有寬鬆的總量，用來擋下解壓縮炸彈。
#[derive(Debug, Clone)]
pub struct Budget {
    limits: Limits,
    used: usize,
    encoded: usize,
    steps: usize,
    waves: usize,
    /// 整份文件的 JPEG 2000 圖片還能使用的工作量。
    waves_left: u64,
    /// 整份文件還能讀取與解碼的位元組數。
    left: u64,
    /// 最近一次超過的上限，供錯誤訊息使用。
    exceeded: Option<&'static str>,
}
impl Budget {
    /// 以指定上限建立尚未使用的預算。
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            used: 0,
            encoded: 0,
            steps: 0,
            waves: 0,
            waves_left: u64::MAX,
            left: u64::MAX,
            exceeded: None,
        }
    }

    /// 依輸入大小設定整份文件的總量。一般檔案遠低於此值。
    pub(crate) fn for_input(limits: Limits, bytes: usize) -> Self {
        const BASE: u64 = 4 << 30;
        const RATIO: u64 = 1024;
        const MOST: u64 = 128 << 30;
        const WAVES: u64 = 1 << 33;
        const WAVES_RATIO: u64 = 1 << 13;
        let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        Self {
            left: BASE.saturating_add(bytes.saturating_mul(RATIO)).min(MOST),
            waves_left: WAVES.saturating_add(bytes.saturating_mul(WAVES_RATIO)),
            ..Self::new(limits)
        }
    }

    /// 開始處理下一頁。
    pub(crate) fn next_page(&mut self) {
        self.used = 0;
        self.encoded = 0;
        self.steps = 0;
        self.waves = 0;
        self.exceeded = None;
    }

    fn exceed(&mut self, what: &'static str) -> Error {
        self.exceeded = Some(what);
        Error::Limit
    }

    pub(crate) fn take_exceeded(&mut self) -> Option<&'static str> {
        self.exceeded.take()
    }

    /// 由整份文件的總量扣除 `bytes`。
    fn left_after(&mut self, bytes: usize) -> Result<u64> {
        let bytes = u64::try_from(bytes).map_err(|_| Error::Limit)?;
        self.left
            .checked_sub(bytes)
            .ok_or_else(|| self.exceed("整份檔案解壓縮後的資料總量過大"))
    }

    // 空輸出的濾鏡仍消耗 CPU，讀取同一編碼資料也要累計。
    pub(crate) fn charge_encoded(&mut self, bytes: usize, cancel: &AtomicBool) -> Result<()> {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let total = self.encoded.checked_add(bytes).ok_or(Error::Limit)?;
        if total > MAX_ENCODED {
            return Err(self.exceed("這一頁讀取的資料超過 512 MiB"));
        }
        self.left = self.left_after(bytes)?;
        self.encoded = total;
        Ok(())
    }

    /// 扣除 JBIG2 解碼的工作量。
    pub(crate) fn step(&mut self, steps: usize, cancel: &AtomicBool) -> Result<()> {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let total = self.steps.saturating_add(steps);
        if total > MAX_STEPS {
            return Err(self.exceed("這一頁的 JBIG2 圖片過於複雜"));
        }
        self.steps = total;
        Ok(())
    }

    /// 扣除 JPEG 2000 解碼的工作量。
    pub(crate) fn wave(&mut self, waves: usize, cancel: &AtomicBool) -> Result<()> {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let total = self.waves.saturating_add(waves);
        let waves = u64::try_from(waves).map_err(|_| Error::Limit)?;
        let left = self.waves_left.checked_sub(waves);
        if total > MAX_WAVES || left.is_none() {
            return Err(Error::Limit);
        }
        self.waves = total;
        self.waves_left = left.unwrap_or(0);
        Ok(())
    }

    /// 為串流、目前這一頁與整份文件扣除解碼預算。巢狀串流各自使用獨立的串流計數。
    ///
    /// # Errors
    ///
    /// 已取消、計數溢位或超出預算時，回傳錯誤並保留原計數。
    pub fn charge(&mut self, stream_used: &mut usize, n: usize, cancel: &AtomicBool) -> Result<()> {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let s = stream_used.checked_add(n).ok_or(Error::Limit)?;
        let d = self.used.checked_add(n).ok_or(Error::Limit)?;
        if s > self.limits.stream {
            return Err(self.exceed("單一圖片或串流解壓縮後超過 128 MiB"));
        }
        if d > self.limits.expanded {
            return Err(self.exceed("這一頁解壓縮後的資料超過 512 MiB"));
        }
        self.left = self.left_after(n)?;
        *stream_used = s;
        self.used = d;
        Ok(())
    }
}

/// 可替換的 PDF 引擎。
pub trait Engine {
    /// 開啟後的文件。
    type Doc<'a>: Document
    where
        Self: 'a;
    /// # Errors
    ///
    /// 無法讀取文件，或已取消。
    fn open<'a>(
        &'a self,
        input: &'a [u8],
        limits: Limits,
        cancel: &AtomicBool,
    ) -> Result<Self::Doc<'a>>;
}

/// 已開啟的文件。
pub trait Document {
    /// 讀取後的頁面。
    type Page: Page;
    /// 頁數。
    fn page_count(&self) -> usize;
    /// # Errors
    ///
    /// 頁面索引無效、無法讀取頁面，或已取消。
    fn read(&mut self, index: usize, request: Request, cancel: &AtomicBool) -> Result<Self::Page>;
}

/// 已讀取的頁面。
pub trait Page {
    /// 頁面的繪製內容。
    type Scene;
    /// 點陣輸出。
    type Raster;
    /// 取得頁面的繪製內容。
    fn scene(&self) -> &Self::Scene;
    /// # Errors
    ///
    /// 無法重放頁面、超出預算或已取消。
    fn render(&self, width_px: u32, cancel: &AtomicBool) -> Result<Self::Raster>;
}

#[cfg(test)]
mod tests {
    use super::*;
    fn geom(rotation: Rotation) -> Geometry {
        Geometry {
            visible: [10., 20., 110., 220.],
            rotation,
            unit: 2.,
        }
    }
    #[test]
    fn rotations() {
        use Rotation::*;
        for (r, p) in [
            (R0, [20., 340.]),
            (R90, [60., 20.]),
            (R180, [180., 60.]),
            (R270, [340., 180.]),
        ] {
            assert_eq!(geom(r).display([20., 50.]), Ok(p));
        }
    }
    #[test]
    fn invalid() {
        let mut geometry = geom(Rotation::R0);
        assert_eq!(
            geometry.display([f64::NAN, 0.]),
            Err(Error::InvalidGeometry)
        );
        geometry.unit = 0.;
        assert!(geometry.display([0., 0.]).is_err());
        geometry.unit = f64::from(f32::MAX);
        assert_eq!(geometry.display([10., 220.]), Err(Error::InvalidGeometry));
    }
    fn group() -> Cluster {
        Cluster {
            source: Some(Source {
                page: 0,
                object: 2,
                generation: 0,
                invocation: 0,
                op: 1,
                offset: 0,
            }),
            code: vec![1],
            cid: Some(3),
            text: "fi".into(),
            mapping: Mapping::ToUnicode,
            advance_pt: 7.,
        }
    }
    #[test]
    fn ligature() {
        let groups = [
            group(),
            Cluster {
                text: "𠀀".into(),
                ..group()
            },
        ];
        let s = scalar_index(&groups, 3).unwrap();
        assert_eq!(
            s.iter().map(|v| (v.index, v.cluster)).collect::<Vec<_>>(),
            [(0, 0), (1, 0), (2, 1)]
        );
        assert_eq!(scalar_index(&groups, 2), Err(Error::Limit));
    }
    #[test]
    fn unmapped() {
        assert_eq!(
            scalar_index(
                &[Cluster {
                    mapping: Mapping::Unknown,
                    ..group()
                }],
                4
            ),
            Err(Error::Unsupported)
        );
    }
    #[test]
    fn nested_limits() {
        let mut b = Budget::new(Limits {
            stream: 4,
            expanded: 6,
            ..Limits::default()
        });
        let (mut a, mut c) = (0, 0);
        let flag = AtomicBool::new(false);
        assert_eq!(b.charge(&mut a, 4, &flag), Ok(()));
        assert_eq!(b.charge(&mut a, 1, &flag), Err(Error::Limit));
        assert_eq!(b.charge(&mut c, 2, &flag), Ok(()));
        assert_eq!(b.charge(&mut c, 1, &flag), Err(Error::Limit));
        assert_eq!((a, c, b.used), (4, 2, 6));
    }
    #[test]
    fn pages_reset_usage_but_not_the_document_total() {
        let mut budget = Budget {
            left: 10,
            ..Budget::new(Limits {
                expanded: 4,
                ..Limits::default()
            })
        };
        let flag = AtomicBool::new(false);
        for _ in 0..2 {
            assert_eq!(budget.charge(&mut 0, 4, &flag), Ok(()));
            assert_eq!(budget.charge(&mut 0, 1, &flag), Err(Error::Limit));
            budget.next_page();
        }
        assert_eq!(budget.charge(&mut 0, 3, &flag), Err(Error::Limit));
        assert_eq!(budget.charge_encoded(3, &flag), Err(Error::Limit));
        assert_eq!(budget.charge_encoded(2, &flag), Ok(()));
    }
    #[test]
    fn cancel_and_overflow() {
        let mut b = Budget::new(Limits::default());
        let mut a = 1;
        assert_eq!(
            b.charge(&mut a, 1, &AtomicBool::new(true)),
            Err(Error::Cancelled)
        );
        assert_eq!(
            b.charge(&mut a, usize::MAX, &AtomicBool::new(false)),
            Err(Error::Limit)
        );
        assert_eq!((a, b.used), (1, 0));
    }
}
