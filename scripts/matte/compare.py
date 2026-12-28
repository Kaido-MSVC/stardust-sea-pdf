"""比較本專案與 PDFium 對帶 Matte 圖片的繪製結果。只供本機使用，樣本全部合成。

用法：python compare.py <stardust-sea-pdf 執行檔> <暫存資料夾>
需要 numpy、Pillow 與 pypdfium2。圖片每格 10 點，只比較各格中央，不受邊緣取樣方式影響。
"""

import subprocess
import sys
import zlib
from pathlib import Path

import numpy as np
import pypdfium2
from PIL import Image

EDGE = 16
SCALE = 2
LEVELS = np.array([0, 0, 40, 64, 90, 100, 128, 128, 150, 180, 200, 220, 240, 254, 255, 255])
SPACES = {
    "Gray": ([0.6], [[0], [1], [0.3]]),
    "RGB": ([0.8, 0.2, 0.4], [[0] * 3, [1] * 3, [0.2, 0.9, 0.4]]),
    "CMYK": ([0.2, 0.4, 0.6, 0.2], [[0] * 4, [0, 0, 0, 1], [0.9, 0.1, 0.5, 0.6]]),
}


def stream(entries: str, data: bytes) -> bytes:
    data = zlib.compress(data)
    head = f"<< /Type /XObject /Subtype /Image /Width {EDGE} /Height {EDGE} /BitsPerComponent 8 /Filter /FlateDecode {entries} /Length {len(data)} >>\nstream\n"
    return head.encode() + data + b"\nendstream"


def sample(space: str, color: list, matte: list) -> bytes:
    alpha = (LEVELS / 255)[:, None, None]
    pixels = np.array(matte) + alpha * (np.array(color) - np.array(matte))
    pixels = np.rint(np.repeat(pixels, EDGE, axis=1) * 255).astype(np.uint8)
    levels = np.repeat(LEVELS[:, None], EDGE, axis=1).astype(np.uint8)
    content = b"q 160 0 0 160 20 20 cm /I Do Q"
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>",
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /I 5 0 R >> >> >>",
        b"<< /Length %d >>\nstream\n%s\nendstream" % (len(content), content),
        stream(f"/ColorSpace /Device{space} /SMask 6 0 R", pixels.tobytes()),
        stream(f"/ColorSpace /DeviceGray /Matte {matte}".replace(",", ""), levels.tobytes()),
    ]
    output, offsets = b"%PDF-1.7\n", []
    for number, value in enumerate(objects, 1):
        offsets.append(len(output))
        output += b"%d 0 obj\n%s\nendobj\n" % (number, value)
    table = b"xref\n0 7\n0000000000 65535 f \n" + b"".join(b"%010d 00000 n \n" % at for at in offsets)
    return output + table + b"trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % len(output)


def centers(image: Image.Image) -> np.ndarray:
    # PNG 是透明底，先疊在白底上。
    image = image.convert("RGBA")
    page = Image.new("RGBA", image.size, "white")
    pixels = np.asarray(Image.alpha_composite(page, image).convert("RGB")).astype(int)
    at = (np.arange(EDGE) * 10 + 25) * SCALE
    return pixels[np.ix_(at, at)]


def main() -> None:
    program, folder = Path(sys.argv[1]).resolve(), Path(sys.argv[2])
    folder.mkdir(parents=True, exist_ok=True)
    print("色彩空間\tMatte\t最大差異")
    for space, (color, mattes) in SPACES.items():
        for index, matte in enumerate(mattes):
            stem = f"{space}-{index}"
            source = folder / f"{stem}.pdf"
            source.write_bytes(sample(space, color, matte))
            target = folder / stem
            target.mkdir(exist_ok=True)
            for old in target.iterdir():
                old.unlink()
            command = [str(program), "--render-candidate", str(source), str(target)]
            done = subprocess.run(command, capture_output=True, encoding="utf-8", check=True)
            if "警告" in done.stdout:
                print(done.stdout)
            [ours] = target.glob("*.png")
            theirs = pypdfium2.PdfDocument(source)[0].render(scale=SCALE).to_pil()
            error = np.abs(centers(Image.open(ours)) - centers(theirs)).max()
            print(f"{space}\t{matte}\t{error}")


if __name__ == "__main__":
    main()
