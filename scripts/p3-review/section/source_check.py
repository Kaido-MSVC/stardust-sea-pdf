"""以 Fraction 獨立核對各種數值來源至像素的重放，並量測十頁實檔的運算圖成本。

不加參數時產生合成 PDF 核對。加 --pages 時改量實檔，需設定 P3_PDF_FIXTURES。
"""

from fractions import Fraction as Q
from pathlib import Path
import argparse
import os
import random
import subprocess
import tempfile

from probe_build import build, root, src

if not __debug__:
    raise RuntimeError("驗證需要啟用 assert")

EXTRA = r"""
    #[test]
    fn source_cases() {
        use crate::render::decimal::RenderScene;
        let cancel = AtomicBool::new(false);
        let dir = std::path::PathBuf::from(std::env::var_os("P3_SOURCE_CASES").unwrap());
        for index in 0.. {
            let Ok(data) = std::fs::read(dir.join(format!("{index}.pdf"))) else { break };
            let mut doc = PdfDocument::open(&data, Limits::default(), &cancel).unwrap();
            let input = RenderScene::read(&mut doc, 0).unwrap();
            let pool = doc.resolver.pool();
            let base = pool.usage().live;
            for (w, h) in [(4, 4), (7, 5)] {
                match replay::render_scene(&input, settings(w, h), &pool, &cancel) {
                    Ok(page) => {
                        let mut out = Vec::new();
                        page.rows(&pool, &cancel, |row| {
                            out.extend(row.chunks_exact(4).map(|p| p[3]));
                            Ok(())
                        }).unwrap();
                        println!("case {index} {w} {h} {out:?}");
                    }
                    Err(error) => println!("case {index} {w} {h} {:?}", error.code),
                }
            }
            assert_eq!(pool.usage().live, base);
        }
    }

    #[test]
    fn source_pages() {
        use crate::render::decimal::{RenderScene, audit};
        let cancel = AtomicBool::new(false);
        for (file, path) in ordered_real_inputs().iter().enumerate() {
            let data = std::fs::read(path).unwrap();
            let pages = PdfDocument::open(&data, Limits::default(), &cancel).unwrap().pages().len();
            for page in 0..pages {
                let mut times = [Vec::new(), Vec::new()];
                let mut line = String::new();
                // 交錯量測，抵銷持續的系統負載變化。
                for round in 0..14 {
                    let mut doc = PdfDocument::open(&data, Limits::default(), &cancel).unwrap();
                    let start = Instant::now();
                    if round % 2 == 0 {
                        drop(doc.read_scene(page).unwrap());
                    } else {
                        let input = RenderScene::read(&mut doc, page).unwrap();
                        if line.is_empty() {
                            let [nodes, ids, records, bytes, depth] = input.parts().1.unwrap().usage();
                            let (missing, error) = audit(&input, [1191, 1684]).unwrap();
                            line = format!("nodes={nodes} ids={ids} events={records} bytes={bytes} depth={depth} missing={missing} error={error:.3e}");
                            continue;
                        }
                    }
                    times[round % 2].push(start.elapsed().as_micros());
                }
                let median = |list: &mut Vec<u128>| { list.sort_unstable(); list[list.len() / 2] };
                println!("page {file} {page} {line} plain_us={} trace_us={}", median(&mut times[0]), median(&mut times[1]));
            }
        }
    }
"""


def compile_test(exe, extra=EXTRA):
    """把測試片段注入文件模組後編譯，不修改原始碼。"""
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
    build(source, exe)


def execute(exe, test, env):
    return subprocess.check_output(  # noqa: S603
        [exe, test, "--nocapture", "--test-threads=1"],
        cwd=root,
        timeout=120,
        env={**os.environ, **env},
    ).decode()


def run(test, env, extra=EXTRA):
    with tempfile.TemporaryDirectory(dir=root / "target") as tmp:
        exe = Path(tmp) / "source.exe"
        compile_test(exe, extra)
        return execute(exe, test, env)


def times(m, n):
    a, b, c, d, e, f = m
    u, v, w, x, y, z = n
    return (
        a * u + c * v,
        b * u + d * v,
        a * w + c * x,
        b * w + d * x,
        a * y + c * z + e,
        b * y + d * z + f,
    )


rng = random.Random(20261222)  # noqa: S311


def num(low, high):
    """隨機十進位字面值，並回傳其精確值。含正負號、前導零及 17 位以上的值。"""
    digits = rng.choice([0, 1, 2, 3, 5, 17, 20])
    value = rng.randint(low * 10**digits, high * 10**digits)
    if rng.random() < 0.3:
        # 接近半階與四分之一階的值，迫使區間無法判定。
        value = value // 10**digits * 10**digits + 10**digits // 2
        value += rng.choice([-1, 0, 1]) if digits > 5 else 0
    text = str(abs(value)).rjust(digits + 1, "0")
    text = text[: len(text) - digits] + (
        "." + text[len(text) - digits :] if digits else ""
    )
    if rng.random() < 0.2 and text.startswith("0."):
        text = text[1:]
    text = ("-" if value < 0 else rng.choice(["", "+"])) + text
    return text, Q(value, 10**digits)


def short(low, high):
    while True:
        text, value = num(low, high)
        if len(text.strip("+-0.")) <= 15:
            return text, value


def nums(*ranges, pick=num):
    pairs = [pick(*r) for r in ranges]
    return " ".join(t for t, _ in pairs), [v for _, v in pairs]


def stream(content, extra=""):
    return f"<< /Length {len(content)} {extra} >>\nstream\n{content}\nendstream"


def scale_matrix():
    """正負縮放或九十度轉置，保持軸對齊。"""
    text, (a, d, e, f) = nums((1, 2), (1, 2), (-1, 1), (-1, 1))
    ta, td, te, tf = text.split()
    if rng.random() < 0.3:
        return f"0 {ta} {td} 0 {te} {tf}", (Q(0), a, d, Q(0), e, f)
    return f"{ta} 0 0 {td} {te} {tf}", (a, Q(0), Q(0), d, e, f)


def build_pdf(bodies):
    data = bytearray(b"%PDF-1.7\n")
    offsets = []
    for index, body in enumerate(bodies, 1):
        offsets.append(len(data))
        data += f"{index} 0 obj\n{body}\nendobj\n".encode()
    xref = len(data)
    data += f"xref\n0 {len(bodies) + 1}\n0000000000 65535 f \n".encode()
    for offset in offsets:
        data += f"{offset:010} 00000 n \n".encode()
    data += f"trailer\n<< /Size {len(bodies) + 1} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF".encode()
    return bytes(data)


def case(kind):
    """回傳 PDF、可見框，以及裝置前的矩形與裁切。頁框由父節點繼承且含間接數值。"""
    media_text, media = nums((-1, 0), (-1, 0), (4, 5), (4, 5))
    crop_text, crop = nums((-1, 1), (-1, 1), (3, 5), (3, 5))
    m = media_text.split()
    view = [
        max(media[0], crop[0]),
        max(media[1], crop[1]),
        min(media[2], crop[2]),
        min(media[3], crop[3]),
    ]
    ctm_text, ctm = scale_matrix()
    unit = [Q(0), Q(0), Q(1), Q(1)]
    clip = None
    resources, objects = "", []
    if kind == "fill":
        t, (x, y, w, h) = nums((-1, 2), (-1, 2), (1, 3), (1, 3))
        content, matrix, box = f"{ctm_text} cm {t} re f", ctm, [x, y, x + w, y + h]
    elif kind == "line":
        ctm_text, ctm = nums((1, 2), (1, 2), (-1, 1), (-1, 1))
        a, d, e, f = ctm_text.split()
        ctm_text, ctm = (
            f"{a} 0 0 {d} {e} {f}",
            (ctm[0], Q(0), Q(0), ctm[1], ctm[2], ctm[3]),
        )
        t, (x0, x1, y, w) = nums((-1, 1), (2, 3), (0, 3), (1, 2))
        x0t, x1t, yt, wt = t.split()
        resources = "/ExtGState << /G 6 0 R >>"
        objects = [f"<< /LW {wt} >>"]
        content = f"/G gs {ctm_text} cm {x0t} {yt} m {x1t} {yt} l S"
        matrix, box = ctm, [x0, y - w / 2, x1, y + w / 2]
    elif kind == "form":
        ft, form = scale_matrix()
        bt, clip = nums((-1, 1), (-1, 1), (2, 3), (2, 3))
        t, (x, y, w, h) = nums((-1, 2), (-1, 2), (1, 3), (1, 3))
        resources = "/XObject << /X 6 0 R >>"
        objects = [
            stream(
                f"{t} re f",
                f"/Type /XObject /Subtype /Form /BBox [{bt}] /Matrix [{ft}]",
            )
        ]
        content = f"{ctm_text} cm /X Do"
        matrix, box = times(ctm, form), [x, y, x + w, y + h]
    else:
        # A 只有位移。B 是單位方塊。中間插入各種位移來源。
        font_text, font = scale_matrix()
        width_text, width = short(0, 2)
        size_text, size = num(1, 2)
        tm_text, tm = scale_matrix()
        td_text, td = nums((-1, 1), (-1, 1))
        t, (tc, tw, tz, tl, ts, tj) = nums(
            (-1, 1), (-1, 1), (50, 150), (-1, 1), (-1, 1), (-900, 900)
        )
        tc_t, tw_t, tz_t, tl_t, ts_t, tj_t = t.split()
        content = (
            f"{ctm_text} cm BT /F {size_text} Tf {tc_t} Tc {tw_t} Tw {tz_t} Tz {tl_t} TL "
            f"{ts_t} Ts {tm_text} Tm {td_text} TD {tl_t} TL T* [(A ) {tj_t} (B)] TJ ET"
        )
        hz = tz / 100
        advance = (width * font[0] * size + tc) * hz + (
            width * font[0] * size + tc + tw
        ) * hz
        rise = 2 * width * font[1] * size
        text = times(tm, (1, 0, 0, 1, td[0], td[1]))
        text = times(text, (1, 0, 0, 1, Q(0), -tl))
        text = times(text, (1, 0, 0, 1, advance, rise))
        text = times(text, (1, 0, 0, 1, -tj / 1000 * size * hz, Q(0)))
        matrix = times(times(ctm, text), (1, 0, 0, 1, Q(0), ts))
        matrix = times(times(matrix, (size * hz, 0, 0, size, 0, 0)), font)
        box = unit
        resources = "/Font << /F 6 0 R >>"
        objects = [
            f"<< /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [{font_text}] /Encoding "
            "<< /Differences [32 /N 65 /N /B] >> /CharProcs << /N 8 0 R /B 7 0 R >> "
            f"/FirstChar 32 /LastChar 66 /Widths [{' '.join([width_text] * 35)}] >>",
            stream("1 0 d0 0 0 1 1 re f"),
            stream("1 0 d0"),
        ]
    bodies = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        f"<< /Type /Pages /Count 1 /Kids [3 0 R] /MediaBox [{m[0]} 5 0 R {m[2]} {m[3]}] >>",
        f"<< /Type /Page /Parent 2 0 R /CropBox [{crop_text}] /Contents 4 0 R "
        f"/Resources << {resources} >> >>",
        stream(content),
        m[1],
        *objects,
    ]
    return build_pdf(bodies), view, matrix, box, clip


def device(matrix, box):
    a, b, c, d, e, f = matrix
    xs = [a * x + c * y + e for x in box[::2] for y in box[1::2]]
    ys = [b * x + d * y + f for x in box[::2] for y in box[1::2]]
    return [min(xs), min(ys), max(xs), max(ys)]


def expected(view, matrix, box, clip, w, h):
    rect = device(matrix, box)
    for other in [view] + ([device(matrix, clip)] if clip else []):
        rect = [
            max(rect[0], other[0]),
            max(rect[1], other[1]),
            min(rect[2], other[2]),
            min(rect[3], other[3]),
        ]
    sx, sy = w / (view[2] - view[0]), h / (view[3] - view[1])
    x = [(rect[0] - view[0]) * sx, (rect[2] - view[0]) * sx]
    y = [(view[3] - rect[3]) * sy, (view[3] - rect[1]) * sy]

    def cover(span, i):
        return max(Q(0), min(span[1], Q(i + 1)) - max(span[0], Q(i)))

    return [
        int(255 * cover(x, i) * cover(y, j) + Q(1, 2))
        for j in range(h)
        for i in range(w)
    ]


def check():
    kinds = ["fill", "line", "form", "text"]
    cases = [case(kinds[i % 4]) for i in range(4000)]
    with tempfile.TemporaryDirectory(dir=root / "target") as tmp:
        for index, item in enumerate(cases):
            (Path(tmp) / f"{index}.pdf").write_bytes(item[0])
        log = run("source_cases", {"P3_SOURCE_CASES": tmp})
    seen = {k: [0, 0, 0] for k in kinds}
    for line in log.splitlines():
        if "case " not in line:
            continue
        index, w, h, result = line.split("case ", 1)[1].split(" ", 3)
        index, w, h = int(index), int(w), int(h)
        totals = seen[kinds[index % 4]]
        if not result.startswith("["):
            assert result == "Limit", (index, result, cases[index][0])
            totals[1] += 1
            continue
        actual = [int(v) for v in result.strip("[]").split(",")]
        want = expected(*cases[index][1:], w, h)
        assert actual == want, (index, w, h, actual, want, cases[index][0])
        totals[0] += 1
        totals[2] += len(want)
    assert sum(a + b for a, b, _ in seen.values()) == 2 * len(cases)
    for kind, (exact, limit, pixels) in seen.items():
        print(f"{kind}: exact={exact} limit={limit} pixels={pixels}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--pages", action="store_true")
    if parser.parse_args().pages:
        for row in run("source_pages", {}).splitlines():
            if "page " in row and "nodes=" in row:
                print(row[row.index("page ") :])
    else:
        check()
