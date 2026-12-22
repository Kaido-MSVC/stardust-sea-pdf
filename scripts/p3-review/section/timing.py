"""交錯比較候選幾何的計時。各版本輪流執行，並要求輸出及工作量一致。

版本為 base（正式樹）、unsealed（停用後續輪次局部封口）及 select（以比較取代 NaN 處理的
區間乘法）。輸入固定為實檔事件，需設定 P3_PDF_FIXTURES。第一個參數是輪數。
"""

from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import os
import random
import re
import statistics
import subprocess
import sys
import tempfile

from probe_build import build, root, src

ROUNDS = int(sys.argv[1]) if len(sys.argv) > 1 else 5
LAYERS = ["stroke", "scene", "offset_probe", "union", "green", "section"]
MUL = """        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for left in [self.lo, self.hi] {
            for right in [rhs.lo, rhs.hi] {
                lo = lo.min(left * right);
                hi = hi.max(left * right);
            }
        }
"""
SELECT = """        let min = |a: f64, b: f64| if a < b { a } else { b };
        let max = |a: f64, b: f64| if a > b { a } else { b };
        let [a, b] = [self.lo * rhs.lo, self.lo * rhs.hi];
        let [c, d] = [self.hi * rhs.lo, self.hi * rhs.hi];
        let lo = min(min(a, b), min(c, d));
        let hi = max(max(a, b), max(c, d));
"""
TEST = """
    #[test]
    fn timing_cases() {
        let cancel = AtomicBool::new(false);
        let inputs = ordered_real_inputs();
        for (file, events) in [(1, &[268][..]), (3, &[1, 13]), (5, &[0])] {
            let data = std::fs::read(&inputs[file]).unwrap();
            let mut doc = PdfDocument::open(&data, Limits::default(), &cancel).unwrap();
            let pool = doc.resolver.pool();
            let scene = doc.read_scene(0).unwrap();
            for &index in events {
                replay::green_event(&scene, index, settings(1191, 1684), &pool, &cancel);
            }
        }
    }
"""


def embed(text, old, new):
    if text.count(old) != 1:
        raise RuntimeError(old)
    return text.replace(old, new)


def variant(select, unsealed):
    read = lambda path: path.read_text(encoding="utf8")  # noqa: E731
    files, path = [src / "render/mod.rs"], src / "render"
    for name in LAYERS:
        path = path / name
        files.append(path.with_suffix(".rs"))
    text = read(files[-1])
    if unsealed:
        text = embed(text, "if self.passes > 1\n", "if false\n")
    for name, file in reversed(list(zip(LAYERS, files[:-1], strict=True))):
        text = embed(read(file), f"mod {name};", f"mod {name} {{\n{text}\n}}")
    interval = read(src / "render/interval.rs")
    if select:
        interval = embed(interval, MUL, SELECT)
    text = embed(text, "mod interval;", "mod interval {\n" + interval + "\n}")
    doc = read(src / "document.rs")
    mark = "    fn ordered_real_inputs()"
    doc = embed(doc, mark, TEST + mark).replace(
        "../tests/fixtures/", (src.parent / "tests/fixtures").as_posix() + "/"
    )
    lib = embed(read(src / "lib.rs"), "mod render;", "mod render {\n" + text + "\n}")
    return embed(lib, "pub mod document;", "pub mod document {\n" + doc + "\n}")


VARIANTS = {
    "base": (False, False),
    "unsealed": (False, True),
    "select": (True, False),
}
ROW = re.compile(
    r"section gid=(\d+) dim=\S+ result=(\w+)\S* used=(\d+) phases=\[([\d, ]+)\].*?us=(\d+)"
)
env = {k: v for k, v in os.environ.items() if not k.startswith("P3_SECTION")}
env["P3_SECTION"] = "standalone"
samples, work = {}, {}
with tempfile.TemporaryDirectory(dir=root / "target") as tmp:
    # 編譯可平行，計時則必須一次只跑一個版本。
    with ThreadPoolExecutor(len(VARIANTS)) as workers:
        jobs = [
            workers.submit(build, variant(*flags), Path(tmp) / f"{name}.exe")
            for name, flags in VARIANTS.items()
        ]
        for job in jobs:
            job.result()
    order = list(VARIANTS)
    rng = random.Random(59)  # noqa: S311
    for turn in range(ROUNDS + 1):
        rng.shuffle(order)
        for name in order:
            done = subprocess.run(  # noqa: S603
                [Path(tmp) / f"{name}.exe", "timing_cases", "--nocapture"],
                cwd=root,
                env=env,
                timeout=120,
                capture_output=True,
                check=False,
            )
            log = (done.stdout + done.stderr).decode()
            rows = ROW.findall(log)
            if len(rows) != 4 or "1 passed;" not in log:
                raise RuntimeError(log[-2000:])
            for gid, result, used, phases, us in rows:
                key = (gid, name)
                if work.setdefault(key, (result, used, phases)) != (
                    result,
                    used,
                    phases,
                ):
                    raise RuntimeError(f"{key} 工作量不固定")
                if turn:  # 第一輪只用來暖機
                    samples.setdefault(key, []).append(int(us))
for gid in ("41", "1", "59", "5290"):
    if work[gid, "base"] != work[gid, "select"]:
        raise RuntimeError("乘法寫法改變了工作量")
print("gid,variant,result,work,build_refine,min_us,median_us,max_us")
for (gid, name), values in sorted(
    samples.items(), key=lambda kv: (int(kv[0][0]), kv[0][1])
):
    result, used, phases = work[gid, name]
    parts = [int(v) for v in phases.split(",")]
    print(
        gid,
        name,
        result,
        used,
        parts[0] + parts[1],
        min(values),
        int(statistics.median(values)),
        max(values),
        sep=",",
    )
