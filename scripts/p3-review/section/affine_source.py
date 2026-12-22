"""直接將十進位外包區間交給 ADR-014 仿射層，逐係數對照有理數。"""

from fractions import Fraction as Q
from pathlib import Path
import subprocess
import tempfile

from probe_build import build, root, src

if not __debug__:
    raise RuntimeError("驗證必須啟用 assert")

cases = [
    ["0.49999999999999999", ".25", "-.1", "1.25", "10", "-3"],
    ["0.5", ".25", "-.1", "1.25", "10", "-3"],
    ["0.50000000000000001", ".25", "-.1", "1.25", "10", "-3"],
    ["-.7", ".3", ".4", "2", "20.001", "-10.002"],
    ["0", "1", "-1", "0", "-1", "1"],
]
local = [".7", ".25", "0", "1", "-.3", "1.2"]
point = ["1.75", "-.75"]


def affine(m, p):
    a, b, c, d, e, f = m
    x, y = p
    return a * x + c * y + e, b * x + d * y + f


def reference(row):
    a, b, c, d, e, f = map(Q, row)
    det = a * d - b * c
    inverse = (
        d / det,
        -b / det,
        -c / det,
        a / det,
        (c * f - d * e) / det,
        (b * e - a * f) / det,
    )

    # 由三個基準點獨立重建合成仿射係數。
    def mapped(p):
        return affine(inverse, affine(list(map(Q, local)), p))

    u, v = mapped((0, 0))
    i, j = mapped((1, 0))
    k, vertical = mapped((0, 1))
    return (*inverse, i - u, j - v, k - u, vertical - v, u, v, *mapped(list(map(Q, point))))


case = """
#[test]
fn decimal_affine_enclosure(){
    let enclosure=|literal:&str|{
        let x=literal.parse::<f64>().unwrap();
        I{lo:-up(-x),hi:up(x)}
    };
    let local=Affine(LOCAL.map(enclosure));
    for row in CASES {
        let inv=Affine(row.map(enclosure)).inverse().unwrap();
        let composed=inv.compose(local).unwrap();
        let mapped=transform(composed,POINT.map(enclosure));
        for v in inv.0.into_iter().chain(composed.0).chain(mapped) {
            println!("interval {:?} {:?}",v.lo,v.hi);
        }
    }
    let singular=Affine(["1","1","1","1.00000000000000001","0","0"].map(enclosure));
    assert!(singular.inverse().is_err());
}
"""
for key, value in (("LOCAL", local), ("CASES", cases), ("POINT", point)):
    case = case.replace(key, repr(value).replace("'", '"'))
layers = ["render", "stroke", "scene", "offset_probe", "union", "green", "section"]
files = [src / "lib.rs", src / "render/mod.rs"]
path = src / "render"
for name in layers[1:]:
    path = path / name
    files.append(path.with_suffix(".rs"))
source = files[-1].read_text(encoding="utf8") + "\n" + case
for name, file in reversed(list(zip(layers, files[:-1], strict=True))):
    outer = file.read_text(encoding="utf8")
    assert outer.count(f"mod {name};") == 1
    source = outer.replace(f"mod {name};", f"mod {name} {{\n" + source + "\n}")
with tempfile.TemporaryDirectory(dir=root / "target") as work:
    exe = Path(work) / "affine.exe"
    build(source, exe)
    log = subprocess.check_output(  # noqa: S603
        [exe, "decimal_affine_enclosure", "--nocapture"], cwd=root, timeout=30
    ).decode()
    values = [
        line.split()[1:] for line in log.splitlines() if line.startswith("interval ")
    ]
    truth = [x for row in cases for x in reference(row)]
    for (lo, hi), exact in zip(values, truth, strict=True):
        assert Q(float(lo)) <= exact <= Q(float(hi))
    assert len(values) == 70 and "1 passed;" in log
    print("inverse=30 composition=30 point=10 enclosed=70 near-singular=refused")
