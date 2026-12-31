"""產生的表單外觀與 PDFium 的並排比較。需要本機的 Arial 與微軟正黑體。

用法：python forms.py <stardust-sea-pdf 執行檔> <輸出資料夾>
由左至右為本專案、PDFium。每頁一個欄位，都沒有外觀，另有一組 NeedAppearances 為 true 而
外觀過時的欄位。文件由本程式產生。
"""

import sys
import tempfile
from pathlib import Path

from common import difference, ours, pdf, pdfium, sheet, stream

SIZE = (220, 80)
BOX = b"/MK << /BC [.2 .3 .6] /BG [.95 .97 1] >>"
HELV = b"/DA (/Helv 12 Tf 0 0 .5 rg)"
AUTO = b"/DA (/Helv 0 Tf 0 g)"


def text(value: str) -> bytes:
    return b"<FEFF" + value.encode("utf-16-be").hex().upper().encode() + b">"


CJK = "中文欄位：這是一段會自動換行的說明文字，夾雜 English words 與標點。第二句話。"
LINES = "First line of a longer paragraph that wraps.\rSecond line."
OPTIONS = b"/Opt [(Alpha) [(b) (Beta shown)] (Gamma) (Delta) (Epsilon)]"

FIELDS = [
    ("text 12pt", b"/FT /Tx /V (Hello, form) " + HELV + BOX),
    ("text auto size", b"/FT /Tx /V (Auto size) " + AUTO + BOX),
    ("text centred", b"/FT /Tx /Q 1 /V (Centre) " + HELV + BOX),
    ("text right", b"/FT /Tx /Q 2 /V (Right) " + HELV + BOX),
    ("text overflow", b"/FT /Tx /Q 2 /V (A value that is much too long to fit in this field) " + HELV + BOX),
    ("text Chinese", b"/FT /Tx /V " + text("王小明 Wang") + HELV + BOX),
    ("password", b"/FT /Tx /Ff 8192 /V (secret) " + HELV + BOX),
    ("multiline", b"/FT /Tx /Ff 4096 /V " + text(LINES) + b"/DA (/Helv 10 Tf 0 g)" + BOX),
    ("multiline auto", b"/FT /Tx /Ff 4096 /V " + text(LINES * 3) + AUTO + BOX),
    ("multiline Chinese", b"/FT /Tx /Ff 4096 /V " + text(CJK) + b"/DA (/Helv 11 Tf 0 g)" + BOX),
    ("comb", b"/FT /Tx /Ff 16777216 /MaxLen 8 /V (AB12CD) " + HELV + BOX),
    ("comb auto", b"/FT /Tx /Ff 16777216 /MaxLen 6 /V (123456) " + AUTO + BOX),
    ("combo", b"/FT /Ch /Ff 131072 /V (b) " + OPTIONS + HELV + BOX),
    ("combo editable", b"/FT /Ch /Ff 393216 /V (other) " + OPTIONS + HELV + BOX),
    ("list", b"/FT /Ch /V (b) /I [1] " + OPTIONS + HELV + BOX),
    ("list TI, two selected", b"/FT /Ch /Ff 2097152 /TI 1 /I [1 3] /V [(b) (Delta)] " + OPTIONS + HELV + BOX),
    ("dashed", b"/FT /Tx /V (Dashed) /BS << /W 2 /S /D /D [6 3] >> " + HELV + BOX),
    ("bevelled", b"/FT /Tx /V (Beveled) /BS << /W 2 /S /B >> " + HELV + BOX),
    ("inset", b"/FT /Tx /V (Inset) /BS << /W 2 /S /I >> " + HELV + BOX),
    ("underline", b"/FT /Tx /V (Underline) /BS << /W 2 /S /U >> " + HELV + BOX),
    ("rotated 90", b"/FT /Tx /V (Up) /MK << /R 90 /BC [0] >> " + HELV),
    ("rotated 180", b"/FT /Tx /V (Down) /MK << /R 180 /BC [0] >> " + HELV),
    ("rotated 270", b"/FT /Tx /V (270) /MK << /R 270 /BC [0] >> " + HELV),
] + [
    (f"checkbox {mark}", b"/FT /Btn /V /Yes /AS /Yes /DA (/ZaDb 0 Tf 0 g) /MK << /BC [0] /CA (%s) >>" % mark.encode())
    for mark in "4l8unH"
] + [
    ("checkbox off", b"/FT /Btn /V /Off /AS /Off /MK << /BC [0] /CA (4) >>"),
    ("radio on", b"/FT /Btn /Ff 32768 /V /A /AS /A /DA (/ZaDb 0 Tf 0 g) /MK << /BC [0] /BG [.9] /CA (l) >>"),
    ("radio off", b"/FT /Btn /Ff 32768 /V /Off /AS /Off /MK << /BC [0] /CA (l) >>"),
]
STALE = b"/AP << /N 11 0 R >>"


def main() -> None:
    program, output = Path(sys.argv[1]), Path(sys.argv[2])
    rows = []
    for need, title in ((b"false", ""), (b"true", "stale, NeedAppearances: ")):
        fields = FIELDS if need == b"false" else FIELDS[:1] + FIELDS[10:11] + FIELDS[12:13]
        objects = [
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
            stream(b"/Type /XObject /Subtype /Form /BBox [0 0 200 60] /Resources << /Font << /F 10 0 R >> >>",
                   b"/Tx BMC BT /F 12 Tf 5 25 Td (Old value) Tj ET EMC"),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /ZapfDingbats >>",
        ]
        pages, names = [], []
        for name, entries in fields:
            tall = any(word in name for word in ("multiline", "list", "rotated"))
            small = "checkbox" in name or "radio" in name
            rect = b"[10 10 40 40]" if small else b"[10 10 210 70]" if tall else b"[10 25 210 50]"
            number = 10 + len(objects)
            objects.append(
                b"<< /Type /Annot /Subtype /Widget /F 4 /T (f%d) /Rect %s %s %s >>"
                % (number, rect, entries, STALE if need == b"true" else b"")
            )
            names.append(b"%d 0 R" % number)
            pages.append((b"", b"", b"/Annots [%d 0 R]" % number))
        catalog = (
            b"/AcroForm << /NeedAppearances %s /DR << /Font << /Helv 10 0 R /ZaDb 12 0 R >> >> /DA (/Helv 0 Tf 0 g) /Fields [%s] >>"
            % (need, b" ".join(names))
        )
        with tempfile.TemporaryDirectory() as folder:
            source = Path(folder) / "forms.pdf"
            source.write_bytes(pdf(pages, SIZE, objects, catalog))
            mine, log = ours(program, source, Path(folder) / "out", 144, "--system-fonts")
            theirs = pdfium(source, 144, forms=True)
        print(log)
        for (name, _), a, b in zip(fields, mine, theirs, strict=True):
            gap = difference(a, b)
            print(f"{title}{name}: {gap[0]:.2f} / {gap[1]:.2%}")
            rows.append((f"{title}{name}   {gap[0]:.2f} / {gap[1]:.2%}", [a, b]))
    half = (len(rows) + 1) // 2
    sheet(rows[:half], output / "forms-1.png")
    sheet(rows[half:], output / "forms-2.png")


if __name__ == "__main__":
    main()
