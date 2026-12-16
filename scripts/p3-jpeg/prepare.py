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
args = sys.argv[4:]
complete = len(args) == 2 and args[0] == "--complete"
if args not in ([], ["--allocation"]) and not complete:
    raise ValueError("未知的原型選項")
allocation = complete or args == ["--allocation"]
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

if complete:
    from PIL import Image

    patch = here / "allocation-complete.patch"
    if sha256(patch.read_bytes()).hexdigest() != (
        "1e0185714582d55b2ee78a0f1b7c0a957ddb35ca97ffdc4d3b9fcb6ccf7f8c6a"
    ):
        raise ValueError("配置清冊修補不符")
    buffers = subprocess.run(
        ["git", "show", "82aeaf4:crates/pdfword-engine/src/buffers.rs"],
        check=True,
        capture_output=True,
    ).stdout
    (dest / "buffers.rs").write_bytes(buffers)
    shutil.copyfile(here / "preflight.rs", dest / "preflight.rs")
    shutil.copyfile(here / "bridge.rs", dest / "bridge.rs")
    photo = Path(args[1])
    if sha256(photo.read_bytes()).hexdigest() != (
        "88431cd9653ccd539741b555fb0a46b61558b301d4110412b5bc28b5e3ea6cb5"
    ):
        raise ValueError("NASA 照片來源雜湊不符")
    with Image.open(photo) as image:
        image.convert("RGB").save(
            dest / "photo.jpg", quality=90, subsampling=0, progressive=True
        )
    with Image.open(dest / "photo.jpg") as jpeg:
        (dest / "photo.rgb").write_bytes(jpeg.convert("RGB").tobytes())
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
    for name, width, height, sampling in [
        ("quarter", 6201, 17, 1),
        ("eighth", 17, 13001, 2),
        ("banded", 65, 31, 0),
    ]:
        image = Image.new("RGB", (width, height), (200, 100, 50))
        if name == "banded":
            image.paste((18, 112, 205), (0, 16, width, height))
        image.save(dest / (name + ".jpg"), quality=95, subsampling=sampling)

files = sorted(
    (p for p in dest.rglob("*") if p.is_file()),
    key=lambda p: (
        (p.relative_to(dest).as_posix().casefold(),)
        if complete
        else tuple(part.lower() for part in p.relative_to(dest).parts)
    ),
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
if complete:
    expected = "b48a6adf190ff5c3a785d13a9a0c75fb85b41ca3df9d62289d164954abe8d3d0"
if sha256((dest / "SHA256SUMS").read_bytes()).hexdigest() != expected:
    raise ValueError("驗證程式、測資或套件與受測版本不一致")
