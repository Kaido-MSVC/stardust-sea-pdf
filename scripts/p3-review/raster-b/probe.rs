#![forbid(unsafe_code)]

use patched::budget::{Budget, Buffer, RenderError};
use std::cell::{Cell, RefCell};

#[derive(Debug)]
enum Error {
    Limit,
}
type Result<T> = std::result::Result<T, Error>;

#[allow(dead_code)]
#[path = "product-buffers.rs"]
mod buffers;

use buffers::{BufferPool, ManagedVec};
type RenderResult<T> = std::result::Result<T, RenderError>;
const W: u32 = 96;
const BYTES: usize = W as usize * W as usize * 4;
const ASSETS: usize = 16_384;
const IMAGE: [u8; 16] = [25, 84, 9, 85, 30, 20, 85, 90, 11, 39, 75, 77, 40, 60, 7, 65];

struct Document {
    pool: std::rc::Rc<BufferPool>,
    allocation: Cell<usize>,
    checkpoint: Cell<usize>,
    fail: Cell<usize>,
    cancel: Cell<usize>,
    sites: RefCell<Vec<&'static str>>,
}

impl Budget for Document {
    fn acquire(&self, bytes: usize) -> RenderResult<()> {
        self.pool
            .probe_acquire(bytes)
            .map_err(|_| RenderError::Limit)
    }

    fn release(&self, bytes: usize) {
        self.pool.probe_release(bytes);
    }

    fn checkpoint(&self) -> RenderResult<()> {
        let ordinal = self.checkpoint.get() + 1;
        self.checkpoint.set(ordinal);
        if ordinal == self.cancel.get() {
            return Err(RenderError::Cancelled);
        }
        Ok(())
    }

    fn before_reserve(&self, site: &'static str) -> RenderResult<()> {
        let ordinal = self.allocation.get() + 1;
        self.allocation.set(ordinal);
        // Test instrumentation is reserved before rendering.
        let mut sites = self.sites.borrow_mut();
        assert!(sites.len() < sites.capacity());
        sites.push(site);
        if ordinal == self.fail.get() {
            return Err(RenderError::Allocation(site));
        }
        self.checkpoint()
    }
}

impl Document {
    fn new(limit: usize) -> Self {
        Self {
            pool: BufferPool::new(limit),
            allocation: Cell::new(0),
            checkpoint: Cell::new(0),
            fail: Cell::new(0),
            cancel: Cell::new(0),
            sites: RefCell::new(Vec::with_capacity(1024)),
        }
    }

    fn arm(&self, fail: usize, cancel: usize) {
        self.allocation.set(0);
        self.checkpoint.set(0);
        self.fail.set(fail);
        self.cancel.set(cancel);
        self.sites.borrow_mut().clear();
    }
}

#[derive(Clone, Copy)]
enum Command {
    Move(f32, f32),
    Line(f32, f32),
    Curve([f32; 6]),
    Close,
}

use Command::{Close, Curve, Line, Move};

const CLIP: &[Command] = &[
    Move(50., 4.),
    Curve([75., 4., 95., 25., 90., 50.]),
    Curve([86., 91., 43., 100., 20., 78.]),
    Curve([-3., 56., 4., 13., 50., 4.]),
    Close,
];
const GLYPH: &[Command] = &[
    Move(8., 87.),
    Line(41., 4.),
    Line(55., 4.),
    Line(87., 87.),
    Line(69., 87.),
    Line(60., 65.),
    Line(37., 65.),
    Line(27., 87.),
    Close,
    Move(41., 51.),
    Line(55., 51.),
    Line(48., 28.),
    Close,
];
const PAINT: &[Command] = &[
    Move(-5.3, 11.1),
    Curve([90., -12., 7., 80., 98., 91.]),
    Curve([91., 110., -31., 102., -5.3, 11.1]),
    Close,
];

fn matrix(r: usize) -> [f32; 6] {
    [
        [1., 0., 0., 1., 0., 0.],
        [0., 1., -1., 0., 96., 0.],
        [-1., 0., 0., -1., 96., 96.],
        [0., -1., 1., 0., 0., 96.],
    ][r]
}

fn baseline_path(commands: &[Command], r: usize) -> reference::Path {
    let mut b = reference::PathBuilder::new();
    for &cmd in commands {
        match cmd {
            Move(x, y) => b.move_to(x, y),
            Line(x, y) => b.line_to(x, y),
            Curve([a, b1, c, d, e, f]) => b.cubic_to(a, b1, c, d, e, f),
            Close => b.close(),
        }
    }
    let [a, b1, c, d, e, f] = matrix(r);
    b.finish()
        .unwrap()
        .transform(reference::Transform::from_row(a, b1, c, d, e, f))
        .unwrap()
}

fn bounded_path<'a>(
    commands: &[Command],
    r: usize,
    doc: &'a Document,
) -> RenderResult<patched::BoundedPath<'a>> {
    use patched::{PathSegment, Point};
    let mut segments = Buffer::new(Some(doc));
    segments.reserve(commands.len(), "scene conversion")?;
    for &cmd in commands {
        let segment = match cmd {
            Move(x, y) => PathSegment::MoveTo(Point::from_xy(x, y)),
            Line(x, y) => PathSegment::LineTo(Point::from_xy(x, y)),
            Curve([a, b, c, d, e, f]) => PathSegment::CubicTo(
                Point::from_xy(a, b),
                Point::from_xy(c, d),
                Point::from_xy(e, f),
            ),
            Close => PathSegment::Close,
        };
        segments.push(segment, "scene conversion")?;
    }
    let [a, b, c, d, e, f] = matrix(r);
    patched::BoundedPath::build(
        &segments,
        patched::Transform::from_row(a, b, c, d, e, f),
        doc,
    )
}

fn intersect(lhs: &mut [u8], rhs: &[u8]) {
    for (a, b) in lhs.iter_mut().zip(rhs) {
        let product = u32::from(*a) * u32::from(*b) + 128;
        *a = ((product + (product >> 8)) >> 8) as u8;
    }
}

fn reference_page(r: usize, aa: bool) -> [u8; BYTES] {
    use reference::{BlendMode, FillRule, Mask, Paint, PixmapMut, Transform};
    let mut lhs = Mask::new(W, W).unwrap();
    let mut rhs = Mask::new(W, W).unwrap();
    lhs.fill_path(
        &baseline_path(CLIP, r),
        FillRule::Winding,
        aa,
        Transform::identity(),
    );
    rhs.fill_path(
        &baseline_path(GLYPH, r),
        FillRule::EvenOdd,
        aa,
        Transform::identity(),
    );
    intersect(lhs.data_mut(), rhs.data());
    let mut pixels = [0; BYTES];
    let mut dst = PixmapMut::from_bytes(&mut pixels, W, W).unwrap();
    let mut paint = Paint {
        anti_alias: aa,
        ..Paint::default()
    };
    paint.shader = reference::Pattern::new(
        reference::PixmapRef::from_bytes(&IMAGE, 2, 2).unwrap(),
        reference::SpreadMode::Pad,
        reference::FilterQuality::Nearest,
        0.7,
        Transform::from_scale(48., 48.),
    );
    dst.fill_path(
        &baseline_path(PAINT, r),
        &paint,
        FillRule::Winding,
        Transform::identity(),
        Some(&lhs),
    );
    paint.set_color_rgba8(210, 55, 15, 158);
    dst.fill_path(
        &baseline_path(PAINT, r),
        &paint,
        FillRule::Winding,
        Transform::identity(),
        Some(&lhs),
    );
    paint.set_color_rgba8(22, 91, 248, 193);
    paint.blend_mode = BlendMode::Multiply;
    dst.fill_path(
        &baseline_path(GLYPH, r),
        &paint,
        FillRule::EvenOdd,
        Transform::identity(),
        Some(&lhs),
    );
    pixels
}

fn render(doc: &Document, r: usize, aa: bool, output: &mut [u8; BYTES]) -> RenderResult<()> {
    use patched::{BlendMode, FillRule, IntSize, Mask, Paint, PixmapMut};
    doc.checkpoint()?;
    let mut pixels = Buffer::filled(Some(doc), BYTES, 0, "canvas")?;
    let size = IntSize::from_wh(W, W).ok_or(RenderError::Geometry)?;
    let lhs = Buffer::filled(Some(doc), BYTES / 4, 0, "parent mask")?;
    let rhs = Buffer::filled(Some(doc), BYTES / 4, 0, "clip mask")?;
    let (lhs_data, _left_charge) = lhs.into_parts();
    let mut lhs = Mask::from_vec(lhs_data, size).ok_or(RenderError::Geometry)?;
    let (rhs_data, _right_charge) = rhs.into_parts();
    let mut rhs = Mask::from_vec(rhs_data, size).ok_or(RenderError::Geometry)?;
    lhs.try_fill_bounded(
        bounded_path(CLIP, r, doc)?.as_path(),
        FillRule::Winding,
        aa,
        doc,
    )?;
    rhs.try_fill_bounded(
        bounded_path(GLYPH, r, doc)?.as_path(),
        FillRule::EvenOdd,
        aa,
        doc,
    )?;
    intersect(lhs.data_mut(), rhs.data());
    let mut dst = PixmapMut::from_bytes(&mut pixels, W, W).ok_or(RenderError::Geometry)?;
    let mut paint = Paint {
        anti_alias: aa,
        ..Paint::default()
    };
    paint.shader = patched::Pattern::new(
        patched::PixmapRef::from_bytes(&IMAGE, 2, 2).ok_or(RenderError::Geometry)?,
        patched::SpreadMode::Pad,
        patched::FilterQuality::Nearest,
        0.7,
        patched::Transform::from_scale(48., 48.),
    );
    dst.try_fill_bounded(
        bounded_path(PAINT, r, doc)?.as_path(),
        FillRule::Winding,
        &paint,
        Some(&lhs),
        doc,
    )?;
    paint.set_color_rgba8(210, 55, 15, 158);
    dst.try_fill_bounded(
        bounded_path(PAINT, r, doc)?.as_path(),
        FillRule::Winding,
        &paint,
        Some(&lhs),
        doc,
    )?;
    paint.set_color_rgba8(22, 91, 248, 193);
    paint.blend_mode = BlendMode::Multiply;
    dst.try_fill_bounded(
        bounded_path(GLYPH, r, doc)?.as_path(),
        FillRule::EvenOdd,
        &paint,
        Some(&lhs),
        doc,
    )?;
    doc.checkpoint()?;
    for (out, row) in output
        .chunks_exact_mut(W as usize * 4)
        .zip(pixels.chunks_exact(W as usize * 4))
    {
        out.copy_from_slice(row);
    }
    Ok(())
}

#[path = "stroke-probe.rs"]
mod stroke_probe;

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--stroke") {
        stroke_probe::run();
        return;
    }
    let doc = Document::new(256 << 20);
    let mut assets: ManagedVec<u8> = ManagedVec::new(&doc.pool);
    assets.reserve_total(ASSETS).unwrap();
    assert_eq!(doc.pool.usage().live, ASSETS);
    let mut total_alloc = 0;
    let mut total_cancel = 0;
    for aa in [false, true] {
        for r in 0..4 {
            let expected = reference_page(r, aa);
            let mut output = [0; BYTES];
            doc.arm(0, 0);
            render(&doc, r, aa, &mut output).unwrap();
            assert_eq!(output, expected);
            assert!(output.chunks_exact(4).any(|pixel| pixel[3] > 193));
            assert_eq!(doc.pool.usage().live, ASSETS);
            let sites = doc.sites.borrow().clone();
            let checkpoints = doc.checkpoint.get();
            for (index, site) in sites.iter().enumerate() {
                output.fill(0xA5);
                doc.arm(index + 1, 0);
                assert_eq!(
                    render(&doc, r, aa, &mut output),
                    Err(RenderError::Allocation(site))
                );
                assert!(output.iter().all(|&value| value == 0xA5));
                assert_eq!(doc.pool.usage().live, ASSETS);
            }
            for checkpoint in 1..=checkpoints {
                doc.arm(0, checkpoint);
                assert_eq!(
                    render(&doc, r, aa, &mut output),
                    Err(RenderError::Cancelled)
                );
                assert!(output.iter().all(|&value| value == 0xA5));
                assert_eq!(doc.pool.usage().live, ASSETS);
            }
            doc.arm(0, 0);
            render(&doc, r, aa, &mut output).unwrap();
            assert_eq!(output, expected);
            println!(
                "rotation={r} aa={aa} diff=0 allocations={} checkpoints={checkpoints}",
                sites.len()
            );
            total_alloc += sites.len();
            total_cancel += checkpoints;
        }
    }
    let overflow = Buffer::<u16>::filled(Some(&doc), usize::MAX, 0, "overflow");
    assert!(matches!(overflow, Err(RenderError::Limit)));
    let limited = Document::new(ASSETS + BYTES - 1);
    let mut retained: ManagedVec<u8> = ManagedVec::new(&limited.pool);
    retained.reserve_total(ASSETS).unwrap();
    let mut untouched = [0xA5; BYTES];
    assert_eq!(
        render(&limited, 0, true, &mut untouched),
        Err(RenderError::Limit)
    );
    assert_eq!(limited.allocation.get(), 0);
    assert_eq!(limited.pool.usage().live, ASSETS);
    assert!(untouched.iter().all(|&value| value == 0xA5));
    drop(assets);
    assert_eq!(doc.pool.usage().live, 0);
    println!(
        "PASS allocations={total_alloc} checkpoints={total_cancel} peak={}",
        doc.pool.usage().peak
    );
}
