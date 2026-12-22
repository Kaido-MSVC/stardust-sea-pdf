"""只在暫時編譯的截面測試中加入逐層繞數。"""

from pathlib import Path
import subprocess
import tempfile
from probe_build import build, root, src

layers = [
    "render",
    "stroke",
    "scene",
    "offset_probe",
    "union",
    "green",
    "section",
    "sweep",
]
files = [src / "lib.rs", src / "render/mod.rs"]
path = src / "render"
for name in layers[1:]:
    path = path / name
    files.append(path.with_suffix(".rs"))


def change(text, old, new, times=1):
    if text.count(old) != times:
        raise RuntimeError(old)
    return text.replace(old, new)


source = files[-1].read_text(encoding="utf8")
source = change(source, "weight: 1,", "weight:1,layer:0,")
source = change(
    source,
    "old.weight != edge.weight",
    "old.layer!=edge.layer || old.weight!=edge.weight",
)
source = change(
    source,
    "let mut count = 0_i32;",
    "let mut winding=super::clip_layers::Winding::new(&mut self.meter)?;let mut count=0_i32;",
    2,
)
source = change(source, "if count != 0 {", "if count !=0 || !winding.closed() {", 2)
for index in ["row.hits[i].id", "hit.id"]:
    source = change(
        source,
        f"count += self.edges[{index}].weight;",
        f"count=winding.step(&mut self.meter,self.edges[{index}])?;",
    )
for name, file in reversed(list(zip(layers, files[:-1], strict=True))):
    outer = file.read_text(encoding="utf8")
    if name == "sweep":
        outer = change(outer, "struct Edge {", "struct Edge { layer:usize,")
        outer = change(outer, "weight: w,", "weight:w,layer:self.meter.clips,")
        outer = change(
            outer, "ledger: Ledger,", "ledger:Ledger,clips:usize,parity:[bool;65],"
        )
        outer = change(
            outer,
            "ledger: Ledger::default(),",
            "ledger:Ledger::default(),clips:0,parity:[false;65],",
        )
        outer += (
            "\nmod clip_layers {\n"
            + Path(__file__).with_name("clip_layers.rs").read_text(encoding="utf8")
            + "\n}"
        )
    source = change(outer, f"mod {name};", f"mod {name} {{\n" + source + "\n}")
with tempfile.TemporaryDirectory(dir=root / "target") as work:
    exe = Path(work) / "layers.exe"
    build(source, exe)
    log = subprocess.check_output(  # noqa: S603
        [exe, "layered_intersection", "--nocapture"], cwd=root, timeout=30
    )
    if b"1 passed; 0 failed" not in log:
        raise RuntimeError("逐層裁切測試未執行")
    print(log.decode().replace("\r", ""), end="")
