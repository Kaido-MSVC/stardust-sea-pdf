"""比較 DOCX 內嵌的圖片與 JPEG 2000 原本的解碼結果。只供本機使用。

用法：python quality.py <stardust-sea-pdf 執行檔> <dump_images 執行檔> <暫存資料夾> [PDF...]
沒有指定 PDF 時使用有失真的測試樣本。需要 numpy、Pillow 與 pypdfium2。
"""

import io
import subprocess
import sys
import zipfile
from pathlib import Path

import numpy as np
from PIL import Image

FIXTURES = Path(__file__).resolve().parents[2] / "crates/stardust-sea-pdf-engine/tests/fixtures/jpx"
sys.path.insert(0, str(FIXTURES))
import generate  # noqa: E402


def main() -> None:
    program, dump = (str(Path(name).resolve()) for name in sys.argv[1:3])
    folder = Path(sys.argv[3])
    folder.mkdir(parents=True, exist_ok=True)
    files = [Path(name) for name in sys.argv[4:]]
    if not files:
        for path in sorted([*FIXTURES.glob("*real*.j*"), *FIXTURES.glob("*lossy.j2k"), FIXTURES / "mixed-wavelets.j2k"]):
            target = folder / f"{path.stem}.pdf"
            target.write_bytes(generate.wrap(path.read_bytes(), b""))
            files.append(target)
    print("樣本\t格式\t位元組\t最大差\t平均差\tPSNR")
    for path in dict.fromkeys(files):
        output = folder / f"{path.stem}.docx"
        output.unlink(missing_ok=True)
        subprocess.run([program, "--convert", str(path), str(output)], check=True, capture_output=True)
        subprocess.run([dump, str(folder), str(path)], check=True, capture_output=True)
        raw = (folder / f"{path.stem}-0-0.pam").read_bytes()
        end = raw.index(b"ENDHDR\n") + 7
        width, height = (int(raw.split(key)[1].split()[0]) for key in (b"WIDTH", b"HEIGHT"))
        before = np.frombuffer(raw, np.uint8, offset=end).reshape(height, width, 4)[:, :, :3].astype(int)
        with zipfile.ZipFile(output) as package:
            name = sorted(name for name in package.namelist() if "/media/" in name)[0]
            data = package.read(name)
        image = Image.open(io.BytesIO(data))
        after = np.asarray(image.convert("RGB")).astype(int)
        error = np.abs(before - after)
        noise = np.mean(error.astype(float) ** 2)
        psnr = 10 * np.log10(255**2 / noise) if noise else float("inf")
        print(f"{path.stem}\t{image.format}\t{len(data)}\t{error.max()}\t{error.mean():.2f}\t{psnr:.1f} dB")


if __name__ == "__main__":
    main()
