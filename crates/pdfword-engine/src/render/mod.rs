//! P3-3 組合式整頁重放的內部模組。
#[cfg_attr(not(test), expect(dead_code, reason = "stroke 接線前單獨驗證 path"))]
mod path;
#[cfg_attr(not(test), expect(dead_code, reason = "描邊輪廓接線前單獨驗證相位"))]
mod stroke;
