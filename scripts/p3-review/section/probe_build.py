"""只使用同一個工作區中的建置產物。"""

import json
from pathlib import Path
import subprocess
from shutil import which

root = Path(__file__).resolve().parents[3]
src = root / "crates/stardust-sea-pdf-engine/src"


def build(source, exe):
    rustc, cargo = which("rustc"), which("cargo")
    if not rustc or not cargo:
        raise RuntimeError("找不到本機 Rust 工具鏈")
    args = [
        rustc,
        "+1.85.0",
        "--test",
        "--edition=2024",
        "-O",
        "-L",
        f"dependency={root / 'target/release/deps'}",
    ]
    meta = subprocess.check_output(  # noqa: S603
        [
            cargo,
            "+1.85.0",
            "test",
            "--workspace",
            "--all-features",
            "--release",
            "--locked",
            "--offline",
            "--no-run",
            "--message-format=json",
        ],
        cwd=root,
    )
    for line in meta.splitlines():
        item = json.loads(line)
        if item["reason"] == "compiler-artifact":
            name = item["target"]["name"]
            if name in {"flate2", "jpeg_decoder", "skrifa"}:
                args.extend(["--extern", f"{name}={item['filenames'][0]}"])
    subprocess.run(args + ["-o", exe, "-"], cwd=src, input=source.encode(), check=True)  # noqa: S603
