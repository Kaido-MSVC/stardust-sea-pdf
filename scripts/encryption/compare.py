"""逐物件比較兩份沒有加密的 PDF。用法：python compare.py <qpdf 路徑> <A.pdf> <B.pdf>

由 Root 與 Info 同時走訪兩份檔案，比較值與未解碼的串流資料。忽略物件編號、排列、交叉引用格式、
Length，以及值為 null 的字典項目。只列出差異的位置與種類，不列出內容。
以 qpdf 解密時須加上 --stream-data=preserve，否則串流會重新壓縮。
"""

import json
import re
import subprocess
import sys
import tempfile
import zlib
from decimal import Decimal
from pathlib import Path

REFERENCE = re.compile(r"\d+ \d+ R")


class Document:
    def __init__(self, qpdf: str, path: str, folder: Path) -> None:
        output = folder / "document.json"
        prefix = folder / "stream"
        command = [qpdf, "--json=2", "--json-key=qpdf", "--json-stream-data=file", f"--json-stream-prefix={prefix}", "--decode-level=none"]
        # 離開碼 3 表示只有警告。
        code = subprocess.run([*command, path, str(output)], stderr=subprocess.DEVNULL).returncode
        if code not in (0, 3):
            sys.exit(f"qpdf 無法讀取 {path}")
        _, self.objects = json.loads(output.read_text(encoding="utf-8"), parse_float=Decimal)["qpdf"]

    def settle(self, value: object) -> tuple[object, object]:
        """解開參照，回傳用來避免重複走訪的鍵與內容。"""
        key = None
        for _ in range(64):
            if not (isinstance(value, str) and REFERENCE.fullmatch(value)):
                break
            key = value
            found = self.objects.get(f"obj:{value}", {"value": None})
            value = found["value"] if "value" in found else found["stream"]
            if "stream" in found:
                return key, ("stream", value)
        return key, value

    def fields(self, value: dict, is_stream: bool = False) -> dict:
        kept = {key: item for key, item in value.items() if self.settle(item)[1] is not None}
        if is_stream:
            kept.pop("/Length", None)
        return kept


def content(path: str) -> bytes:
    return Path(path).read_bytes()


def compare(a: Document, b: Document) -> tuple[int, list[str]]:
    trailers = [document.objects["trailer"]["value"] for document in (a, b)]
    waiting = [(key, trailers[0].get(key), trailers[1].get(key)) for key in ("/Root", "/Info")]
    seen: set[tuple[object, object]] = set()
    differences = []
    while waiting:
        place, left, right = waiting.pop()
        (left_key, left), (right_key, right) = a.settle(left), b.settle(right)
        if left_key and right_key:
            if (left_key, right_key) in seen:
                continue
            seen.add((left_key, right_key))
        if isinstance(left, tuple) and isinstance(right, tuple):
            data = [content(stream[1]["datafile"]) for stream in (left, right)]
            left, right = a.fields(left[1]["dict"], True), b.fields(right[1]["dict"], True)
            if data[0] != data[1] and left.get("/Type") == "/Metadata":
                # qpdf 輸出沒有加密的檔案時，一律解壓縮中繼資料。
                for index, fields in enumerate((left, right)):
                    if fields.pop("/Filter", None) == "/FlateDecode":
                        data[index] = zlib.decompress(data[index])
            if data[0] != data[1]:
                differences.append(f"{place}：串流資料不同")
        elif isinstance(left, dict) and isinstance(right, dict):
            left, right = a.fields(left), b.fields(right)
        if isinstance(left, dict) and isinstance(right, dict):
            if left.keys() != right.keys():
                differences.append(f"{place}：鍵不同 {sorted(left.keys() ^ right.keys())}")
            waiting += [(f"{place}{key}", left[key], right[key]) for key in left.keys() & right.keys()]
        elif isinstance(left, list) and isinstance(right, list):
            if len(left) != len(right):
                differences.append(f"{place}：陣列長度不同")
            waiting += [(f"{place}[{index}]", *pair) for index, pair in enumerate(zip(left, right))]
        elif type(left) is not type(right) or left != right:
            differences.append(f"{place}：值不同（{type(left).__name__}、{type(right).__name__}）")
    return len(seen), differences


def main() -> None:
    qpdf, *paths = sys.argv[1:]
    with tempfile.TemporaryDirectory() as folder:
        documents = []
        for index, path in enumerate(paths):
            place = Path(folder) / str(index)
            place.mkdir()
            documents.append(Document(qpdf, path, place))
        count, differences = compare(*documents)
    for difference in differences[:20]:
        print(difference[-300:])
    print(f"比較 {count} 個物件，{len(differences)} 項差異")
    sys.exit(bool(differences))


if __name__ == "__main__":
    main()
