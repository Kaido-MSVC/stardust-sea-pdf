"""產生 300 DPI A4 的合成掃描頁，供量測時間與記憶體。只供本機使用。

用法：python pages.py <輸出資料夾> [各不相同的頁數]。需要 numpy 與 Pillow。
指定頁數時只產生 unique-<頁數>.pdf，每頁的內容與雜訊都不同。
"""

import io
import sys
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFilter, ImageFont

WIDTH, HEIGHT = 2480, 3508


def page(seed: int) -> Image.Image:
    """紙張底色與雜訊、內文、色塊與一張漸層照片。"""
    rng = np.random.default_rng(seed)
    image = Image.new("RGB", (WIDTH, HEIGHT), (246, 243, 236))
    draw = ImageDraw.Draw(image)
    font = ImageFont.load_default(size=42)
    words = "scanned page sample text with several words of different length".split()
    for line in range(40):
        text = " ".join(rng.choice(words, 12))
        draw.text((200, 220 + line * 62), text[:88], fill=(35, 33, 40), font=font)
    y, x = np.mgrid[0:700, 0:1000]
    photo = np.stack([128 + 90 * np.sin(x / 60 + seed), 128 + 90 * np.cos(y / 45), (x + y) % 256], axis=2)
    image.paste(Image.fromarray(photo.astype(np.uint8)), (240, 2740))
    draw.rectangle((1350, 2760, 2200, 3300), fill=(40, 90, 170))
    image = image.filter(ImageFilter.GaussianBlur(0.8))
    noise = rng.normal(0, 3.0, (HEIGHT, WIDTH, 1))
    return Image.fromarray((np.asarray(image) + noise).clip(0, 255).astype(np.uint8))


def encode(image: Image.Image, **options: object) -> bytes:
    output = io.BytesIO()
    image.save(output, "JPEG2000", **options)
    return output.getvalue()


def pdf(images: list[bytes], pages: int, size: tuple[int, int] = (WIDTH, HEIGHT)) -> bytes:
    """每頁一張圖片，依序重複使用但各自存放。"""
    bodies = {1: b"<< /Type /Catalog /Pages 2 0 R >>"}
    kids = " ".join(f"{3 + 3 * at} 0 R" for at in range(pages))
    bodies[2] = f"<< /Type /Pages /Count {pages} /Kids [{kids}] >>".encode()
    content = b"595 0 0 842 0 0 cm /X Do"
    for at in range(pages):
        first, data = 3 + 3 * at, images[at % len(images)]
        bodies[first] = (
            f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents {first + 1} 0 R "
            f"/Resources << /XObject << /X {first + 2} 0 R >> >> >>"
        ).encode()
        bodies[first + 1] = b"<< /Length %d >>\nstream\n%s\nendstream" % (len(content), content)
        bodies[first + 2] = (
            f"<< /Type /XObject /Subtype /Image /Width {size[0]} /Height {size[1]} "
            f"/Filter /JPXDecode /Length {len(data)} >>\nstream\n"
        ).encode() + data + b"\nendstream"
    output, offsets = bytearray(b"%PDF-1.7\n"), []
    for number in sorted(bodies):
        offsets.append(len(output))
        output += b"%d 0 obj\n%s\nendobj\n" % (number, bodies[number])
    start = len(output)
    output += b"xref\n0 %d\n0000000000 65535 f \n" % (len(bodies) + 1)
    output += b"".join(b"%010d 00000 n \n" % at for at in offsets)
    output += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(bodies) + 1, start)
    return bytes(output)


def scan(seed: int) -> bytes:
    """三個色版各有雜訊的彩色掃描頁，9/7，壓縮 24 倍。"""
    rng = np.random.default_rng(seed + 1000)
    pixels = np.asarray(page(seed)) + rng.normal(0, 3.0, (HEIGHT, WIDTH, 3))
    image = Image.fromarray(pixels.clip(0, 255).astype(np.uint8))
    return encode(image, quality_layers=[24], irreversible=True, quality_mode="rates")


def main() -> None:
    folder = Path(sys.argv[1])
    folder.mkdir(parents=True, exist_ok=True)
    if len(sys.argv) > 2:
        count = int(sys.argv[2])
        with ProcessPoolExecutor(8) as executor:
            images = list(executor.map(scan, range(count)))
        (folder / f"unique-{count}.pdf").write_bytes(pdf(images, count))
        return
    lossy = {"irreversible": True, "quality_mode": "rates"}
    pages = [page(seed) for seed in range(5)]
    color = [encode(image, quality_layers=[24], **lossy) for image in pages]
    gray = [encode(image.convert("L"), quality_layers=[12], **lossy) for image in pages]
    files = {
        "color": (color, 1),
        "gray": (gray, 1),
        "color-lossless": ([encode(pages[0])], 1),
        "gray-lossless": ([encode(pages[0].convert("L"))], 1),
        "color-100": (color, 100),
        "gray-100": (gray, 100),
    }
    for name, (images, count) in files.items():
        (folder / f"{name}.pdf").write_bytes(pdf(images, count))
        print(name, [len(image) for image in images])
    # 600 DPI 的 A3 與單一層級：前者依解析度層級縮小，後者只能完整解碼。
    large = pages[0].resize((7016, 9921))
    (folder / "a3-600.pdf").write_bytes(pdf([encode(large, quality_layers=[24], **lossy)], 1, large.size))
    plain = pages[0].resize((4960, 7016))
    (folder / "a4-600-flat.pdf").write_bytes(pdf([encode(plain, num_resolutions=1, quality_layers=[8], **lossy)], 1, plain.size))


if __name__ == "__main__":
    main()
