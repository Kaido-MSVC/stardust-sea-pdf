//! 開啟加密文件的密碼與開啟方式。規則見 ADR-030。

use std::fmt;

/// 使用者輸入的密碼。
///
/// 內容不會出現在 `Debug` 或錯誤訊息，也沒有取出的函式。前後空白屬於密碼的一部分。
#[derive(Clone)]
pub struct Password(String);

impl Password {
    /// UTF-8 編碼的長度上限。AES-256（R6）會反覆計算整個密碼，太長會拖慢開啟。
    pub const MAX_BYTES: usize = 1_024;

    /// 建立密碼。空字串等同沒有輸入。
    ///
    /// # Errors
    ///
    /// 超過 [`Self::MAX_BYTES`]。
    pub fn new(text: impl Into<String>) -> Result<Self, PasswordTooLong> {
        let text = text.into();
        if text.len() > Self::MAX_BYTES {
            return Err(PasswordTooLong);
        }
        Ok(Self(text))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// AES-256 使用的位元組，依序嘗試。
    pub(crate) fn utf8(&self) -> impl Iterator<Item = &[u8]> {
        /// 規格採用的長度。
        const STANDARD: usize = 127;
        let whole = self.0.as_bytes();
        let short = whole.get(..STANDARD);
        let short = short.filter(|short| short.len() < whole.len());
        short.into_iter().chain([whole])
    }

    /// RC4 與 AES-128 使用的位元組，依序為 UTF-8 與 Latin-1。
    pub(crate) fn encodings(&self) -> impl Iterator<Item = Vec<u8>> {
        let latin: Option<Vec<u8>> = self.0.chars().map(|c| u8::try_from(c).ok()).collect();
        let utf8 = self.0.as_bytes().to_vec();
        let latin = latin.filter(|latin| *latin != utf8);
        [Some(utf8), latin].into_iter().flatten()
    }
}

/// 不顯示內容與長度。
impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(***)")
    }
}

/// 密碼超過 [`Password::MAX_BYTES`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PasswordTooLong;

impl fmt::Display for PasswordTooLong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "密碼太長，上限為 {} 位元組", Password::MAX_BYTES)
    }
}

impl std::error::Error for PasswordTooLong {}

/// 文件以哪一種密碼開啟。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Access {
    /// 沒有加密。
    Unencrypted,
    /// 輸入的擁有者密碼，不受限制。兩種密碼相同時也屬於這一種。
    Owner,
    /// 輸入的使用者密碼。
    User,
    /// 不需要密碼，或輸入的密碼不符但空密碼可以開啟。
    Empty,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_are_bounded_and_never_shown() {
        let secret = Password::new("  機密 secret ").expect("密碼");
        assert_eq!(
            format!("{secret:?} {:?}", Some(&secret))
                .matches("***")
                .count(),
            2
        );
        assert!(!format!("{secret:#?}").contains("secret"));
        assert!(Password::new("x".repeat(Password::MAX_BYTES)).is_ok());
        let error = Password::new("密".repeat(342)).expect_err("1,026 位元組");
        assert_eq!(error.to_string(), "密碼太長，上限為 1024 位元組");
    }

    #[test]
    fn encodings_are_tried_in_order() {
        let encodings = |text: &str| -> Vec<Vec<u8>> {
            Password::new(text).expect("密碼").encodings().collect()
        };
        assert_eq!(encodings("abc"), [b"abc"]);
        assert_eq!(encodings("é"), [&b"\xc3\xa9"[..], b"\xe9"]);
        assert_eq!(encodings("密"), ["密".as_bytes()]);
        let lengths = |count| -> Vec<usize> {
            let password = Password::new("x".repeat(count)).expect("密碼");
            password.utf8().map(<[u8]>::len).collect()
        };
        assert_eq!(lengths(126), [126]);
        assert_eq!(lengths(180), [127, 180]);
    }
}
