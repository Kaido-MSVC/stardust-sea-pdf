"""建立固定 JPEG 解碼器的產品來源，移除原型專用觀測。"""

import shutil
import subprocess
import sys
from hashlib import sha256
from pathlib import Path

inputs, out = map(Path, sys.argv[1:])
manifest = inputs / "SHA256SUMS"
if sha256(manifest.read_bytes()).hexdigest() != (
    "b48a6adf190ff5c3a785d13a9a0c75fb85b41ca3df9d62289d164954abe8d3d0"
):
    raise ValueError("受測輸入清單不符")
for line in manifest.read_text(encoding="ascii").splitlines():
    digest, name = line.split("  ")
    if sha256((inputs / name).read_bytes()).hexdigest() != digest:
        raise ValueError(name)
out.mkdir(parents=True)
shutil.copytree(inputs / "codec/src", out / "src")
for filename in ("LICENSE-MIT", "LICENSE-APACHE"):
    shutil.copyfile(inputs / "codec" / filename, out / filename)
(out / "Cargo.toml").write_text(
    """[package]
name = "jpeg-decoder"
version = "0.3.2"
edition = "2021"
rust-version = "1.85"
license = "MIT OR Apache-2.0"
repository = "https://github.com/image-rs/jpeg-decoder"
publish = false

[features]
default = []
platform_independent = []
allocation-probe = []
rayon = []
nightly_aarch64_neon = []
""",
    encoding="utf-8",
    newline="\n",
)


def rewrite(filename, transform):
    path = out / "src" / filename
    source = path.read_text(encoding="utf-8")
    changed = transform(source)
    if changed == source:
        raise ValueError(filename)
    path.write_text(changed, encoding="utf-8", newline="\n")


def library(source):
    start = source.index("use std::sync::OnceLock;")
    end = source.index("fn product(", start)
    source = (
        source[:start]
        + """#[cfg(feature = "allocation-probe")]
std::thread_local! {
    static FAIL: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Configure reservation fault injection for this thread in tests.
#[cfg(feature = "allocation-probe")]
pub fn inject(site: usize) {
    FAIL.with(|fail| fail.set(site));
}

"""
        + source[end:]
    )
    source = source.replace(
        "v: &mut Vec<T>, id: usize, site:", "v: &mut Vec<T>, _id: usize, site:"
    )
    start = source.index("    // Probe only: force")
    end = source.index("    v.try_reserve_exact", start)
    source = (
        source[:start]
        + """    #[cfg(feature = "allocation-probe")]
    let request = if FAIL.with(|fail| fail.get()) == _id { usize::MAX } else { n };
    #[cfg(not(feature = "allocation-probe"))]
    let request = n;
"""
        + source[end:]
    )
    start = source.index("/// Probe only.\npub fn check_sizes()")
    end = source.index("fn vector", start)
    source = source[:start] + source[end:]
    return source.replace(
        '#![cfg_attr(feature = "platform_independent", forbid(unsafe_code))]',
        """#![forbid(unsafe_code)]

#[cfg(any(not(feature = "platform_independent"), feature = "rayon", feature = "nightly_aarch64_neon"))]
compile_error!("Stardust Sea PDF requires platform_independent");""",
    )


def decoder(source):
    start = source.index("    /// Probe only.")
    end = source.index("    /// Colour transform", start)
    return (
        (source[:start] + source[end:])
        .replace("returned `Ok`.    \n", "returned `Ok`.\n")
        .replace("    _life: crate::Life,\n", "")
        .replace("            _life: crate::Life::new(0),\n", "")
    )


rewrite("lib.rs", library)
rewrite("decoder.rs", decoder)
rewrite(
    "worker/immediate.rs",
    lambda source: (
        source.replace("    _life: crate::Life,\n", "")
        .replace("            _life: crate::Life::new(1),\n", "")
        .replace(
            "        crate::row(data.capacity());",
            "        // Convert coefficients from a MCU row to samples.",
        )
    ),
)

# Keep the generated crate consistent with the workspace rustfmt check.
subprocess.run(
    ["rustfmt", "+stable", "--edition", "2021", str(out / "src/lib.rs")], check=True
)
