"""從固定的 Cargo 封存檔建立一次性 JPEG 驗證輸入，保留上游授權。"""

import shutil
import subprocess
import sys
import tarfile
from hashlib import sha256
from pathlib import Path

here = Path(__file__).resolve().parent
archive, images, dest = map(Path, sys.argv[1:4])
digest = "00810f1d8b74be64b13dbf3db89ac67740615d6c891f0e7b6179326533011a07"
if sha256(archive.read_bytes()).hexdigest() != digest:
    raise ValueError("jpeg-decoder 0.3.2 封存檔不符")
dest.mkdir(parents=True, exist_ok=False)
codec = dest / "codec"
with tarfile.open(archive) as package:
    for item in package:
        name = item.name.removeprefix("jpeg-decoder-0.3.2/")
        if item.isfile() and (
            name.startswith(("src/", "LICENSE")) or name == "Cargo.toml"
        ):
            target = codec / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(package.extractfile(item).read())

for name in ("gray", "rgb", "half", "progressive", "large"):
    shutil.copyfile(images / (name + ".jpg"), dest / (name + ".jpg"))
shutil.copyfile(here / "Cargo.toml.in", dest / "Cargo.toml")
for name in ("Cargo.lock", "probe.rs"):
    shutil.copyfile(here / name, dest / name)


def replace(file, old, new):
    path = codec / "src" / file
    source = path.read_text(encoding="utf-8")
    if source.count(old) != 1:
        raise ValueError(old)
    path.write_text(source.replace(old, new), encoding="utf-8", newline="\n")


# ADR-003 的行為修補。兩處呼叫共用此選擇器。
replace("worker/mod.rs", "prefer: PreferWorkerKind,", "_prefer: PreferWorkerKind,")
replace("worker/mod.rs", "match prefer {", "match PreferWorkerKind::Immediate {")

# 以下至配置修補前僅為原型觀測點。尾端欄位在前置欄位析構後才釋放。
with (codec / "src/lib.rs").open("a", encoding="utf-8", newline="\n") as lib:
    lib.write((here / "observe.rs").read_text(encoding="utf-8"))
for file, field, init, kind in [
    (
        "decoder.rs",
        "decoding_buffer_size_limit: usize,",
        "decoding_buffer_size_limit: usize::MAX,",
        0,
    ),
    (
        "worker/immediate.rs",
        "quantization_tables: Vec<Option<Arc<[u16; 64]>>>,",
        "quantization_tables: vec![None; MAX_COMPONENTS],",
        1,
    ),
]:
    replace(file, field, field + "\n    _life: crate::Life,")
    replace(file, init, init + f"\n            _life: crate::Life::new({kind}),")
replace(
    "worker/immediate.rs",
    "// Convert coefficients from a MCU row to samples.",
    "crate::row(data.capacity());",
)
replace(
    "decoder.rs",
    "    /// Colour transform to use when decoding the image.",
    """    /// Probe only.
    pub fn coefficient_bytes(&self) -> usize {
        self.coefficients.iter().map(|c| c.capacity() * 2).sum()
    }

    /// Colour transform to use when decoding the image.""",
)
allocation = sys.argv[4:] == ["--allocation"]
if allocation:
    patch = here / "allocation.patch"
    if sha256(patch.read_bytes()).hexdigest() != (
        "7f956e8f9b5a7d02bcb485d2a3a9b47b11dd4b80a08aa0fe46bd87061ad2d07e"
    ):
        raise ValueError("配置修補不符")
    subprocess.run(
        [
            "git",
            "-c",
            "core.autocrlf=false",
            "apply",
            f"--directory={dest.as_posix()}",
            str(patch),
        ],
        check=True,
    )

files = sorted(
    (p for p in dest.rglob("*") if p.is_file()),
    key=lambda p: tuple(part.lower() for part in p.relative_to(dest).parts),
)
with (dest / "SHA256SUMS").open("w", encoding="ascii", newline="\n") as out:
    for path in files:
        print(
            sha256(path.read_bytes()).hexdigest(),
            " " + path.relative_to(dest).as_posix(),
            file=out,
        )
expected = "c964c29fd545505af1e8a82e99dd5a0da8b9fec97672d22b47beda8eb0ba0d97"
if allocation:
    expected = "b4870fcce6cdbc677135180bb82b61b918cc4280cd4d37e417ad6239a47ad0f5"
if sha256((dest / "SHA256SUMS").read_bytes()).hexdigest() != expected:
    raise ValueError("驗證程式、測資或套件與受測版本不一致")
