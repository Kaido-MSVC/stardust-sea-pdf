"""獨立檢查未受其他墨色影響的黑色填色外框。保留全部透明格。"""

import hashlib
import sys
from pathlib import Path

from glyph import read_geometry
from indexed import raster
from offset import require


def check(geometry, rgba):
    width, height, curves = read_geometry(geometry)
    expected, bound = raster(width, height, curves)
    page = rgba.read_bytes()
    require(len(page) == 4 * width * height)
    axes = zip(*(point for curve in curves for point in curve), strict=True)
    (x0, x1), (y0, y1) = [
        (min(axis).__floor__(), max(axis).__ceil__()) for axis in axes
    ]
    require(0 <= x0 < x1 <= width and 0 <= y0 < y1 <= height)
    region = bytearray()
    for y in range(y0, y1):
        for x in range(x0, x1):
            index = y * width + x
            alpha = expected[index]
            actual = page[index * 4 : index * 4 + 4]
            require(actual == bytes((0, 0, 0, alpha)), f"RGBA 差異 ({x}, {y})")
            region.append(alpha)
    require(any(region))
    print(x0, x1, y0, y1, len(region), len(region) - region.count(0))
    print(bound, hashlib.sha256(region).hexdigest())


if __name__ == "__main__":
    check(Path(sys.argv[1]), Path(sys.argv[2]))
