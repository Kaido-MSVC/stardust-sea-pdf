"""重用 C1 有理數參考器。整個平面展開為 A8，包含零值。"""

import hashlib
import json
import sys
from fractions import Fraction as F
from pathlib import Path

BASE = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(BASE / "oracle"))
from indexed import raster  # noqa: E402

if not __debug__:
    raise RuntimeError("驗證需要啟用 assert")

bands, event = map(Path, sys.argv[1:])
square = {
    line.split()[0]: line.split()[-1]
    for line in (BASE / "budget/indexed.txt").read_text().splitlines()
}
bounds = (BASE / "adr010/bounds.txt").read_text(encoding="utf8")
for file, gid in [(1, 41), (3, 1), (5, 5290)]:
    for w in [128, 512, 2048, 4096, 1191]:
        h = 1684 if w == 1191 else w
        data = bytearray(w * h)
        for row in (event / f"{gid}-{w}-fb.txt").read_text().splitlines()[1:]:
            x, y, k, *_ = map(int, row.split())
            assert 0 <= x < w and 0 <= y < h and not data[y * w + x] and k
            data[y * w + x] = k
        sha = hashlib.sha256(data).hexdigest()
        if w != 1191:
            assert sha == square[f"{file}-{w}"]
            print(gid, w, sha, "indexed", flush=True)
            continue
        proof, formal = bounds.split(f"file={file} ink_sha256=")[1].splitlines()[:2]
        raw = (bands / f"{file}-4096/ink.txt").read_bytes()
        assert hashlib.sha256(raw).hexdigest().upper() == proof
        a, b, c, d, e, f = map(F, json.loads(formal.split(" ", 2)[2]))
        assert b == c == 0
        curves = []
        for item in raw.decode().splitlines()[1:]:
            kind, _, control = item.split(" ", 2)
            pts = [(F(x) * a + e, F(y) * d + f) for x, y in json.loads(control)]
            curves.append(pts if kind == "C" else [pts[0], pts[-1]])
        expected, bound = raster(w, h, curves)
        assert data == expected
        print(gid, w, sha, bound, flush=True)
