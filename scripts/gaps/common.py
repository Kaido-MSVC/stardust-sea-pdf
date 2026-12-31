"""對照程式共用的 PDF 產生、繪製與量測。只供本機使用。

需要 numpy、Pillow 與 pypdfium2。文件由程式產生，不含任何真實資料。
"""

import subprocess
from pathlib import Path

import numpy as np
import pypdfium2
from PIL import Image, ImageDraw


def stream(entries: bytes, data: bytes) -> bytes:
    return b"<< %s /Length %d >>\nstream\n" % (entries, len(data)) + data + b"\nendstream"


def pdf(pages: list[tuple[bytes, bytes, bytes]], size: tuple[int, int], objects: list[bytes], catalog: bytes = b"") -> bytes:
    """每頁為（內容、資源、頁面字典的其他項目）。`objects` 由物件 10 起編號。"""
    first = 10 + len(objects)
    kids = b" ".join(b"%d 0 R" % (first + 2 * k) for k in range(len(pages)))
    bodies = {1: b"<< /Type /Catalog /Pages 2 0 R %s >>" % catalog, 2: b"<< /Type /Pages /Count %d /Kids [%s] >>" % (len(pages), kids)}
    bodies.update({10 + k: body for k, body in enumerate(objects)})
    for k, (content, resources, extra) in enumerate(pages):
        number = first + 2 * k
        bodies[number] = b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 %d %d] /Contents %d 0 R /Resources << %s >> %s >>" % (*size, number + 1, resources, extra)
        bodies[number + 1] = stream(b"", content)
    out, offsets = bytearray(b"%PDF-1.7\n"), {}
    for number, body in sorted(bodies.items()):
        offsets[number] = len(out)
        out += b"%d 0 obj\n" % number + body + b"\nendobj\n"
    total, start = max(bodies) + 1, len(out)
    out += b"xref\n0 %d\n" % total
    for number in range(total):
        out += b"%010d 00000 n \n" % offsets[number] if number in offsets else b"0000000000 65535 f \n"
    out += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (total, start)
    return bytes(out)


def ours(program: Path, source: Path, folder: Path, dpi: int, *flags: str) -> tuple[list[Image.Image], str]:
    folder.mkdir(parents=True, exist_ok=True)
    for old in folder.glob("*.png"):
        old.unlink()
    done = subprocess.run(
        [program, "--render-candidate", source, folder, "--dpi", str(dpi), *flags],
        capture_output=True, text=True, encoding="utf-8", check=False,
    )
    pages = []
    for path in sorted(folder.glob("*.png")):
        image = Image.open(path).convert("RGBA")
        pages.append(Image.alpha_composite(Image.new("RGBA", image.size, "white"), image).convert("RGB"))
    return pages, done.stdout + done.stderr


def pdfium(source: Path, dpi: int, *, forms: bool = False) -> list[Image.Image]:
    document = pypdfium2.PdfDocument(source)
    if forms:
        document.init_forms()
    return [page.render(scale=dpi / 72).to_pil().convert("RGB") for page in document]


def difference(a: Image.Image, b: Image.Image) -> tuple[float, float]:
    """平均差（0 至 255），以及差距超過 32 階的像素比例。"""
    b = b.resize(a.size) if a.size != b.size else b
    gap = np.abs(np.asarray(a, float) - np.asarray(b, float)).max(axis=2)
    return float(gap.mean()), float((gap > 32).mean())


def sheet(rows: list[tuple[str, list[Image.Image]]], output: Path) -> None:
    """每列一個項目，由左至右並排。"""
    width = max(sum(image.width + 8 for image in images) for _, images in rows)
    height = sum(max(image.height for image in images) + 22 for _, images in rows)
    page, y = Image.new("RGB", (width, height), "white"), 0
    draw = ImageDraw.Draw(page)
    for title, images in rows:
        draw.text((4, y + 4), title, fill="black")
        x = 0
        for image in images:
            page.paste(image, (x, y + 20))
            draw.rectangle((x, y + 20, x + image.width - 1, y + 19 + image.height), outline="#bbb")
            x += image.width + 8
        y += max(image.height for image in images) + 22
    output.parent.mkdir(parents=True, exist_ok=True)
    page.save(output)
