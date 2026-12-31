//! 獨立線條的厚度必須等於 PDF 理論線寬，標準見 ADR-019 §4。
use super::*;
use crate::candidate::{Dpi, Page};

/// 每格的邊長，單位為點。線長為格寬的一半。
const CELL: f64 = 14.;
const COLUMNS: usize = 14;
/// 頁邊刻意不是整數像素，尺寸捨入的影響也在量測範圍內。
const SIDE: f64 = 201.1;

#[derive(Clone, Copy, Debug)]
struct Line {
    filled: bool,
    horizontal: bool,
    width: f64,
    /// 線的中心位置。
    center: f64,
    /// 沿線方向的起點。
    along: f64,
}

/// 每格一條線，涵蓋兩種畫法、兩種方向、各種線寬與非整數位置。
fn lines() -> Vec<Line> {
    let mut lines = Vec::new();
    for filled in [true, false] {
        for horizontal in [true, false] {
            for width in [0.24, 0.48, 0.5, 0.72, 1., 1.44, 2.] {
                for offset in [0., 0.13, 0.25, 0.37, 0.5, 0.81, 0.977] {
                    let index = u32::try_from(lines.len()).expect("格數");
                    let columns = u32::try_from(COLUMNS).expect("欄數");
                    let cell = [index % columns, index / columns].map(|v| f64::from(v) * CELL);
                    let [along, across] = if horizontal { cell } else { [cell[1], cell[0]] };
                    lines.push(Line {
                        filled,
                        horizontal,
                        width,
                        center: across + CELL / 2. + offset,
                        along: along + CELL / 4.,
                    });
                }
            }
        }
    }
    lines
}

fn content(lines: &[Line]) -> String {
    let mut out = String::new();
    for line in lines {
        let (from, to) = (line.along, line.along + CELL / 2.);
        let low = line.center - line.width / 2.;
        if line.filled {
            let [x, y, w, h] = if line.horizontal {
                [from, low, to - from, line.width]
            } else {
                [low, from, line.width, to - from]
            };
            writeln!(out, "{x} {y} {w} {h} re f").expect("寫入字串");
        } else {
            let [a, b, c, d] = if line.horizontal {
                [from, line.center, to, line.center]
            } else {
                [line.center, from, line.center, to]
            };
            writeln!(out, "{} w {a} {b} m {c} {d} l S", line.width).expect("寫入字串");
        }
    }
    out
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "座標都在頁面內"
)]
#[test]
fn thickness_matches_the_pdf_at_every_resolution() {
    let lines = lines();
    assert!(lines.len() <= COLUMNS * COLUMNS);
    let bytes = document(&content(&lines), SIDE, &[]);
    for dpi in Dpi::ALL.iter().copied() {
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&bytes, Parsing::default(), &cancel).expect("PDF");
        let page = Page::read(&mut doc, 0, dpi).expect("頁面");
        let image = page.render(&cancel).expect("渲染");
        let [width, height] = image.size();
        let mut alpha = Vec::new();
        image
            .rows(&cancel, |row| {
                alpha.extend(row.chunks_exact(4).map(|p| f64::from(p[3]) / 255.));
                Ok(())
            })
            .expect("輸出");
        let scale = f64::from(dpi.value()) / 72.;
        for line in &lines {
            // 在線的中段橫切一刀，範圍不超出所在的格。
            let across = [line.center - 5., line.center + 5.].map(|v| (v * scale) as usize);
            let along = ((line.along + CELL / 4.) * scale) as usize;
            let thickness: f64 = (across[0]..=across[1])
                .map(|across| {
                    let [x, up] = if line.horizontal {
                        [along, across]
                    } else {
                        [across, along]
                    };
                    alpha[(height - 1 - up) * width + x]
                })
                .sum();
            let expected = line.width * scale;
            assert!(
                (thickness - expected).abs() <= 0.05,
                "{dpi:?} {line:?}：{thickness} 應為 {expected}"
            );
        }
    }
}
