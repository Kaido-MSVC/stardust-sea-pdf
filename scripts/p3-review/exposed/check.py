"""核對工作帳與完整合成遮罩。僅讀取測試輸出與 ADR-011 的獨立真值。"""

from fractions import Fraction as F
from itertools import product
from pathlib import Path
import re
import sys

BASE = Path(__file__).resolve().parents[1] / "green"
B = 196608
G = 10**9
DIMS = ["128x128", "512x512", "1191x1684", "2048x2048", "4096x4096"]


def require(ok):
    if not ok:
        raise ValueError("驗收資料缺漏或核對失敗")


def records(path, label):
    rows = {}
    for line in path.read_text(encoding="ascii").splitlines():
        tag, *items = line.split()
        require(tag == label)
        fields = dict(item.split("=", 1) for item in items)
        row = {k: int(v) if v.isdecimal() else v for k, v in fields.items()}
        key = row["gid"], row["dim"], row["budget"] == B
        require(key not in rows)
        rows[key] = row
    return rows


def events(root):
    current = records(root / "events.txt", "exposed")
    old = records(BASE / "events.txt", "green")
    require(
        current.keys() == old.keys() == set(product([1, 41, 5290], DIMS, [False, True]))
    )
    for key, row in current.items():
        require(0 < row["budget"] == old[key]["budget"] <= B)
        require(
            row["used"]
            == sum(row[k] for k in ("build", "visibility", "local", "sweep", "output"))
        )
        require(row["green"] + row["midpoint"] <= row["sweep"])
        require(row["used"] <= row["budget"] and row["edges"] <= 4096)
        require(row["peak"] <= 256 * 2**20)
        require(row["output"] == row["runs"] == 0)
        if row["result"] == "Err(Limit)":
            require(row["used"] == row["budget"])
        else:
            require(row["result"] == "Err(Unsupported)" and row["unknown"] > 0)

    print("ledger=30/30 budgets_match=30/30")
    for standalone in (True, False):
        data = [row for key, row in current.items() if key[2] == standalone]
        limit = sum(row["result"] == "Err(Limit)" for row in data)
        print(
            f"standalone={standalone} limit={limit} unresolved={15 - limit} max_pool={max(row['peak'] for row in data)}"
        )

    for gid, left in [(5290, 21033), (1, 38135)]:
        row = current[gid, "4096x4096", True]
        event = current[gid, "4096x4096", False]
        require(event["budget"] == left and event["sweep"] == 0)
        classify = row["build"] + row["visibility"] + row["local"]
        require(row["active"] > 0 and row["visits"] > 0 and row["used"] == B)
        require(classify > left and row["green"] > left)
        print(
            f"gid={gid} left={left} classify={classify} excess={classify - left} green_nodes_min={row['green']} excess={row['green'] - left} fill_plus_trace_min={2 * B - left + 1}"
        )

    for dim in DIMS:
        width, height = map(int, dim.split("x"))
        remaining = G - 2 * width * height - width
        print(
            f"{dim} G_after_base={remaining} full_shared={remaining // (B + 1)} full_split={remaining // (2 * B + 1)}"
        )


def synthetic(root):
    proof = (BASE / "results.txt").read_text(encoding="ascii")
    bounds = {
        int(x): (F(lo), F(hi))
        for x, lo, hi in re.findall(r"x=(\d+) ref=\[([^,]+),([^\]]+)\]", proof)
    }
    log = (root / "synthetic.txt").read_text(encoding="ascii")
    pixels = re.findall(
        r"visible_cell x=(\d+) y=(\d+) lo=(\S+) hi=(\S+) alpha=Some\((\d+)\)", log
    )
    require(len(pixels) == 20 and len(bounds) == 4)

    def pixel(data, low, high):
        _, _, lo, hi, q = data
        a, b = F(float(lo)), F(float(hi))
        require(a <= low <= high <= b and b - a <= F(1, 4096))
        require(int(a * 255 + F(1, 2)) == int(q) == int(b * 255 + F(1, 2)))
        return int(q)

    # 曲線的右側留白兩格，上下兩列均透明。前兩格額外紀錄屬於取消測試。
    mask = [[0] * 6 for _ in range(3)]
    for x, cell in enumerate(reversed(pixels[-4:])):
        require(cell[:2] == (str(x), "1"))
        mask[1][x] = pixel(cell, *bounds[x])
    require(f"visible_mask={mask} " in log)
    print("curve=18/18 independent_parametric_bounds=4/4")

    # y'=1+2s，x'=25/4+s−x。每個半帶內左右界不跨格線，梯形面積精確。
    seen = set()
    for cell in pixels[:14]:
        x, y = map(int, cell[:2])
        require((x, y) not in seen)
        seen.add((x, y))

        def width(s):
            right = F(25, 4) + s
            return sum(
                max(0, min(x + 1, right - i) - max(x, right - i - 3)) for i in (0, 4)
            )

        area = (width(F(y - 1, 8)) + width(F(y, 8))) / 8
        pixel(cell, area, area)
    require(seen == set(product(range(7), range(2))))
    print("affine_nonzero_bounds=14/14 remaining_transparent=10 checked_by_rust_mask")


if __name__ == "__main__":
    folder = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parent
    events(folder)
    synthetic(folder)
