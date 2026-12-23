"""合成圖片頁對數學真值的誤差。不使用任何渲染器。

用法：python truth.py <受測輸出資料夾> <DPI> [頁面代號，例如 356，預設為全部圖片頁]

真值取自原始解析度的圖片：
- 直放的滿版圖：兩軸各自計算像素與圖片格的重疊長度，是精確的面積加權。
- 斜置的滿版圖：沿圖片橫軸精確積分，跨列取多條線（144、200 DPI 為 64，300 DPI 為 32）。
- 多張圖的頁面：每像素取 24×24 點（300 DPI 為 16×16），逐點依繪製順序疊合後平均。

放大且 Interpolate 為真時，真值是雙線性內插後的面積平均，其餘視為每格同色。
需要 numpy 與 Pillow。
"""

import io
import math
from pathlib import Path
import sys

import numpy as np
from PIL import Image

sys.path.insert(0, str(Path(__file__).parent))
import synthetic  # noqa: E402

ROOT, DPI = Path(sys.argv[1]), int(sys.argv[2])
ONLY = sys.argv[3] if len(sys.argv) > 3 else "3456789abcde"
WHITE = 255.0


def decoded(data):
    return np.asarray(Image.open(io.BytesIO(data)))


def simple_cmyk(ink):
    ink = ink.astype(np.int32)
    return 255 - np.minimum(255, ink[..., :3] + ink[..., 3:])


def output(index):
    path = ROOT / str(index) / "page-0001.png"
    data = np.asarray(Image.open(path).convert("RGBA"), dtype=np.float64)
    alpha = data[..., 3:] / 255
    return data[..., :3] * alpha + WHITE * (1 - alpha)


# ---- 滿版圖 ----


def overlap(pixels, cells):
    """第 p 個像素與第 c 格的重疊長度，占像素長度的比例。"""
    ratio = cells / pixels
    start = np.arange(pixels)[:, None] * ratio
    cell = np.arange(cells)[None]
    return np.clip(np.minimum(start + ratio, cell + 1) - np.maximum(start, cell), 0, None) / ratio


def straight(color, alpha, shape):
    rows, columns = overlap(shape[0], color.shape[0]), overlap(shape[1], color.shape[1])
    mean = lambda plane: rows @ plane @ columns.T
    cover = mean(alpha)
    return np.stack(
        [mean(color[..., k] * alpha) + WHITE * (1 - cover) for k in range(3)], axis=-1
    )


def turned(color, alpha, shape, angle, lines):
    height, width = shape
    rows, columns = alpha.shape
    c, s = math.cos(angle), math.sin(angle)
    # 單位座標（第二軸往下）到裝置像素。
    scale_x, scale_y = width / 595, height / 842
    forward = np.array(
        [
            [595 * c * scale_x, 842 * s * scale_x, -842 * s * scale_x],
            [-595 * s * scale_y, 842 * c * scale_y, height - 842 * c * scale_y],
        ]
    )
    inverse = np.linalg.inv(forward[:, :2])
    area = abs(np.linalg.det(inverse))
    layers = np.concatenate([color * alpha[..., None], alpha[..., None]], axis=-1)
    prefix = np.zeros((rows, columns + 1, 4), dtype=np.float64)
    np.cumsum(layers, axis=1, out=prefix[:, 1:])
    del layers
    result = np.empty((height, width, 3))
    corner = np.array([[0, 0], [1, 0], [0, 1], [1, 1]]) @ inverse.T
    low, high = corner[:, 1].min(), corner[:, 1].max()
    for y in range(height):
        x = np.arange(width)
        base = inverse @ np.stack([x - forward[0, 2], np.full(width, y - forward[1, 2])])
        total = np.zeros((width, 4))
        for line in range(lines):
            t = base[1] + low + (high - low) * (line + 0.5) / lines
            # 沿圖片橫軸，與像素方形的交集。
            start, stop = np.full(width, -np.inf), np.full(width, np.inf)
            for k, origin in ((0, x), (1, np.full(width, y))):
                offset = forward[k, 1] * t + forward[k, 2] - origin
                ends = -offset / forward[k, 0], (1 - offset) / forward[k, 0]
                start = np.maximum(start, np.minimum(*ends))
                stop = np.minimum(stop, np.maximum(*ends))
            start, stop = start.clip(0, 1) * columns, stop.clip(0, 1) * columns
            valid = (stop > start) & (t >= 0) & (t < 1)
            row = (t[valid] * rows).astype(int).clip(0, rows - 1)

            def integral(at):
                cell = np.minimum(at.astype(int), columns - 1)
                left, right = prefix[row, cell], prefix[row, cell + 1]
                return left + (right - left) * (at - cell)[:, None]

            total[valid] += integral(stop[valid]) - integral(start[valid])
        total *= (high - low) / lines / columns / area
        result[y] = total[:, :3] + WHITE * (1 - total[:, 3:])
    return result


# ---- 多張圖的頁面 ----


class Layer:
    def __init__(self, matrix, color, alpha=None, smooth=False, soft=False, opacity=1.0,
                 multiply=False, clip=None):
        a, b, c, d, e, f = matrix
        self.inverse = np.linalg.inv(np.array([[a, c, e], [b, d, f], [0, 0, 1]], dtype=float))
        corners = np.array([[a * u + c * v + e, b * u + d * v + f] for u in (0, 1) for v in (0, 1)])
        self.box = [*corners.min(axis=0), *corners.max(axis=0)]
        self.color = np.asarray(color, dtype=np.float64)
        self.alpha = None if alpha is None else np.asarray(alpha, dtype=np.float64)
        self.smooth, self.soft = smooth, soft
        self.opacity, self.multiply, self.clip = opacity, multiply, clip


def fetch(grid, u, v, smooth):
    rows, columns = grid.shape[:2]
    if not smooth:
        return grid[(v * rows).astype(int).clip(0, rows - 1), (u * columns).astype(int).clip(0, columns - 1)]
    x, y = (u * columns - 0.5).clip(0, columns - 1), (v * rows - 0.5).clip(0, rows - 1)
    left, top = x.astype(int), y.astype(int)
    right, bottom = np.minimum(left + 1, columns - 1), np.minimum(top + 1, rows - 1)
    fx, fy = x - left, y - top
    if grid.ndim == 3:
        fx, fy = fx[..., None], fy[..., None]
    upper = grid[top, left] * (1 - fx) + grid[top, right] * fx
    return upper * (1 - fy) + (grid[bottom, left] * (1 - fx) + grid[bottom, right] * fx) * fy


def compose(layers, size, shape, count):
    height, width = shape
    total = np.zeros((height, width, 3))
    offsets = (np.arange(count) + 0.5) / count
    for dy in offsets:
        for dx in offsets:
            page = np.full((height, width, 3), WHITE)
            for layer in layers:
                left, bottom, right, top = layer.box
                x0 = max(0, int(left * width / size[0]) - 1)
                x1 = min(width, int(right * width / size[0]) + 2)
                y0 = max(0, int((size[1] - top) * height / size[1]) - 1)
                y1 = min(height, int((size[1] - bottom) * height / size[1]) + 2)
                x = (np.arange(x0, x1) + dx)[None] * size[0] / width
                y = size[1] - (np.arange(y0, y1) + dy)[:, None] * size[1] / height
                m = layer.inverse
                u, v = m[0, 0] * x + m[0, 1] * y + m[0, 2], m[1, 0] * x + m[1, 1] * y + m[1, 2]
                shown = ((u >= 0) & (u < 1) & (v >= 0) & (v < 1)).astype(float) * layer.opacity
                if layer.clip:
                    for a, b, c in layer.clip:
                        shown = shown * (a * x + b * y + c > 0)
                v = 1 - v
                if layer.alpha is not None:
                    shown = shown * fetch(layer.alpha, u, v, layer.soft)
                target = page[y0:y1, x0:x1]
                color = layer.color
                if color.ndim == 3:
                    color = fetch(color, u, v, layer.smooth)
                if layer.multiply:
                    color = color * target / 255
                target += (color - target) * shown[..., None]
            total += page
    return total / count**2


def images():
    rgb, small = synthetic.picture(300, 200), synthetic.picture(12, 8)
    photo = decoded(synthetic.jpeg(rgb))
    c, s = 90 * math.cos(0.4), 90 * math.sin(0.4)
    # 三角形裁切：三邊的內側為正。
    triangle = [(-80, -60, 32600), (80, -60, -21800), (0, 1, -10)]
    return (410, 390), [
        Layer((120, 0, 0, 80, 20, 300), rgb),
        Layer((-120, 0, 0, 80, 270, 300), rgb),
        Layer((120, 0, 0, -80, 280, 380), rgb),
        Layer((0, 90, -60, 0, 80, 195), rgb),
        Layer((c, s, -s * 0.66, c * 0.66, 130, 195), rgb),
        Layer((90, 0, 40, 60, 225, 200), rgb),
        Layer((33.3, 0, 0, 22.2, 360.2, 210.7), rgb),
        Layer((120, 0, 0, 80, 20, 100), small),
        Layer((120, 0, 0, 80, 150, 100), small, smooth=True),
        Layer((120, 0, 0, 80, 280, 100), photo),
        Layer((120, 0, 0, 80, 20, 10), rgb, opacity=0.5),
        Layer((120, 0, 0, 80, 150, 10), np.array([255, 229.5, 76.5])),
        Layer((100, 0, 0, 60, 160, 20), rgb, multiply=True),
        Layer((120, 0, 0, 80, 280, 10), rgb, clip=triangle),
    ]


def masks():
    rgb, alpha = synthetic.picture(300, 200), synthetic.soft(300, 200) / 255
    coarse = synthetic.soft(20, 14) / 255
    y, x = np.mgrid[0:120, 0:160]
    bits = (x // 20 + y // 20) % 2
    key = np.ones((200, 300))
    key[60:140, 100:200] = 0
    gold = np.array([250.0, 200.0, 40.0])
    c, s = 100 * math.cos(-0.3), 100 * math.sin(-0.3)
    return (410, 290), [
        Layer((120, 0, 0, 80, 20, 200), gold, alpha),
        Layer((40, 0, 0, 26, 150, 215), gold, alpha),
        Layer((c, s, -s * 0.66, c * 0.66, 210, 220), gold, alpha),
        Layer((390, 0, 0, 90, 10, 100), np.array([76.5, 204, 229.5])),
        Layer((120, 0, 0, 80, 20, 105), rgb, coarse, soft=True),
        Layer((120, 0, 0, 80, 150, 105), rgb, 1 - bits),
        Layer((120, 0, 0, 80, 280, 105), rgb, key),
        Layer((100, 0, 0, 75, 20, 15), np.array([204, 25.5, 25.5]), 1 - bits),
        Layer((60, 20, -20, 45, 170, 15), np.array([25.5, 127.5, 25.5]), 1 - bits, opacity=0.5),
        Layer((120, 0, 0, 80, 270, 12), gold, alpha, multiply=True),
    ]


def spaces():
    rgb, ink = synthetic.picture(300, 200), synthetic.inks(300, 200)
    entries = np.arange(48).reshape(12, 4)
    index = np.tile(np.arange(300) * 12 // 300, (200, 1))
    # 直接取檔案內的樣本，還原 Pillow 讀取時的反相。
    stored = lambda inverted: 255 - decoded(synthetic.cmyk_jpeg(ink, inverted)).astype(int)
    pictures = [
        rgb,
        np.repeat(rgb[..., :1], 3, axis=2),
        simple_cmyk(ink),
        simple_cmyk(ink),
        simple_cmyk(stored(False)),
        simple_cmyk(255 - stored(True)),
        decoded(synthetic.jpeg(rgb)),
        simple_cmyk(entries[index]),
    ]
    return (410, 150), [
        Layer((90, 0, 0, 60, 10 + 100 * (i % 4), 80 - 70 * (i // 4)), picture)
        for i, picture in enumerate(pictures)
    ]


def strips():
    rgb = synthetic.picture(300, 200)
    return (340, 95), [
        Layer((120, 0, 0, 73, 10.3, 10.1), rgb),
        Layer((117, 0, 0, 73, 140.2, 10.1), rgb),
        Layer((60, 0, 0, 73, 270.4, 10.1), np.zeros(3)),
    ]


def page(code, shape):
    lines = 32 if DPI == 300 else 64
    sheets = {"3": images, "4": masks, "a": spaces, "b": strips}
    if code in sheets:
        size, layers = sheets[code]()
        return compose(layers, size, shape, 16 if DPI == 300 else 24)
    sizes = {"9": (3000, 3000), "c": (3460, 3460), "d": (4096, 4096), "e": (4096, 4096), "6": (2480, 3508)}
    width, height = sizes.get(code, (2100, 2970))
    if code == "e":
        ink = synthetic.inks(width, height)
        color = simple_cmyk(255 - decoded(synthetic.cmyk_jpeg(ink, False)).astype(int))
    else:
        color = synthetic.picture(width, height)
        if code == "6":
            color = decoded(synthetic.jpeg(color))
    masked = code in "79c"
    alpha = synthetic.soft(width, height) / 255 if masked else np.ones((height, width))
    color = color.astype(np.float64)
    if code in "89cd":
        return turned(color, alpha, shape, 0.05, lines)
    return straight(color, alpha, shape)


def main():
    codes = "0123456789abcde"
    for code in ONLY:
        actual = output(codes.index(code))
        difference = np.abs(actual - page(code, actual.shape[:2]))
        worst = difference.max(axis=-1)
        print(
            f"頁 {code}，{DPI} DPI：平均差 {difference.mean():.3f}，"
            f"差 > 16 佔 {100 * (worst > 16).mean():.3f}%，最大 {worst.max():.0f}",
            flush=True,
        )


main()
