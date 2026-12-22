"""在正式帶來源流程渲染整頁時取消，量測返回時間及記憶體歸還。"""

import os
from pathlib import Path
import subprocess
import tempfile

from probe_build import build, root, src

case = """
    #[test]
    fn section_cancel_latency() {
        let data=std::fs::read(&ordered_real_inputs()[3]).unwrap();
        for delay in [5,50,500,1500,3000] {
            let cancel=AtomicBool::new(false);
            let mut doc=PdfDocument::open(&data, Limits::default(), &cancel).unwrap();
            let pool=doc.resolver.pool();
            let input=RenderScene::read(&mut doc,0).unwrap();
            let live=pool.usage().live;
            let latency=std::thread::scope(|scope|{
                let sender=scope.spawn(||{
                    std::thread::sleep(std::time::Duration::from_millis(delay));
                    let now=Instant::now();
                    cancel.store(true,Ordering::Release);
                    now
                });
                let result=certified(&input,settings(1191,1684),&pool,&cancel);
                assert_eq!(result.err(),Some(Error::Cancelled));
                let returned=Instant::now();
                returned.checked_duration_since(sender.join().unwrap()).unwrap()
            });
            assert_eq!(pool.usage().live,live);
            drop(input);
            assert_eq!(pool.usage().live,0);
            println!("delay_ms={delay} result=Cancelled return_us={} live=0",latency.as_micros());
        }
    }
"""
doc = (src / "document.rs").read_text(encoding="utf8")
entry = "    fn ordered_real_inputs()"
if doc.count(entry) != 1:
    raise RuntimeError("找不到實檔測試入口")
doc = doc.replace(entry, case + entry).replace(
    "../tests/fixtures/", (src.parent / "tests/fixtures").as_posix() + "/"
)
source = (
    (src / "lib.rs")
    .read_text(encoding="utf8")
    .replace("pub mod document;", "pub mod document {\n" + doc + "\n}")
)
with tempfile.TemporaryDirectory(dir=root / "target") as folder:
    exe = Path(folder) / "cancel.exe"
    build(source, exe)
    env = {k: v for k, v in os.environ.items() if not k.startswith("P3_SECTION")}
    run = subprocess.check_output(  # noqa: S603
        [exe, "section_cancel_latency", "--nocapture"], env=env, cwd=root, timeout=30
    )
    if run.count(b"result=Cancelled") != 5 or run.count(b"live=0") != 5:
        raise RuntimeError("取消未全部生效")
    print(run.decode().replace("\r", ""), end="")
