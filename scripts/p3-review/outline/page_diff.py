"""比較字形修正前後的整頁輸出，確認變化只落在需要指令的字形範圍內。

範圍取新舊輪廓外框的聯集，舊輪廓由 glyph_check 的解析器獨立取得。

用法：python page_diff.py <輪廓匯出目錄> <舊輸出> <新輸出> <寬> <高>
輸出目錄內為 file-N-page-N.rgba。需先設定 P3_PDF_FIXTURES。
"""

from hashlib import sha256
from pathlib import Path
import sys

import numpy as np

sys.path.insert(0, str(Path(__file__).parents[1] / "section"))
import glyph_check  # noqa: E402
import source_check as base  # noqa: E402

EXTRA = r"""
    #[test]
    fn glyph_boxes() {
        use crate::content::{Event, PathSegment};
        use std::hash::{DefaultHasher, Hash, Hasher};
        let cancel = AtomicBool::new(false);
        for (file, path) in ordered_real_inputs().iter().enumerate() {
            let data = std::fs::read(path).unwrap();
            let mut doc = PdfDocument::open(&data, Limits::default(), &cancel).unwrap();
            for page in 0..doc.pages().len() {
                let scene = doc.read_scene(page).unwrap();
                let view = scene.geometry.visible;
                println!("page {file} {page} {:?} {view:?}", scene.geometry.rotation);
                for event in &scene.events {
                    let Event::Text(text) = event else { continue };
                    let Some(outline) = &text.outline else { continue };
                    let mut state = DefaultHasher::new();
                    format!("{:?}", outline.segments()).as_bytes().hash(&mut state);
                    let mut area = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
                    for segment in outline.segments() {
                        let points = match *segment {
                            PathSegment::Move(p) | PathSegment::Line(p) => vec![p],
                            PathSegment::Cubic(p) => p.to_vec(),
                            _ => continue,
                        };
                        for p in points {
                            let [x, y] = text.glyph_transform.point(p).unwrap();
                            area = [area[0].min(x), area[1].min(y), area[2].max(x), area[3].max(y)];
                        }
                    }
                    println!("glyph {:016x} {} {:?} {:?}", state.finish(), text.mode, area, text.glyph_transform.0);
                }
            }
        }
    }
"""


def main():
    outlines, old, new = map(Path, sys.argv[1:4])
    width, height = map(int, sys.argv[4:])
    relies, boxes = {}, {}
    for path in outlines.glob("*.txt"):
        found = glyph_check.tables(path.with_suffix(".ttf").read_bytes())
        for line in path.read_text(encoding="utf8").splitlines():
            gid, flag, _, digest, _ = line.split(" ", 4)
            relies[digest] = relies.get(digest, False) or flag == "true"
            if flag == "true":
                # 舊輸出的筆畫未經定位，可能超出新輪廓的外框。
                points = [p[:2] for c in glyph_check.raw(found, int(gid)) for p in c]
                boxes.setdefault(digest, []).extend(points)
    pages, view = {}, None
    for line in base.run("glyph_boxes", {}, EXTRA).splitlines():
        words = line.replace("[", "").replace("]", "").replace(",", "").split()
        if "page" in words[:4] and "R0" in words:
            at = words.index("page")
            view = list(map(float, words[at + 4 : at + 8]))
            key = f"file-{words[at + 1]}-page-{words[at + 2]}"
            mask, count = pages.setdefault(
                key, (np.zeros((height, width), dtype=bool), [0, 0])
            )
        elif words[:1] == ["glyph"]:
            count[0] += 1
            if not relies[words[1]]:
                continue
            count[1] += 1
            left, low, right, top = map(float, words[3:7])
            if left > right:
                # 空白字形沒有輪廓。
                continue
            a, b, c, d, e, f = map(float, words[7:13])
            for x, y in boxes[words[1]]:
                x, y = a * x + c * y + e, b * x + d * y + f
                left, low, right, top = (
                    min(left, x),
                    min(low, y),
                    max(right, x),
                    max(top, y),
                )
            # 模式 2 的描邊半寬不超過字高的四分之一。另留兩像素涵蓋反鋸齒。
            pad = (top - low) / 4 if words[2] == "2" else 0
            sx, sy = width / (view[2] - view[0]), height / (view[3] - view[1])
            x0, x1 = (left - pad - view[0]) * sx - 2, (right + pad - view[0]) * sx + 3
            y0, y1 = (view[3] - top - pad) * sy - 2, (view[3] - low + pad) * sy + 3
            mask[
                max(int(y0), 0) : max(int(y1), 0), max(int(x0), 0) : max(int(x1), 0)
            ] = True
    print(
        "page,width,height,glyphs,instructed,changed,outside,max_delta,old_sha256,new_sha256"
    )
    failed = len(pages) == 0
    for key, (mask, count) in sorted(pages.items()):
        raw = [(folder / f"{key}.rgba").read_bytes() for folder in (old, new)]
        before, after = (
            np.frombuffer(data, dtype=np.uint8).reshape(height, width, 4).astype(int)
            for data in raw
        )
        delta = np.abs(before - after).max(axis=2)
        outside = int(np.count_nonzero((delta > 0) & ~mask))
        failed |= outside > 0
        print(
            f"{key},{width},{height},{count[0]},{count[1]},{int(np.count_nonzero(delta))},{outside},"
            f"{int(delta.max())},{','.join(sha256(data).hexdigest() for data in raw)}"
        )
    sys.exit(failed)


if __name__ == "__main__":
    main()
