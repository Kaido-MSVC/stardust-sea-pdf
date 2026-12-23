//! 頁面渲染的內部模組。
//!
//! 產品使用 `page`、`flat` 與 `pixel`（ADR-019）。其餘模組組成精確核心，
//! 只在測試時編譯，作為對照真值。`numeric` 由內容解析器共用，因此一併保留。
mod flat;
pub(crate) mod page;
mod pixel;
mod resample;
mod storage;

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "解析器只需要關閉狀態，精確運算供測試使用")
)]
mod coverage;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "解析器只需要關閉狀態，精確運算供測試使用")
)]
mod interval;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "解析器只需要關閉狀態，精確運算供測試使用")
)]
pub(crate) mod numeric;

#[cfg(test)]
mod blend;
#[cfg(test)]
mod clip;
#[cfg(test)]
mod curve;
#[cfg(test)]
pub(crate) mod decimal;
#[cfg(test)]
mod path;
#[cfg(test)]
pub(crate) mod replay;
#[cfg(test)]
mod ring;
#[cfg(test)]
mod runs_probe;
#[cfg(test)]
mod sample;
#[cfg(test)]
mod scan;
#[cfg(test)]
mod source;
#[cfg(test)]
mod stroke;
