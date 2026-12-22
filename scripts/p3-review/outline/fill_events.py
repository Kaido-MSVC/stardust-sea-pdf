"""逐項追蹤二十個曾超出填色額度的事件，列出輪廓規模與各階段成本。

用法：python fill_events.py > fill-events.csv
需先設定 P3_PDF_FIXTURES。基準為 fill-limit.csv。
"""

from pathlib import Path
import csv
import re
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "section"))
import source_check as base  # noqa: E402

PHASES = ["build", "refine", "sort", "cut", "union", "area", "output"]
EXTRA = r"""
    #[test]
    fn trace_fill_events() {
        use crate::content::{Event, PathSegment};
        let inputs = ordered_real_inputs();
        for (file, page, event) in CASES {
            let data = std::fs::read(&inputs[file]).unwrap();
            let cancel = AtomicBool::new(false);
            let mut doc = PdfDocument::open(&data, Limits::default(), &cancel).unwrap();
            let pool = doc.resolver.pool();
            let input = RenderScene::read(&mut doc, page).unwrap();
            let Event::Text(text) = &input.parts().0.events[event] else { panic!("文字事件") };
            let list = text.outline.as_ref().unwrap().segments();
            let count = |f: fn(&PathSegment) -> bool| list.iter().filter(|s| f(s)).count();
            println!("\ncase {file} {page} {event} mode={} contours={} lines={} curves={}", text.mode,
                count(|s| matches!(s, PathSegment::Move(_))), count(|s| matches!(s, PathSegment::Line(_))),
                count(|s| matches!(s, PathSegment::Cubic(_))));
            replay::green_event(&input, event, settings(1191, 1684), &pool, &cancel);
        }
    }
"""


def main():
    with (HERE / "fill-limit.csv").open(encoding="utf8") as f:
        cases = [
            tuple(int(r[k]) for k in ("file", "page", "event"))
            for r in csv.DictReader(f)
        ]
    env = {"P3_SECTION": "1", "P3_FILL_TRACE": "1"}
    text = base.run("trace_fill_events", env, EXTRA.replace("CASES", repr(cases)))
    print(
        "file,page,event,contours,lines,curves,path,passes,edges,"
        + ",".join(PHASES)
        + ",section_total,left,geometry_total,result"
    )
    failed = False
    for block in text.split("\ncase ")[1:]:
        file, page, event = block.split()[:3]
        shape = [
            re.search(rf"{k}=(\d+)", block)[1] for k in ("contours", "lines", "curves")
        ]
        # 引擎由頁首重播到指定事件，只取該事件的紀錄。
        block = block.split(f"target event={event}\n")[1]
        passes = re.findall(
            r"fill pass=(\d+) edges=(\d+) pending=(\d+) counts=\[(.*?)\] left=(\d+)",
            block,
        )
        done = f"event={event} size=1191x1684" in block
        spent = re.search(r"target geometry=(\d+)", block)
        failed |= not done
        if passes:
            number, edges, pending, counts, left = passes[-1]
            assert pending == "0"
            counts = [int(v) for v in counts.split(",")]
        else:
            number, edges, counts, left = 0, 0, [0] * 7, ""
        path = "section" if passes else "simple"
        total = int(spent[1]) if spent else ""
        row = [
            file,
            page,
            event,
            *shape,
            path,
            number,
            edges,
            *counts,
            sum(counts),
            left,
            total,
            "ok" if done else "failed",
        ]
        print(",".join(map(str, row)))
    sys.exit(failed)


if __name__ == "__main__":
    main()
