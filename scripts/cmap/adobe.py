"""以 PostScript 語彙直接解讀 Adobe 的 CMap，與 `src/main.rs` 各自獨立，供核對使用。"""

import re
from pathlib import Path

TOKEN = re.compile(r"%[^\n]*|<[0-9A-Fa-f]*>|/[^\s/<>\[\]()]+|[^\s/<>\[\]()]+")


class CMap:
    """一份 CMap，已併入 usecmap 的上層。鍵是原始位元組。"""

    def __init__(self, path: Path) -> None:
        self.name, self.vertical = path.name, False
        self.spaces: list[tuple[bytes, bytes]] = []
        self.cids: dict[bytes, int] = {}
        self.notdefs: dict[bytes, int] = {}
        self.texts: dict[bytes, str] = {}
        stack: list[str] = []
        for match in TOKEN.finditer(path.read_text(encoding="latin-1")):
            token = match.group()
            if token[0] == "%":
                continue
            if token == "usecmap":
                parent = CMap(path.with_name(stack[-1][1:]))
                self.spaces = parent.spaces + self.spaces
                self.cids = parent.cids | self.cids
                self.notdefs = parent.notdefs | self.notdefs
            elif token == "def" and stack[-2:-1] == ["/WMode"]:
                self.vertical = stack[-1] == "1"
            elif token.startswith("begin"):
                stack = []
                continue
            elif token.startswith("end"):
                self.section(token[3:], stack)
            stack.append(token)

    def section(self, kind: str, rows: list[str]) -> None:
        if kind == "codespacerange":
            pairs = zip(rows[::2], rows[1::2], strict=True)
            self.spaces += [(raw(low), raw(high)) for low, high in pairs]
        elif kind.endswith("char"):
            for code, value in zip(rows[::2], rows[1::2], strict=True):
                self.put(kind, code, code, value)
        elif kind.endswith("range"):
            for first, last, value in zip(rows[::3], rows[1::3], rows[2::3], strict=True):
                self.put(kind, first, last, value)

    def put(self, kind: str, first: str, last: str, value: str) -> None:
        start, stop, size = int(first[1:-1], 16), int(last[1:-1], 16), len(raw(first))
        for step, code in enumerate(range(start, stop + 1)):
            key = code.to_bytes(size, "big")
            if kind.startswith("cid"):
                self.cids[key] = int(value) + step
            elif kind.startswith("notdef"):
                self.notdefs[key] = int(value)
            else:
                data = raw(value)
                unit = int.from_bytes(data[-2:], "big") + step
                self.texts[key] = (data[:-2] + unit.to_bytes(2, "big")).decode("utf-16-be")


def raw(token: str) -> bytes:
    return bytes.fromhex(token[1:-1])
