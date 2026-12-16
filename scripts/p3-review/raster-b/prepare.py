
"""Materialize fixed upstream archives and apply the recorded prototype patch."""
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile


HERE = Path(__file__).resolve().parent
UPSTREAM = {
    "tiny-skia": "47ffee5eaaf5527f630fb0e356b90ebdec84d5d18d937c5e440350f88c5a91ea",
    "tiny-skia-path": "edca365c3faccca67d06593c5980fa6c57687de727a03131735bb85f01fdeeb9",
}

def digest(data):
    return hashlib.sha256(data).hexdigest()

def prepare(dest):
    cache = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")) / "registry/cache"
    for name, checksum in UPSTREAM.items():
        stem = f"{name}-0.12.0"
        archive = next(cache.glob(f"*/{stem}.crate")).read_bytes()
        if digest(archive) != checksum:
            raise ValueError(f"upstream checksum mismatch: {stem}")
        folder = dest / name
        folder.mkdir(parents=True)
        with tarfile.open(fileobj=io.BytesIO(archive)) as tf:
            for entry in tf.getmembers():
                rel = Path(entry.name).relative_to(stem)
                if not entry.isfile() or ".." in rel.parts or rel.is_absolute():
                    raise ValueError(entry.name)
                path = folder / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(tf.extractfile(entry).read())
    subprocess.run(["git", "-c", "core.autocrlf=false", "apply", "--unsafe-paths", str(HERE / "upstream.patch")],
                   cwd=dest, check=True)
    actual = {p.relative_to(dest).as_posix(): digest(p.read_bytes())
              for name in UPSTREAM for p in sorted((dest / name).rglob("*")) if p.is_file()}
    expected = json.loads((HERE / "patched-sha256.json").read_text())
    if actual != expected:
        raise ValueError("patched tree checksum mismatch")
    subprocess.run(["git", "-c", "core.autocrlf=false", "apply", "--unsafe-paths",
                    str(HERE / "dash.patch")], cwd=dest, check=True)
    expected.update(json.loads((HERE / "dash-sha256.json").read_text()))
    actual = {p.relative_to(dest).as_posix(): digest(p.read_bytes())
              for name in UPSTREAM for p in sorted((dest / name).rglob("*")) if p.is_file()}
    if actual != expected:
        raise ValueError("final patched tree checksum mismatch")

if __name__ == "__main__":
    prepare(Path(sys.argv[1]).resolve())
