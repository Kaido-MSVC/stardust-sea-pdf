"""將局部 A8 映回全頁，參考範圍獨立由來源控制點求出。"""

import hashlib
import sys
from pathlib import Path

from glyph import read_geometry, reference
from offset import require


def expand(size, x, y, w, h, stride, data):
    require(0 <= x <= x + w <= size and 0 <= y <= y + h <= size)
    require(stride >= w and len(data) == stride * h)
    page = bytearray(size * size)
    for row in range(h):
        start = (row + y) * size + x
        page[start : start + w] = data[row * stride : row * stride + w]
    return page


def check(root):
    require(__debug__, "參考程式需啟用斷言")
    missing = []
    cache = {}
    for index in (1, 2, 3, 5):
        for size in (128, 512, 2048, 4096):
            folder = root / f"{index}-{size}"
            if not (folder / "local.a8").exists():
                missing.append(folder.name)
                print(folder.name, "no output", flush=True)
                continue
            header, data = (folder / "local.a8").read_bytes().split(b"\n", 1)
            actual = expand(size, *map(int, header.split()), data)
            source = folder / "glyph.path"
            key = hashlib.sha256(source.read_bytes()).digest()
            if key not in cache:
                width, height, curves = read_geometry(source)
                require(width == height == size)
                xs, ys = zip(*(p for curve in curves for p in curve), strict=True)
                x, y = min(xs).__floor__(), min(ys).__floor__()
                w, h = max(xs).__ceil__() - x, max(ys).__ceil__() - y
                paths = [tuple((a - x, b - y) for a, b in c) for c in curves]
                for depth in range(3, 14):
                    expected, _, pending, error = reference(w, h, paths, depth)
                    if not pending:
                        cache[key] = expand(size, x, y, w, h, w, expected), depth, error
                        break
            require(key in cache, "面積界未收斂")
            expected, depth, error = cache[key]
            require(actual == expected, folder.name)
            print(
                folder.name,
                "PASS",
                len(actual),
                depth,
                error,
                hashlib.sha256(actual).hexdigest(),
                flush=True,
            )

    if missing:
        raise SystemExit(f"未完成全部遮罩 {missing}")


if __name__ == "__main__":
    check(Path(sys.argv[1]))
