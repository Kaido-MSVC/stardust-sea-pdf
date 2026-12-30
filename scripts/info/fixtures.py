"""以 qpdf 產生含附件與頁面標籤的合成 PDF。

用法：python scripts/info/fixtures.py <qpdf 路徑>
輸出到 tests/fixtures/qpdf，並以 `qpdf --show-attachment` 核對附件內容。
"""

import subprocess
import sys
import tempfile
from pathlib import Path

PAGES = 8
LABELS = ["1:r", "3:D", "5:D/7/附錄-", "6:A/27", "7:R/4/第", "8:/1/封底"]
DATE = "D:20261230120000+08'00'"
# 鍵、檔名、說明、類型與內容。
FILES = [
    ("a", "說明文件.txt", "中文說明", "text/plain", "附件內容：測試\n".encode() * 50),
    ("b", "data.bin", "", "application/octet-stream", bytes((i * 7 + i // 256) % 256 for i in range(5000))),
    ("c", "empty.txt", "", "text/plain", b""),
    ("鍵", "../上層/資料.csv", "路徑", "text/csv", b"1,2\n"),
]


def blank() -> bytes:
    """只有空白頁的 PDF。"""
    kids = " ".join(f"{index + 3} 0 R" for index in range(PAGES))
    bodies = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        f"<< /Type /Pages /Count {PAGES} /Kids [{kids}] /MediaBox [0 0 200 100] >>",
        *["<< /Type /Page /Parent 2 0 R /Resources << >> >>"] * PAGES,
    ]
    pdf, offsets = b"%PDF-1.7\n", []
    for number, body in enumerate(bodies, 1):
        offsets.append(len(pdf))
        pdf += f"{number} 0 obj\n{body}\nendobj\n".encode()
    table = "".join(f"{offset:010} 00000 n \n" for offset in offsets)
    size = len(bodies) + 1
    tail = f"xref\n0 {size}\n0000000000 65535 f \n{table}trailer\n<< /Size {size} /Root 1 0 R >>\n"
    return pdf + f"{tail}startxref\n{len(pdf)}\n%%EOF\n".encode()


def main() -> None:
    qpdf = sys.argv[1]
    target = Path(__file__).parents[2] / "tests/fixtures/qpdf"
    target.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as folder:
        source = Path(folder, "blank.pdf")
        source.write_bytes(blank())
        options = ["--set-page-labels", *LABELS, "--"]
        for index, (key, name, description, kind, data) in enumerate(FILES):
            path = Path(folder, f"{index}.bin")
            path.write_bytes(data)
            options += ["--add-attachment", str(path), f"--key={key}", f"--filename={name}"]
            options += [f"--mimetype={kind}", f"--creationdate={DATE}", f"--moddate={DATE}"]
            options += [f"--description={description}"] if description else []
            options += ["--"]
        # 固定的識別碼與初始向量只用於測試檔，讓結果可以重現。
        fixed = ["--static-id", "--static-aes-iv", "--object-streams=generate"]
        locked = ["--encrypt", "user", "owner", "256", "--"]
        for output, more in [("plain.pdf", []), ("aes-256.pdf", locked)]:
            path = target / output
            subprocess.run([qpdf, source, *fixed, *more, *options, path], check=True)
            password = ["--password=user"] if more else []
            subprocess.run([qpdf, *password, "--check", path], check=True, stdout=subprocess.DEVNULL)
            for key, *_, data in FILES:
                command = [qpdf, *password, f"--show-attachment={key}", path]
                found = subprocess.run(command, check=True, capture_output=True).stdout
                assert found == data, key


if __name__ == "__main__":
    main()
