"""核對配置原型雙平台紀錄、測資及上游修補產物。"""

import re
import sys
from hashlib import sha256
from pathlib import Path

root, windows, ubuntu = map(Path, sys.argv[1:])
manifest = root / "SHA256SUMS"
expected = "b48a6adf190ff5c3a785d13a9a0c75fb85b41ca3df9d62289d164954abe8d3d0"
sites = (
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
    "planes",
    "lossless headers",
    "scan components",
    "row headers",
    "scan result",
    "frame copy",
    "frame components",
    "scan indices",
    "dc indices",
    "ac indices",
    "app payload",
    "app metadata copy",
    "icc headers",
    "icc profile",
    "upsampler",
)
sizes = {
    "gray": "32x16",
    "rgb": "64x32",
    "half": "1501x4",
    "progressive": "2048x1024",
    "large": "3000x3000",
    "quarter": "1551x5",
    "eighth": "3x1626",
    "banded": "65x31",
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def records(log):
    lines = [
        line.split(" lag=", maxsplit=1)[0]
        for line in log.splitlines()
        if line.split(" ", maxsplit=1)[0] in {*sizes, "FAULT"}
    ]
    require(len(lines) == 55, "原型紀錄筆數")
    require(all(line.endswith(" live=0") for line in lines), "預算歸還")
    require(
        "PASS photo, source capacity, page limit, shared lease and first error max_diff=3"
        in log,
        "照片及產品預算",
    )
    require("PASS metadata preflight limit" in log, "前置中繼資料上限")
    require(
        "PASS decoder/worker/rows/max_row_bytes=[0, 0, 7271, 192000]" in log, "生命週期"
    )
    require(
        sum(line.startswith("FAULT rgb MetadataLimit ") for line in lines) == 1,
        "解碼器中繼資料上限",
    )
    require(
        sum(line.startswith("rgb Metadata ") for line in lines) == 1, "ICC 與 Exif 讀取"
    )
    faults = {}
    for line in lines:
        match = re.match(r'^FAULT \w+ Fail\((\d+), "([^"]+)"\) ', line)
        if match:
            n = int(match[1])
            require(n not in faults, "重複注入")
            faults[n] = match[2]
    require(faults == dict(enumerate(sites, 1)), "注入點")
    for name, shape in sizes.items():
        require(any(line.startswith(f"{name} Normal {shape} ") for line in lines), name)
    return lines


host, guest = [
    p.read_text(encoding="utf-8", errors="replace") for p in (windows, ubuntu)
]
require(records(host) == records(guest), "雙平台執行紀錄不同")
for marker in (
    "Ubuntu 24.04.5 LTS",
    "rustc 1.85.0",
    "P3_PROBE_RESULT=jpeg:0",
    "P3_PROBE_EXIT=0",
    "reboot: Power down",
):
    require(marker in guest, marker)
require(sha256(manifest.read_bytes()).hexdigest() == expected, "輸入清單雜湊")
for line in manifest.read_text(encoding="ascii").splitlines():
    digest, name = line.split("  ")
    require(sha256((root / name).read_bytes()).hexdigest() == digest, name)
    require(f"{name}: OK" in guest, name)
print("PASS 55 cases per platform, 25 allocation sites, verified all input files")
