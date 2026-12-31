//! 由版面模型寫成 Markdown，逐字核對。

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crate::convert::Prepared;
use crate::model::{
    Block, Cell, Figure, Label, ListItem, Marker, PageLayout, Paragraph, Placement, Rect, Row, Run,
    RunKind, Separator, Table, VMerge,
};
use crate::output::{Picture, PictureFormat};
use crate::output::{markdown_pictures, write_markdown};

fn run(text: &str) -> Run {
    Run {
        text: text.into(),
        size: 12.,
        ..Run::default()
    }
}

fn bold(text: &str) -> Run {
    Run {
        bold: true,
        ..run(text)
    }
}

fn italic(text: &str) -> Run {
    Run {
        italic: true,
        ..run(text)
    }
}

fn strike(text: &str) -> Run {
    Run {
        strike: true,
        ..run(text)
    }
}

fn linked(text: &str, link: &str) -> Run {
    Run {
        link: Some(Arc::from(link)),
        underline: true,
        ..run(text)
    }
}

fn tab() -> Run {
    Run {
        kind: RunKind::Tab(Some(100.)),
        ..Run::default()
    }
}

fn figure(picture: Option<usize>, y: f32) -> Figure {
    Figure {
        bbox: Rect::new(50., y, 100., y + 30.),
        picture,
        ..Figure::default()
    }
}

fn paragraph(runs: Vec<Run>) -> Paragraph {
    Paragraph {
        runs,
        size: 12.,
        lines: 1,
        ..Paragraph::default()
    }
}

fn item(list: usize, marker: Marker, text: &str) -> Block {
    Block::Paragraph(Paragraph {
        list: Some(ListItem {
            list,
            marker,
            chars: 1,
            text_x: None,
        }),
        ..paragraph(vec![run(text)])
    })
}

fn number(value: u32, suffix: char) -> Marker {
    Marker::Number { value, suffix }
}

fn heading(level: u8, runs: Vec<Run>) -> Block {
    Block::Paragraph(Paragraph {
        heading: Some(level),
        ..paragraph(runs)
    })
}

fn cell(texts: &[&str]) -> Cell {
    Cell {
        col_span: 1,
        paragraphs: texts.iter().map(|t| paragraph(vec![run(t)])).collect(),
        ..Cell::default()
    }
}

fn table(columns: usize, header_rows: usize, rows: Vec<Vec<Cell>>) -> Table {
    Table {
        col_widths: vec![50.; columns],
        header_rows,
        rows: rows
            .into_iter()
            .map(|cells| Row { height: 10., cells })
            .collect(),
        ..Table::default()
    }
}

fn picture(format: PictureFormat) -> Picture {
    Picture {
        format,
        data: vec![1, 2, 3],
    }
}

fn prepared(pages: Vec<PageLayout>) -> Prepared {
    Prepared {
        pages,
        body_size: 12.,
        pictures: vec![
            picture(PictureFormat::Png),
            picture(PictureFormat::Jpeg),
            picture(PictureFormat::Png),
        ],
        warnings: Vec::new(),
    }
}

fn page(blocks: Vec<Block>) -> PageLayout {
    PageLayout {
        blocks,
        ..PageLayout::default()
    }
}

fn write(document: &Prepared) -> String {
    let cancel = AtomicBool::new(false);
    let output = write_markdown(document, Vec::new(), "文 (1)%.files", &cancel).expect("Markdown");
    String::from_utf8(output).expect("UTF-8")
}

fn blocks(blocks: Vec<Block>) -> String {
    write(&prepared(vec![page(blocks)]))
}

/// 一段文字，不含結尾的換行。
fn line(runs: Vec<Run>) -> String {
    let mut text = blocks(vec![Block::Paragraph(paragraph(runs))]);
    assert!(text.is_empty() || text.pop() == Some('\n'), "以換行結束");
    text
}

#[test]
fn bold_moves_punctuation_out_or_falls_back_to_tags() {
    for (runs, expected) in [
        (vec![bold("重點："), run("文字")], "**重點**：文字"),
        (vec![bold("重點："), run(" 文字")], "**重點：** 文字"),
        (vec![bold("重點：")], "**重點：**"),
        (vec![run("甲"), bold("「乙」"), run("丙")], "甲「**乙**」丙"),
        (vec![bold("「甲」："), run("乙")], "**「甲」**：乙"),
        (
            vec![run("甲"), bold("5€"), run("乙")],
            "甲<strong>5€</strong>乙",
        ),
        (
            vec![run("甲"), bold("："), run("乙")],
            "甲<strong>：</strong>乙",
        ),
        (vec![run("a"), bold(" b "), run("c")], "a **b** c"),
        (vec![bold("a"), run(" "), bold("b")], "**a b**"),
        (vec![italic("斜體。"), run("後")], "*斜體*。後"),
        (vec![strike("刪除。"), run("後")], "~~刪除~~。後"),
        (
            vec![run("前"), strike("5€"), run("後")],
            "前<del>5€</del>後",
        ),
        // 相連的星號會合成一組，後者改用標籤。
        (vec![bold("粗"), italic("斜")], "**粗**<em>斜</em>"),
        (
            vec![Run {
                italic: true,
                ..bold("粗斜")
            }],
            "***粗斜***",
        ),
        (
            vec![Run {
                strike: true,
                ..bold("甲")
            }],
            "~~**甲**~~",
        ),
        (
            vec![
                run("前"),
                Run {
                    strike: true,
                    ..bold("甲")
                },
            ],
            "前<del>**甲**</del>",
        ),
    ] {
        assert_eq!(line(runs), expected);
    }
}

#[test]
fn underline_and_scripts_use_tags_and_other_styles_are_dropped() {
    let raised = |raise| Run { raise, ..run("2") };
    assert_eq!(
        line(vec![run("x"), raised(4.), run("y"), raised(-2.)]),
        "x<sup>2</sup>y<sub>2</sub>"
    );
    let underlined = |text: &str| Run {
        underline: true,
        ..bold(text)
    };
    assert_eq!(line(vec![run("甲"), underlined("乙")]), "甲<u>**乙**</u>");
    let blank = Run {
        underline: true,
        ..run("\u{3000}\u{3000}")
    };
    assert_eq!(
        line(vec![run("姓名"), blank]),
        "姓名<u>\u{3000}\u{3000}</u>",
        "填空欄"
    );
    let colored = Run {
        color: [255, 0, 0],
        shade: Some([1, 2, 3]),
        font: "Other".into(),
        size: 30.,
        ..run("b")
    };
    assert_eq!(line(vec![run("a"), colored]), "ab");
}

#[test]
fn text_is_escaped_only_where_it_would_be_misread() {
    for (text, expected) in [
        ("# a", r"\# a"),
        ("#a", "#a"),
        ("- a", r"\- a"),
        ("-a", "-a"),
        ("+ a", r"\+ a"),
        ("* a", r"\* a"),
        ("> a", r"\> a"),
        ("a > b - c + d # e", "a > b - c + d # e"),
        ("2026. 年", r"2026\. 年"),
        ("1) a", r"1\) a"),
        ("1.5 倍", "1.5 倍"),
        ("---", r"\---"),
        ("***", r"\***"),
        ("___", r"\___"),
        ("~~~ a", r"\~~~ a"),
        ("必填*", "必填*"),
        ("*a*", r"\*a\*"),
        ("a * b * c", "a * b * c"),
        ("snake_case_name", "snake_case_name"),
        ("_a_", r"\_a\_"),
        ("姓名____ 電話____", "姓名____ 電話____"),
        ("5~10、20~30", r"5\~10、20\~30"),
        ("a`b", "a`b"),
        ("`a`", r"\`a\`"),
        ("[1] a", "[1] a"),
        ("[a](b)", r"\[a](b)"),
        ("[a]: b", r"\[a]: b"),
        ("a < b", "a < b"),
        ("<b>", r"\<b>"),
        ("a & b &copy; &#35; AT&T;", r"a & b \&copy; \&#35; AT\&T;"),
        ("a | b", "a | b"),
        (r"C:\temp\*", r"C:\temp\\*"),
        ("    a", "a"),
        // 控制字元不會中斷輸出，也不會切開段落。
        ("a\nb\tc\u{0}\u{1b}\u{ffff}d\u{2028}e", "a b cd e"),
    ] {
        assert_eq!(line(vec![run(text)]), expected);
    }
    assert_eq!(line(vec![run("a*b"), bold("c")]), r"a\*b**c**");
    assert_eq!(line(vec![run("a\\"), bold("c")]), r"a\\**c**");
    // cmark-gfm 判斷星號兩側時會跳過波浪號。
    assert_eq!(
        line(vec![strike("a"), bold("#")]),
        "~~a~~<strong>#</strong>"
    );
    assert_eq!(line(vec![run("_a"), bold("- _")]), r"\_a- **\_**");
    assert_eq!(line(vec![run("<1@e.com>")]), r"\<1@e.com>");
}

#[test]
fn links_accept_only_web_and_mail_addresses() {
    for (runs, expected) in [
        (
            vec![linked("a", "https://e.com/?a=1&b=2")],
            "[a](https://e.com/?a=1&b=2)",
        ),
        (vec![linked("a", "MAILTO:a@e.com")], "[a](MAILTO:a@e.com)"),
        (vec![linked("a", "javascript:alert(1)")], "<u>a</u>"),
        (vec![linked("a", "file:///c:/a")], "<u>a</u>"),
        (
            vec![linked("a", "https://e.com/a_(b)")],
            "[a](https://e.com/a_(b))",
        ),
        (
            vec![linked("a", "https://e.com/a)b")],
            r"[a](https://e.com/a\)b)",
        ),
        (
            vec![linked("a", "https://e.com/a b<c>|\\\"&copy;%20中")],
            "[a](https://e.com/a%20b%3Cc%3E%7C%5C%22&amp;copy;%20中)",
        ),
        (
            vec![linked("[a]", "https://e.com")],
            r"[\[a\]](https://e.com)",
        ),
        (
            vec![run("!"), linked("a", "https://e.com")],
            r"\![a](https://e.com)",
        ),
        (
            vec![run("a"), linked(" b ", "https://e.com"), run("c")],
            "a [b](https://e.com) c",
        ),
        (
            vec![
                linked("a", "https://e.com"),
                Run {
                    underline: false,
                    link: Some(Arc::from("https://e.com")),
                    ..bold("b")
                },
            ],
            "[a**b**](https://e.com)",
        ),
    ] {
        assert_eq!(line(runs), expected);
    }
}

#[test]
fn headings_lists_and_separators_keep_their_text_and_numbers() {
    let text = blocks(vec![
        heading(1, vec![bold("章"), run(" #")]),
        heading(3, vec![bold("節")]),
        item(0, number(3, '.'), "丙"),
        item(0, number(4, '.'), "- 丁"),
        // 相鄰的清單不可接成一個。
        item(1, number(1, '.'), "甲"),
        item(1, number(2, '.'), "乙"),
        item(2, number(1, ')'), "一"),
        item(2, number(2, ')'), "[ ] 二"),
        item(3, Marker::Bullet('•'), "點"),
        item(3, Marker::Bullet('•'), "2. 點"),
        Block::Separator(Separator {
            ruling: crate::model::Ruling::horizontal(0., 0., 1.),
            space_before: 0.,
        }),
        item(4, number(1, '、'), "頓"),
        item(4, number(2, '、'), "號"),
        item(5, Marker::Bullet('✓'), "勾"),
        item(5, Marker::Bullet('✓'), "選"),
    ]);
    assert_eq!(
        text,
        "# 章 \\#\n\n### 節\n\n3. 丙\n4. \\- 丁\n\n<!-- -->\n\n1. 甲\n2. 乙\n\n1) 一\n2) \\[ ] 二\n\n\
         - 點\n- 2\\. 點\n\n***\n\n1、頓\n\n2、號\n\n✓ 勾\n\n✓ 選\n"
    );
}

#[test]
fn tabs_become_visible_gaps_except_after_a_marker() {
    assert_eq!(
        line(vec![run("姓名"), tab(), bold("電話"), tab()]),
        "姓名\u{3000}\u{3000}**電話**"
    );
    assert_eq!(
        line(vec![run("(一)"), tab(), run("甲"), tab(), run("乙")]),
        "(一) 甲\u{3000}\u{3000}乙"
    );
    assert_eq!(line(vec![tab(), run("甲")]), "甲");
}

#[test]
fn plain_tables_use_pipes_and_never_invent_a_header() {
    let mut marked = cell(&["a|b"]);
    marked.paragraphs[0].runs[0].bold = true;
    let rows = vec![
        vec![marked, cell(&["*x*"])],
        vec![cell(&[]), cell(&["- c\\"])],
    ];
    let mut value = table(2, 0, rows);
    let text = blocks(vec![Block::Table(value.clone())]);
    assert_eq!(
        text,
        "|  |  |\n| --- | --- |\n| **a\\|b** | \\*x\\* |\n|  | - c\\ |\n"
    );
    value.header_rows = 1;
    assert_eq!(
        blocks(vec![Block::Table(value)]),
        "| a\\|b | \\*x\\* |\n| --- | --- |\n|  | - c\\ |\n"
    );
}

#[test]
fn other_tables_use_html_with_spans_and_no_blank_lines() {
    let wide = Cell {
        col_span: 2,
        ..cell(&["<甲> & *乙*"])
    };
    let tall = |vmerge| Cell {
        vmerge,
        ..cell(if vmerge == VMerge::Restart {
            &["丙"]
        } else {
            &[]
        })
    };
    let mut rich = cell(&["一", " ", "二"]);
    rich.paragraphs[0].runs = vec![bold("一"), linked("網", "https://e.com/?a&b")];
    let shown = Run {
        kind: RunKind::Figure(Box::new(figure(Some(1), 0.))),
        ..Run::default()
    };
    rich.paragraphs[2].runs.push(shown);
    let rows = vec![
        vec![wide, cell(&["欄"])],
        vec![tall(VMerge::Restart), cell(&["1"]), rich],
        vec![tall(VMerge::Continue), cell(&["2"]), cell(&[])],
        vec![tall(VMerge::Restart), cell(&["3"]), cell(&[])],
        vec![tall(VMerge::Continue), cell(&["4"]), cell(&[])],
    ];
    let mut value = table(3, 0, rows);
    let text = blocks(vec![Block::Table(value.clone())]);
    assert_eq!(
        text,
        "<table>\n\
         <tr><td colspan=\"2\">&lt;甲&gt; &amp; *乙*</td><td>欄</td></tr>\n\
         <tr><td rowspan=\"2\">丙</td><td>1</td><td><strong>一</strong>\
         <a href=\"https://e.com/?a&amp;b\">網</a><br>二\
         <img src=\"文%20%281%29%25.files/image-001.jpg\" alt=\"image-001\" width=\"67\"></td></tr>\n\
         <tr><td>2</td><td></td></tr>\n\
         <tr><td rowspan=\"2\">丙</td><td>3</td><td></td></tr>\n\
         <tr><td>4</td><td></td></tr>\n\
         </table>\n"
    );
    value.header_rows = 1;
    let text = blocks(vec![Block::Table(value)]);
    assert!(
        text.starts_with("<table>\n<thead>\n<tr><th colspan=\"2\">"),
        "{text}"
    );
    assert!(
        text.contains("</thead>\n<tbody>\n<tr><td rowspan")
            && text.ends_with("</tbody>\n</table>\n")
    );
}

/// 行內圖片依每次出現的寬度顯示，自成一段的圖片維持 Markdown 語法。
#[test]
fn inline_pictures_carry_their_width() {
    let sized = |width: f32| Run {
        kind: RunKind::Figure(Box::new(Figure {
            bbox: Rect::new(50., 0., 50. + width, 9.),
            ..figure(Some(1), 0.)
        })),
        ..Run::default()
    };
    let img = |width: &str| {
        format!(
            "<img src=\"文%20%281%29%25.files/image-001.jpg\" alt=\"image-001\" width=\"{width}\">"
        )
    };
    let alone = "![image-001](文%20%281%29%25.files/image-001.jpg)";
    let link = "https://e.com/";
    for (runs, expected) in [
        (vec![sized(12.), run("文字")], format!("{}文字", img("16"))),
        // 同一張圖以不同尺寸出現。72 pt 為 96 像素，極小的圖至少 1 像素。
        (
            vec![run("甲"), sized(72.), run("乙"), sized(0.1)],
            format!("甲{}乙{}", img("96"), img("1")),
        ),
        (
            vec![sized(10.), sized(11.)],
            [img("13"), img("15")].concat(),
        ),
        (
            vec![bold("甲"), sized(12.), bold("乙")],
            format!("**甲**{}**乙**", img("16")),
        ),
        (
            vec![linked("甲", link), sized(12.), linked("乙", link)],
            format!("[甲]({link}){}[乙]({link})", img("16")),
        ),
        // 圖片前的符號不會與標籤合成別的語法。
        (
            vec![run("a\\"), sized(12.), run("!"), sized(12.), run("[x]")],
            format!("a\\\\{0}!{0}[x]", img("16")),
        ),
        (vec![sized(12.)], alone.to_owned()),
        (vec![sized(12.), run(" ")], alone.to_owned()),
    ] {
        assert_eq!(line(runs), expected);
    }
    let mut first = item(0, Marker::Bullet('•'), "一");
    let Block::Paragraph(p) = &mut first else {
        panic!("清單");
    };
    p.runs.insert(0, sized(12.));
    let only = Block::Paragraph(Paragraph {
        runs: vec![sized(12.)],
        ..p.clone()
    });
    let title = heading(2, vec![sized(24.), run("標題")]);
    assert_eq!(
        blocks(vec![title, first, only]),
        format!(
            "## {}標題\n\n- {}一\n- {}\n",
            img("32"),
            img("16"),
            img("16")
        )
    );
}

/// 頁首、頁尾與頁碼不輸出，只有它們使用的圖片也不存檔。
#[test]
fn pages_follow_each_other_without_headers_or_footers() {
    let note = |text: &str| vec![paragraph(vec![run(text)])];
    let first = PageLayout {
        header: vec![paragraph(vec![Run {
            kind: RunKind::Figure(Box::new(figure(Some(0), 0.))),
            ..Run::default()
        }])],
        footer: note("頁尾"),
        ..page(vec![Block::Paragraph(paragraph(vec![run("跨頁的段落")]))])
    };
    let second = PageLayout {
        continues: true,
        header: note("頁首"),
        ..page(vec![Block::Paragraph(paragraph(vec![run("下一段")]))])
    };
    let document = prepared(vec![first, page(Vec::new()), second]);
    assert_eq!(write(&document), "跨頁的段落\n\n下一段\n");
    assert!(markdown_pictures(&document).is_empty());
    assert_eq!(write(&prepared(vec![page(Vec::new())])), "");
}

#[test]
fn fixed_content_goes_between_the_nearest_blocks() {
    let at = |text: &str, baselines: [f32; 2]| {
        Block::Paragraph(Paragraph {
            lines: 5,
            baselines,
            line_height: Some(12.),
            ..paragraph(vec![run(text)])
        })
    };
    let label = |text: &str| Label {
        bbox: Rect::default(),
        angle: 0.,
        runs: vec![run(text)],
    };
    let side = Figure {
        blocks: vec![
            Block::Paragraph(paragraph(vec![run("側欄一")])),
            Block::Paragraph(paragraph(vec![run("1. 側欄二")])),
        ],
        placement: Placement::Front,
        ..figure(None, 170.)
    };
    let chart = Figure {
        labels: vec![label("Q1"), label("Q2")],
        placement: Placement::Beside,
        ..figure(Some(2), 101.)
    };
    let mut document = prepared(vec![PageLayout {
        floats: vec![side, chart, figure(Some(1), 0.), figure(Some(2), 900.)],
        ..page(vec![
            at("甲", [20., 70.]),
            at("乙", [110., 160.]),
            at("丙", [200., 250.]),
        ])
    }]);
    let path = |name: &str| format!("![{}](文%20%281%29%25.files/{name})", &name[..9]);
    let (jpg, png) = (path("image-001.jpg"), path("image-002.png"));
    assert_eq!(
        write(&document),
        format!(
            "{jpg}\n\n甲\n\n{png}\n\nQ1\u{3000}\u{3000}Q2\n\n乙\n\n側欄一\n\n1\\. 側欄二\n\n丙\n\n{png}\n"
        )
    );
    let names: Vec<_> = markdown_pictures(&document)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(
        names,
        ["image-001.jpg", "image-002.png"],
        "相同圖片只存一份"
    );
    // 沒有圖片可畫時仍保留文字；引用不存在的圖片則是錯誤。
    document.pages[0].floats[1].picture = None;
    assert!(write(&document).contains("Q1\u{3000}\u{3000}Q2"));
    document.pages[0].floats[1].picture = Some(9);
    let cancel = AtomicBool::new(false);
    assert!(write_markdown(&document, Vec::new(), "", &cancel).is_err());
}
