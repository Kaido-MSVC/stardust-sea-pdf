"""使用實際 PDF 剖析器、Scene 和正式重放，核對原始十進位半階。"""

from fractions import Fraction
from pathlib import Path
import subprocess
import tempfile

from probe_build import build, root, src

if not __debug__:
    raise RuntimeError("驗證需要啟用 assert")

numbers = ["0.49999999999999999", "0.5", "0.50000000000000001"]
case = """
    #[test]
    fn decimal_boundaries() {
        for width in ["0.49999999999999999","0.5","0.50000000000000001"] {
            for (name,ops) in [
                ("fill",format!("1 1 {width} 1 re f")),
                ("stroke",format!("{width} w 1 1.5 m 2 1.5 l S")),
                ("matrix",format!("{width} 0 0 1 1 1 cm 0 0 1 1 re f"))
            ] {
                let data=pdf(&ops,0);
                let cancel=AtomicBool::new(false);
                let mut doc=PdfDocument::open(&data,Limits::default(),&cancel).unwrap();
                let pool=doc.resolver.pool();
                let scene=doc.read_scene(0).unwrap();
                let mut out=Vec::new();
                replay::page(&scene,settings(2,2),&pool,&cancel).unwrap().rows(&pool,&cancel,|row|{
                    out.extend_from_slice(row);
                    Ok(())
                }).unwrap();
                assert_eq!(out.len(),16);
                assert_eq!(out[3],0);
                assert_eq!(out[7],0);
                assert_eq!(out[15],0);
                println!("witness {name} {width} {}",out[11]);
            }
        }
    }
"""
doc = (src / "document.rs").read_text(encoding="utf8")
entry = "    fn ordered_real_inputs()"
assert doc.count(entry) == 1
doc = doc.replace(entry, case + entry).replace(
    "../tests/fixtures/", (src.parent / "tests/fixtures").as_posix() + "/"
)
source = (
    (src / "lib.rs")
    .read_text(encoding="utf8")
    .replace("pub mod document;", "pub mod document {\n" + doc + "\n}")
)
with tempfile.TemporaryDirectory(dir=root / "target") as work:
    exe = Path(work) / "decimals.exe"
    build(source, exe)
    log = subprocess.check_output(  # noqa: S603
        [exe, "decimal_boundaries", "--nocapture"], cwd=root, timeout=60
    ).decode()
    results = {}
    for entry in log.splitlines():
        if entry.startswith("witness "):
            _, kind, literal, actual = entry.split()
            results[kind, literal] = int(actual)
    for kind in ["fill", "stroke", "matrix"]:
        for literal in numbers:
            exact = int(Fraction(literal) * 255 + Fraction(1, 2))
            value = results[kind, literal]
            assert float(literal) == 0.5 and value == 128
            print(kind, literal, f"decimal_A8={exact} rendered_A8={value}")
