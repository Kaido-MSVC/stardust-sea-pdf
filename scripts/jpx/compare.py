"""將 JPEG 2000 樣本包成 PDF，比較本專案與 PDFium 解出的像素。只供本機使用。

用法：python compare.py <dump_images 執行檔> <暫存資料夾>
需要 numpy、Pillow 與 pypdfium2。
"""

import subprocess
import sys
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parents[2]
FIXTURES = ROOT / "crates/stardust-sea-pdf-engine/tests/fixtures/jpx"
sys.path.insert(0, str(FIXTURES))
import generate  # noqa: E402

COLORS = {"indexed": b"/ColorSpace [/Indexed /DeviceRGB 3 <FF000000A000141EC8FAF00A>]"}


def main() -> None:
    dump, folder = Path(sys.argv[1]).resolve(), Path(sys.argv[2])
    folder.mkdir(parents=True, exist_ok=True)
    names = []
    for line in (FIXTURES / "manifest.txt").read_text(encoding="utf-8").splitlines():
        name, _, _, wanted = line.split()
        data = (FIXTURES / name).read_bytes()
        entries = COLORS.get(wanted, b"")
        stem = name.replace(".", "_")
        (folder / f"{stem}.pdf").write_bytes(generate.wrap(data, entries))
        names.append((stem, data, entries))
    files = [str(folder / f"{stem}.pdf") for stem, _, _ in names]
    done = subprocess.run([str(dump), str(folder), *files], capture_output=True, encoding="utf-8", check=True)
    print("\n".join(line for line in done.stdout.splitlines() if "警告" in line))
    print("樣本\t尺寸\t不同的色彩值\t最大差異\t超過 2 的比例")
    for stem, data, entries in names:
        raw = (folder / f"{stem}-0-0.pam").read_bytes()
        end = raw.index(b"ENDHDR\n") + 7
        width, height = (int(raw.split(key)[1].split()[0]) for key in (b"WIDTH", b"HEIGHT"))
        ours = np.frombuffer(raw, np.uint8, offset=end).reshape(height, width, 4)[:, :, :3].astype(int)
        try:
            theirs = generate.pdfium(data, entries).astype(int)
        except Exception as error:  # noqa: BLE001
            print(f"{stem}\t{width}x{height}\tPDFium 無法解碼：{error}")
            continue
        if theirs.ndim == 2:
            theirs = np.repeat(theirs[:, :, None], 3, axis=2)
        if theirs.shape != ours.shape:
            print(f"{stem}\t{width}x{height}\tPDFium 的尺寸為 {theirs.shape}")
            continue
        error = np.abs(ours - theirs)
        print(f"{stem}\t{width}x{height}\t{np.count_nonzero(error)}\t{error.max()}\t{np.mean(error > 2):.2%}")


if __name__ == "__main__":
    main()
