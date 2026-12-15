"""核對本機 P2 封裝對照。只有 --candidate 模式使用已逐項核對的版面修正基準。"""

import hashlib
import struct
import sys
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path


def inspect(path, method):
    b = path.read_bytes()
    with zipfile.ZipFile(path) as z:
        assert len(z.infolist()) == len(set(z.namelist())) == 5 and z.testzip() is None
        result = {}
        for i in z.infolist():
            h = i.header_offset
            sig, v, f, m, t, d, c, s, u, n, x = struct.unpack_from("<4s5H3I2H", b, h)
            assert (
                sig == b"PK\x03\x04"
                and f == i.flag_bits
                and f & 9 == 8
                and m == i.compress_type == method
            )
            assert (c, s, u) == (0, 0, 0) and b[
                h + 30 : h + 30 + n
            ].decode() == i.filename
            p = h + 30 + n + x + i.compress_size
            dd = struct.unpack_from(
                "<3I", b, p + 4 if b[p : p + 4] == b"PK\x07\x08" else p
            )
            assert dd == (i.CRC, i.compress_size, i.file_size)
            data = z.read(i)
            xml = ET.fromstring(data)
            if i.filename.endswith(".rels"):
                for rel in xml:
                    assert (
                        "word/" if i.filename.startswith("word/") else ""
                    ) + rel.attrib["Target"] in z.namelist()
            result[i.filename] = hashlib.sha256(data).hexdigest()
            print(path.name, i.filename, f, m, c, s, u, dd, result[i.filename])
        return result


if not __debug__:
    raise SystemExit("請停用 Python 最佳化，以執行驗收斷言")

old = list(Path("target").glob("p2-candidate-*/*.docx"))
assert len(old) == 6
if sys.argv[1:2] == ["--candidate"]:
    expected = {
        "填表範例(贈與稅).docx": "2eff14dbdddadeb53c496a0d40855f93394500126558500564aa0e77911ab692",
        "減免房屋稅申報書(填寫範例).docx": "8dc4c96910c29110e811fbeeac1dd032c1f317216a8a509e1f42eefde7400c21",
        "減免房屋稅申報書(空白書表).docx": "fafa95fb25a32ded89e4fa783581a4f7d5af13810a70842b9922552ac149a957",
        "空白書表(中英並列).docx": "5d005de09ab89b0cd9a6486f3c92514b66f961891efd6051421b6b5c9bb26834",
        "遺產稅延期申報申請書(中英文併列).docx": "8d6be89baebd457ee4c0b411d91e4db7c22643217c69ce6c2fb47722bd51cdf2",
        "遺產稅案件委任書(中英併列).docx": "7d27279dfbb0b72e2bcbd1866e7504469f36cbb8a82d9b239e99b8cbfeb4a8ba",
    }
    other = Path(sys.argv[2])
    for file in old:
        parts = inspect(file, 0)
        parts["word/document.xml"] = expected[file.name]
        assert inspect(other / file.name, 8) == parts, file.name
    print("6/6 candidate matches 0c0c6c7")
else:
    other = (
        Path(sys.argv[1])
        if len(sys.argv) > 1
        else next(Path("target").glob("p2-docx-*/diagnostic-deflate-*"))
    )
    for file in old:
        assert inspect(file, 0) == inspect(other / file.name, 8), file.name
    print("6/6 identical")
