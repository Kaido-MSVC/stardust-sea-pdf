use super::super::analyze;
use crate::model::{
    Block, Figure, Glyph, PageData, PageLayout, Paragraph, Placement, Rect, Ruling, RunKind,
};

const PROSE: [&str; 8] = [
    "the quick brown fox jumps over the lazy dog and then",
    "keeps running through the quiet field until the long",
    "evening light fades behind the hills and every other",
    "animal has already gone back home to sleep while the",
    "river continues to carry small leaves toward the big",
    "lake where the old boats rest beside a wooden pier &",
    "nobody remembers who built them or when the last one",
    "left the shore for the far side of the bay.",
];
const CHINESE: [&str; 6] = [
    "本計畫說明系統的整體架構與各個模組之間的關係並列出",
    "開發期間需要注意的事項包括資料格式的相容性以及效能",
    "的要求使用者可以依照自己的需求調整設定而不需要重新",
    "安裝軟體如果遇到問題請先查閱說明文件再與維護人員聯",
    "絡以便儘快釐清原因並且提供適當的處理方式讓整個流程",
    "能夠順利進行。",
];

fn width(ch: char, size: f32) -> f32 {
    size * if ch.is_ascii() { 0.5 } else { 1. }
}

/// 一行文字，空白以 `space_before` 表示。
fn put(page: &mut PageData, x: f32, baseline: f32, size: f32, text: &str) {
    let (mut x, mut space) = (x, false);
    for ch in text.chars() {
        let end = x + width(ch, size);
        if ch != ' ' {
            page.glyphs.push(Glyph {
                ch,
                bbox: Rect::new(x, baseline - 0.8 * size, end, baseline + 0.2 * size),
                baseline,
                size,
                space_before: space,
                ..Glyph::default()
            });
        }
        space = ch == ' ';
        x = end;
    }
}

fn column(page: &mut PageData, [x, top, leading, size]: [f32; 4], lines: &[&str]) {
    let mut baseline = top;
    for line in lines {
        if !line.is_empty() {
            put(page, x, baseline, size, line);
        }
        baseline += leading;
    }
}

fn blank() -> PageData {
    PageData {
        width: 595.,
        height: 842.,
        ..PageData::default()
    }
}

fn paragraphs(blocks: &[Block]) -> Vec<&Paragraph> {
    blocks
        .iter()
        .filter_map(|block| match block {
            Block::Paragraph(p) if !p.is_blank() => Some(p),
            _ => None,
        })
        .collect()
}

fn texts(blocks: &[Block]) -> Vec<String> {
    paragraphs(blocks).iter().map(|p| p.text()).collect()
}

fn frames(layout: &PageLayout) -> Vec<&Figure> {
    layout
        .floats
        .iter()
        .filter(|figure| !figure.blocks.is_empty())
        .collect()
}

/// 側欄獨立成一個文字框，傳回正文與側欄的段落。
fn separated(page: &PageData) -> (PageLayout, Vec<String>, Vec<String>) {
    let layout = analyze(page, 10.);
    let boxes = frames(&layout);
    assert_eq!(boxes.len(), 1, "{:?}", texts(&layout.blocks));
    let side = texts(&boxes[0].blocks);
    let main = texts(&layout.blocks);
    (layout, main, side)
}

fn joined(lines: &[&str]) -> String {
    lines.join(" ")
}

fn unchanged(page: &PageData) -> PageLayout {
    let layout = analyze(page, 10.);
    assert_eq!(frames(&layout), Vec::<&Figure>::new());
    layout
}

/// 履歷：左側聯絡資料，右側經歷。
fn resume() -> PageData {
    let mut page = blank();
    column(
        &mut page,
        [40., 105., 13., 9.],
        &[
            "Contact",
            "Taipei City, Taiwan",
            "mail@example.com",
            "",
            "Skills",
            "Rust and C++ tools",
            "Document formats",
            "Technical writing",
            "",
            "Languages",
            "Chinese and English",
        ],
    );
    column(&mut page, [200., 100., 14., 10.], &PROSE);
    column(&mut page, [200., 230., 14., 10.], &PROSE);
    page
}

#[test]
fn left_resume_column_becomes_a_text_box() {
    let (layout, main, side) = separated(&resume());
    assert_eq!(main, [joined(&PROSE), joined(&PROSE)]);
    assert_eq!(side[0], "Contact");
    assert!(side.contains(&"Languages".to_owned()));
    let bbox = frames(&layout)[0].bbox;
    assert!((bbox.x0 - 40.).abs() < 1. && bbox.x1 < 200.);
    assert!((bbox.y0 - 97.).abs() < 4., "{bbox:?}");
    assert!((layout.content.x0 - 200.).abs() < 1.);
}

const NOTES: [&str; 6] = [
    "This note explains",
    "the background of",
    "the study and how",
    "every sample was",
    "collected by the",
    "team last year.",
];

#[test]
fn right_notes_keep_whole_paragraphs() {
    let mut page = blank();
    column(&mut page, [50., 100., 14., 10.], &PROSE);
    column(&mut page, [450., 103., 11., 8.], &NOTES);
    let (layout, main, side) = separated(&page);
    assert_eq!(main, [joined(&PROSE)]);
    assert_eq!(side, [joined(&NOTES)]);
    assert!(layout.content.x1 < 450.);
}

/// 有底色時，行距與基線都相同也能分辨。
#[test]
fn shaded_panel_is_separated_even_on_the_same_baselines() {
    let mut page = blank();
    column(&mut page, [50., 100., 14., 10.], &PROSE);
    column(&mut page, [450., 100., 14., 9.], &NOTES);
    page.figures.push(Figure {
        bbox: Rect::new(440., 80., 595., 400.),
        picture: Some(0),
        placement: Placement::Behind,
        ..Figure::default()
    });
    let (layout, main, side) = separated(&page);
    assert_eq!(main, [joined(&PROSE)]);
    assert_eq!(side, [joined(&NOTES)]);
    // 底色在文字框之下。
    assert!(layout.floats[0].picture.is_some() && layout.floats.len() == 2);
}

/// 側欄只有部分頁高，上下的文字橫跨整頁。
#[test]
fn partial_height_box_leaves_full_width_text_alone() {
    let wide = [
        "wide text that runs across the entire page from the left margin up to the right one, before the box",
        "starts, and it goes on in the same way until this sentence comes to its natural end on the next line",
        "here.",
    ];
    for left in [false, true] {
        let mut page = blank();
        let (main_x, side_x) = if left { (200., 50.) } else { (50., 450.) };
        column(&mut page, [50., 60., 14., 10.], &wide);
        column(&mut page, [main_x, 130., 14., 10.], &PROSE);
        column(&mut page, [side_x, 133., 11., 8.], &NOTES);
        column(&mut page, [50., 270., 14., 10.], &wide);
        let (layout, main, side) = separated(&page);
        assert_eq!(main, [joined(&wide), joined(&PROSE), joined(&wide)]);
        assert_eq!(side, [joined(&NOTES)]);
        let beside = paragraphs(&layout.blocks)[1];
        // 旁邊的段落不進入側欄的範圍。
        let area = frames(&layout)[0].bbox;
        if left {
            assert!(beside.origin + beside.indent_left > area.x1);
        } else {
            assert!(beside.right < area.x0);
        }
    }
}

#[test]
fn sidebar_and_table_on_the_same_page() {
    let mut page = blank();
    column(&mut page, [50., 100., 14., 10.], &PROSE);
    column(&mut page, [450., 103., 11., 8.], &NOTES);
    for y in [240., 260., 280.] {
        page.rulings.push(Ruling::horizontal(y, 50., 310.));
    }
    for x in [50., 180., 310.] {
        page.rulings.push(Ruling::vertical(x, 240., 280.));
    }
    for (x, y, text) in [
        (55., 254., "Name"),
        (185., 254., "Value"),
        (55., 274., "Size"),
        (185., 274., "Large"),
    ] {
        put(&mut page, x, y, 10., text);
    }
    let (layout, main, side) = separated(&page);
    assert_eq!(main, [joined(&PROSE)]);
    assert_eq!(side, [joined(&NOTES)]);
    assert!(matches!(layout.blocks.last(), Some(Block::Table(t)) if t.rows.len() == 2));
}

#[test]
fn chinese_sidebar_is_separated() {
    let notes = [
        "側欄文字說明",
        "名詞的定義與",
        "相關背景資料",
        "以及引用的來",
        "源。",
    ];
    let mut page = blank();
    column(&mut page, [50., 100., 18., 12.], &CHINESE);
    column(&mut page, [450., 105., 13., 9.], &notes);
    let (_, main, side) = separated(&page);
    assert_eq!(main, [CHINESE.concat()]);
    assert_eq!(side, [notes.concat()]);
}

/// 側欄的圖片固定在原位，不進入正文。
#[test]
fn picture_above_the_notes_stays_in_place() {
    let mut page = blank();
    column(&mut page, [50., 100., 14., 10.], &PROSE);
    column(&mut page, [50., 230., 14., 10.], &PROSE);
    column(&mut page, [450., 203., 11., 8.], &NOTES);
    let bbox = Rect::new(450., 90., 540., 180.);
    page.figures.push(Figure {
        bbox,
        picture: Some(0),
        placement: Placement::Beside,
        ..Figure::default()
    });
    let (layout, main, _) = separated(&page);
    assert_eq!(main.len(), 2);
    assert!(layout.floats.iter().any(|figure| figure.bbox == bbox));
    let pictures = paragraphs(&layout.blocks)
        .iter()
        .flat_map(|p| &p.runs)
        .filter(|run| matches!(run.kind, RunKind::Figure(_)))
        .count();
    assert_eq!(pictures, 0);
}

#[test]
fn two_equal_columns_stay_in_reading_order() {
    let mut page = blank();
    let half: Vec<&str> = PROSE
        .iter()
        .map(|line| &line[..line.len().min(44)])
        .collect();
    column(&mut page, [50., 100., 14., 10.], &half);
    column(&mut page, [310., 100., 14., 10.], &half);
    unchanged(&page);
    // 最後一頁的右欄只有幾行短文字。
    let mut page = blank();
    column(&mut page, [50., 100., 14., 10.], &half);
    column(&mut page, [310., 104., 14., 10.], &NOTES);
    unchanged(&page);
}

/// 標籤與內容同列，或標籤對齊多行內容的中間，都不是側欄。
#[test]
fn labels_beside_their_values_stay_in_rows() {
    let labels = ["Purpose", "Method", "Schedule", "Budget"];
    // 標籤基線相對於內容首行的位移，以及各組內容的間距。
    for (offset, gap) in [(0., 0.), (0., 10.), (7., 0.), (7., 10.)] {
        let mut page = blank();
        let mut baseline = 100.;
        for label in labels {
            put(&mut page, 50., baseline + offset, 10., label);
            column(&mut page, [200., baseline, 14., 10.], &PROSE[..2]);
            baseline += 28. + gap;
        }
        unchanged(&page);
    }
}

#[test]
fn aligned_rows_and_forms_are_not_sidebars() {
    // 右側是對齊的狀態欄。
    let mut page = blank();
    for (index, line) in PROSE.iter().enumerate() {
        let baseline = 100. + 14. * f32::from(u8::try_from(index).expect("行數"));
        put(&mut page, 50., baseline, 10., line);
        put(&mut page, 450., baseline, 10., "Approved");
    }
    let layout = unchanged(&page);
    assert!(texts(&layout.blocks)[0].contains("\tApproved"));

    // 表單的短欄位。
    let mut page = blank();
    for (index, label) in ["Name", "Address", "Phone", "City", "Country", "Email"]
        .iter()
        .enumerate()
    {
        let baseline = 100. + 24. * f32::from(u8::try_from(index).expect("行數"));
        put(&mut page, 50., baseline, 10., label);
        put(&mut page, 450., baseline + 8., 8., "required");
    }
    unchanged(&page);
}

/// 行號與數字欄不是側欄文字。
#[test]
fn margin_numbers_stay_in_place() {
    let mut page = blank();
    column(&mut page, [80., 100., 14., 10.], &PROSE);
    column(
        &mut page,
        [40., 105., 21., 8.],
        &["5", "10", "15", "20", "25"],
    );
    unchanged(&page);
}
