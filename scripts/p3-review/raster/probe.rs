#![forbid(unsafe_code)]
use std::cell::Cell;
use tiny_skia::{
    BlendMode, FillRule, IntSize, Mask, Paint, PathBuilder, PixmapMut, Stroke, Transform,
};

#[derive(Debug, PartialEq)]
enum Error {
    Limit,
    Alloc(usize),
    Cancel,
}
#[derive(Default)]
struct Pool {
    live: Cell<usize>,
    peak: Cell<usize>,
    step: Cell<usize>,
    fail: usize,
    cancel: usize,
}
struct Lease<'a>(&'a Pool, usize);
impl Drop for Lease<'_> {
    fn drop(&mut self) {
        self.0.live.set(self.0.live.get() - self.1)
    }
}
impl Pool {
    fn check(&self) -> Result<(), Error> {
        let i = self.step.get() + 1;
        self.step.set(i);
        if i == self.cancel {
            Err(Error::Cancel)
        } else {
            Ok(())
        }
    }
    fn get(&self, n: usize) -> Result<(Lease<'_>, Vec<u8>), Error> {
        let next = self
            .live
            .get()
            .checked_add(n)
            .filter(|x| *x <= 256 << 20)
            .ok_or(Error::Limit)?;
        self.live.set(next);
        self.peak.set(next.max(self.peak.get()));
        let ticket = Lease(self, n);
        self.check()?;
        let i = self.step.get();
        let mut v = Vec::new();
        v.try_reserve_exact(if self.fail == i { usize::MAX } else { n })
            .map_err(|_| Error::Alloc(i))?;
        if v.capacity() != n {
            return Err(Error::Limit);
        }
        v.resize(n, 0);
        Ok((ticket, v))
    }
}
const W: u32 = 96;
fn draw(pool: &Pool, r: usize, y: u32, h: u32, aa: bool, out: &mut [u8]) -> Result<(), Error> {
    let n = (W as usize).checked_mul(h as usize).ok_or(Error::Limit)?;
    let (_canvas, mut pixels) = pool.get(n.checked_mul(4).ok_or(Error::Limit)?)?;
    let (_mask, m) = pool.get(n)?;
    let (_tmp, t) = pool.get(n)?;
    let size = IntSize::from_wh(W, h).ok_or(Error::Limit)?;
    let mut clip = Mask::from_vec(m, size).ok_or(Error::Limit)?;
    let mut tmp = Mask::from_vec(t, size).ok_or(Error::Limit)?;
    let mut dst = PixmapMut::from_bytes(&mut pixels, W, h).ok_or(Error::Limit)?;
    let d = y as f32;
    let tr = [
        Transform::from_translate(0., -d),
        Transform::from_row(0., 1., -1., 0., 96., -d),
        Transform::from_row(-1., 0., 0., -1., 96., 96. - d),
        Transform::from_row(0., -1., 1., 0., 0., 96. - d),
    ][r];
    let rule = FillRule::Winding;
    let mut glyph = PathBuilder::new();
    glyph.move_to(8., 86.);
    glyph.line_to(41., 5.);
    glyph.line_to(57., 5.);
    glyph.line_to(89., 86.);
    glyph.line_to(68., 86.);
    glyph.line_to(61., 67.);
    glyph.line_to(35., 67.);
    glyph.line_to(28., 86.);
    glyph.close();
    glyph.move_to(41., 50.);
    glyph.line_to(55., 50.);
    glyph.line_to(48., 28.);
    glyph.close();
    clip.fill_path(
        &PathBuilder::from_circle(46., 49., 43.).unwrap(),
        rule,
        aa,
        tr,
    );
    tmp.fill_path(&glyph.finish().unwrap(), FillRule::EvenOdd, aa, tr);
    for (a, b) in clip.data_mut().iter_mut().zip(tmp.data()) {
        *a = ((u16::from(*a) * u16::from(*b) + 127) / 255) as u8
    }
    pool.check()?;
    let mut b = PathBuilder::new();
    b.move_to(1.3, 2.1);
    b.cubic_to(90., 12., 7., 80., 93., 91.);
    b.quad_to(2., 102., 1.3, 2.1);
    b.close();
    let p = b.finish().unwrap();
    let mut paint = Paint {
        anti_alias: aa,
        ..Paint::default()
    };
    paint.set_color_rgba8(210, 55, 15, 158);
    dst.fill_path(&p, &paint, rule, tr, Some(&clip));
    pool.check()?;
    paint.set_color_rgba8(22, 91, 248, 193);
    paint.blend_mode = BlendMode::Multiply;
    dst.stroke_path(
        &p,
        &paint,
        &Stroke {
            width: 9.5,
            ..Stroke::default()
        },
        tr,
        Some(&clip),
    );
    pool.check()?;
    out.copy_from_slice(&pixels);
    Ok(())
}
fn main() {
    let mut full = [0; 96 * 96 * 4];
    let mut pool = Pool::default();
    assert!(matches!(pool.get((256 << 20) + 1), Err(Error::Limit)));
    assert_eq!(pool.step.get(), 0);
    for i in 1..=6 {
        let mut dst = [0; 96 * 96 * 4];
        pool.step.set(0);
        pool.fail = if i <= 3 { i } else { 0 };
        pool.cancel = if i > 3 { i } else { 0 };
        let p = &pool;
        assert_eq!(
            draw(p, 0, 0, W, true, &mut dst),
            Err(if i <= 3 {
                Error::Alloc(i)
            } else {
                Error::Cancel
            })
        );
        assert_eq!(p.live.get(), 0);
        assert!(dst.iter().all(|x| *x == 0));
    }
    pool.fail = 0;
    pool.cancel = 0;
    pool.step.set(0);
    for aa in [false, true] {
        for r in 0..4 {
            draw(&pool, r, 0, W, aa, &mut full).unwrap();
            assert!(full.chunks_exact(4).any(|x| x[3] > 193));
            let mut band = [0; 96 * 96 * 4];
            for y in (0..W).step_by(13) {
                let h = 13.min(W - y);
                draw(
                    &pool,
                    r,
                    y,
                    h,
                    aa,
                    &mut band[(384 * y) as usize..(384 * (y + h)) as usize],
                )
                .unwrap();
            }
            let diff = full
                .chunks_exact(4)
                .zip(band.chunks_exact(4))
                .filter(|(a, b)| a != b)
                .count();
            let hash = full
                .iter()
                .fold(0u64, |a, b| a.wrapping_mul(131) + u64::from(*b));
            println!("aa={aa} r={r} full={hash:016x} diff={diff}");
        }
    }
    assert_eq!(pool.live.get(), 0);
    assert_eq!(pool.peak.get(), 55296);
    println!("PASS outer=3 cancel=3 peak=55296 live=0");
}
