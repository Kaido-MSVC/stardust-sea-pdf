//! 測試共用的合成 PDF。

/// 依序編號為物件 1 起的文件，物件 1 是 Catalog。
pub(crate) fn assemble(bodies: &[Vec<u8>]) -> Vec<u8> {
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut table = Vec::new();
    for (index, body) in bodies.iter().enumerate() {
        table.push(format!("{:010} 00000 n \n", pdf.len()));
        pdf.extend(format!("{} 0 obj\n", index + 1).bytes());
        pdf.extend(body);
        pdf.extend(b"\nendobj\n");
    }
    let table = table.concat();
    let (start, size) = (pdf.len(), bodies.len() + 1);
    pdf.extend(
        format!(
            "xref\n0 {size}\n0000000000 65535 f \n{table}trailer\n\
             << /Size {size} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n"
        )
        .bytes(),
    );
    pdf
}

pub(crate) fn stream(entries: &str, data: &[u8]) -> Vec<u8> {
    let head = format!("<< {entries} /Length {} >>\nstream\n", data.len());
    [head.as_bytes(), data, b"\nendstream"].concat()
}
