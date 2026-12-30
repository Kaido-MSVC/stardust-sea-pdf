"""以引擎實際讀出的結果，逐一核對 Adobe 原始檔的每個字碼。

用法：python verify.py <cmap-resources 資料夾> <mapping-resources-pdf 資料夾> <空的暫存資料夾>

查詢的字碼是每個 codespace 內的所有組合，加上開頭兩個位元組的所有組合，後者含無效字碼。
期望值由 `adobe.py` 解讀，與產生程式各自獨立。只需要 Python 標準函式庫。
"""

import itertools
import os
import re
import subprocess
import sys
from array import array
from pathlib import Path

from adobe import CMap

ROOT = Path(__file__).resolve().parents[2]
FOLDERS = ("Adobe-GB1-6", "Adobe-CNS1-7", "Adobe-Japan1-7", "Adobe-Korea1-2")
ORDERINGS = ("GB1", "CNS1", "Japan1", "Korea1")
SELECTORS = re.compile("[\ufe00-\ufe0f\U000e0100-\U000e01ef]")


def names() -> list[str]:
    """引擎內嵌的名稱，直接由資料檔的目錄取得。"""
    data = (ROOT / "crates/stardust-sea-pdf-engine/src/font/cmaps.bin").read_bytes()
    found, at = [], 1
    for _ in range(data[0]):
        size = data[at]
        found.append(data[at + 1 : at + 1 + size].decode())
        at += 1 + size
        for _ in range(2):
            while data[at] >= 0x80:
                at += 1
            at += 1
    return found


def queries(cmap: CMap) -> bytes:
    out = bytearray()
    for low, high in cmap.spaces:
        ranges = [range(a, b + 1) for a, b in zip(low, high, strict=True)]
        pad = bytes(4 - len(low))
        for code in itertools.product(*ranges):
            out += bytes(code) + pad
    for first, second in itertools.product(range(256), repeat=2):
        out += bytes((first, second, 0, 0))
    return bytes(out)


def expected(cmap: CMap, query: bytes) -> int:
    """ISO 32000-1 §9.7.6.3 的長度與 CID。"""
    partial = []
    for low, high in sorted(cmap.spaces, key=lambda space: len(space[0])):
        hits = [a <= byte <= b for a, byte, b in zip(low, query, high)]
        if all(hits):
            code = query[: len(low)]
            return len(low) << 24 | cmap.cids.get(code, cmap.notdefs.get(code, 0))
        partial.append((-hits.index(False), len(low)))
    return min(partial)[1] << 24


def check(cmap: CMap, folder: Path) -> tuple[int, int]:
    query = (folder / f"{cmap.name}.in").read_bytes()
    result = array("I")
    result.frombytes((folder / f"{cmap.name}.out").read_bytes())
    count = len(query) // 4
    if len(result) != count:
        raise SystemExit(f"{cmap.name}：結果數不符")
    wrong = sum(expected(cmap, query[4 * i : 4 * i + 4]) != result[i] for i in range(count))
    return count, wrong


def check_texts(source: CMap, folder: Path) -> tuple[int, int]:
    wanted = {}
    for code, text in source.texts.items():
        text = SELECTORS.sub("", text).replace("\u2002", " ")
        if text != "\ufffd" and min(text) >= " ":
            wanted[int.from_bytes(code, "big")] = text
    lines = (folder / f"{source.name}.out").read_text(encoding="utf-8").split("\n")[:-1]
    actual = {int(cid): text for cid, text in (line.split(" ", 1) for line in lines)}
    different = [cid for cid in wanted.keys() | actual.keys() if wanted.get(cid) != actual.get(cid)]
    return len(source.texts), len(different)


def main() -> None:
    cmaps, mappings, folder = (Path(arg).resolve() for arg in sys.argv[1:4])
    found = names()
    sources = {}
    for name in found:
        if name.endswith("-UCS2"):
            sources[name] = CMap(mappings / "pdf2unicode" / name)
            continue
        paths = [cmaps / part / "CMap" / name for part in FOLDERS]
        sources[name] = CMap(next(path for path in paths if path.exists()))
        (folder / f"{name}.in").write_bytes(queries(sources[name]))
    assert set(found) >= {f"Adobe-{ordering}-UCS2" for ordering in ORDERINGS}
    (folder / "names.txt").write_text("\n".join(found), encoding="utf-8")
    subprocess.run(
        ["cargo", "test", "--release", "--locked", "-p", "stardust-sea-pdf-engine", "--lib"]
        + ["--", "--ignored", "--exact", "font::cmaps::tests::dump_every_code"],
        cwd=ROOT,
        env=os.environ | {"STARDUST_CMAP_DUMP": str(folder)},
        check=True,
        capture_output=True,
    )
    total = failed = 0
    for name, source in sources.items():
        count, wrong = (check_texts if name.endswith("-UCS2") else check)(source, folder)
        print(f"{name}\t{'直排' if source.vertical else '橫排'}\t{count}\t不同 {wrong}", flush=True)
        total, failed = total + count, failed + (wrong > 0)
    print(f"{len(sources) - len(ORDERINGS)} 個 CMap 與 {len(ORDERINGS)} 份對照，{total} 次查詢，{failed} 個不符")
    raise SystemExit(failed > 0)


if __name__ == "__main__":
    main()
