"""列出主套件的公開介面，並與 docs/public-api.txt 比對。

    python -X utf8 scripts/api/public.py           比對，有差異時結束代碼為 1
    python -X utf8 scripts/api/public.py --write   更新 docs/public-api.txt

需要 nightly 工具鏈，只用它的 rustdoc JSON 輸出，結果放在 target/api。
只使用標準函式庫。重新匯出的引擎型別會展開，因此也能看出引擎造成的改變。

每一行的標記：
    [ne]      non_exhaustive
    [hidden]  doc(hidden)，不屬於穩定介面
    [nodoc]   沒有說明
"""

import difflib
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SAVED = ROOT / "docs" / "public-api.txt"
MAIN, ENGINE = "stardust-sea-pdf", "stardust-sea-pdf-engine"
# 編譯器自行加上、不屬於介面的特徵。
INTERNAL = {"core::marker::StructuralPartialEq", "core::clone::TrivialClone", "core::clone::UseCloned"}
OWN = {"stardust_sea_pdf", "stardust_sea_pdf_engine"}
# 名稱清楚，不需要寫出路徑。
PRELUDE = {"Arc", "AtomicBool", "Box", "Clone", "Copy", "Debug", "Default", "Display", "Duration", "Eq", "Error",
           "FnMut", "Hash", "Into", "Iterator", "Option", "PartialEq", "Path", "PathBuf", "Range", "Result",
           "OsStr", "Send", "String", "Sync", "Vec", "Write"}


def load(package):
    target = ROOT / "target" / "api"
    subprocess.run(
        ["cargo", "+nightly", "rustdoc", "--locked", "--lib", "-p", package, "--target-dir", str(target),
         "--", "-Z", "unstable-options", "--output-format", "json", "--document-hidden-items"],
        cwd=ROOT, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, encoding="utf-8")
    path = target / "doc" / (package.replace("-", "_") + ".json")
    return json.loads(path.read_text(encoding="utf-8"))


def only(node):
    """單一鍵的字典，或字串。"""
    return next(iter(node.items())) if isinstance(node, dict) else (node, None)


class Crate:
    def __init__(self, document, engine=None):
        self.index, self.paths, self.root = document["index"], document["paths"], document["root"]
        self.engine = engine
        # 公開路徑，兩個套件共用。
        self.names = engine.names if engine else {}
        self.by_path = {tuple(value["path"]): key for key, value in self.paths.items() if key in self.index}

    def get(self, key):
        return self.index.get(str(key))

    def resolve(self, key):
        """重新匯出的項目，可能在引擎。"""
        if item := self.get(key):
            return self, item
        path = tuple(self.paths[str(key)]["path"])
        if self.engine and path in self.engine.by_path:
            return self.engine, self.engine.get(self.engine.by_path[path])
        sys.exit(f"找不到 {'::'.join(path)}")

    # ---- 型別 ----

    def arguments(self, node):
        if not node:
            return ""
        kind, value = only(node)
        if kind == "parenthesized":
            output = f" -> {self.type(value['output'])}" if value["output"] else ""
            return "(" + ", ".join(map(self.type, value["inputs"])) + ")" + output
        if kind != "angle_bracketed":
            return ""
        parts = []
        for argument in value["args"]:
            sort, content = only(argument)
            parts.append(self.type(content) if sort == "type" else str(content) if sort == "lifetime" else sort)
        for constraint in value["constraints"]:
            sort, content = only(constraint["binding"])
            term = self.bounds(content) if sort == "constraint" else self.type(content.get("type"))
            parts.append(f"{constraint['name']} = {term}")
        return "<" + ", ".join(parts) + ">" if parts else ""

    def bounds(self, nodes):
        parts = []
        for node in nodes:
            kind, value = only(node)
            if kind == "trait_bound":
                trait = value["trait"]
                parts.append(("?" if value["modifier"] == "maybe" else "") + self.named(trait))
            else:
                parts.append(str(value))
        return " + ".join(parts)

    def named(self, node):
        path = self.paths.get(str(node["id"]))
        path = tuple(path["path"]) if path else tuple(node["path"].split("::"))
        name = "::".join(path)
        if path[0] in OWN:
            name = self.names.get(path, f"（未公開）{name}")
        elif path[-1] in PRELUDE and path[-2:] != ("io", "Error"):
            name = path[-1]
        return name + self.arguments(node.get("args"))

    def type(self, node):
        if node is None:
            return "()"
        kind, value = only(node)
        match kind:
            case "resolved_path":
                return self.named(value)
            case "primitive" | "generic":
                return value
            case "borrowed_ref":
                lifetime = f"{value['lifetime']} " if value["lifetime"] else ""
                return f"&{lifetime}{'mut ' if value['is_mutable'] else ''}{self.type(value['type'])}"
            case "slice":
                return f"[{self.type(value)}]"
            case "array":
                return f"[{self.type(value['type'])}; {value['len']}]"
            case "tuple":
                return "(" + ", ".join(map(self.type, value)) + ")"
            case "impl_trait":
                return "impl " + self.bounds(value)
            case "dyn_trait":
                return "dyn " + " + ".join(self.named(item["trait"]) for item in value["traits"])
            case "qualified_path":
                return f"{self.type(value['self_type'])}::{value['name']}"
        sys.exit(f"未支援的型別 {kind}")

    def generics(self, node):
        shown, bounds = [], []
        for parameter in node["params"]:
            kind, value = only(parameter["kind"])
            # `impl Trait` 參數已寫在型別中。
            if kind == "type" and value["is_synthetic"]:
                continue
            shown.append(parameter["name"])
            if kind == "type" and value["bounds"]:
                bounds.append(f"{parameter['name']}: {self.bounds(value['bounds'])}")
        for predicate in node["where_predicates"]:
            kind, value = only(predicate)
            if kind == "bound_predicate":
                bounds.append(f"{self.type(value['type'])}: {self.bounds(value['bounds'])}")
            else:
                bounds.append(json.dumps(value, sort_keys=True))
        return ("<" + ", ".join(shown) + ">" if shown else ""), (" where " + ", ".join(bounds) if bounds else "")

    # ---- 項目 ----

    def flags(self, item):
        attributes = json.dumps(item["attrs"])
        found = [("ne", "non_exhaustive" in attributes), ("hidden", "hidden" in attributes),
                 ("nodoc", not item["docs"])]
        return "".join(f" [{name}]" for name, present in found if present)

    def function(self, item):
        value = item["inner"]["function"]
        header = "".join(f"{word} " for word in ("const", "unsafe", "async") if value["header"][f"is_{word}"])
        shown, bounds = self.generics(value["generics"])
        inputs = ", ".join(f"{name}: {self.type(kind)}" for name, kind in value["sig"]["inputs"])
        output = self.type(value["sig"]["output"])
        return f"{header}fn {item['name']}{shown}({inputs}) -> {output}{bounds}"

    def fields(self, keys):
        return [self.get(key) for key in keys if key is not None and self.get(key)]

    def variant(self, item):
        kind, value = only(item["inner"]["variant"]["kind"])
        if kind == "tuple":
            types = [self.type(field["inner"]["struct_field"]) for field in self.fields(value)]
            return f"{item['name']}({', '.join(types)})", []
        return item["name"] + (" {}" if kind == "struct" else ""), value["fields"] if kind == "struct" else []

    def members(self, value):
        """列出方法、關聯常數與特徵。"""
        lines, traits = [], set()
        for key in value["impls"]:
            item = self.get(key)
            if not item:
                continue
            found = item["inner"]["impl"]
            if found["blanket_impl"]:
                continue
            if found["trait"]:
                name = self.named(found["trait"])
                if found["is_synthetic"]:
                    if found["is_negative"] and name in ("Send", "Sync"):
                        traits.add("!" + name)
                elif name not in INTERNAL:
                    traits.add(name)
                continue
            for member in self.fields(found["items"]):
                if member["visibility"] != "public":
                    continue
                kind, content = only(member["inner"])
                if kind == "function":
                    text = self.function(member)
                else:
                    text = f"const {member['name']}: {self.type(content['type'])} = {content.get('value')}"
                lines.append(f"  {text}{self.flags(member)}")
        lines.sort(key=lambda line: (line.split("(")[0], line))
        return lines + ([f"  impl {', '.join(sorted(traits))}"] if traits else [])

    def describe(self, item, name):
        kind, value = only(item["inner"])
        flags = self.flags(item)
        if kind == "function":
            return [self.function(item) + flags]
        if kind == "constant":
            constant = value["const"]
            return [f"const {name}: {self.type(value['type'])} = {constant.get('value') or constant['expr']}{flags}"]
        if kind == "type_alias":
            shown, _ = self.generics(value["generics"])
            return [f"type {name}{shown} = {self.type(value['type'])}{flags}"]
        shown, bounds = self.generics(value["generics"])
        lines = [f"{kind} {name}{shown}{bounds}{flags}"]
        if kind == "struct":
            sort, content = only(value["kind"])
            if sort == "plain":
                fields = self.fields(content["fields"])
                lines += [f"  .{field['name']}: {self.type(field['inner']['struct_field'])}{self.flags(field)}"
                          for field in fields]
                if content["has_stripped_fields"]:
                    lines.append("  .(私有欄位)")
            elif sort == "tuple":
                types = [self.type(self.get(key)["inner"]["struct_field"]) if key is not None and self.get(key)
                         else "(私有)" for key in content]
                lines.append(f"  ({', '.join(types)})")
        elif kind == "enum":
            for key in value["variants"]:
                entry = self.get(key)
                text, fields = self.variant(entry)
                lines.append(f"  |{text}{self.flags(entry)}")
                lines += [f"    .{field['name']}: {self.type(field['inner']['struct_field'])}{self.flags(field)}"
                          for field in self.fields(fields)]
        else:
            sys.exit(f"未支援的項目 {kind}")
        return lines + self.members(value)

    def collect(self, item, path):
        """記下每個公開型別的路徑，供顯示名稱。"""
        for child in self.fields(item["inner"]["module"]["items"]):
            kind, value = only(child["inner"])
            if kind == "module":
                self.collect(child, path + [child["name"]])
            elif kind != "function":
                key, name = (value["id"], value["name"]) if kind == "use" else (child["id"], child["name"])
                self.names[tuple(self.paths[str(key)]["path"])] = "::".join([*path, name])

    def module(self, item, path):
        entries, modules = [], []
        for child in self.fields(item["inner"]["module"]["items"]):
            kind, value = only(child["inner"])
            if kind == "module":
                modules.append(child)
                continue
            owner, target, name = self, child, child["name"]
            if kind == "use":
                owner, target = self.resolve(value["id"])
                name = value["name"]
            entries.append((name, owner.describe(target, name)))
        lines = [f"mod {path}{self.flags(item)}"]
        for _, entry in sorted(entries):
            lines += ["  " + line for line in entry]
        blocks = [lines]
        for child in sorted(modules, key=lambda child: child["name"]):
            blocks += self.module(child, f"{path}::{child['name']}")
        return blocks


def main():
    crate = Crate(load(MAIN), Crate(load(ENGINE)))
    crate.collect(crate.get(crate.root), [])
    blocks = crate.module(crate.get(crate.root), "stardust_sea_pdf")
    found = "\n\n".join("\n".join(block) for block in blocks) + "\n"
    if sys.argv[1:] == ["--write"]:
        SAVED.write_text(found, encoding="utf-8", newline="\n")
        print(f"已寫入 {SAVED.relative_to(ROOT)}")
        return 0
    saved = SAVED.read_text(encoding="utf-8")
    if saved == found:
        print("公開介面沒有改變")
        return 0
    sys.stdout.writelines(difflib.unified_diff(
        saved.splitlines(True), found.splitlines(True), "docs/public-api.txt", "目前的介面"))
    return 1


if __name__ == "__main__":
    sys.exit(main())
