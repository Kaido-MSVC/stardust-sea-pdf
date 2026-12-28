"""產生大型加密檔，量測輸出解密檔的時間與峰值工作集（Windows）。只供本機使用。

用法：python measure.py <stardust-sea-pdf 執行檔> <qpdf 路徑> <暫存資料夾> [輪數=3]

內容為 40 萬個互相參照的小物件（物件串流解壓縮後超過 64 MiB），以及合計 400 MiB 的串流。
暫存資料夾須不存在，結束時刪除。
"""

import random
import shutil
import statistics
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "jpx"))
from measure import run  # noqa: E402

OBJECTS = 400_000
STREAMS = [100 << 20] + [10 << 20] * 30
GROUP = 1000


def generate(path: Path) -> None:
    source = random.Random(18)
    offsets = []
    with path.open("wb") as out:
        out.write(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")

        def add(*parts: bytes) -> None:
            offsets.append(out.tell())
            out.write(b"%d 0 obj\n" % len(offsets))
            for part in parts:
                out.write(part)
            out.write(b"\nendobj\n")

        groups = range(0, OBJECTS, GROUP)
        streams = 5 + len(groups)
        items = streams + len(STREAMS)
        numbers = b" ".join(b"%d 0 R" % number for number in range(5, items))
        add(b"<< /Type /Catalog /Pages 2 0 R /Custom [%s] >>" % numbers)
        add(b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>")
        add(b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << >> /Contents 4 0 R >>")
        add(b"<< /Length 25 >>\nstream\n0 0 1 rg 10 10 30 20 re f\nendstream")
        for start in groups:
            add(b"[%s]" % b" ".join(b"%d 0 R" % (items + index) for index in range(start, start + GROUP)))
        for size in STREAMS:
            add(b"<< /Length %d >>\nstream\n" % size, source.randbytes(size), b"\nendstream")
        for index in range(OBJECTS):
            other = items + source.randrange(OBJECTS)
            add(b"<< /Index %d /Other %d 0 R /Text (%s) >>" % (index, other, source.randbytes(80).hex().encode()))
        start = out.tell()
        out.write(b"xref\n0 %d\n0000000000 65535 f \n" % (len(offsets) + 1))
        out.writelines(b"%010d 00000 n \n" % offset for offset in offsets)
        out.write(b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(offsets) + 1, start))


def main() -> None:
    program, qpdf, folder = sys.argv[1], sys.argv[2], Path(sys.argv[3])
    rounds = int(sys.argv[4]) if len(sys.argv) > 4 else 3
    folder.mkdir()
    try:
        source, output = folder / "source.pdf", folder / "output.pdf"
        generate(source)
        for name, bits, *options in (("AES-256", "256"), ("AES-128", "128", "--use-aes=y"), ("RC4", "128", "--use-aes=n")):
            sealed = folder / "sealed.pdf"
            command = [qpdf, "--allow-weak-crypto", "--object-streams=generate", "--stream-data=preserve", "--encrypt", "--user-password=", "--owner-password=owner", f"--bits={bits}", *options, "--"]
            subprocess.run([*command, str(source), str(sealed)], check=True)
            results = []
            for _ in range(rounds):
                output.unlink(missing_ok=True)
                results.append(run([program, "--decrypt", str(sealed), str(output)]))
            times, peaks = zip(*results)
            sizes = [path.stat().st_size / 2**20 for path in (sealed, output)]
            print(f"{name}\t{statistics.median(times):.2f} s\t峰值 {max(peaks):.0f} MiB\t輸入 {sizes[0]:.0f} MiB\t輸出 {sizes[1]:.0f} MiB", flush=True)
            subprocess.run([qpdf, "--check", str(output)], check=True, stdout=subprocess.DEVNULL)
    finally:
        shutil.rmtree(folder, ignore_errors=True)


if __name__ == "__main__":
    main()
