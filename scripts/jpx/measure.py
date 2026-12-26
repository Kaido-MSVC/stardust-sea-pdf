"""量測命令列程式轉換掃描檔的時間與峰值工作集（Windows）。只供本機使用。

用法：python measure.py <stardust-sea-pdf 執行檔> <pages.py 的輸出資料夾> <暫存資料夾> [輪數=3]
"""

import ctypes
import shutil
import statistics
import subprocess
import sys
import time
from ctypes import wintypes
from pathlib import Path


class Counters(ctypes.Structure):
    """PROCESS_MEMORY_COUNTERS。"""

    _fields_ = [("cb", wintypes.DWORD), ("faults", wintypes.DWORD)] + [
        (name, ctypes.c_size_t)
        for name in ("peak", "working", "a", "b", "c", "d", "pagefile", "peak_pagefile")
    ]


def run(command: list[str]) -> tuple[float, float]:
    start = time.perf_counter()
    process = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    if process.wait():
        raise RuntimeError(f"離開碼 {process.returncode}")
    elapsed = time.perf_counter() - start
    counters = Counters(cb=ctypes.sizeof(Counters))
    query = ctypes.windll.psapi.GetProcessMemoryInfo
    query(wintypes.HANDLE(int(process._handle)), ctypes.byref(counters), counters.cb)
    return elapsed, counters.peak / 2**20


def main() -> None:
    program, pages, folder = sys.argv[1], Path(sys.argv[2]), Path(sys.argv[3])
    rounds = int(sys.argv[4]) if len(sys.argv) > 4 else 3
    for path in sorted(pages.glob("*.pdf")):
        for option, *extra in (("--jpg",), ("--jpg", "--dpi", "300"), ("--convert",), ("--odt",)):
            results = []
            for _ in range(1 if "100" in path.stem else rounds):
                shutil.rmtree(folder, ignore_errors=True)
                folder.mkdir(parents=True)
                target = folder if option == "--jpg" else folder / ("out.odt" if option == "--odt" else "out.docx")
                results.append(run([program, option, str(path), str(target), *extra]))
            times, peaks = zip(*results)
            size = sum(file.stat().st_size for file in folder.iterdir()) / 2**20
            name = " ".join((option, *extra))
            print(f"{path.stem}\t{name}\t{statistics.median(times):.2f} s\t{max(peaks):.0f} MiB\t輸出 {size:.1f} MiB", flush=True)
    shutil.rmtree(folder, ignore_errors=True)


if __name__ == "__main__":
    main()
