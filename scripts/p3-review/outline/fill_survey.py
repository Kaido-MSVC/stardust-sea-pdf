"""以有界診斷額度盤點大尺寸下，單一填色事件的實際成本。

用法：python fill_survey.py > fill-survey.csv
需先設定 P3_PDF_FIXTURES。診斷額度為 2^24，只存在於測試；正式上限維持 196,608。
模式 2 事件的成本含描邊，不列入統計。
"""

from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import os
import re
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "section"))
import source_check as base  # noqa: E402

LIMIT = 196_608
PAGES = [(0, 0), (1, 0), (1, 1), (2, 0), (2, 1), (3, 0), (4, 0), (4, 1), (4, 2), (5, 0)]
SIZES = [(1191, 1684), (2048, 2048), (4096, 4096)]
EXTRA = r"""
    #[test]
    fn survey_fill_costs() {
        let word = |name: &str| std::env::var(name).unwrap().parse::<usize>().unwrap();
        let data = std::fs::read(&ordered_real_inputs()[word("T_FILE")]).unwrap();
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&data, Limits::default(), &cancel).unwrap();
        let pool = doc.resolver.pool();
        let input = RenderScene::read(&mut doc, word("T_PAGE")).unwrap();
        let mut chosen = settings(word("T_W"), word("T_H"));
        chosen.per_paint = 1 << 24;
        let last = input.parts().0.events.iter()
            .rposition(|e| matches!(e, crate::content::Event::Text(t) if t.outline.is_some() && t.mode != 3))
            .unwrap();
        replay::green_event(&input, last, chosen, &pool, &cancel);
    }
"""


def main():
    with tempfile.TemporaryDirectory() as tmp:
        exe = Path(tmp) / "engine.exe"
        base.compile_test(exe, EXTRA)

        def measure(job):
            (w, h), (file, page) = job
            env = {
                "T_FILE": str(file),
                "T_PAGE": str(page),
                "T_W": str(w),
                "T_H": str(h),
                "P3_EVENT_COSTS": "1",
                "P3_SECTION": "1",
            }
            done = subprocess.run(  # noqa: S603
                [exe, "survey_fill_costs", "--nocapture", "--test-threads=1"],
                cwd=base.root,
                capture_output=True,
                env={**os.environ, **env},
            )
            log = done.stdout.decode() + done.stderr.decode()
            costs = [int(v) for v in re.findall(r"stroked=false geometry=(\d+)", log)]
            total = re.search(r"cost=Charges \{(.*?)\}", log)
            total = sum(map(int, re.findall(r"\d+", total[1]))) if total else ""
            over = sorted(c for c in costs if c > LIMIT)
            state = (
                "ok"
                if done.returncode == 0
                else " ".join(log.split("panicked at")[-1].split()[:14]).replace(
                    ",", ";"
                )
            )
            return f"{file},{page},{w},{h},{len(costs)},{len(over)},{max(costs, default=0)},{total},{state}"

        with ThreadPoolExecutor(5) as pool:
            rows = list(
                pool.map(measure, [(s, p) for s in reversed(SIZES) for p in PAGES])
            )
    print("file,page,width,height,fills,over_limit,max_fill,page_total,result")
    for row in sorted(rows, key=lambda r: (int(r.split(",")[2]), r)):
        print(row)


if __name__ == "__main__":
    main()
