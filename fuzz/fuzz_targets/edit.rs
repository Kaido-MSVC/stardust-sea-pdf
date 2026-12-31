//! 依頁面清單組成新的 PDF。成功時必須能重新開啟，頁數相同，而且沒有指向不存在頁面的殘骸。
#![no_main]

use std::sync::atomic::AtomicBool;

use libfuzzer_sys::fuzz_target;
use stardust_sea_pdf_engine::document::PdfDocument;
use stardust_sea_pdf_engine::{
    Access, Assembler, EditError, EditWarning, Limits, Placement, Rotation,
};

const TURNS: [Rotation; 4] = [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270];

fn limits() -> Limits {
    Limits {
        stream: 1 << 20,
        expanded: 8 << 20,
        buffers: 16 << 20,
        ..Limits::default()
    }
}

/// 三頁的文件。`data` 以 0xFF 分隔成第 6 個起的物件，`mode` 決定 Catalog 引用哪些物件。
fn build(mode: u8, data: &[u8]) -> Vec<u8> {
    let entries = [
        "/Outlines 6 0 R",
        "/Names << /Dests 7 0 R /EmbeddedFiles 8 0 R >>",
        "/Dests 7 0 R",
        "/AcroForm 9 0 R",
        "/OCProperties 10 0 R",
        "/PageLabels 8 0 R /OutputIntents [8 0 R]",
        "/StructTreeRoot 10 0 R /AF [8 0 R]",
        "/ViewerPreferences 8 0 R /Metadata 10 0 R /Lang 8 0 R",
    ];
    let chosen = entries.iter().enumerate();
    let chosen = chosen.filter(|(bit, _)| mode >> bit & 1 == 1);
    let chosen: Vec<_> = chosen.map(|(_, text)| *text).collect();
    let mut objects: Vec<Vec<u8>> = [
        format!("<< /Type /Catalog /Pages 2 0 R {} >>", chosen.join(" ")).as_str(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /MediaBox [0 0 9 9] /Rotate 90 \
         /Resources << /Font << /F 10 0 R >> >> >>",
        "<< /Type /Page /Parent 2 0 R /Annots [11 0 R 12 0 R] /Contents 13 0 R >>",
        "<< /Type /Page /Parent 2 0 R /Annots [12 0 R 14 0 R] /Resources 10 0 R >>",
        "<< /Type /Page /Parent 2 0 R /Annots 15 0 R /AA 14 0 R >>",
    ]
    .iter()
    .map(|text| text.as_bytes().to_vec())
    .collect();
    let parts = data.split(|&byte| byte == 0xff).take(16);
    objects.extend(parts.map(<[u8]>::to_vec));
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut table = String::new();
    for (index, body) in objects.iter().enumerate() {
        table.push_str(&format!("{:010} 00000 n \n", pdf.len()));
        pdf.extend(format!("{} 0 obj\n", index + 1).bytes());
        pdf.extend(body);
        pdf.extend(b"\nendobj\n");
    }
    let (start, size) = (pdf.len(), objects.len() + 1);
    let tail = format!(
        "xref\n0 {size}\n0000000000 65535 f \n{table}trailer\n<< /Size {size} /Root 1 0 R \
         /Info 10 0 R >>\nstartxref\n{start}\n%%EOF\n"
    );
    pdf.extend(tail.bytes());
    pdf
}

/// 每一項是來源、頁碼與旋轉。沒有清單時原樣輸出一個來源。
fn edit(pdf: &[u8], plan: &[u8]) -> Option<(usize, Vec<u8>, Vec<EditWarning>)> {
    let cancel = AtomicBool::new(false);
    let open = || PdfDocument::open(pdf, limits(), &cancel).ok();
    let profile = open()?.profile().ok()?;
    let mut groups = [Vec::new(), Vec::new()];
    if plan.is_empty() {
        let pages = 0..profile.page_count();
        groups[0].extend(pages.map(|page| Placement {
            position: page,
            page,
            rotation: Rotation::R0,
        }));
    }
    for (position, &item) in plan.iter().enumerate() {
        groups[usize::from(item >> 7)].push(Placement {
            position,
            page: usize::from(item & 0x1f) % profile.page_count().max(1),
            rotation: TURNS[usize::from(item >> 5 & 3)],
        });
    }
    let count = groups.iter().map(Vec::len).sum();
    let used: Vec<_> = groups.iter().filter(|group| !group.is_empty()).collect();
    let profiles = vec![&profile; used.len()];
    let mut assembler = Assembler::new(Vec::new(), count, &profiles).ok()?;
    let mut warnings = Vec::new();
    for group in used {
        match assembler.add(open()?, group, |_| {}) {
            Ok(found) => warnings.extend(found),
            Err(EditError::Write(error)) => panic!("寫入記憶體不會失敗：{error}"),
            Err(EditError::IncompletePages | EditError::NoSuchPage(_)) => panic!("清單有效"),
            Err(_) => return None,
        }
    }
    Some((count, assembler.finish().expect("完成"), warnings))
}

fuzz_target!(|data: &[u8]| {
    // 其中一種方式直接讀取整份 PDF，並反向排列與重複。
    let (pdf, plan) = if data.starts_with(b"%PDF") {
        (data.to_vec(), &[0x81, 0x20, 0x00, 0x81][..])
    } else {
        let [mode, length, rest @ ..] = data else {
            return;
        };
        let (plan, rest) = rest.split_at(rest.len().min(usize::from(length % 8)));
        (build(*mode, rest), plan)
    };
    let Some((pages, output, _)) = edit(&pdf, plan) else {
        return;
    };
    let cancel = AtomicBool::new(false);
    let document = PdfDocument::open(&output, limits(), &cancel).expect("重新開啟");
    assert_eq!(document.access(), Access::Unencrypted);
    assert_eq!(document.pages().len(), pages, "頁數");
    // 再輸出一次時沒有東西需要移除，表示第一次沒有留下殘骸。
    let Some((_, _, warnings)) = edit(&output, &[]) else {
        return;
    };
    for warning in warnings {
        assert!(
            !matches!(
                warning,
                EditWarning::BookmarksRemoved { .. }
                    | EditWarning::LinksRemoved { .. }
                    | EditWarning::DestinationsRemoved { .. }
                    | EditWarning::FieldsRemoved { .. }
                    | EditWarning::FieldsRenamed { .. }
                    | EditWarning::ActionsRemoved { .. }
                    | EditWarning::SignaturesRemoved
                    | EditWarning::ScriptsRemoved
                    | EditWarning::MissingPages { .. }
            ),
            "{warning:?}"
        );
    }
});
