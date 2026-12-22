//! 帶原始數值來源的填色、裁切與描邊。契約見 ADR-017 第 6 節。
use super::*;

type Rendered = crate::Result<(Vec<u8>, usize)>;

fn pixels(
    page: crate::Result<replay::Canvas>,
    pool: &std::rc::Rc<crate::buffers::BufferPool>,
    cancel: &AtomicBool,
) -> Rendered {
    let page = page?;
    let mut output = Vec::new();
    let rechecks = page.rechecks;
    page.rows(pool, cancel, |row| {
        output.extend_from_slice(row);
        Ok(())
    })?;
    Ok((output, rechecks))
}

/// 同一份內容分別走帶來源與 binary64 流程。
fn both(content: &str, rotation: usize, dims: [usize; 2]) -> [Rendered; 2] {
    let bytes = pdf(content, rotation);
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("PDF");
    let pool = doc.resolver.pool();
    let input = RenderScene::read(&mut doc, 0).expect("數值來源");
    let live = pool.usage().live;
    let limits = settings(dims[0], dims[1]);
    let traced = pixels(certified(&input, limits, &pool, &cancel), &pool, &cancel);
    let plain = replay::page_with_failure(input.parts().0, limits, &pool, &cancel);
    let plain = pixels(plain.map_err(|failure| failure.code), &pool, &cancel);
    assert_eq!(pool.usage().live, live, "暫存須全部歸還");
    [traced, plain]
}

/// 裁切頁左下角像素的 A8。頁面可見範圍是 `[1, 3]`，輸出 2×2。
fn corner(result: &Rendered) -> crate::Result<u8> {
    match result {
        Ok((bytes, _)) => Ok(bytes[11]),
        Err(error) => Err(*error),
    }
}

#[test]
fn straight_edges_follow_the_original_decimals() {
    // 直角三角形面積是高的一半。最後一個案例在 binary64 會變成 1。
    for (height, alpha, wrong) in [
        ("1", 128, 128),
        ("0.99999999999999998", 127, 128),
        ("0.9999", 127, 127),
    ] {
        let content = format!("1 0 0 1 1 1 cm 0 0 m 1 0 l 0 {height} l h f");
        let [traced, plain] = both(&content, 0, [2, 2]);
        assert_eq!(corner(&traced), Ok(alpha), "{height}");
        assert_eq!(corner(&plain), Ok(wrong), "{height}");
        // 等於或貼近半階者必須經過精確重算。
        assert_eq!(traced.expect("完整頁面").1, usize::from(height != "0.9999"));
    }
}

#[test]
fn curved_edges_recheck_single_pixels_or_reject() {
    // 曲線下方面積 0.6a，加上底部矩形 h。a = 0.5、h = 0.2 時恰為半階。
    let shape = |height: &str| {
        // 大幅平移使 binary64 座標的偏差超過曲線積分的寬度。
        format!(
            "1 0 0 1 100001 100001 cm 1 0 0 1 -100000 -100000 cm \
             0 0 m 0 {height} l 0 .7 1 .7 1 {height} c 1 0 l h f"
        )
    };
    for (height, alpha) in [("0.2001", 128), ("0.1999", 127), ("0.2000001", 128)] {
        let [traced, plain] = both(&shape(height), 0, [2, 2]);
        // 控制點固定為 0.7，面積是 0.4h + 0.42。
        let expected = if height.starts_with("0.1") {
            127
        } else {
            alpha
        };
        assert_eq!(corner(&traced), Ok(expected), "{height}");
        assert_eq!(corner(&plain), Ok(expected), "{height}");
    }
    // 與半階的差距小於 binary64 座標偏差，只能靠單格精確座標判定。
    for (height, alpha) in [("0.200000000001", 128), ("0.199999999999", 127)] {
        let [traced, _] = both(&shape(height), 0, [2, 2]);
        assert_eq!(corner(&traced), Ok(alpha), "{height}");
        assert_eq!(traced.expect("完整頁面").1, 1, "{height}");
    }
    // 恰在半階的曲線無法由區間證明，必須拒絕，不得交付任一側。
    let [traced, _] = both(&shape("0.2"), 0, [2, 2]);
    assert!(
        traced.is_err(),
        "{:?} {:?}",
        corner(&traced),
        traced.as_ref().map(|t| t.1)
    );
}

#[test]
fn clips_rotation_and_transforms_match_the_binary_flow() {
    let shapes = [
        // 一般路徑裁切曲線填色。
        "1.1 1.2 m 2.9 1.1 l 2.2 2.9 l h W n 1 1.3 m 1.4 3.3 2.7 .9 3 2.6 c 3 1 l h f",
        // 裁切堆疊、還原與奇偶填色。
        "q 1.2 1.2 1.5 1.5 re W n q 1.1 1.1 m 2.8 1.3 l 1.9 2.8 l h W* n \
         .9 .1 -.2 .8 .3 .4 cm 1 1 m 2.3 1.1 l 2.2 2.4 l 1.1 2.2 l h \
         1.3 1.3 m 1.8 1.4 l 1.7 1.9 l h f* Q .5 g 1.3 2 1.1 .5 re f Q",
        // 裁切在 binary64 下為空。
        "1 1 0 1 re W n 1 1 m 3 1 l 2 3 l h f",
        // 自交輪廓。
        "1.1 1.1 m 2.9 2.7 l 2.8 1.2 l 1.2 2.9 l h f",
    ];
    let mut complete = 0;
    for content in shapes {
        for rotation in [0, 90, 180, 270] {
            for dims in [[2, 2], [31, 17], [97, 128]] {
                let [traced, plain] = both(content, rotation, dims);
                // 部分裁切堆疊在兩種流程都會用完額度，結果必須一致。
                match (traced, plain) {
                    (Ok((traced, _)), Ok((plain, _))) => {
                        assert_eq!(traced, plain, "{rotation} {dims:?} {content}");
                        complete += 1;
                    }
                    (traced, plain) => {
                        assert_eq!(traced.err(), plain.err(), "{rotation} {dims:?} {content}");
                    }
                }
            }
        }
    }
    assert!(complete >= 44, "{complete}/48");
}

/// 斜接矩形描邊的獨立真值。座標單位是 1/2000 點，全程使用整數。
fn mitered_alpha([x, y]: [i128; 2], [width, height]: [i128; 2]) -> u8 {
    // 1.3 1.4 1.1 0.9 re，線寬 0.31。可見範圍左下角是 (1, 1)，邊長 2 點。
    let half = 310;
    let (left, right, bottom, top) = (600, 2_800, 800, 2_600);
    let overlap = |low: i128, high: i128, cell: i128, count: i128| {
        ((high * count).min((cell + 1) * 4_000) - (low * count).max(cell * 4_000)).max(0)
    };
    let area = |inset: i128| {
        overlap(left + inset, right - inset, x, width)
            * overlap(4_000 - top + inset, 4_000 - bottom - inset, y, height)
    };
    let covered = area(-half) - area(half);
    let whole = 4_000_i128 * 4_000;
    u8::try_from((covered * 510 + whole) / (2 * whole)).expect("A8")
}

#[test]
fn mitered_rectangles_match_integer_areas() {
    for dims in [[1, 1], [2, 2], [7, 5], [40, 33], [128, 128], [301, 199]] {
        let [traced, _] = both(".31 w 1.3 1.4 1.1 .9 re S", 0, dims);
        let (traced, _) = traced.expect("帶來源流程");
        let size = dims.map(|n| i128::try_from(n).expect("尺寸"));
        let mut pixels = traced.chunks_exact(4);
        for y in 0..size[1] {
            for x in 0..size[0] {
                let actual = pixels.next().expect("像素")[3];
                assert_eq!(actual, mitered_alpha([x, y], size), "{dims:?} {x} {y}");
            }
        }
    }
}

#[test]
fn closed_rectangles_keep_every_join() {
    // 左上像素的面積恰為 0.3，A8 是 76.5 進位後的 77。binary64 座標會低一階。
    let [traced, plain] = both(".3 w 1.3 1.4 1.1 .9 re S", 0, [2, 2]);
    assert_eq!((traced.unwrap().0[3], plain.unwrap().0[3]), (77, 76));

    let mut compared = 0;
    for join in ["0 j", "1 j", "2 j", "0 j 1.2 M"] {
        for shape in [
            "1.3 1.4 1.1 .9 re S",
            "1.3 1.4 m 1.3 2.5 l 2.7 2.5 l 2.7 1.4 l h S",
            // 內框已被線寬填滿。
            "1.7 1.6 .1 .15 re S",
            // 非等比縮放、鏡射及四分之一轉。
            "2 0 0 -.5 0 4 cm .7 2.6 .5 1.5 re S",
            "0 1.5 -1 0 4 0 cm .9 1.2 .7 1.3 re S",
        ] {
            let content = format!(".31 w {join} {shape}");
            for rotation in [0, 90] {
                for dims in [[2, 2], [40, 33], [128, 128]] {
                    let [traced, plain] = both(&content, rotation, dims);
                    let (traced, _) = traced.unwrap_or_else(|e| panic!("{content} {e:?}"));
                    // 舊流程有時會先用完額度，此時沒有可比對的結果。
                    let Ok((plain, _)) = plain else {
                        continue;
                    };
                    compared += 1;
                    // binary64 座標在半階附近可能差一階，不能當作真值。
                    let changed = traced.iter().zip(&plain).filter(|(a, b)| a != b);
                    let (mut count, mut worst) = (0, 0);
                    for (a, b) in changed {
                        count += 1;
                        worst = worst.max(a.abs_diff(*b));
                    }
                    assert!(
                        worst <= 1 && count * 50 <= traced.len(),
                        "{rotation} {dims:?} {content} {count} {worst}"
                    );
                }
            }
        }
    }
    assert!(compared >= 90, "{compared}/120");
}

#[test]
fn unproven_strokes_are_rejected() {
    for content in [
        "1 1 m 3 3 l S",
        "1.2 1.2 1 1 re [.2] 0 d S",
        "1.2 1.2 m 2.8 1.2 l 2.8 2.8 l S",
        "1.2 1.2 m 1.2 2.8 2.8 2.8 2.8 1.2 c h S",
        ".9 .1 -.1 .9 0 0 cm 1.5 1.5 1 1 re S",
        // 線寬恰好等於矩形寬度時，無法由區間確定有沒有內框。
        ".5 w 1.5 1.5 .5 1 re S",
    ] {
        let [traced, _] = both(content, 0, [16, 16]);
        assert_eq!(traced.err(), Some(Error::Unsupported), "{content}");
    }
}

#[test]
fn numeric_sources_share_the_document_pool() {
    // 每個長實數都來自內容串流，讀完後只保留運算圖。
    let long = "1 1 .49999999999999999 1 re f ".repeat(200);
    let bytes = pdf(&long, 0);
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("PDF");
    let pool = doc.resolver.pool();
    let before = pool.usage().live;
    let input = RenderScene::read(&mut doc, 0).expect("數值來源");
    let [_, _, _, charged, _] = input.parts().1.expect("運算圖").usage();
    assert!(charged > 0 && pool.usage().live >= before + charged);
    drop(input);
    assert_eq!(pool.usage().live, before);

    // 池的額度逐步縮小。帶來源流程只能完整輸出或回報額度不足，
    // 不得改用 binary64，且一般讀取所需的額度必須較少。
    let limit = settings(2, 2);
    let (mut complete, mut only_scene) = (0, 0);
    for shift in 0..12 {
        let limits = Limits {
            buffers: (1 << 20) >> shift,
            ..Limits::default()
        };
        let Ok(mut doc) = PdfDocument::open(&bytes, limits, &cancel) else {
            continue;
        };
        let pool = doc.resolver.pool();
        let traced = match RenderScene::read(&mut doc, 0) {
            Ok(input) => certified(&input, limit, &pool, &cancel).map(|_| ()),
            Err(error) => Err(error.code),
        };
        match traced {
            Ok(()) => complete += 1,
            Err(error) => {
                assert_eq!(error, Error::Limit);
                only_scene += usize::from(doc.read_scene(0).is_ok());
            }
        }
        assert_eq!(pool.usage().live, 0);
    }
    assert!(complete > 0 && only_scene > 0, "{complete} {only_scene}");
}

#[test]
fn text_and_path_clips_combine_with_sources() {
    let objects = [
        "<< /Subtype /Type0 /BaseFont /Synthetic /Encoding /Identity-H /DescendantFonts [6 0 R] >>"
            .to_owned(),
        "<< /Subtype /CIDFontType2 /CIDToGIDMap /Identity /FontDescriptor << /FontFile2 7 0 R >> >>"
            .to_owned(),
        font_stream(include_bytes!("../../../tests/fixtures/p3-font/test.ttf"), ""),
    ];
    // 字形三角形佔左下角像素一半，矩形裁切再留下左側或整格。
    for (clip, alpha) in [("1 1 1 1", 128), ("1 1 2 2", 128), ("2 1 1 1", 0)] {
        let content = format!(
            "{clip} re W n BT /F 10 Tf 7 Tr 1 0 0 1 1 1 Tm <0001> Tj ET 1 0 0 rg 1 1 2 2 re f"
        );
        let bytes = pdf_with_resources(&content, 0, "/Font << /F 5 0 R >>", &objects);
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("PDF");
        let pool = doc.resolver.pool();
        let input = RenderScene::read(&mut doc, 0).expect("文字裁切");
        let page = certified(&input, settings(2, 2), &pool, &cancel);
        let result = pixels(page, &pool, &cancel);
        assert_eq!(corner(&result), Ok(alpha), "{clip}");
    }
}

#[test]
fn pictures_are_refused_without_a_proof() {
    let content = "q 2 0 0 2 1 1 cm BI /W 2 /H 2 /BPC 8 /CS /RGB ID R000G000BWWW EI Q";
    let [traced, plain] = both(content, 0, [2, 2]);
    assert_eq!(corner(&traced), Err(Error::Unsupported));
    assert!(plain.is_ok());
}

#[test]
fn overlapping_outlines_follow_the_fill_rule() {
    let bow = "1 1 m 2 2 l 2 1 l 1 2 l h";
    let hump = "1 1 m 1 2 2 2 2 1 c h";
    let twice = format!("{hump} {hump}");
    let mirrored = format!("{hump} 2 1 m 2 2 1 2 1 1 c h");
    for (path, nonzero, even_odd) in [
        // 同向重疊、反向重疊、三層巢狀。
        ("1 1 1 1 re 1 1 .5 1 re", 255, 128),
        ("1 1 1 1 re 1 1 m 1 2 l 1.5 2 l 1.5 1 l h", 128, 128),
        ("1 1 1 1 re 1 1 .5 1 re 1 1 .25 1 re", 255, 191),
        // 自交、共邊、重複曲線、反向曲線及零面積輪廓。
        (bow, 128, 128),
        ("1 1 .5 1 re 1.5 1 .5 1 re", 255, 255),
        (hump, 153, 153),
        (&twice, 153, 0),
        (&mirrored, 0, 0),
        ("1 1 m 1.2 1.2 1.7 1.7 2 2 c 1 1 l h", 0, 0),
    ] {
        for (operator, alpha) in [("f", nonzero), ("f*", even_odd)] {
            let [traced, _] = both(&format!("{path} {operator}"), 0, [2, 2]);
            assert_eq!(corner(&traced), Ok(alpha), "{path} {operator}");
        }
    }
    // 自交裁切與重疊填色在同一次掃描中逐層判定。
    let content = format!("{bow} W n 1 1 .5 1 re 1 1 .5 .5 re f");
    assert_eq!(corner(&both(&content, 0, [2, 2])[0]), Ok(64));
}
