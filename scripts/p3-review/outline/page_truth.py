"""匯出十頁的場景事件，並以 page_truth.rs 獨立重算整頁像素。

用法：python page_truth.py <引擎輸出目錄> <寬> <高> [<引擎輸出目錄> <寬> <高> ...]
需先設定 P3_PDF_FIXTURES。遇到真值程式不支援的事件會中止，不會略過。
"""

from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "section"))
import source_check as base  # noqa: E402

EXTRA = r"""
    #[test]
    fn dump_page_events() {
        use crate::content::{BlendMode, Event, FillRule, Matrix, PathSegment};
        let join = |v: &[f64]| v.iter().map(|x| format!("{x:?}")).collect::<Vec<_>>().join(" ");
        let segments = |m: Matrix, list: &[PathSegment]| {
            for s in list {
                match *s {
                    PathSegment::Move(p) => println!("m {}", join(&m.point(p).unwrap())),
                    PathSegment::Line(p) => println!("l {}", join(&m.point(p).unwrap())),
                    PathSegment::Cubic(c) => println!("c {}", join(&c.map(|p| m.point(p).unwrap()).concat())),
                    PathSegment::Close => println!("h"),
                }
            }
        };
        let cancel = AtomicBool::new(false);
        for (file, path) in ordered_real_inputs().iter().enumerate() {
            let data = std::fs::read(path).unwrap();
            let mut doc = PdfDocument::open(&data, Limits::default(), &cancel).unwrap();
            for page in 0..doc.pages().len() {
                let scene = doc.read_scene(page).unwrap();
                assert_eq!(format!("{:?}", scene.geometry.rotation), "R0");
                println!("\npage file-{file}-page-{page} {}", join(&scene.geometry.visible));
                for event in &scene.events {
                    println!("event");
                    match event {
                        Event::Text(t) => {
                            assert!(t.clip_id.is_none() && t.blend_mode == BlendMode::Normal);
                            assert!(t.fill_alpha == 1. && t.stroke_alpha == 1. && matches!(t.mode, 0 | 2));
                            if let Some(c) = t.clip { println!("clip {}", join(&c)); }
                            println!("fill {} 0", join(&t.fill));
                            if t.mode == 2 {
                                let s = &t.stroke_style;
                                assert!(s.dash.is_empty());
                                println!("stroke {} {:?} {} {} {:?} {}", join(&t.stroke), s.width, s.cap, s.join, s.miter, join(&s.ctm.0));
                            }
                            if let Some(o) = &t.outline { segments(t.glyph_transform, o.segments()); }
                            else { assert!(t.synthetic_blank.is_some()); }
                        }
                        Event::Path(p) => {
                            assert!(p.clip_id.is_none() && p.blend_mode == BlendMode::Normal);
                            assert!(p.fill_alpha == 1. && p.stroke_alpha == 1. && p.dash.is_empty());
                            if let Some(c) = p.clip { println!("clip {}", join(&c)); }
                            if let Some((c, rule)) = p.fill { println!("fill {} {}", join(&c), u8::from(rule == FillRule::EvenOdd)); }
                            if let Some(c) = p.stroke {
                                println!("stroke {} {:?} {} {} {:?} {}", join(&c), p.line_width, p.line_cap, p.line_join, p.miter_limit, join(&p.stroke_ctm.0));
                            }
                            segments(Matrix([1., 0., 0., 1., 0., 0.]), &p.segments);
                        }
                        other => panic!("未支援的事件 {other:?}"),
                    }
                }
            }
        }
    }
"""


def build(exe):
    rustc = shutil.which("rustc")
    source = HERE / "page_truth.rs"
    command = [rustc, "+1.85.0", "--edition=2024", "-O", source, "-o", exe]
    subprocess.run(command, check=True)  # noqa: S603


def main():
    with tempfile.TemporaryDirectory() as tmp:
        scene, exe = Path(tmp) / "scene.txt", Path(tmp) / "truth.exe"
        scene.write_text(base.run("dump_page_events", {}, EXTRA), encoding="utf8")
        build(exe)
        jobs = [
            subprocess.Popen([exe, scene, *sys.argv[i : i + 3]])  # noqa: S603
            for i in range(1, len(sys.argv), 3)
        ]
        codes = [job.wait() for job in jobs]
    sys.exit(any(codes))


if __name__ == "__main__":
    main()
