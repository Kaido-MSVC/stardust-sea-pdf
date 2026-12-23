"""規格 T09：與舊版同機、同來源、同為相容模式的五輪交錯比較。

用法：python t09.py <舊版 stardust-sea-pdf> <新版 stardust-sea-pdf> <實檔資料夾> <輸出 CSV>

- old：舊版相容轉換。
- convert：新版 `--convert`，現有預設輸出。
- candidate：新版轉換，再以 `--render-candidate` 逐頁輸出 PNG。舊版只在偵測到圖形區域時渲染，
  因此這組多做了整頁渲染，比值不能視為同工作量比較。

時間為整個程序的牆鐘時間，各檔取中位數後加總。峰值工作集各檔取中位數後取最大值。
任何失敗都會中止，不從分母刪除檔案。輸出只寫入暫存資料夾。
"""

import csv
import ctypes
from ctypes import wintypes
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time

ROUNDS = 5
FLOWS = ["old", "convert", "candidate"]


class Counters(ctypes.Structure):
    _fields_ = [("cb", wintypes.DWORD), ("faults", wintypes.DWORD)] + [
        (name, ctypes.c_size_t)
        for name in ("peak", "working", "a", "b", "c", "d", "pagefile", "peak_pagefile")
    ]


def run(command):
    start = time.perf_counter()
    child = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)  # noqa: S603
    log = child.communicate(timeout=300)[0]
    spent = time.perf_counter() - start
    if child.returncode:
        raise RuntimeError(
            f"exit={child.returncode} {log.decode(errors='replace')[:300]}"
        )
    info = Counters(cb=ctypes.sizeof(Counters))
    query = ctypes.windll.kernel32.K32GetProcessMemoryInfo
    query.argtypes = [wintypes.HANDLE, ctypes.POINTER(Counters), wintypes.DWORD]
    if not query(int(child._handle), ctypes.byref(info), info.cb):
        raise ctypes.WinError()
    return spent, info.peak


def main():
    old, new, fixtures, target = map(Path, sys.argv[1:])
    files = sorted(p for p in fixtures.iterdir() if p.suffix.lower() == ".pdf")
    records = []
    for turn in range(ROUNDS):
        for index, path in enumerate(files):
            shift = (turn + index) % len(FLOWS)
            for flow in FLOWS[shift:] + FLOWS[:shift]:
                with tempfile.TemporaryDirectory() as tmp:
                    out = Path(tmp) / "out.docx"
                    jobs = (
                        [[old, path, out]]
                        if flow == "old"
                        else [[new, "--convert", path, out]]
                    )
                    if flow == "candidate":
                        jobs.append([new, "--render-candidate", path, tmp])
                    results = [run(job) for job in jobs]
                spent, peak = sum(r[0] for r in results), max(r[1] for r in results)
                records.append((turn + 1, flow, index, round(spent * 1e3, 2), peak))
    with target.open("w", newline="", encoding="utf8") as f:
        out = csv.writer(f, lineterminator="\n")
        out.writerow(["round", "flow", "file", "ms", "peak_working_set"])
        out.writerows(records)
    totals = {}
    for flow in FLOWS:
        rows = [
            [r for r in records if r[1] == flow and r[2] == i]
            for i in range(len(files))
        ]
        spent = sum(statistics.median(r[3] for r in group) for group in rows)
        peak = max(statistics.median(r[4] for r in group) for group in rows)
        totals[flow] = spent, peak
        base = totals["old"]
        print(
            f"{flow}: ms={spent:.1f} ({spent / base[0]:.3f}) peak={peak:.0f} ({peak / base[1]:.3f})"
        )


if __name__ == "__main__":
    main()
