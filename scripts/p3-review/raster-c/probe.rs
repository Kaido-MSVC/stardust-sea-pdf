#![forbid(unsafe_code)]
use std::rc::Rc;
use tiny_skia as reference;
use zeno::{Cap, Fill, Join, Stroke, Style};
#[derive(Debug, PartialEq)]
enum Error {
    Limit,
    Cancel,
    Inject,
}
type Result<T> = std::result::Result<T, Error>;
#[allow(dead_code)]
#[path = "pool.rs"]
mod pool;
use pool::{BufferPool, ManagedVec};
include!("fixture.rs");

struct Job {
    pool: Rc<BufferPool>,
    reject: usize,
    cancel: usize,
    calls: usize,
    checks: usize,
}
impl Job {
    fn check(&mut self) -> Result<()> {
        self.checks += 1;
        if self.cancel == self.checks {
            Err(Error::Cancel)
        } else {
            Ok(())
        }
    }
    fn alloc<T: Clone>(&mut self, n: usize, v: T) -> Result<ManagedVec<T>> {
        self.check()?;
        self.calls += 1;
        if self.calls == self.reject {
            return Err(Error::Inject);
        }
        let mut out = ManagedVec::new(&self.pool);
        out.resize(n, v)?;
        Ok(out)
    }
}
fn size(w: usize, h: usize) -> Result<usize> {
    let n = w
        .checked_mul(h)
        .and_then(|n| n.checked_mul(4))
        .ok_or(Error::Limit)?;
    if w.max(h) > 4096 || n == 0 {
        return Err(Error::Limit);
    }
    Ok(n)
}
fn mask(
    job: &mut Job,
    cmd: &[Command],
    r: usize,
    aa: bool,
    style: Style<'_>,
) -> Result<ManagedVec<u8>> {
    use zeno::Command as Z;
    let mut data = job.alloc(cmd.len(), Z::Close)?;
    let [a, b, c, d, e, f] = matrix(r);
    let pt = |x: f32, y: f32| zeno::Point::new(a * x + c * y + e, b * x + d * y + f);
    for (out, op) in data.iter_mut().zip(cmd) {
        *out = match *op {
            Move(x, y) => Z::MoveTo(pt(x, y)),
            Line(x, y) => Z::LineTo(pt(x, y)),
            Curve([x, y, u, v, s, t]) => Z::CurveTo(pt(x, y), pt(u, v), pt(s, t)),
            Close => Z::Close,
        };
    }
    let mut m = job.alloc(BYTES / 4, 0)?;
    // 外部遮罩受管，zeno 內部暫存仍在預算之外。
    zeno::Mask::new(&data[..])
        .size(W, W)
        .style(style)
        .render_into(&mut m, None);
    job.check()?;
    if !aa {
        for v in m.iter_mut() {
            *v = if *v >= 128 { 255 } else { 0 };
        }
    }
    Ok(m)
}
fn mul(a: u8, b: u8) -> u8 {
    ((u32::from(a) * u32::from(b) + 127) / 255) as u8
}
fn over(dst: &mut [u8], src: [u8; 4], cov: u8, multiply: bool) {
    let s = src.map(|v| mul(v, cov));
    let da = dst[3];
    for i in 0..3 {
        let fg = if multiply {
            mul(s[i], 255 - da).saturating_add(mul(s[i], dst[i]))
        } else {
            s[i]
        };
        dst[i] = fg.saturating_add(mul(dst[i], 255 - s[3]));
    }
    dst[3] = s[3] + mul(da, 255 - s[3]);
}
fn solid(r: u8, g: u8, b: u8, a: u8) -> [u8; 4] {
    [mul(r, a), mul(g, a), mul(b, a), a]
}
fn straight([r, g, b, a]: [u8; 4]) -> [u8; 4] {
    if a == 0 {
        return [0; 4];
    }
    let f = |v: u8| ((u32::from(v) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8;
    [f(r), f(g), f(b), a]
}
fn page(
    job: &mut Job,
    r: usize,
    aa: bool,
    stroke: Option<Stroke<'_>>,
    out: &mut [u8; BYTES],
) -> Result<()> {
    job.calls = 0;
    job.checks = 0;
    let mut pixels = job.alloc(size(96, 96)?, if stroke.is_some() { 99 } else { 0 })?;
    let mut clip = mask(job, CLIP, r, aa, Fill::NonZero.into())?;
    if let Some(st) = stroke {
        let m = mask(job, CURVES, r, aa, st.into())?;
        for (i, p) in pixels.chunks_exact_mut(4).enumerate() {
            if i % 96 == 0 {
                job.check()?;
            }
            over(p, solid(113, 209, 76, 153), mul(clip[i], m[i]), true);
        }
    } else {
        let glyph = mask(job, GLYPH, r, aa, Fill::EvenOdd.into())?;
        intersect(&mut clip, &glyph);
        let path = mask(job, PAINT, r, aa, Fill::NonZero.into())?;
        for (i, p) in pixels.chunks_exact_mut(4).enumerate() {
            if i % 96 == 0 {
                job.check()?;
            }
            let j = 4 * ((i % 96) / 48 + 2 * (i / 4608));
            let image: [u8; 4] = IMAGE[j..j + 4].try_into().unwrap();
            let k = mul(clip[i], path[i]);
            over(p, image.map(|v| mul(v, 179)), k, false);
            over(p, solid(210, 55, 15, 158), k, false);
            over(p, solid(22, 91, 248, 193), mul(clip[i], glyph[i]), true);
        }
    }
    job.check()?;
    out.copy_from_slice(&pixels);
    Ok(())
}
fn failures(job: &mut Job, st: Option<Stroke<'_>>) {
    let live = job.pool.usage().live;
    let mut ok = [0; BYTES];
    page(job, 0, true, st, &mut ok).unwrap();
    let (n, m) = (job.calls, job.checks);
    let mut out = [42; BYTES];
    for i in 1..=n + m {
        job.reject = if i <= n { i } else { 0 };
        job.cancel = i.saturating_sub(n);
        assert_eq!(
            page(job, 0, true, st, &mut out),
            Err(if i <= n { Error::Inject } else { Error::Cancel })
        );
        assert_eq!(out, [42; BYTES]);
        assert_eq!(job.pool.usage().live, live);
    }
    job.cancel = 0;
    page(job, 0, true, st, &mut out).unwrap();
    assert_eq!(ok, out);
    println!("outer reject={n} cancel={m} retry=ok");
}
fn main() {
    use reference::{LineCap as C, LineJoin as J, Transform};
    let mut ctx = vello_cpu::RenderContext::new(8, 8);
    ctx.set_paint(vello_cpu::color::palette::css::MAGENTA);
    ctx.fill_rect(&vello_cpu::kurbo::Rect::new(2., 2., 6., 6.));
    let mut pix = vello_cpu::Pixmap::new(8, 8);
    ctx.render_to_pixmap(&mut pix, vello_cpu::RenderMode::default());
    assert_eq!(pix.data().iter().filter(|p| p.a == 255).count(), 16);
    assert_eq!(legacy::length("M0,0L3,4", None), 5.0);
    assert_eq!(size(4096, 4096), Ok(64 << 20));
    assert_eq!(size(4097, 1), Err(Error::Limit));
    assert_eq!(size(usize::MAX, 2), Err(Error::Limit));
    let pool = BufferPool::new(usize::MAX);
    let mut job = Job {
        pool: pool.clone(),
        calls: 0,
        checks: 0,
        reject: 0,
        cancel: 0,
    };
    let assets = [DOCUMENT, FONT, PHOTO].map(|data| {
        let mut v = job.alloc(data.len(), 0).unwrap();
        v.copy_from_slice(data);
        v
    });
    let live = pool.usage().live;
    let mut out = [42; BYTES];
    {
        let _held = pool::DecoderBudget::reserve(&pool, (256 << 20) - live - BYTES).unwrap();
        assert_eq!(page(&mut job, 0, true, None, &mut out), Err(Error::Limit));
        assert_eq!(out, [42; BYTES]);
    }
    assert_eq!(pool.usage().live, live);
    assert_eq!(pool.usage().peak, 256 << 20);
    failures(&mut job, None);
    failures(&mut job, Some(*Stroke::new(4.25).dash(&DASH, 1.25)));
    let mut p = [64, 0, 0, 128];
    over(&mut p, [0, 128, 0, 128], 255, true);
    assert_eq!(p, [32, 64, 0, 192]);
    assert_eq!(straight(p), [43, 85, 0, 192]);
    assert_eq!(straight([0; 4]), [0; 4]);
    let rect = [
        Move(2., 2.),
        Line(6., 2.),
        Line(6., 6.),
        Line(2., 6.),
        Close,
    ];
    let mut twice = [Close; 10];
    twice[..5].copy_from_slice(&rect);
    twice[5..].copy_from_slice(&rect);
    for (rule, count) in [(Fill::NonZero, 16), (Fill::EvenOdd, 0)] {
        let m = mask(&mut job, &twice, 0, true, rule.into()).unwrap();
        assert_eq!(m.iter().filter(|&&v| v == 255).count(), count);
        assert!(m.iter().all(|&v| v == 0 || v == 255));
    }
    let cusp = [Move(28., 70.), Curve([75., 30., 51., 28., 52., 72.])];
    assert!(
        mask(&mut job, &cusp, 0, true, Stroke::new(4.25).into())
            .unwrap()
            .contains(&255)
    );
    for aa in [false, true] {
        let mut fill = 0;
        let mut strokes = 0;
        let mut changed = 0;
        let mut missing = 0;
        let mut extra = 0;
        let mut max_delta = 0;
        for r in 0..4 {
            page(&mut job, r, aa, None, &mut out).unwrap();
            fill += diff(&out, &reference_page(r, aa));
            let mut clip = reference::Mask::new(W, W).unwrap();
            clip.fill_path(
                &baseline_path(CLIP, r),
                reference::FillRule::Winding,
                aa,
                Transform::identity(),
            );
            for (cap, line_cap) in [
                (Cap::Butt, C::Butt),
                (Cap::Square, C::Square),
                (Cap::Round, C::Round),
            ] {
                for (join, line_join) in [
                    (Join::Miter, J::Miter),
                    (Join::Bevel, J::Bevel),
                    (Join::Round, J::Round),
                ] {
                    for dashed in [false, true] {
                        let mut st = Stroke::new(4.25);
                        st.cap(cap).join(join);
                        if dashed {
                            st.dash(&DASH, 1.25);
                        }
                        page(&mut job, r, aa, Some(st), &mut out).unwrap();
                        let orig = reference::Stroke {
                            width: 4.25,
                            line_cap,
                            line_join,
                            dash: dashed
                                .then(|| reference::StrokeDash::new(DASH.to_vec(), 1.25).unwrap()),
                            ..Default::default()
                        };
                        let mut paint = reference::Paint {
                            anti_alias: aa,
                            blend_mode: reference::BlendMode::Multiply,
                            ..Default::default()
                        };
                        paint.set_color_rgba8(113, 209, 76, 153);
                        let mut expected = [99; BYTES];
                        reference::PixmapMut::from_bytes(&mut expected, W, W)
                            .unwrap()
                            .stroke_path(
                                &baseline_path(CURVES, 0),
                                &paint,
                                &orig,
                                {
                                    let [a, b, c, d, e, f] = matrix(r);
                                    Transform::from_row(a, b, c, d, e, f)
                                },
                                Some(&clip),
                            );
                        let n = diff(&out, &expected);
                        for (a, b) in out.chunks_exact(4).zip(expected.chunks_exact(4)) {
                            missing += usize::from(a[3] == 99 && b[3] > 99);
                            extra += usize::from(a[3] > 99 && b[3] == 99);
                            max_delta = max_delta.max(a[3].abs_diff(b[3]));
                        }
                        strokes += n;
                        changed += usize::from(n > 0);
                    }
                }
            }
        }
        println!(
            "aa={aa} fill4_bytes={fill} stroke72_bytes={strokes} changed={changed} unsupported_miterclip=24 missing={missing} extra={extra} max_alpha_delta={max_delta}"
        );
    }
    drop(assets);
    assert_eq!(pool.usage().live, 0);
    println!(
        "PASS-C subset assets={live} peak={} live=0",
        pool.usage().peak
    );
}
fn diff(a: &[u8; BYTES], b: &[u8; BYTES]) -> usize {
    a.iter().zip(b).filter(|(x, y)| x != y).count()
}
