//! 常見產生器的合法寫法與無歧義的小瑕疵。頁面為 16×16 pt，每點一像素。
use super::*;
use crate::content::Event;
use crate::{Error, Mapping, Result};

type Text = (String, Mapping, f64);

fn object(text: &str) -> Vec<u8> {
    text.as_bytes().to_vec()
}

fn show(content: &str, extra: &str, objects: &[Vec<u8>]) -> Vec<[u8; 4]> {
    let bytes = resourced(content, 16., extra, objects);
    opened(&bytes, 16, PRODUCT, &AtomicBool::new(false), |_| {}).expect("渲染")
}

/// 解析第一頁，取出每個字的文字、對照來源與字寬。
fn texts(content: &str, extra: &str, objects: &[Vec<u8>]) -> Result<Vec<Text>> {
    let bytes = resourced(content, 16., extra, objects);
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&bytes, Parsing::default(), &cancel).expect("PDF");
    let scene = doc.read_scene(0).map_err(|failure| failure.code)?;
    let texts = scene.events.iter().filter_map(|event| match event {
        Event::Text(text) => {
            let cluster = &text.cluster;
            Some((
                cluster.text.clone(),
                cluster.mapping.clone(),
                cluster.advance_pt,
            ))
        }
        _ => None,
    });
    Ok(texts.collect())
}

/// 使用 `/X0` 表單，字型 `/G` 為物件 9。
fn with_font(objects: &[&str]) -> Vec<Vec<u8>> {
    let form = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 16 16] /Resources << /Font << /G 9 0 R >> >>",
        b"BT /G 8 Tf 1 1 Td <00010001> Tj ET",
    );
    let mut all = vec![form];
    all.extend(objects.iter().map(|text| object(text)));
    all
}

#[test]
fn graphics_state_accepts_names_and_indirect_numbers() {
    let objects = [object(".25"), object("[[2 11 0 R] 0]"), object("[4 0 R]")];
    let page = show(
        "/S gs 0 0 16 16 re f",
        "/ExtGState << /S << /Type /ExtGState /Name /R7 /OPM 1 /ca 8 0 R /D 9 0 R >> >>",
        &[&objects[..], &[object("1")]].concat(),
    );
    assert_eq!(page[0], [0, 0, 0, 64]);
    // 無效的項目只略過該項。
    for state in ["/Nome /R7", "/ca /R7", "/D [10 0 R 0]", "/D [[[1]] 0]"] {
        let extra = format!("/ExtGState << /S << {state} /LW 2 >> >>");
        let warning = warned(&resourced("/S gs", 16., &extra, &objects));
        assert!(warning.contains("圖形狀態"), "{state}：{warning}");
    }
}

#[test]
fn composite_font_fields_may_be_indirect() {
    let direct = with_font(&[
        "<< /Subtype /Type0 /BaseFont /T /Encoding /Identity-H /DescendantFonts [ << /Subtype \
         /CIDFontType2 /DW 900 /W [1 [1000]] /FontDescriptor << /FontFile2 7 0 R >> >> ] >>",
    ]);
    let indirect = with_font(&[
        "<< /Subtype 10 0 R /BaseFont 11 0 R /Encoding 12 0 R /DescendantFonts 13 0 R >>",
        "/Type0",
        "/T",
        "/Identity-H",
        "[14 0 R]",
        "<< /Subtype /CIDFontType2 /DW 15 0 R /W 16 0 R /FontDescriptor 18 0 R >>",
        "900",
        "[1 17 0 R]",
        "[19 0 R]",
        "<< /FontFile2 7 0 R >>",
        "1000",
    ]);
    let page = show("/X0 Do", "", &direct);
    assert!(page.iter().any(|pixel| pixel[3] > 0), "應有字形");
    assert_eq!(page, show("/X0 Do", "", &indirect));
}

#[test]
fn simple_font_fields_may_be_indirect() {
    let font = "<< /Subtype /Type1 /BaseFont 10 0 R /Encoding 11 0 R /FirstChar 12 0 R \
        /LastChar 13 0 R /Widths 14 0 R /FontDescriptor 16 0 R >>";
    let read = |widths: &str, encoding: &str| {
        let objects = with_font(&[
            font,
            "/CMMI10",
            encoding,
            "0",
            "1",
            widths,
            "250",
            "<< /FontName 10 0 R /Flags 17 0 R /Ascent 15 0 R >>",
            "4",
            "/A",
        ]);
        texts("/X0 Do", "", &objects)
    };
    let encoding = "<< /Type /Encoding /Differences [12 0 R 18 0 R /B] >>";
    let known = |text: &str, width: f64| (text.to_owned(), Mapping::Encoding, width);
    let [a, b] = [known("A", 4.), known("B", 2.)];
    let expected = vec![a.clone(), b.clone(), a, b];
    assert_eq!(read("[500 15 0 R]", encoding), Ok(expected));
    // 字寬個數不足時，已有的仍可使用。
    let [a, b] = [known("A", 4.), known("B", 0.)];
    let expected = vec![a.clone(), b.clone(), a, b];
    assert_eq!(read("[500]", encoding), Ok(expected));
    // 指向字典或自我參照的字寬無法使用，文字仍須保留。
    for widths in ["[500 16 0 R]", "[500 [250]]", "14 0 R"] {
        let found = read(widths, encoding).expect("頁面");
        assert_eq!(found.len(), 4, "{widths}");
    }
}

#[test]
fn repeated_entries_must_agree() {
    let state = |entries: &str| {
        let extra = format!("/ExtGState << /S << {entries} >> >>");
        let bytes = resourced("/S gs", 16., &extra, &[object("1")]);
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&bytes, Parsing::default(), &cancel).map_err(|e| e.code)?;
        doc.read_scene(0).map(|_| ()).map_err(|e| e.code)
    };
    for entries in [
        "/ca 8 0 R /ca 8 0 R",
        "/LW 0.5 /LW .5",
        "/D [[1 2] 0] /D [[1 2] 0]",
        "/BG << /A (x) /B null >> /BG << /B null /A (x) >>",
    ] {
        assert_eq!(state(entries), Ok(()), "{entries}");
    }
    for entries in [
        "/ca 8 0 R /ca 7 0 R",
        "/ca 1 /ca 8 0 R",
        "/LW 1 /LW 2",
        "/D [[1 2] 0] /D [[1] 0]",
        "/BG << /A 1 >> /BG << /B 1 >>",
    ] {
        assert_eq!(state(entries), Err(Error::Malformed), "{entries}");
    }
}

#[test]
fn unpaired_surrogates_only_drop_their_own_mapping() {
    let read = |mapping: &str| {
        let mut objects = with_font(&[
            "<< /Subtype /Type1 /BaseFont /T /ToUnicode 10 0 R /FirstChar 0 /LastChar 1 \
             /Widths [500 250] /Encoding << /Differences [0 /A /B] >> >>",
        ]);
        let cmap = format!(
            "1 begincodespacerange <00> <FF> endcodespacerange 3 beginbfchar <00> <0058> <01> \
             <0059> {mapping} endbfchar"
        );
        objects.push(stream("", cmap.as_bytes()));
        texts("/X0 Do", "", &objects).map(|texts| texts[..2].to_vec())
    };
    let mapped = |text: &str, width| (text.to_owned(), Mapping::ToUnicode, width);
    let x = mapped("X", 4.);
    // 後寫的無效對照取代先前的對照，該字碼改由編碼決定。
    let b = ("B".to_owned(), Mapping::Encoding, 2.);
    assert_eq!(read("<01> <D800>"), Ok(vec![x.clone(), b.clone()]));
    assert_eq!(read("<01> <0041DC00>"), Ok(vec![x.clone(), b]));
    assert_eq!(read("<DF> <D800>"), Ok(vec![x, mapped("Y", 2.)]));
    // 對照表損壞時，保留損壞處之前的對照。
    assert_eq!(
        read("<DF> <D8>"),
        Ok(vec![mapped("X", 4.), mapped("Y", 2.)])
    );
}
