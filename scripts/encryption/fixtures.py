"""以 qpdf 產生加密測資。用法：python fixtures.py <qpdf 路徑> [檔名（不含副檔名）…]

指定檔名時只產生這些檔案，否則全部重新產生。

原始檔 plain.pdf 為合成內容，涵蓋需要解密的字串（連結位址、索引色表）
與串流（內容、JPEG、樣本、中繼資料）。固定 ID 與 IV，因此除 AES-256 外，重跑得到相同檔案。
"""

import hashlib
import subprocess
import sys
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
FIXTURES = ROOT / "crates/stardust-sea-pdf-engine/tests/fixtures"
TARGET = FIXTURES / "encrypted"
METADATA = b"<x:xmpmeta xmlns:x='adobe:ns:meta/'/>"


def stream(entries: str, data: bytes) -> bytes:
    return b"<< %s /Length %d >>\nstream\n%s\nendstream" % (entries.encode(), len(data), data)


PAD = bytes.fromhex("28bf4e5e4e758a4164004e56fffa01082e2e00b6d0683e802f0ca9fe6453697a")
OWNER = bytes(range(32))
FILE_ID = bytes(range(16))


def rc4(key: bytes, data: bytes) -> bytes:
    state = list(range(256))
    j = 0
    for i in range(256):
        j = (j + state[i] + key[i % len(key)]) % 256
        state[i], state[j] = state[j], state[i]
    output = bytearray()
    i = j = 0
    for byte in data:
        i = (i + 1) % 256
        j = (j + state[i]) % 256
        state[i], state[j] = state[j], state[i]
        output.append(byte ^ state[(state[i] + state[j]) % 256])
    return bytes(output)


class Sealed:
    """qpdf 無法產生的 RC4 金鑰長度與 Crypt 濾鏡，獨立實作並以 qpdf 驗證。"""

    def __init__(self, bits: int, version: int) -> None:
        self.length = bits // 8
        revision = 4 if version == 4 else 3
        permissions = (-4 & 0xFFFFFFFF).to_bytes(4, "little")
        key = hashlib.md5(PAD + OWNER + permissions + FILE_ID).digest()
        for _ in range(50):
            key = hashlib.md5(key[: self.length]).digest()
        self.key = key[: self.length]
        user = hashlib.md5(PAD + FILE_ID).digest()
        for turn in range(20):
            user = rc4(bytes(byte ^ turn for byte in self.key), user)
        filters = b"/CF << /StdCF << /CFM /V2 /Length 16 >> >> /StmF /StdCF /StrF /StdCF " if version == 4 else b""
        self.trailer = b"/ID [<%s> <%s>] /Encrypt << /Filter /Standard /V %d /R %d /Length %d %s/P -4 /O <%s> /U <%s> >>" % (
            FILE_ID.hex().encode(), FILE_ID.hex().encode(), version, revision, bits, filters,
            OWNER.hex().encode(), (user + bytes(16)).hex().encode(),
        )

    def __call__(self, number: int, data: bytes) -> bytes:
        key = hashlib.md5(self.key + number.to_bytes(3, "little") + bytes(2)).digest()
        return rc4(key[: min(self.length + 5, 16)], data)


def plain(sealed: Sealed | None = None, crypt: bool = False) -> bytes:
    def seal(number: int, data: bytes) -> bytes:
        return sealed(number, data) if sealed else data

    def text(number: int, data: bytes) -> bytes:
        return b"<%s>" % seal(number, data).hex().encode()

    # Identity 的內容串流不加密，指名 StdCF 的樣本照常加密。
    flate = "/Filter /FlateDecode"
    samples = ""
    if crypt:
        flate = "/Filter [/Crypt /FlateDecode] /DecodeParms [<< /Name /Identity >> null]"
        samples = " /Filter /Crypt /DecodeParms << /Name /StdCF >>"
    content = b"""1 0 0 rg 10 10 30 20 re f
q 40 0 0 40 50 10 cm /P Do Q
q 80 0 0 4 10 60 cm /J Do Q
0 0 1 rg 10 70 20 20 re f
"""
    jpeg = (FIXTURES / "p3-image/half.jpg").read_bytes()
    bodies = [
        b"<< /Type /Catalog /Pages 2 0 R /Metadata 9 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Annots [7 0 R] "
        b"/Resources << /XObject << /P 5 0 R /J 6 0 R >> >> >>",
        stream(flate, zlib.compress(content) if crypt else seal(4, zlib.compress(content))),
        # 索引色表是字串。沒有解密時顏色會不同。
        stream(
            "/Type /XObject /Subtype /Image /Width 2 /Height 2 /BitsPerComponent 8 "
            f"/ColorSpace [/Indexed /DeviceRGB 3 {text(5, bytes.fromhex('FF000000FF000000FFFFFF00')).decode()}]{samples}",
            seal(5, bytes([0, 1, 2, 3])),
        ),
        stream(
            "/Type /XObject /Subtype /Image /Width 3001 /Height 8 /BitsPerComponent 8 "
            "/ColorSpace /DeviceRGB /Filter /DCTDecode",
            seal(6, jpeg),
        ),
        b"<< /Type /Annot /Subtype /Link /Rect [10 10 40 30] /Border [0 0 0] /A 8 0 R >>",
        b"<< /S /URI /URI %s >>" % text(8, b"https://example.com/(a)"),
        stream("/Type /Metadata /Subtype /XML", seal(9, METADATA)),
    ]
    pdf = bytearray(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
    offsets = []
    for number, body in enumerate(bodies, 1):
        offsets.append(len(pdf))
        pdf += b"%d 0 obj\n%s\nendobj\n" % (number, body)
    start = len(pdf)
    pdf += b"xref\n0 %d\n0000000000 65535 f \n" % (len(bodies) + 1)
    for offset in offsets:
        pdf += b"%010d 00000 n \n" % offset
    extra = sealed.trailer if sealed else b""
    pdf += b"trailer\n<< /Size %d /Root 1 0 R %s>>\nstartxref\n%d\n%%%%EOF\n" % (len(bodies) + 1, extra, start)
    return bytes(pdf)


def main() -> None:
    qpdf, *chosen = sys.argv[1:]
    TARGET.mkdir(exist_ok=True)
    source = TARGET / "plain.pdf"
    source.write_bytes(plain())
    for name, sealed, crypt in (
        ("rc4-64", Sealed(64, 2), False),
        ("rc4-104", Sealed(104, 2), False),
        ("rc4-crypt", Sealed(128, 4), True),
    ):
        if chosen and name not in chosen:
            continue
        target = TARGET / f"{name}.pdf"
        target.write_bytes(plain(sealed, crypt))
        subprocess.run([qpdf, "--check", str(target)], check=True, stdout=subprocess.DEVNULL)
    text = FIXTURES / "p3-font/vertical.pdf"

    def encrypt(name: str, base: Path, bits: int, *options: str, user: str = "", owner: str = "owner", extra: tuple[str, ...] = ()) -> None:
        if chosen and name not in chosen:
            return
        # 中文密碼沒有對應的 PDFDocEncoding，直接採用 UTF-8。
        mode = "bytes" if name.startswith("chinese") else "auto"
        command = [qpdf, f"--password-mode={mode}", "--allow-weak-crypto", "--static-id", "--static-aes-iv", *extra, "--encrypt"]
        command += [f"--user-password={user}", f"--owner-password={owner}", f"--bits={bits}", *options, "--"]
        subprocess.run([*command, str(base), str(TARGET / f"{name}.pdf")], check=True)

    encrypt("rc4-40", source, 40)
    encrypt("rc4-128", source, 128, "--use-aes=n")
    encrypt("rc4-128-v4", source, 128, "--use-aes=n", "--force-V4")
    encrypt("aes-128", source, 128, "--use-aes=y")
    encrypt("aes-128-objects", source, 128, "--use-aes=y", extra=("--object-streams=generate",))
    encrypt("aes-128-metadata", source, 128, "--use-aes=y", "--cleartext-metadata")
    encrypt("aes-256", source, 256)
    encrypt("aes-256-objects", source, 256, extra=("--object-streams=generate",))
    encrypt("aes-256-metadata", source, 256, "--cleartext-metadata")
    encrypt("aes-256-r5", source, 256, "--force-R5")
    encrypt("aes-256-r5-objects", source, 256, "--force-R5", extra=("--object-streams=generate",))
    encrypt("aes-256-r5-metadata", source, 256, "--force-R5", "--cleartext-metadata")
    encrypt("aes-256-owner", source, 256, "--allow-insecure", user="user", owner="")
    encrypt("aes-256-r5-owner", source, 256, "--allow-insecure", "--force-R5", user="user", owner="")
    encrypt("password-aes-256", source, 256, user="user")
    encrypt("password-aes-256-r5", source, 256, "--force-R5", user="user")
    encrypt("password-rc4", source, 128, "--use-aes=n", user="user")
    encrypt("password-aes", source, 128, "--use-aes=y", user="user")
    encrypt("password-rc4-40", source, 40, user="user")
    methods = (
        ("rc4-40", 40, ()),
        ("rc4", 128, ("--use-aes=n",)),
        ("aes", 128, ("--use-aes=y",)),
        ("aes-256-r5", 256, ("--force-R5",)),
        ("aes-256", 256, ()),
    )
    for name, bits, options in methods:
        # 使用者密碼超過 32 位元組，RC4 與 AES-128 只採用前面的部分。
        encrypt(f"chinese-{name}", source, bits, *options, user="這是一個用來測試的使用者密碼", owner="擁有者密碼")
        encrypt(f"locked-{name}", text, bits, *options, "--extract=n", user="user")
        encrypt(f"same-{name}", text, bits, *options, "--extract=n", user="same", owner="same")
    encrypt("latin-aes", source, 128, "--use-aes=y", user="café", owner="propriété")
    # 180 位元組。qpdf 使用完整內容，不截斷為 127 位元組。
    for name, bits, options in methods[3:]:
        encrypt(f"long-{name}", source, bits, *options, user="長密碼" * 20, owner="擁有者" * 20)
    encrypt("text", text, 128, "--use-aes=y")
    encrypt("text-no-copy", text, 128, "--use-aes=y", "--extract=n")
    encrypt("text-no-copy-40", text, 40, "--extract=n")
    encrypt("text-256", text, 256)
    encrypt("text-no-copy-256", text, 256, "--extract=n")
    encrypt("text-no-copy-256-r5", text, 256, "--force-R5", "--extract=n")


if __name__ == "__main__":
    main()
