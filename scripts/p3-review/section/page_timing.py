"""十頁正式整頁的五輪交錯計時，對照帶來源與 binary64 兩種流程。

用法：page_timing.py <Release 測試執行檔> <輸出 CSV>。需設定 P3_PDF_FIXTURES。
兩種流程使用同一執行檔並輪流先跑。這是引擎內部比較，不是規格 T09 與舊版產品的比較。
"""

import csv
import ctypes
from ctypes import wintypes
import os
from pathlib import Path
import re
import statistics
import subprocess
import sys

ROUNDS = 5
TEST = "document::replay_tests::real_product_dimensions"
ROW = re.compile(r"^product file=(\d+) page=(\d+) size=(\S+) result=Ok\(\d+\) peak=(\d+) us=(\d+)")


class Counters(ctypes.Structure):
    _fields_ = [("cb", wintypes.DWORD), ("faults", wintypes.DWORD)] + [
        (name, ctypes.c_size_t)
        for name in ("peak", "working", "a", "b", "c", "d", "pagefile", "peak_pagefile")
    ]


def run(exe, binary):
    env = {k: v for k, v in os.environ.items() if k not in ("P3_PRODUCT_OUTPUT", "P3_BINARY64")}
    if binary:
        env["P3_BINARY64"] = "1"
    child = subprocess.Popen(  # noqa: S603
        [exe, "--ignored", "--exact", TEST, "--nocapture"],
        env=env,
        cwd=Path(__file__).resolve().parents[3] / "crates/stardust-sea-pdf-engine",
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
    )
    out = child.communicate(timeout=300)[0].decode()
    info = Counters(cb=ctypes.sizeof(Counters))
    query = ctypes.windll.kernel32.K32GetProcessMemoryInfo
    query.argtypes = [wintypes.HANDLE, ctypes.POINTER(Counters), wintypes.DWORD]
    if not query(int(child._handle), ctypes.byref(info), info.cb):
        raise ctypes.WinError()
    rows = [m.groups() for m in map(ROW.match, out.splitlines()) if m]
    if child.returncode or len(rows) != 10:
        raise RuntimeError(f"未完成十頁：exit={child.returncode} rows={len(rows)}")
    return rows, info.peak


def main():
    exe, target = sys.argv[1:]
    records, sets = [], {"source": [], "binary64": []}
    for turn in range(ROUNDS):
        order = ["source", "binary64"]
        for flow in order if turn % 2 == 0 else order[::-1]:
            rows, peak = run(exe, flow == "binary64")
            sets[flow].append(peak)
            records += [(turn + 1, flow, *row) for row in rows]
            print(turn + 1, flow, sum(int(r[4]) for r in rows), peak, flush=True)
    with open(target, "w", newline="", encoding="utf8") as file:
        out = csv.writer(file, lineterminator="\n")
        out.writerow(["round", "flow", "file", "page", "size", "pool_peak", "us"])
        out.writerows(records)
    totals = {}
    for flow in sets:
        times = {}
        for r in records:
            if r[1] == flow:
                times.setdefault(r[2:4], []).append(int(r[6]))
        totals[flow] = sum(map(statistics.median, times.values()))
        print(
            f"{flow}: median_sum_us={totals[flow]:.0f} "
            f"median_peak_working_set={statistics.median(sets[flow])}"
        )
    print(f"ratio={totals['source'] / totals['binary64']:.4f}")


if __name__ == "__main__":
    main()
