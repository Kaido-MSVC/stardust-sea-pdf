"""測試版截面事件分類。額外計數不併入時間樣本或幾何預算。"""

import csv
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from probe_build import build, root, src

folder = Path(__file__).parent
baseline = Path(sys.argv[1]).resolve()
layers = [
    "render",
    "stroke",
    "scene",
    "offset_probe",
    "union",
    "green",
    "section",
    "sweep",
]
files = [src / "lib.rs", src / "render/mod.rs"]
path = src / "render"
for name in layers[1:]:
    path = path / name
    files.append(path.with_suffix(".rs"))
source = files[-1].read_text(encoding="utf8")
marks = {
    "continuations": "let role = row.hits[i].open.map(|(_, right)| (y, right));",
    "heap_shifts": "heap[i] = heap[child];",
    "heap_writes": "heap[i] = root;",
    "heap_rebuild_slots": "self.meter.push(CUT, &mut row.expiry, i, self.pool)?;",
    "heap_children": "later = later.min(self.edges[row.hits[child].id].end[1]);",
    "watch_checks": "if j == i || j == i + 1 {",
    "continuation_pairs": "let other = self.edges[row.hits[j].id];",
    "radix_moves": "scratch[*index] = e;",
    "active_visits": "let end = self.edges[hit.id].end[1];",
    "active_moves": "row.hits[n] = hit;",
    "insert_moves": "hits[k] = hits[k - 1];",
    "pair_checks": "let left = hits[i - 1].id;",
    "rechecks": "let a = self.edges[left];",
    "local_checks": "self.meter.pay(SORT, 3)?;",
    "slabs": "if !self.stable(row, old_len, y, top)? {",
    "fallback": "return self.slab(row, y, top, 0);",
    "root_attempts": "let f = a / (a - b);",
    "splits": "self.slab(row, y0, y, depth + 1)?;",
    "flushes": "let edge = self.edges[row.hits[i].id];",
    "integrals": "let [a, b] = ends;",
    "ramp_cells": "let origin = coord(x)?;",
}
for i, mark in enumerate(marks.values()):
    if source.count(mark) != 1:
        raise RuntimeError(mark)
    source = source.replace(mark, f"self.meter.probes[{i}]+=1;" + mark)
for name, file in reversed(list(zip(layers, files[:-1], strict=True))):
    outer = file.read_text(encoding="utf8")
    if name == "sweep":
        outer = outer.replace(
            "counts: [usize; 7],", f"counts: [usize; 7], probes: [usize;{len(marks)}],"
        )
        outer = outer.replace(
            "counts: [0; 7],", f"counts: [0; 7], probes: [0;{len(marks)}],"
        )
        outer = outer.replace(
            "let used = t.meter.initial - t.meter.left;",
            'println!("probes={:?}",t.meter.probes);let used = t.meter.initial - t.meter.left;',
        )
    entry = f"mod {name};"
    if outer.count(entry) != 1:
        raise RuntimeError(entry)
    source = outer.replace(entry, f"mod {name} {{\n" + source + "\n}")
with tempfile.TemporaryDirectory(dir=root / "target") as work:
    exe = Path(work) / "profile.exe"
    build(source, exe)
    env = dict(os.environ, P3_SECTION="standalone", P3_SECTION_OUT=work)
    env.pop("P3_SECTION_CASES", None)
    env.pop("P3_EXPOSED", None)
    log = subprocess.check_output(  # noqa: S603
        [exe, "real_green_events", "--ignored", "--nocapture", "--test-threads=1"],
        cwd=root,
        env=env,
        timeout=240,
    ).decode()
    costs = {
        (r["gid"], r["w"]): r["S"]
        for r in csv.DictReader((folder / "bounded-cost.csv").read_text().splitlines())
    }
    out = csv.writer(sys.stdout, lineterminator="\n")
    out.writerow(["gid", "w", *marks, "reused"])
    probes = re.findall(r"probes=\[([\d, ]+)\]", log)
    events = re.findall(
        r"section gid=(\d+) dim=(\d+)x\d+ result=Ok\(\d+\) used=(\d+)", log
    )
    for values, (gid, w, cost) in zip(probes, events, strict=True):
        name = f"{gid}-{w}.a8"
        if (
            cost != costs.pop((gid, w))
            or (Path(work) / name).read_bytes() != (baseline / name).read_bytes()
        ):
            raise RuntimeError(name)
        counts = dict(zip(marks, map(int, values.split(",")), strict=True))
        out.writerow(
            [gid, w, *counts.values(), counts["pair_checks"] - counts["rechecks"]]
        )
    if costs:
        raise RuntimeError("缺少事件")
