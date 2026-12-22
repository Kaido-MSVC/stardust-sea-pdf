"""從兩次獨立重放核對階段、合成及頁面成本。"""

import csv
import re
import sys
from pathlib import Path

if not __debug__:
    raise RuntimeError("驗證需要啟用 assert")


def read(file):
    log = Path(file).read_text(encoding="utf8")
    assert "test result: ok. 1 passed;" in log
    sections = re.findall(
        r"section gid=(\d+) dim=(\d+)x(\d+) result=Ok\((\d+)\) used=(\d+) phases=\[([\d, ]+)\] max_edges=(\d+) folds=(\d+) passes=(\d+) peak=(\d+) us=(\d+)",
        log,
    )
    assert len(sections) == 15
    return log, sections


solo, a = read(sys.argv[1])
event, b = read(sys.argv[2])
fills = re.findall(r"fill_apply=(\d+)", event)
events = re.findall(
    r"diag_event fill=(\d+) stroke=(\d+) geometry=(\d+) stroke_apply=(\d+) g_left=(\d+)",
    event,
)
passes = re.findall(
    r"pass=(\d+) edges=(\d+) pending=(\d+) widest=([\de.+-]+) work=(\d+)", event
)
assert passes == re.findall(
    r"pass=(\d+) edges=(\d+) pending=(\d+) widest=([\de.+-]+) work=(\d+)", solo
)
audit = re.findall(r"audit tag=(\w+) reads=(\d+) runs=(\d+)", event)
assert len(audit) == 60
out = csv.writer(sys.stdout, lineterminator="\n")
out.writerow(
    "gid w h runs build refine sort isolate union area mask S F B_left geometry fill_apply stroke_apply event G_left max_edges fold_visits passes retry_work solo_peak_B event_peak_B solo_us event_us audit_reads".split()
)
seen = set()
for x, y, fa, detail, success in zip(
    a, b, fills, events, re.findall(r"standalone=Ok\((\d+)\)", solo), strict=True
):
    assert x[:-2] == y[:-2]
    gid, w, h, runs, used, parts, edges, folds, count, *_ = x
    seen.add((int(gid), int(w)))
    phases = list(map(int, parts.split(",")))
    f, s, g, sa, left = map(int, detail)
    assert (
        len(phases) == 7
        and sum(phases) == int(used) == int(success) == s
        and f + s == g
    )
    total = 1 + g + int(fa) + sa
    assert 0 <= left <= 1_000_000_000 - total and f <= 196608
    k = int(count)
    trial, passes = passes[:k], passes[k:]
    assert trial[-1][2] == "0" and max(int(t[1]) for t in trial) == int(edges)
    assert [int(t[0]) for t in trial] == list(range(1, k + 1))
    extra = int(trial[-1][-1]) - int(trial[0][-1])
    fb, after, sb, last = audit[:4]
    audit = audit[4:]
    assert fb[1:] == after[1:] and sb[1:] == last[1:] and sb[2] == runs
    assert int(fa) == int(fb[1]) + int(fb[2]) and sa == int(sb[1]) + int(sb[2])
    out.writerow(
        [
            gid,
            w,
            h,
            runs,
            *phases,
            s,
            f,
            196608 - f,
            g,
            fa,
            sa,
            total,
            left,
            edges,
            folds,
            k,
            extra,
            x[-2],
            y[-2],
            x[-1],
            y[-1],
            2 * (int(fb[1]) + int(sb[1])),
        ]
    )
assert not passes and seen == {
    (g, w) for g in (41, 1, 5290) for w in (128, 512, 1191, 2048, 4096)
}
