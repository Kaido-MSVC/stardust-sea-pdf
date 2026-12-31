//! 公開函式的錯誤與進度。

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::{fmt, io};

use stardust_sea_pdf_engine::candidate::Failure;
use stardust_sea_pdf_engine::document::{PdfDocument, ReadError};
use stardust_sea_pdf_engine::{self as engine, DecryptError, EditError, Limits, Password};

/// 本函式庫的結果型別。
pub type Result<T> = std::result::Result<T, Error>;

/// 轉換失敗的原因。
///
/// 訊息只含功能、字型名稱與位置，不含文件內文。
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// 呼叫端要求取消。
    Cancelled,
    /// PDF 需要密碼才能開啟，但沒有輸入。不需密碼的加密檔案會直接處理。
    PasswordRequired,
    /// 輸入的密碼不正確，不輸入密碼也不能開啟。
    IncorrectPassword,
    /// 尚不支援此加密方式，例如公開金鑰加密。無法得知是否需要密碼。
    UnsupportedEncryption,
    /// 檔案不需密碼即可開啟，但權限設定禁止複製內容，因此不輸出 DOCX、ODT 與 Markdown，
    /// 也不提供文字與附件的內容。
    CopyingProhibited,
    /// 檔案沒有加密，不需要輸出解密後的 PDF。
    NotEncrypted,
    /// 檔案設有使用限制，需要輸入正確的密碼才能輸出解密後的 PDF。輸入錯誤的密碼時也相同。
    RestrictionsNeedPassword,
    /// 沒有這個頁碼。頁碼由 1 起算。
    NoSuchPage(usize),
    /// PDF 損壞或不符合規格。
    Damaged(Problem),
    /// 內容有效，但使用尚未支援的功能。
    Unsupported(Problem),
    /// 超過記憶體、頁數、尺寸等資源上限。
    LimitExceeded(Problem),
    /// 沒有要輸出的頁面，或沒有來源。
    NoPages,
    /// 沒有這個來源。索引由 0 起算。
    NoSuchSource(usize),
    /// 無法讀取來源檔。
    #[non_exhaustive]
    Input {
        /// 來源的路徑。
        path: PathBuf,
        /// 系統回報的錯誤。
        source: io::Error,
    },
    /// 來源檔在開啟後被修改或替換，須重新開啟。一律包在 [`Self::Source`] 內，以指出是哪一個。
    SourceChanged,
    /// 某一個來源的問題。只有一個來源時，除了 [`Self::SourceChanged`] 都直接回報。
    #[non_exhaustive]
    Source {
        /// 由 0 起算。
        index: usize,
        /// 來源的名稱或路徑。
        name: PathBuf,
        /// 這個來源的錯誤。
        error: Box<Error>,
    },
    /// 輸出檔案已存在，沒有覆寫。
    AlreadyExists(PathBuf),
    /// 無法寫入輸出。
    #[non_exhaustive]
    Write {
        /// 輸出的檔案或資料夾。寫到 `Write` 的函式不知道路徑，因此為 `None`。
        path: Option<PathBuf>,
        /// 系統回報的錯誤。
        source: io::Error,
    },
}

/// 錯誤的位置與說明。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Problem {
    /// 由 1 起算的頁碼。整份文件的問題為 `None`。
    pub page: Option<usize>,
    /// 未支援的功能或字型名稱。[`Error::LimitExceeded`] 則為超過的項目。
    pub feature: Option<String>,
    /// 缺少的字型可能在這台電腦上，啟用
    /// [`installed_fonts`](crate::pages::Options::installed_fonts) 後可以重試。
    pub try_installed_fonts: bool,
    message: String,
}

impl Problem {
    fn new(page: Option<usize>, message: String) -> Self {
        Self {
            page,
            feature: None,
            try_installed_fonts: false,
            message,
        }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl Error {
    /// 發生問題的頁碼，由 1 起算。
    #[must_use]
    pub fn page(&self) -> Option<usize> {
        self.problem()?.page
    }

    fn problem(&self) -> Option<&Problem> {
        match self {
            Self::Damaged(problem) | Self::Unsupported(problem) | Self::LimitExceeded(problem) => {
                Some(problem)
            }
            Self::Source { error, .. } => error.problem(),
            _ => None,
        }
    }

    /// 依引擎的錯誤種類分類。
    pub(crate) fn classify(code: engine::Error, problem: Problem) -> Self {
        match code {
            engine::Error::Cancelled => Self::Cancelled,
            engine::Error::Password => Self::PasswordRequired,
            engine::Error::IncorrectPassword => Self::IncorrectPassword,
            engine::Error::Encryption => Self::UnsupportedEncryption,
            engine::Error::Limit | engine::Error::Allocation(_) => Self::LimitExceeded(problem),
            engine::Error::Unsupported | engine::Error::Render => Self::Unsupported(problem),
            engine::Error::Malformed
            | engine::Error::InvalidGeometry
            | engine::Error::PageIndex => Self::Damaged(problem),
        }
    }

    /// 無法轉為可編輯版面的頁面。
    pub(crate) fn projection(code: engine::Error, page: usize) -> Self {
        let message = format!("第 {page} 頁無法轉換：{}", projection_reason(code));
        Self::classify(code, Problem::new(Some(page), message))
    }

    pub(crate) fn limit(message: &str) -> Self {
        Self::LimitExceeded(Problem::new(None, message.into()))
    }

    pub(crate) fn render(failure: &Failure, page: usize) -> Self {
        let mut problem = Problem::new(Some(page), failure.to_string());
        let code = match failure {
            Failure::Scene(error) => {
                problem.feature.clone_from(&error.feature);
                error.code
            }
            Failure::Size(code) => *code,
            Failure::Render {
                code,
                feature,
                installable,
                ..
            } => {
                problem.feature.clone_from(feature);
                problem.try_installed_fonts = *installable;
                *code
            }
            // 其餘為解析度或尺寸上限。
            _ => engine::Error::Limit,
        };
        Self::classify(code, problem)
    }

    /// 輸出解密檔到 `path` 的結果。
    pub(crate) fn decrypt(path: Option<&Path>, error: DecryptError) -> Self {
        match error {
            DecryptError::NotEncrypted => Self::NotEncrypted,
            DecryptError::Restricted => Self::RestrictionsNeedPassword,
            DecryptError::Read(error) => Self::read(error),
            DecryptError::Write(error) => Self::write(path, error),
            error => Self::write(path, io::Error::other(error)),
        }
    }

    /// 編輯頁面的結果。寫入時還不知道路徑。
    pub(crate) fn edit(error: EditError) -> Self {
        match error {
            EditError::Restricted => Self::RestrictionsNeedPassword,
            EditError::NoSuchPage(page) => Self::NoSuchPage(page),
            EditError::IncompletePages => Self::NoPages,
            EditError::Limit(what) => Self::limit(what),
            EditError::Read(error) => Self::read(error),
            EditError::Write(error) => Self::write(None, error),
            // 由物件重建的檔案。
            error => Self::Damaged(Problem::new(None, error.to_string())),
        }
    }

    /// 依寫入 `path` 的結果分類。
    pub(crate) fn write(path: Option<&Path>, source: io::Error) -> Self {
        match (source.kind(), path) {
            (io::ErrorKind::Interrupted, _) => Self::Cancelled,
            (io::ErrorKind::AlreadyExists, Some(path)) => Self::AlreadyExists(path.into()),
            (io::ErrorKind::FileTooLarge, _) => Self::limit(&source.to_string()),
            (io::ErrorKind::InvalidData, _) => {
                Self::Unsupported(Problem::new(None, format!("無法表示為輸出格式：{source}")))
            }
            _ => Self::Write {
                path: path.map(Into::into),
                source,
            },
        }
    }
}

impl Error {
    /// 引擎讀取檔案的錯誤。
    pub(crate) fn read(error: ReadError) -> Self {
        let page = error.page_index.map(|index| index.saturating_add(1));
        let mut problem = Problem::new(page, error.to_string());
        problem.feature = error.feature;
        Self::classify(error.code, problem)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("已取消"),
            Self::PasswordRequired => f.write_str("PDF 需要密碼才能開啟"),
            Self::IncorrectPassword => f.write_str("密碼不正確，無法開啟 PDF"),
            Self::UnsupportedEncryption => f.write_str("尚不支援此加密方式"),
            Self::CopyingProhibited => f.write_str(
                "檔案的權限設定禁止複製內容，不能轉成 DOCX、ODT 或 Markdown，也不能取出文字與附件",
            ),
            Self::NoSuchPage(page) => write!(f, "沒有第 {page} 頁"),
            Self::NoPages => f.write_str("沒有要輸出的頁面"),
            Self::NoSuchSource(index) => write!(f, "沒有第 {} 個檔案", index.saturating_add(1)),
            Self::Input { source, .. } => write!(f, "無法讀取 PDF（{}）", reason(source)),
            Self::SourceChanged => f.write_str("檔案在開啟後已被修改或替換，請重新開啟"),
            Self::Source { index, name, error } => {
                let index = index.saturating_add(1);
                write!(f, "第 {index} 個檔案「{}」：{error}", name.display())
            }
            Self::NotEncrypted => DecryptError::NotEncrypted.fmt(f),
            Self::RestrictionsNeedPassword => DecryptError::Restricted.fmt(f),
            Self::Damaged(problem) | Self::Unsupported(problem) | Self::LimitExceeded(problem) => {
                problem.fmt(f)
            }
            Self::AlreadyExists(_) => f.write_str("檔案已存在，未覆寫"),
            Self::Write { source, .. } => match source.kind() {
                io::ErrorKind::NotFound => f.write_str("輸出資料夾不存在"),
                io::ErrorKind::InvalidInput => source.fmt(f),
                _ => write!(f, "無法寫入（{}）", reason(source)),
            },
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Write { source, .. } | Self::Input { source, .. } => Some(source),
            Self::Source { error, .. } => Some(error),
            _ => None,
        }
    }
}

/// 開啟 `input`，採用預設的資源上限。
pub(crate) fn open<'a>(
    input: &'a [u8],
    password: Option<&Password>,
    cancel: &'a AtomicBool,
) -> Result<PdfDocument<'a>> {
    PdfDocument::open_with_password(input, Limits::default(), cancel, password).map_err(Error::read)
}

/// 頁面無法轉換的說明。
fn projection_reason(code: engine::Error) -> &'static str {
    match code {
        engine::Error::Limit => "超過資源上限",
        engine::Error::Allocation(_) => "記憶體不足",
        engine::Error::Unsupported | engine::Error::Render => "使用未支援的功能",
        engine::Error::InvalidGeometry => "座標無效",
        engine::Error::Cancelled => "已取消",
        _ => "內容無效",
    }
}

/// 讀寫失敗的說明。
fn reason(error: &io::Error) -> String {
    let reason = match error.kind() {
        io::ErrorKind::NotFound => "檔案或資料夾不存在",
        io::ErrorKind::PermissionDenied => "沒有存取權限，或檔案正由其他程式使用",
        io::ErrorKind::ResourceBusy => "檔案正由其他程式使用",
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => "磁碟空間不足",
        io::ErrorKind::ReadOnlyFilesystem => "磁碟是唯讀的",
        io::ErrorKind::InvalidInput => "不是一般檔案，或路徑無效",
        io::ErrorKind::IsADirectory => "路徑是資料夾",
        io::ErrorKind::NotADirectory => "路徑中有不是資料夾的項目",
        io::ErrorKind::Unsupported => "系統不支援這項操作",
        io::ErrorKind::OutOfMemory => "記憶體不足",
        io::ErrorKind::WriteZero | io::ErrorKind::UnexpectedEof => "資料不完整",
        _ => {
            return error
                .raw_os_error()
                .map_or_else(|| "原因不明".into(), |code| format!("系統錯誤代碼 {code}"));
        }
    };
    reason.into()
}

/// 已完成的頁數。輸出 PDF 時為物件數，分割時為份數。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Progress {
    /// 已完成的數量。
    pub completed: usize,
    /// 總數。
    pub total: usize,
}

impl Progress {
    pub(crate) fn new(completed: usize, total: usize) -> Self {
        Self { completed, total }
    }

    /// 0 至 1 的完成比例。
    #[must_use]
    pub fn fraction(self) -> f32 {
        if self.total == 0 {
            return 1.;
        }
        // 縮小到 16 位元以內，才能精確轉換。
        let bits = usize::BITS - self.total.leading_zeros();
        let shift = bits.saturating_sub(u16::BITS);
        let value = |count: usize| u16::try_from(count >> shift).map_or(f32::MAX, f32::from);
        (value(self.completed) / value(self.total)).min(1.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_and_progress_can_cross_threads() {
        fn check<T: Send + Sync + 'static>() {}
        check::<Error>();
        check::<Progress>();
        check::<crate::pages::PageReport>();
        check::<crate::pages::Options>();
        check::<crate::convert::Prepared>();
    }

    #[test]
    fn large_counts_keep_their_proportion() {
        for (completed, total, expected) in [
            (0, 0, 1.),
            (1, 4, 0.25),
            (100_000, 200_000, 0.5),
            (1 << 40, 1 << 41, 0.5),
            (9, 3, 1.),
        ] {
            let found = Progress::new(completed, total).fraction();
            assert!((found - expected).abs() < 1e-3, "{completed}/{total}");
        }
    }

    #[test]
    fn io_errors_are_classified() {
        let path = Path::new("x");
        let error = |kind| Error::write(Some(path), io::Error::new(kind, "原因"));
        assert!(matches!(
            error(io::ErrorKind::Interrupted),
            Error::Cancelled
        ));
        assert!(matches!(
            error(io::ErrorKind::AlreadyExists),
            Error::AlreadyExists(found) if found == path
        ));
        assert!(matches!(
            error(io::ErrorKind::FileTooLarge),
            Error::LimitExceeded(_)
        ));
        let denied = error(io::ErrorKind::PermissionDenied);
        assert!(matches!(denied, Error::Write { .. }));
        assert!(std::error::Error::source(&denied).is_some());
        assert_eq!(Progress::new(1, 4).fraction().to_bits(), 0.25_f32.to_bits());
        assert_eq!(Progress::new(0, 0).fraction().to_bits(), 1_f32.to_bits());
    }
}
