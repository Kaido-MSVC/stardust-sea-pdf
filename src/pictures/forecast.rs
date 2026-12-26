//! 由已處理的頁面估計圖片合計，提早回報放不下的文件。
//!
//! 規則見 ADR-028。寧可晚一點回報，也不擋下放得下的文件。

use std::collections::{HashMap, HashSet};

use stardust_sea_pdf_engine::document::PdfDocument;

/// 圖片合計達到上限的幾分之一才開始估計。一般文件不需要走訪所有頁面。
const START: usize = 8;
/// 同一種圖片至少要在這麼多頁出現過，才用來估計。
const MIN_PAGES: usize = 8;
/// 估計值只採計五分之四，為壓縮率的變化保留餘地。
const KEPT: [u128; 2] = [4, 5];
/// 壓縮率的分母。
const SCALE: u128 = 1024;

/// 一種圖片的壓縮率，單位為 1 / [`SCALE`]。
#[derive(Debug)]
struct Rate {
    pages: usize,
    /// 所有頁面中最小的一個。
    least: u128,
}

/// 每頁新出現的圖片：種類與原始位元組數。
type Supply = Vec<Vec<(u64, usize)>>;

#[derive(Debug)]
pub(crate) struct Forecast {
    limit: usize,
    /// 各頁讀取後，直接取自點陣圖的合計。
    totals: Vec<usize>,
    /// 開始估計後才有。
    supply: Option<Supply>,
    rates: HashMap<u64, Rate>,
}

impl Forecast {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            totals: Vec::new(),
            supply: None,
            rates: HashMap::new(),
        }
    }

    /// 記下一頁的結果。`copied` 是直接取自點陣圖的合計，`total` 是所有圖片的合計。
    /// 剩餘的頁面幾乎確定放不下時為真。
    pub(crate) fn exceeds(
        &mut self,
        pdf: &mut PdfDocument<'_>,
        copied: usize,
        total: usize,
    ) -> bool {
        self.totals.push(copied);
        let done = self.totals.len();
        if total < self.limit / START {
            return false;
        }
        let first = if self.supply.is_some() { done - 1 } else { 0 };
        let supply = self.supply.get_or_insert_with(|| survey(pdf));
        for page in first..done {
            let before = page.checked_sub(1).map_or(0, |page| self.totals[page]);
            let images = supply.get(page).map_or(&[][..], Vec::as_slice);
            learn(&mut self.rates, images, self.totals[page] - before);
        }
        let mut left = 0;
        for (kind, bytes) in supply.iter().skip(done).flatten() {
            let rate = self.rates.get(kind).filter(|rate| rate.pages >= MIN_PAGES);
            left += rate.map_or(0, |rate| rate.least * wide(*bytes));
        }
        wide(total) + left / SCALE * KEPT[0] / KEPT[1] > wide(self.limit)
    }
}

fn wide(value: usize) -> u128 {
    u128::try_from(value).unwrap_or(u128::MAX)
}

/// 由一頁的圖片與產生的大小更新壓縮率。同頁有數種圖片時無法區分，都採整頁的比例。
fn learn(rates: &mut HashMap<u64, Rate>, images: &[(u64, usize)], growth: usize) {
    let bytes: usize = images.iter().map(|(_, bytes)| bytes).sum();
    let Some(rate) = (wide(growth) * SCALE).checked_div(wide(bytes)) else {
        return;
    };
    let kinds: HashSet<_> = images.iter().map(|(kind, _)| *kind).collect();
    for kind in kinds {
        let known = rates.entry(kind).or_insert(Rate {
            pages: 0,
            least: rate,
        });
        known.pages += 1;
        known.least = known.least.min(rate);
    }
}

/// 列出各頁第一次出現的圖片。內容相同的圖片只存一份，因此只計一次。
fn survey(pdf: &mut PdfDocument<'_>) -> Supply {
    let mut known = HashSet::new();
    (0..pdf.pages().len())
        .map(|page| {
            let images = pdf.page_images(page).into_iter();
            images
                .filter(|image| known.insert(image.digest))
                .map(|image| (image.kind, image.bytes))
                .collect()
        })
        .collect()
}
