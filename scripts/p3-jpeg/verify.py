"""比對兩平台契約紀錄，並從固定 JFIF 的 SOF 獨立核算預扣。"""

import re
import sys
from hashlib import sha256
from pathlib import Path

root = Path(sys.argv[1])
windows, ubuntu = [
    Path(p).read_text(encoding="utf-8", errors="replace") for p in sys.argv[2:4]
]


def require(condition, message):
    if not condition:
        raise ValueError(message)


allocation = "--allocation" in sys.argv[4:]


def records(log):
    rows = [
        line.split(" lag=")[0]
        for line in log.splitlines()
        if re.match(r"^(gray|rgb|half|large|progressive) ", line)
    ]
    require(
        len(rows) == 25 and all(row.endswith(" live=0") for row in rows), "歸還紀錄"
    )
    if allocation:
        faults = [line for line in log.splitlines() if line.startswith("FAULT ")]
        sites = [
            "coeff",
            "eoi",
            "scan",
            "initial",
            "replace",
            "plane",
            "output",
            "line",
            "headers",
            "line headers",
        ]
        require(len(faults) == len(sites), "注入數量")
        for index, site in enumerate(sites, 1):
            require(
                any(
                    f'Fail({index}, "{site}")' in line
                    and line.endswith("live=0 lag=None")
                    for line in faults
                ),
                site,
            )
        for line in faults:
            expected = 25165824 if "Fail(2," in line or "Fail(3," in line else 0
            require(f" coeff={expected} " in line, "係數歸還時序")
        rows.extend(faults)
    count = 4379 if allocation else 4343
    require(
        f"PASS decoder/worker/rows/max_row_bytes=[0, 0, {count}, 192000]" in log,
        "工作者紀錄",
    )
    return rows


def ceil_div(value, divisor):
    return (value + divisor - 1) // divisor


def budget(name):
    # 僅供 prepare.py 鎖定的五份測資。
    data = (root / (name + ".jpg")).read_bytes()
    start = min(i for i in (data.find(b"\xff\xc0"), data.find(b"\xff\xc2")) if i >= 0)
    frame = data[start:]
    height = int.from_bytes(frame[5:7], "big")
    width = int.from_bytes(frame[7:9], "big")
    components = frame[9]
    require(frame[4] == 8 and components in (1, 3), "SOF")
    sampling = [(s >> 4, s & 15) for s in frame[11 : 11 + components * 3 : 3]]
    h, v = map(max, zip(*sampling, strict=True))
    row = ceil_div(width, 8 * h) * sum(a * b for a, b in sampling)
    blocks = row * ceil_div(height, 8 * v)
    divisor = next(d for d in (1, 2, 4, 8) if ceil_div(max(width, height), d) <= 3000)
    x, y = ceil_div(width, divisor), ceil_div(height, divisor)
    coefficients = blocks * 128 if frame[1] == 0xC2 else 0
    planes = blocks * (8 // divisor) ** 2
    total = coefficients + planes + row * 256 + components * x * (h + y) + 2**20
    require(
        width * height <= 36_000_000 and x * y <= 24_000_000 and total <= 256 << 20,
        "超額",
    )
    return f"{name} Normal {x}x{y} reserve={total} coeff={coefficients} "


if allocation:
    require(
        sha256((root / "SHA256SUMS").read_bytes()).hexdigest()
        == "b4870fcce6cdbc677135180bb82b61b918cc4280cd4d37e417ad6239a47ad0f5",
        "配置原型輸入清單",
    )

host = records(windows)
require(host == records(ubuntu), "兩平台紀錄不同")
for name in ("gray", "rgb", "half", "progressive", "large"):
    expected = budget(name)
    require(any(line.startswith(expected) for line in host), expected)
    print(expected)
for marker in (
    "Ubuntu 24.04.5 LTS",
    "rustc 1.85.0",
    "P3_PROBE_RESULT=jpeg:0",
    "P3_PROBE_EXIT=0",
    "reboot: Power down",
):
    require(marker in ubuntu, marker)
for line in (root / "SHA256SUMS").read_text(encoding="ascii").splitlines():
    digest, file = line.split("  ")
    require(file + ": OK" in ubuntu, file)
    require(sha256((root / file).read_bytes()).hexdigest() == digest, file)
print(f"PASS {len(host)} cases per platform, verified input files and guest shutdown")
