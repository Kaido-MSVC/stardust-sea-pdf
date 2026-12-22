"""將 ADR-012 反例加入暫時的測試模組，保留工作區原始碼。"""

from pathlib import Path
import subprocess
import tempfile
from probe_build import build, root, src

case = Path(__file__).with_name("nested.rs").read_text(encoding="utf8")
case += "\n" + Path(__file__).with_name("special.rs").read_text(encoding="utf8")
layers = ["render", "stroke", "scene", "offset_probe", "union", "green", "section"]
files = [src / "lib.rs", src / "render/mod.rs"]
path = src / "render"
for name in layers[1:]:
    path = path / name
    files.append(path.with_suffix(".rs"))
source = files[-1].read_text(encoding="utf8") + "\n" + case
for name, file in reversed(list(zip(layers, files[:-1], strict=True))):
    source = file.read_text(encoding="utf8").replace(
        f"mod {name};", f"mod {name} {{\n" + source + "\n}"
    )
with tempfile.TemporaryDirectory(dir=root / "target") as work:
    exe = Path(work) / "nested.exe"
    build(source, exe)
    log = subprocess.check_output(  # noqa: S603
        [
            exe,
            "adr012_nested_and_unsupported",
            "section::special::",
            "--nocapture",
            "--test-threads=1",
        ],
        cwd=root,
        timeout=30,
    )
    if b"4 passed; 0 failed" not in log:
        raise RuntimeError("反例未執行")
    print(log.decode().replace("\r", ""), end="")
