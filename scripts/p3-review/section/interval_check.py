"""把 binary64 前提檢查加在獨立測試執行檔，從相同輸入重新產生遮罩。"""

import os
from pathlib import Path
import subprocess
import sys
import tempfile

from probe_build import build, root, src

baseline = Path(sys.argv[1]).resolve()
interval = (src / "render/interval.rs").read_text(encoding="utf8")
interval = interval.replace("debug_assert!(", "assert!(")
interval = interval.replace(
    "let bits = value.to_bits();",
    """
    assert!(value.is_finite() && value.abs()<f64::MAX);
    let bits=value.to_bits();""",
)
interval = interval.replace(
    "lo = lo.min(left * right);",
    """
    assert!((left*right).is_finite());
    lo=lo.min(left*right);""",
)
for name in ["add", "sub", "mul", "div_positive"]:
    head = f"fn {name}(self, rhs: Self) -> Self {{"
    if interval.count(head) != 1:
        raise RuntimeError(name)
    interval = interval.replace(
        head,
        head
        + """
        for v in [self,rhs] {
            assert!(v.lo.is_finite() && v.lo<=v.hi && v.hi.is_finite());
        }""",
    )
render = (
    (src / "render/mod.rs")
    .read_text(encoding="utf8")
    .replace("mod interval;", "mod interval {\n" + interval + "\n}")
)
source = (
    (src / "lib.rs")
    .read_text(encoding="utf8")
    .replace("mod render;", "mod render {\n" + render + "\n}")
)
if "assert!(value.is_finite()" not in source or "assert!((left*right)" not in source:
    raise RuntimeError("未套用防護")
with tempfile.TemporaryDirectory(dir=root / "target") as folder:
    exe = Path(folder) / "interval.exe"
    build(source, exe)
    env = dict(os.environ, P3_SECTION="standalone", P3_SECTION_OUT=folder)
    env.pop("P3_SECTION_CASES", None)
    env.pop("P3_EXPOSED", None)
    log = subprocess.check_output(  # noqa: S603
        [exe, "real_green_events", "--ignored", "--nocapture", "--test-threads=1"],
        cwd=root,
        env=env,
        timeout=240,
    )
    if log.count(b"standalone=Ok(") != 15:
        raise RuntimeError("遮罩未完成")
    for gid in [41, 1, 5290]:
        for size in [1191, 128, 512, 2048, 4096]:
            name = f"{gid}-{size}.a8"
            if (Path(folder) / name).read_bytes() != (baseline / name).read_bytes():
                raise RuntimeError(name)
            print(name, "finite ordered positive-divisor identical")
