"""正式尺寸的異色透明模式二事件。僅修改暫時測試程式中讀入的 Scene。"""

from fractions import Fraction as Q
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from probe_build import build, root, src

if not __debug__:
    raise RuntimeError("需要啟用 assert")
base = Path(sys.argv[1]).resolve()
doc = (src / "document.rs").read_text(encoding="utf8")
call = "replay::green_event(&scene, event, settings(w, h), &pool, &cancel);"
assert doc.count(call) == 1
doc = doc.replace(
    call,
    """
                let mut scene=scene;
                let crate::content::Event::Text(text)=&mut scene.events[event] else {panic!("非文字");};
                assert_eq!(text.mode,2);
                text.fill=[0.875,0.125,0.5];
                text.stroke=[0.25,0.75,0.375];
                text.fill_alpha=0.625;
                text.stroke_alpha=0.375;
                text.blend_mode=match std::env::var("SECTION_BLEND").unwrap().as_str() {
                    "Normal"=>crate::content::BlendMode::Normal,
                    "Multiply"=>crate::content::BlendMode::Multiply,
                    _=>panic!("未知模式")
                };
                let mut cfg=settings(w,h);
                cfg.background=[128,192,64,128];
                replay::green_event(&scene,event,cfg,&pool,&cancel);
""",
).replace("../tests/fixtures/", (src.parent / "tests/fixtures").as_posix() + "/")
source = (
    (src / "lib.rs")
    .read_text(encoding="utf8")
    .replace("pub mod document;", "pub mod document {\n" + doc + "\n}")
)


def read(folder, tag, prefix):
    header, *rows = (folder / f"{prefix}-{tag}.txt").read_text().splitlines()
    result = {}
    for line in rows:
        x, y, k, *rgba = map(int, line.split())
        assert (x, y) not in result and len(rgba) == 4 and 0 < k <= 255
        result[x, y] = k, rgba
    return header, result


def over(before, k, color, opacity, blend):
    dst = [Q(x, 255) for x in before]
    a = Q(k, 255) * opacity
    b = dst[3]
    result = []
    for channel, prior in zip(color, dst[:3], strict=True):
        background = prior / b if b else 0
        mixed = channel if blend == "Normal" else channel * background
        out = a * ((1 - b) * channel + b * mixed) + (1 - a) * prior
        result.append(out)
    result.append(1 - (1 - a) * (1 - b))
    return [int(v * 255 + Q(1, 2)) for v in result]


def verify(folder, mode, gid):
    prefix = f"{gid}-1191"
    expected = f"{mode} [0.875, 0.125, 0.5] 0.625 [0.25, 0.75, 0.375] 0.375"
    assert (folder / f"{prefix}.a8").read_bytes() == (
        base / f"{prefix}.a8"
    ).read_bytes()
    prior = {}
    overlap = 0
    for phase, color, alpha in [("f", [7, 1, 4], 5), ("s", [2, 6, 3], 3)]:
        name, before = read(folder, phase + "b", prefix)
        name2, after = read(folder, phase + "a", prefix)
        _, reference = read(base, phase + "b", prefix)
        assert (
            name == name2 == expected
            and before.keys() == after.keys() == reference.keys()
        )
        for pos, (k, rgba) in before.items():
            assert reference[pos][0] == k
            if pos in prior:
                assert rgba == prior[pos]
                overlap += 1
            result = over(rgba, k, [Q(v, 8) for v in color], Q(alpha, 8), mode)
            assert after[pos] == (k, result)
            prior[pos] = result
    assert overlap
    print(
        f"{mode} gid={gid} distinct={len(prior)} overlap={overlap} exact={len(prior) + overlap}"
    )


with tempfile.TemporaryDirectory(dir=root / "target") as work:
    exe = Path(work) / "blend.exe"
    build(source, exe)
    for mode in ("Normal", "Multiply"):
        folder = Path(work) / mode
        folder.mkdir()
        env = dict(
            os.environ,
            P3_SECTION="event",
            P3_SECTION_OUT=str(folder),
            P3_SECTION_CASES="1-1191,3-1191,5-1191",
            SECTION_BLEND=mode,
        )
        env.pop("P3_EXPOSED", None)
        log = subprocess.check_output(  # noqa: S603
            [exe, "real_green_events", "--ignored", "--nocapture", "--test-threads=1"],
            env=env,
            cwd=root,
            timeout=180,
        )
        assert log.count(b"diag_event fill=") == 3
        for gid in [41, 1, 5290]:
            verify(folder, mode, gid)
