"""僅在記憶體編譯的測試中逐事件試算 ADR-014。拒絕時不重試，不輸出頁面。"""

from pathlib import Path
import os
import subprocess
import sys
import tempfile

from probe_build import build, root, src


def embed(source, old, new):
    if source.count(old) != 1:
        raise RuntimeError(old)
    return source.replace(old, new)


replay = (src / "render/replay.rs").read_text(encoding="utf8")
hook = "self.check_green(event, text, budget)?;"
replay = embed(
    replay,
    hook,
    """
{
    if text.mode==2 {
        let dims=[self.settings.width,self.settings.height];
        let cap=stroke::scene::offset_probe::green::section::ceiling(dims)?;
        let extra=self.reserve(cap.checked_sub(self.settings.per_paint).ok_or(Error::Limit)?)?;
        let offered=budget.checked_add(extra).ok_or(Error::Limit)?;
        println!("trial left={} offered={offered}",self.remaining);
        let (mask,used)=stroke::scene::offset_probe::green::section::diagnose(
            text,self.map,dims,self.pool,self.cancel,offered)?;
        self.settle(offered.checked_sub(used).ok_or(Error::Limit)?)?;
        self.color(&mask,text.stroke,text.stroke_alpha,text.blend_mode)?;
        println!("paid used={used} remaining={}",self.remaining);
        return Ok(());
    }
    self.check_green(event,text,budget)?;
}
""",
)
empty = sys.argv[1:] == ["--empty"]
# ADR-016 的假設試算。只計量未嵌入字型事件之後的成本，不構成放行。
assumed = sys.argv[1:] == ["--assume-unembedded-space"]
if assumed:
    replay = embed(
        replay,
        "if text.char_proc || text.mode == 3 || text.mode == 7 {",
        """if text.outline.is_none() && text.mode == 0 && text.cluster.code == [32] {
                    println!("assumed unembedded space");
                    return Ok(());
                }
                if text.char_proc || text.mode == 3 || text.mode == 7 {""",
    )
if empty or assumed:
    mark = "if text.mode==2 {"
    replay = embed(
        replay,
        mark,
        mark
        + """
        if text.outline.as_ref().is_some_and(|o|o.segments().is_empty()) {
            self.settle(budget)?;
            println!("empty mode=2");
            return Ok(());
        }
    """,
    )
if sys.argv[1:2] == ["--witness"]:
    if replay.count("if self.section_event(event) {") != 2:
        raise RuntimeError("填色紀錄位置變更")
    replay = replay.replace(
        "if self.section_event(event) {",
        "if text.outline.as_ref().is_some_and(|o|o.gid==59) {",
    )
    mark = "self.color(&mask,text.stroke,text.stroke_alpha,text.blend_mode)?;"
    replay = embed(
        replay,
        mark,
        """
        let record=text.outline.as_ref().is_some_and(|o|o.gid==59);
        if record {self.record_section(text,&mask,"sb")?;}
        """
        + mark
        + """
        if record {self.record_section(text,&mask,"sa")?;}
    """,
    )
timing = sys.argv[1:2] == ["--timing"]
matrix = timing or sys.argv[1:2] == ["--matrix"]
if matrix:
    replay = (src / "render/replay.rs").read_text(encoding="utf8")
render = embed(
    (src / "render/mod.rs").read_text(encoding="utf8"),
    "pub(crate) mod replay;",
    "pub(crate) mod replay {\n" + replay + "\n}",
)
witness = sys.argv[1:2] == ["--witness"]
pruned = matrix or witness or empty or assumed or sys.argv[1:] == ["--pending"]
if pruned:
    layers = ["stroke", "scene", "offset_probe", "union", "green", "section"]
    files = [src / "render/mod.rs"]
    path = src / "render"
    for name in layers:
        path = path / name
        files.append(path.with_suffix(".rs"))
    section = files[-1].read_text(encoding="utf8")
    if witness:
        section = embed(
            section, "if result.is_ok() {", "if result.is_ok() && glyph.gid==59 {"
        )
        mark = "let result = run(&mut t, glyph.segments(), to_user, style.miter);"
        section = embed(
            section,
            mark,
            """
            if glyph.gid==59 && std::env::var_os("P3_SECTION").is_some(){
                use std::io::Write;
                use super::super::super::{composition,inverse};
                let user=composition(inverse(style.ctm)?,text.glyph_transform)?;
                let target=composition(map,style.ctm)?;
                let folder=std::env::var_os("P3_SECTION_OUT").unwrap();
                let mut file=std::fs::File::create_new(std::path::PathBuf::from(folder).join("ink.txt")).unwrap();
                writeln!(file,"R {r:?} {:?}",target.0).unwrap();
                path(glyph.segments(),user,|i,kind,points|{
                    writeln!(file,"{kind} {i} {points:?}").unwrap();
                    Ok(())
                })?;
            }
        """
            + mark,
        )
    mark = "let mut qs = cuts(f, self.r);"
    section = embed(
        section,
        mark,
        """
        if self.passes > 1 && (3..=10).contains(&depth)
            && self.skip_patch(f, first, end, last)? {return Ok(());}
    """
        + mark,
    )
    section += "\n" + Path(__file__).with_name("pending.rs").read_text(encoding="utf8")
    for name, file in reversed(list(zip(layers, files[:-1], strict=True))):
        outer = render if name == "stroke" else file.read_text(encoding="utf8")
        section = embed(outer, f"mod {name};", f"mod {name} {{\n" + section + "\n}")
    render = section
doc = (src / "document.rs").read_text(encoding="utf8")
marker = "    fn ordered_real_inputs()"
doc = embed(
    doc,
    marker,
    """
    #[test]
    fn page_contract() {
        let cancel=AtomicBool::new(false);
        let inputs=ordered_real_inputs();
        for (w,h) in [(1191,1684),(128,128)] {
            for file in [1,2,3,5] {
                let data=std::fs::read(&inputs[file]).unwrap();
                let mut doc=PdfDocument::open(&data,Limits::default(),&cancel).unwrap();
                let pool=doc.resolver.pool();
                let scene=doc.read_scene(0).unwrap();
                let before=pool.usage().live;
                println!("begin file={file} w={w}");
                let outcome=replay::page_with_failure(&scene,settings(w,h),&pool,&cancel)
                    .map(|canvas|canvas.cost.total());
                if let Err(ref failure)=outcome {
                    if let Some(index)=failure.event {
                        use crate::content::Event;
                        match &scene.events[index] {
                            Event::Text(t)=>println!("stop mode={} gid={:?} clip={:?} width={} join={} dashed={}",
                                t.mode,t.outline.as_ref().map(|o|o.gid),t.clip_id,t.stroke_style.width,
                                t.stroke_style.join,!t.stroke_style.dash.is_empty()),
                            Event::Path(_)=>println!("stop path"),
                            Event::Image(_)=>println!("stop image"),
                            Event::TextClip(_)=>println!("stop text_clip"),
                        }
                    }
                }
                assert_eq!(before,pool.usage().live);
                drop(scene);
                assert_eq!(pool.usage().live,0);
                println!("end file={file} w={w} peak={} outcome={outcome:?}",pool.usage().peak);
            }
        }
    }
"""
    + marker,
).replace("../tests/fixtures/", (src.parent / "tests/fixtures").as_posix() + "/")
source = embed(
    (src / "lib.rs").read_text(encoding="utf8"),
    "mod render;",
    "mod render {\n" + render + "\n}",
)
source = embed(source, "pub mod document;", "pub mod document {\n" + doc + "\n}")
with tempfile.TemporaryDirectory(dir=root / "target") as folder:
    if empty:
        source = embed(source, "for file in [1,2,3,5]", "for file in [2]")
    elif pruned and not assumed:
        source = embed(source, "for file in [1,2,3,5]", "for file in [1,2,3]")
        source = embed(
            source, "for (w,h) in [(1191,1684),(128,128)]", "for (w,h) in [(1191,1684)]"
        )
    if witness:
        mark = "let before=pool.usage().live;"
        source = embed(
            source,
            mark,
            """
            if file!=3 {
                let index=if file==1 {969} else {264};
                if let crate::content::Event::Text(t)=&scene.events[index] {
                    println!("blocked file={file} event={index} mode={} whitespace={} empty={} segments={:?} clip={:?}",
                        t.mode,t.cluster.text.chars().all(char::is_whitespace),t.cluster.text.is_empty(),
                        t.outline.as_ref().map(|o|o.segments().len()),t.clip);
                }
                continue;
            }
            let mut scene=scene;
            scene.events.truncate(14);
            if std::env::var_os("P3_SECTION").is_some(){
                replay::green_event(&scene,13,settings(w,h),&pool,&cancel);
                continue;
            }
        """
            + mark,
        )
    exe = Path(folder) / "page-budget.exe"
    build(source, exe)
    if matrix:
        out = Path(sys.argv[2]).resolve()
        baseline = Path(sys.argv[3]).resolve()
        out.mkdir(parents=True)
        modes = ("event",) if timing else ("standalone", "event")
        for name in modes:
            (out / name).mkdir()
        for portion in ([1191], [128, 512, 2048, 4096]):
            cases = ",".join(f"{i}-{w}" for i in (1, 3, 5) for w in portion)
            for name in modes:
                env = dict(
                    os.environ,
                    P3_SECTION_OUT=str(out / name),
                    P3_SECTION=name,
                    P3_SECTION_CASES=cases,
                )
                env.pop("P3_EXPOSED", None)
                log = subprocess.check_output(  # noqa: S603
                    [
                        exe,
                        "real_green_events",
                        "--ignored",
                        "--nocapture",
                        "--test-threads=1",
                    ],
                    cwd=root,
                    env=env,
                    timeout=300,
                )
                with (out / f"{name}.log").open("ab") as stream:
                    stream.write(log)
        for name, count in (("standalone", 15), ("event", 75)):
            if name not in modes:
                continue
            files = list((out / name).iterdir())
            if len(files) != count or any(
                item.read_bytes() != (baseline / name / item.name).read_bytes()
                for item in files
            ):
                raise RuntimeError(name)
            print(name, count, "identical")
        sys.exit(0)
    if witness:
        out = Path(sys.argv[2]).resolve()
        for name in ("standalone", "event"):
            env = dict(os.environ, P3_SECTION_OUT=str(out / name))
            env.pop("P3_SECTION", None)
            if name == "standalone":
                env["P3_SECTION"] = name
            (out / name).mkdir(parents=True)
            log = subprocess.check_output(  # noqa: S603
                [exe, "page_contract", "--nocapture"], cwd=root, env=env, timeout=300
            ).decode()
            if "1 passed;" not in log or "section gid=59 " not in log:
                raise RuntimeError(name)
            if name == "event" and "outcome=Ok(" not in log:
                raise RuntimeError("未完成事件 0 至 13")
            for line in log.splitlines():
                if line.startswith(
                    ("blocked ", "section gid=59 ", "end file=", "standalone=")
                ):
                    print(line)
        sys.exit(0)
    env = dict(os.environ)
    for var in ("P3_SECTION", "P3_SECTION_OUT", "P3_EXPOSED"):
        env.pop(var, None)
    log = (
        subprocess.check_output(  # noqa: S603
            [exe, "page_contract", "--nocapture"], cwd=root, env=env, timeout=600
        )
        .decode()
        .replace("\r", "")
    )
    # 每頁分開擷取，避免跨頁承接計數。
    for block in log.split("begin file=")[1:]:
        body, outcome = block.split("end file=")
        print(
            outcome.splitlines()[0],
            "attempts=",
            body.count("trial left="),
            "paid=",
            body.count("paid used="),
        )
        if empty or assumed:
            print("empty contours", body.count("empty mode=2"))
        if assumed:
            print("assumed spaces", body.count("assumed unembedded space"))
        tail = body.strip().splitlines()
        for i, line in enumerate(tail):
            if line.startswith("section gid=59 "):
                print(tail[i - 1], line)
        if "Err(" in outcome:
            print("\n".join(tail[-4:]))
    if (
        log.count("end file=") != (2 if empty else 3 if pruned and not assumed else 8)
        or "1 passed;" not in log
    ):
        raise RuntimeError("缺少頁面或檢查失敗")
