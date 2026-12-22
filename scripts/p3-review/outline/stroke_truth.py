"""以 page_truth.rs 獨立核對三個模式 2 文字事件在五種尺寸的描邊遮罩。

用法：python stroke_truth.py > stroke-truth.csv
需先設定 P3_PDF_FIXTURES。引擎遮罩只寫入暫存目錄。
"""

from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import os
import re
import shutil
import subprocess
import sys
import tempfile

import page_truth

CASES = [(1, 268), (3, 1), (5, 0)]
SIZES = [(128, 128), (512, 512), (1191, 1684), (2048, 2048), (4096, 4096)]
EXTRA = r"""
    #[test]
    fn dump_event_stroke() {
        let word = |name: &str| std::env::var(name).unwrap().parse::<usize>().unwrap();
        let (file, event, w, h) = (word("T_FILE"), word("T_EVENT"), word("T_W"), word("T_H"));
        let data = std::fs::read(&ordered_real_inputs()[file]).unwrap();
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&data, Limits::default(), &cancel).unwrap();
        let pool = doc.resolver.pool();
        let input = RenderScene::read(&mut doc, 0).unwrap();
        let mut chosen = settings(w, h);
        // 診斷額度只放寬填色，讓描邊之前的填色事件得以完成。
        chosen.per_paint = word("T_PAINT");
        let own = replay::render_scene(&input, settings(w, h), &pool, &cancel);
        println!("formal={}", own.map_or_else(|e| format!("{:?}@{}", e.code, e.event.unwrap_or(0)), |_| "ok".into()));
        replay::green_event(&input, event, chosen, &pool, &cancel);
        drop(input);
        assert_eq!(pool.usage().live, 0);
    }
"""


def main():
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        scene, exe, truth = (
            folder / "scene.txt",
            folder / "engine.exe",
            folder / "truth.exe",
        )
        text = page_truth.base.run("dump_page_events", {}, page_truth.EXTRA)
        scene.write_text(text, encoding="utf8")
        page_truth.base.compile_test(exe, EXTRA)
        page_truth.build(truth)

        def check(case):
            (file, event), (w, h) = case
            out = folder / f"{file}-{w}"
            out.mkdir()
            env = {"P3_SECTION": "1", "P3_SECTION_OUT": str(out)}
            env |= {
                "T_FILE": str(file),
                "T_EVENT": str(event),
                "T_W": str(w),
                "T_H": str(h),
                "T_PAINT": str(1 << 24),
            }
            done = subprocess.run(  # noqa: S603
                [exe, "dump_event_stroke", "--nocapture", "--test-threads=1"],
                cwd=page_truth.base.root,
                capture_output=True,
                env={**os.environ, **env},
            )
            log = (done.stdout + done.stderr).decode()
            formal = log.split("formal=")[1].split()[0]
            costs = [v for v in log.splitlines() if v.startswith("section dim=")]
            used = re.search(r"used=(\d+)", costs[-1])[1] if costs else ""
            if done.returncode:
                code = re.search(r"code: (\w+), event: Some\((\d+)\)", log)
                row = f"file-{file}-page-0,{event},{w},{h},,,,,"
                return 1, row, f"{used},{formal},{code[1]}@{code[2]}"
            (mask,) = out.glob("*-sb.txt")
            command = [
                truth,
                "stroke",
                scene,
                f"file-{file}-page-0",
                str(event),
                mask,
                str(w),
                str(h),
            ]
            done = subprocess.run(command, stdout=subprocess.PIPE, text=True)  # noqa: S603
            return done.returncode, done.stdout.strip(), f"{used},{formal},ok"

        # 大尺寸先做。兩個並行即可，避免記憶體過高。
        jobs = [(c, s) for s in reversed(SIZES) for c in CASES]
        with ThreadPoolExecutor(2) as pool:
            rows = list(pool.map(check, jobs))
    print(
        "page,event,width,height,ink,edge,wrong,extra,undecided,stroke_cost,formal_page,diagnostic"
    )
    for _, row, note in sorted(
        rows, key=lambda r: [r[1].split(",")[0], int(r[1].split(",")[2])]
    ):
        print(f"{row},{note}")
    sys.exit(any(code for code, *_ in rows))


if __name__ == "__main__":
    assert shutil.which("rustc")
    main()
