"""逐頁渲染的時間與峰值工作集量測（Windows）。

用法：py -3 run.py <stardust-sea-pdf.exe> <PDF 資料夾> <輸出資料夾> [輪數=3] [DPI=144,200,300] [jpg]

每份 PDF 各跑一個程序。圖片寫入 <輸出資料夾>/<DPI>/<輪>/<檔案索引>/page-*.png，
統計寫入 <輸出資料夾>/<DPI>.json。最後加上 jpg 時改量 --jpg 的預設品質。檔案只以排序後的索引代稱，不記錄檔名。
"""

import ctypes
from ctypes import wintypes
import json
from pathlib import Path
import re
import shutil
import statistics
import subprocess
import sys
import time

PAGE = re.compile(
    r"第 (\d+) 頁 \d+×\d+，替代空白 \d+，工作量 (\d+)，"
    r"解析 ([\d.]+) ms，渲染 ([\d.]+) ms，寫出 ([\d.]+) ms"
)


class Counters(ctypes.Structure):
    """PROCESS_MEMORY_COUNTERS。"""

    _fields_ = [("cb", wintypes.DWORD), ("faults", wintypes.DWORD)] + [
        (name, ctypes.c_size_t)
        for name in ("peak", "working", "a", "b", "c", "d", "pagefile", "peak_pagefile")
    ]


def run(command):
    start = time.perf_counter()
    child = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    log, _ = child.communicate(timeout=1800)
    spent = time.perf_counter() - start
    info = Counters(cb=ctypes.sizeof(Counters))
    query = ctypes.windll.kernel32.K32GetProcessMemoryInfo
    query.argtypes = [wintypes.HANDLE, ctypes.POINTER(Counters), wintypes.DWORD]
    if not query(int(child._handle), ctypes.byref(info), info.cb):
        raise ctypes.WinError()
    return spent, info.peak, log.decode("utf8", "replace")


def measure(exe, files, out, rounds, dpi, command):
    shutil.rmtree(out / dpi, ignore_errors=True)
    rows, pages, failed = [], {}, {}
    for turn in range(rounds):
        for index, path in enumerate(files):
            folder = out / dpi / str(turn) / str(index)
            folder.mkdir(parents=True)
            spent, peak, log = run(
                [exe, command, str(path), str(folder), "--dpi", dpi]
            )
            found = [(int(n), int(w), *map(float, t)) for n, w, *t in PAGE.findall(log)]
            rows.append({"round": turn, "file": index, "s": spent, "peak": peak, "pages": found})
            for number, work, *times in found:
                pages.setdefault((index, number), []).append((work, times))
            for number, reason in re.findall(r"第 (\d+) 頁未輸出：(.*)", log):
                failed[index, int(number)] = reason.strip()
    (out / f"{dpi}.json").write_text(json.dumps(rows, indent=1), encoding="utf8")
    whole = [sum(r["s"] for r in rows if r["round"] == t) for t in range(rounds)]
    medians = {
        key: [statistics.median(v) for v in zip(*(times for _, times in values))]
        + [statistics.median(sum(times) for _, times in values)]
        for key, values in pages.items()
    }
    print(f"== {dpi} DPI：{len(pages)} 頁完成，{len(failed)} 頁失敗")
    print("程序牆鐘合計（各輪）", " ".join(f"{t:.3f}" for t in whole), "s")
    for key, (parse, render, write, total) in sorted(medians.items()):
        print(f"  檔 {key[0]} 頁 {key[1]}：解析 {parse:.0f}＋渲染 {render:.0f}＋寫檔 {write:.0f}"
              f" ＝ {total:.0f} ms，工作量 {pages[key][0][0]}")
    for key, reason in sorted(failed.items()):
        print(f"  檔 {key[0]} 頁 {key[1]}：失敗，{reason}")
    if medians:
        totals = [m[3] for m in medians.values()]
        print(f"每頁最慢 {max(totals):.0f} ms，平均 {statistics.mean(totals):.0f} ms，"
              f"峰值工作集 {max(r['peak'] for r in rows) / 2**20:.1f} MiB")


def main():
    exe, source, out, *rest = sys.argv[1:]
    exe = str(Path(exe).resolve())
    rounds = int(rest[0]) if rest else 3
    files = sorted(p for p in Path(source).iterdir() if p.suffix.lower() == ".pdf")
    command = "--jpg" if rest[2:] == ["jpg"] else "--render-candidate"
    for dpi in (rest[1] if len(rest) > 1 else "144,200,300").split(","):
        measure(exe, files, Path(out), rounds, dpi, command)


main()
