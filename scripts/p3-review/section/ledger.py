"""分析 ADR-010 子配額與四種試算，所有診斷事件仍由重放端捨棄。"""

import csv
from pathlib import Path
import re
import sys

if not __debug__:
    raise RuntimeError("驗證需要啟用 assert")

cost, solo, event = map(Path, sys.argv[1:])
fields = "segments paths lines peak_lines path_lines edge_moves build_us sort_us sweep_us".split()


def ledgers(path):
    text = path.read_text(encoding="utf8")
    records = re.findall(
        "ledger " + " ".join(name + r"=(\d+)" for name in fields), text
    )
    assert len(records) == 15
    return [list(map(int, line)) for line in records]


out = csv.writer(sys.stdout, lineterminator="\n")
out.writerow(
    [
        "gid",
        "w",
        *fields,
        "part",
        "per_path",
        "shared",
        "separate",
        "adaptive",
        "event_cap",
        "edges",
        "outline_floor",
        "scratch_floor",
        "doc_pool",
        "tier_preview",
    ]
)
seen = set()
for row, x, y in zip(
    csv.DictReader(cost.read_text().splitlines()),
    ledgers(solo),
    ledgers(event),
    strict=True,
):
    assert x[:6] == y[:6]
    vals = {k: int(v) for k, v in row.items()}
    gid, w, geometry, edges, total, stroke, fill = [
        vals[k] for k in ("gid", "w", "geometry", "max_edges", "event", "S", "F")
    ]
    assert (gid, w) not in seen
    seen.add((gid, w))
    seg, paths, lines, peak, path_lines, moves, build, sort, sweep = y
    assert (
        lines >= peak >= edges and lines >= path_lines and paths % vals["passes"] == 0
    )
    assert build + sort + sweep <= vals["event_us"]
    part = vals["B_left"] // 5
    per = part // 64
    assert vals["B_left"] == 196608 - fill
    assert vals["G_left"] + total <= 10**9
    # 新候選不產生三角形。每條弦至少一單位，僅用必要條件排除。
    shared = geometry <= 196608
    separate = stroke <= 196608 and fill <= 196608
    adaptive = geometry <= min(134217728, max(196608, 256 * edges))
    event_cap = geometry <= 134217728
    regular = w <= 2048
    work_cap, edge_cap = (1 << 24, 1 << 18) if regular else (1 << 25, 1 << 19)
    checks = [
        shared,
        separate,
        adaptive,
        event_cap,
        peak <= 4096,
        path_lines <= per,
        moves <= part,
        vals["event_peak_B"] <= 256 << 20,
        fill <= 196608
        and geometry <= work_cap
        and lines <= edge_cap
        and path_lines <= edge_cap // 4
        and paths // vals["passes"] <= 64
        and vals["passes"] <= 7
        and vals["event_peak_B"] <= 256 << 20,
    ]
    out.writerow([gid, w, *y, part, per, *map(int, checks)])
assert len(seen) == 15
