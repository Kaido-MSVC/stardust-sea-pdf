"""以 Fraction 比對原始運算元與私有整頁重放，另量單格回查成本。"""

from fractions import Fraction as Q
from pathlib import Path
import subprocess
import tempfile

from probe_build import build, root, src

if not __debug__:
    raise RuntimeError("驗證需要啟用 assert")

extra = """
    #[test]
    fn decimal_timing() {
        use std::hint::black_box;
        use crate::render::decimal::Source;
        let cancel=AtomicBool::new(false);
        for raw in ["0.40000000000000000","0.49999999999999999"] {
            for (kind,ops) in [
                ("fill",format!("1 1 {raw} 1 re f")),
                ("stroke",format!("{raw} w 1 1.5 m 2 1.5 l S")),
                ("matrix",format!("{raw} 0 0 1 1 1 cm 0 0 1 1 re f")),
                ("compound",format!("2 0 0 1 3 0 cm {raw} 0 0 1 -1 1 cm 0 0 .5 1 re f")),
            ] {
                let source=Source::capture(ops.as_bytes()).unwrap();
                let mut left=100_000_000;
                let start=Instant::now();
                let mut total=0;
                let mut count=0;
                for _ in 0..4096 {
                    let (value,exact)=black_box(&source).pixel([1,1],&cancel,&mut left).unwrap();
                    count+=usize::from(exact);
                    total+=usize::from(value);
                }
                println!("lookup {kind} {raw} {total} {count} {} {}",100_000_000-left,start.elapsed().as_nanos()/4096);
            }
        }
    }
"""
doc = (src / "document.rs").read_text(encoding="utf8")
marker = "    fn ordered_real_inputs()"
assert doc.count(marker) == 1
doc = doc.replace(marker, extra + marker).replace(
    "../tests/fixtures/", (src.parent / "tests/fixtures").as_posix() + "/"
)
source = (
    (src / "lib.rs")
    .read_text(encoding="utf8")
    .replace("pub mod document;", "pub mod document {\n" + doc + "\n}")
)
with tempfile.TemporaryDirectory(dir=root / "target") as tmp:
    exe = Path(tmp) / "source.exe"
    build(source, exe)
    log = subprocess.check_output(  # noqa: S603
        [
            exe,
            "source_decimal_pixels",
            "decimal_timing",
            "--nocapture",
            "--test-threads=1",
        ],
        cwd=root,
        timeout=60,
    ).decode()


def oracle(kind, raw):
    w = Q(raw)
    a, b = {
        "fill": (1, 1 + w),
        "stroke": (Q("1.5") - w / 2, Q("1.5") + w / 2),
        "matrix": (1 + w * 0, 1 + w * 1),
        "compound": (2 * (w * 0 - 1) + 3, 2 * (w * Q(".5") - 1) + 3),
    }[kind]
    length = max(0, min(2, b) - max(1, a))
    return int(255 * length + Q(1, 2))


seen = set()
for row in log.splitlines():
    for key in ("source", "lookup"):
        if not row.startswith(key + " ") and f"... {key} " not in row:
            continue
        kind, raw, value, flag, *rest = row.split(key + " ", 1)[1].split()
        expected = oracle(kind, raw)
        if key == "source":
            assert int(value) == expected
            assert flag == ("exact=true" if float(raw) == 0.5 else "exact=false")
        else:
            assert int(value) == 4096 * expected
            assert int(flag) == (4096 if float(raw) == 0.5 else 0)
        assert (key, kind, raw) not in seen
        seen.add((key, kind, raw))
        print(key, kind, raw, value, flag, *rest)
assert sum(k == "lookup" for k, _, _ in seen) == 8 and len(seen) == 24
