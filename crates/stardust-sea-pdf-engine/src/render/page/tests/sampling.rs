//! 事件超過工作量上限時改以取樣重算，契約見 ADR-038。
use super::*;

const SIDE: usize = 96;
/// 粗筆沿著很小的圓，每一小段的內側都會往返。
const DOT: &str = "20 w 50 48 m 50 49.1 49.1 50 48 50 c 46.9 50 46 49.1 46 48 c \
                   46 46.9 46.9 46 48 46 c 49.1 46 50 46.9 50 48 c h S";
const WAVE: &str = "9 w 1 J 1 j 8 20 m 16 60 20 -20 28 20 c 36 60 40 -20 48 20 c \
                    56 60 60 -20 68 20 c 76 60 80 -20 88 20 c S";

fn small(paint: usize) -> Limits {
    Limits { paint, ..PRODUCT }
}

fn show(content: &str, objects: &[Vec<u8>], limits: Limits) -> Output {
    let bytes = document(content, 96., objects);
    opened(&bytes, SIDE, limits, &AtomicBool::new(false), |_| {})
}

/// 以較小的單一事件上限迫使改用取樣，與精確面積比較，並確認重複執行結果相同。
fn close_to_exact(content: &str, objects: &[Vec<u8>]) {
    let exact = show(content, objects, PRODUCT).expect("精確面積");
    let sampled = show(content, objects, small(1 << 19)).expect("取樣");
    assert_ne!(exact, sampled, "必須真的改用取樣：{content}");
    // 幾乎透明的像素還原成直通 alpha 後，顏色誤差會放大，因此疊在白底上比較。
    let white = |&[r, g, b, a]: &[u8; 4]| {
        [r, g, b].map(|level| (u32::from(level) * u32::from(a) + 255 * (255 - u32::from(a))) / 255)
    };
    let pairs = exact.iter().zip(&sampled);
    let most = pairs
        .flat_map(|(a, b)| std::iter::zip(white(a), white(b)))
        .map(|(a, b)| a.abs_diff(b))
        .max();
    println!("最大差 {most:?}");
    assert!(most <= Some(6), "最大差 {most:?}：{content}");
    let again = show(content, objects, small(1 << 19));
    assert_eq!(again, Ok(sampled), "每次結果須相同：{content}");
}

#[test]
fn wide_strokes_on_tight_curves_are_drawn() {
    close_to_exact(DOT, &[]);
    close_to_exact(WAVE, &[]);
}

#[test]
fn dashes_and_clips_use_the_same_fallback() {
    close_to_exact(&format!("[7 9] 0 d {WAVE}"), &[]);
    close_to_exact(
        &format!("20 8 m 90 30 l 10 40 l h W n 0.2 0.5 0.9 RG {WAVE}"),
        &[],
    );
}

/// 第一個事件用盡單一事件的上限後，其餘事件不可各自再用一份。
#[test]
fn many_heavy_events_share_one_page() {
    let content = [DOT; 40].join(" ");
    let limits = Limits {
        paint: 1 << 21,
        page: 1 << 24,
        ..PRODUCT
    };
    let one = show(DOT, &[], limits).expect("單一事件");
    let many = show(&content, &[], limits).expect("多個事件");
    let centre = SIDE * SIDE / 2 + SIDE / 2;
    assert_eq!((one[centre][3], many[centre][3]), (255, 255));
}

/// 改用取樣的頁面仍有上限，超過時回報原本的錯誤與位置。
#[test]
fn the_page_still_fails_past_its_limit() {
    let limits = Limits {
        paint: 1 << 12,
        ..PRODUCT
    };
    assert_eq!(show(DOT, &[], limits).err(), Some((Error::Limit, Some(0))));
}
