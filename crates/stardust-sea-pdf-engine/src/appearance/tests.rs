//! 只驗證排版，不經過 PDF 檔案。
use super::*;

/// 字身一半寬的拉丁字母，與字身同寬的其他字。`?` 沒有字型能表示。
struct Simple;

impl Faces for Simple {
    fn glyph(&mut self, ch: char) -> Result<Option<Glyph>> {
        let mut buffer = [0; 2];
        Ok(match ch {
            '?' => None,
            ch if ch.is_ascii() => Glyph::new(0, &[u8::try_from(ch).expect("ASCII")], 0.5),
            ch => {
                let [unit] = ch.encode_utf16(&mut buffer) else {
                    return Ok(None);
                };
                Glyph::new(1, &unit.to_be_bytes(), 1.)
            }
        })
    }

    fn extent(&self, _: usize) -> [f64; 2] {
        [0.9, -0.3]
    }
}

fn widget(body: Body) -> Widget {
    Widget {
        size: [100., 20.],
        rotation: 0,
        background: Vec::new(),
        border: Vec::new(),
        border_width: 1.,
        border_style: BorderStyle::Solid,
        outline: Outline::Rectangle,
        font_size: 10.,
        color: vec![1., 0., 0.],
        align: Align::Left,
        body,
    }
}

fn made(widget: &Widget) -> Appearance {
    widget
        .appearance(&mut Simple)
        .expect("排版")
        .expect("有內容")
}

/// 每一行的基線位置、字級與文字。中文以字碼表示。
fn shown(widget: &Widget) -> Vec<([f64; 2], f64, String)> {
    let content = String::from_utf8(made(widget).content).expect("ASCII");
    let mut output = Vec::new();
    let (mut origin, mut size) = ([0.; 2], 0.);
    for line in content.lines() {
        let parts: Vec<_> = line.split(' ').collect();
        let number = |text: &str| text.parse::<f64>().expect("數字");
        match parts.as_slice() {
            [x, y, "Td"] => origin = [number(x), number(y)],
            [_, points, "Tf"] => size = number(points),
            [text, "Tj"] => {
                let digits = text.trim_matches(['<', '>']);
                let bytes = (0..digits.len()).step_by(2);
                let text = bytes
                    .map(|at| u8::from_str_radix(&digits[at..at + 2], 16).expect("十六進位"))
                    .map(char::from)
                    .collect();
                output.push((origin, size, text));
            }
            _ => {}
        }
    }
    output
}

fn texts(widget: &Widget) -> Vec<String> {
    shown(widget).into_iter().map(|(.., text)| text).collect()
}

#[test]
fn a_line_is_centred_vertically_and_aligned() {
    let mut field = widget(Body::Line("AB\r\nC\tD\u{7}".to_owned()));
    // 上下緣為 0.9 與 -0.3，行高 12，基線在中線下方 3。
    for (align, x) in [(Align::Left, 2.), (Align::Center, 35.), (Align::Right, 68.)] {
        field.align = align;
        assert_eq!(shown(&field), [([x, 7.], 10., "AB C D".to_owned())]);
    }
    // 放不下時由左緣開始。
    field.body = Body::Line("A".repeat(50));
    assert_eq!(shown(&field)[0].0, [2., 7.]);
    // 自動字級同時受高度與寬度限制。
    field.font_size = 0.;
    assert!((shown(&field)[0].1 - 4.).abs() < 1e-9);
    field.body = Body::Line("AB".to_owned());
    assert!((shown(&field)[0].1 - 14.).abs() < 1e-9);
}

#[test]
fn paragraphs_wrap_between_words_and_ideographs() {
    let wide = |text: &str| -> String {
        let units = text.encode_utf16().flat_map(u16::to_be_bytes);
        units.map(char::from).collect()
    };
    let mut field = widget(Body::Paragraphs(
        "aaa bbb-ccc dddddddddd\rx\n\ny".to_owned(),
    ));
    // 每行十個拉丁字母。
    field.size = [54., 200.];
    let expected = ["aaa bbb-", "ccc", "dddddddddd", "x", "y"];
    assert_eq!(texts(&field), expected);
    let lines = shown(&field);
    // 段落之間的空行保留一行的高度。
    let gaps: Vec<_> = lines
        .windows(2)
        .map(|pair| pair[0].0[1] - pair[1].0[1])
        .collect();
    assert!(
        gaps.iter()
            .zip([12., 12., 12., 24.])
            .all(|(a, b)| (a - b).abs() < 1e-6)
    );
    // 比一行長的字由中間斷開，標點不在行首，括號不在行尾。
    field.body = Body::Paragraphs("a".repeat(25));
    assert_eq!(
        texts(&field).iter().map(String::len).collect::<Vec<_>>(),
        [10, 10, 5]
    );
    field.body = Body::Paragraphs("一二三四五，六七八「九".to_owned());
    assert_eq!(texts(&field), ["一二三四", "五，六七八", "「九"].map(wide));
    // 自動字級由 12 縮小到放得下。
    field.font_size = 0.;
    field.size = [54., 30.];
    let sizes: Vec<_> = shown(&field).iter().map(|(_, size, _)| *size).collect();
    assert!(
        sizes.iter().all(|size| (size - 8.).abs() < 1e-9),
        "{sizes:?}"
    );
    // 看不見的部分不輸出。
    field.font_size = 10.;
    field.body = Body::Paragraphs("a\n".repeat(60_000));
    assert!(shown(&field).len() < 5);
}

#[test]
fn comb_cells_hold_one_character_each() {
    let mut field = widget(Body::Comb("AB中DEF".to_owned(), 5));
    field.border = vec![0.];
    let lines = shown(&field);
    let origins: Vec<_> = lines.iter().map(|(origin, ..)| origin[0]).collect();
    assert_eq!(origins, [7.5, 27.5, 45., 67.5, 87.5]);
    let content = String::from_utf8(made(&field).content).expect("ASCII");
    assert_eq!(content.matches(" l\n").count(), 4, "格線");
    field.align = Align::Right;
    field.body = Body::Comb("A".to_owned(), 5);
    assert!((shown(&field)[0].0[0] - 87.5).abs() < 1e-9);
}

#[test]
fn lists_highlight_the_selection() {
    let items = ["one", "two", "three", "four"].map(|text| (text.to_owned(), text == "two"));
    let mut field = widget(Body::Options(items.to_vec()));
    field.size = [100., 30.];
    // 只列出看得見的選項。
    assert_eq!(texts(&field), ["one", "two", "three"]);
    let content = String::from_utf8(made(&field).content).expect("ASCII");
    assert!(
        content.contains(&format!("{SELECTED}\n1 5 98 12 re\nf")),
        "{content}"
    );
    assert_eq!(content.matches(SELECTED).count(), 1);
}

#[test]
fn decorations_follow_the_border_style() {
    let content = |change: &dyn Fn(&mut Widget)| {
        let mut field = widget(Body::Empty);
        (field.border, field.background) = (vec![0.2], vec![0., 0., 1.]);
        change(&mut field);
        let made = field.appearance(&mut Simple).expect("排版");
        made.map(|made| String::from_utf8(made.content).expect("ASCII"))
    };
    let solid = content(&|_| {}).expect("有內容");
    assert!(solid.contains("0 0 1 rg\n0 0 100 20 re\nf"), "{solid}");
    assert!(solid.contains("0.2 G\n1 w\n0.5 0.5 99 19 re\nS"), "{solid}");
    let dashed = content(&|field| field.border_style = BorderStyle::Dashed(vec![3., 1.5]));
    assert!(dashed.is_some_and(|text| text.contains("[3 1.5] 0 d")));
    let underline = content(&|field| field.border_style = BorderStyle::Underline);
    assert!(underline.is_some_and(|text| text.contains("0 0.5 m\n100 0.5 l\nS")));
    for (style, shades) in [
        (BorderStyle::Beveled, ["\n1 g", "0.5 g"]),
        (BorderStyle::Inset, ["0.5 g", "0.75 g"]),
    ] {
        let text = content(&|field| field.border_style = style.clone()).expect("有內容");
        assert!(shades.iter().all(|shade| text.contains(shade)), "{text}");
    }
    let round = content(&|field| field.outline = Outline::Ellipse).expect("有內容");
    assert_eq!(round.matches(" c\n").count(), 8);
    // 沒有顏色或寬度就沒有邊框，什麼都沒有時不產生外觀。
    assert_eq!(
        content(&|field| {
            field.border.clear();
            field.background.clear();
        }),
        None
    );
    let thin = content(&|field| field.border_width = 0.).expect("底色");
    assert!(!thin.contains(" w\n"));
}

#[test]
fn rotation_swaps_the_box() {
    for (rotation, bbox, matrix) in [
        (0, [0., 0., 100., 20.], [1., 0., 0., 1., 0., 0.]),
        (90, [0., 0., 20., 100.], [0., 1., -1., 0., 100., 0.]),
        (-180, [0., 0., 100., 20.], [-1., 0., 0., -1., 100., 20.]),
        (630, [0., 0., 20., 100.], [0., -1., 1., 0., 0., 20.]),
        (45, [0., 0., 100., 20.], [1., 0., 0., 1., 0., 0.]),
    ] {
        let mut field = widget(Body::Line("A".to_owned()));
        field.rotation = rotation;
        let made = made(&field);
        assert_eq!((made.bbox, made.matrix), (bbox, matrix), "{rotation}");
    }
}

#[test]
fn marks_and_fonts_are_listed_once() {
    for mark in [
        Mark::Check,
        Mark::Circle,
        Mark::Cross,
        Mark::Diamond,
        Mark::Square,
        Mark::Star,
    ] {
        assert_eq!(Mark::from_code(mark.code().into()), Some(mark));
        let made = made(&widget(Body::Mark(mark)));
        assert_eq!(made.fonts, [Resource::Dingbats]);
    }
    // 不同字型的部分分開輸出，無法表示的字計入略過的字數。
    let mixed = widget(Body::Line("A中B?C".to_owned()));
    let made = made(&mixed);
    assert_eq!(made.fonts, [Resource::Face(0), Resource::Face(1)]);
    assert_eq!(made.skipped, 1);
    assert_eq!(texts(&mixed), ["A", "N-", "BC"]);
    // 邊框占滿欄位時沒有內容的空間。
    let mut solid = widget(Body::Line("A".to_owned()));
    solid.border_width = 10.;
    assert_eq!(solid.appearance(&mut Simple).expect("排版"), None);
}
