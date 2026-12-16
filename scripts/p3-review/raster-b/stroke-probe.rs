use super::*;
use patched::{BlendMode, FillRule, Paint, PathSegment, PixmapMut, Stroke, StrokeDash, Transform};

const CURVES: &[Command] = &[
    Move(13., 24.),
    Curve([22., 85., 66., -8., 50., 32.]),
    Line(44., 72.),
    Line(43., 41.),
    Line(73., 65.),
    Move(10., 56.),
    Curve([80., 56., 5., 56., 55., 56.]),
    Move(26., 38.),
    Line(71., 38.),
    Line(70., 75.),
    Close,
];
const DASH: [f32; 4] = [0., 3.5, 7.75, 2.25];
const DOCUMENT: &[u8] = include_bytes!("stroke-assets/vertical.pdf");
const FONT: &[u8] = include_bytes!("stroke-assets/test.ttf");
const PHOTO: &[u8] = include_bytes!("stroke-assets/photo.jpg");

fn charge_assets(doc: &Document) -> [ManagedVec<u8>; 3] {
    [DOCUMENT, FONT, PHOTO].map(|data| {
        let mut bytes = ManagedVec::new(&doc.pool);
        bytes.reserve_total(data.len()).unwrap();
        bytes.extend_from_slice(data).unwrap();
        assert_eq!(&*bytes, data);
        bytes
    })
}

macro_rules! segment_key {
    ($segment:expr, $prefix:ident) => {{
        use $prefix::PathSegment::*;
        match $segment {
            MoveTo(p) => (0, [p.x, p.y, 0., 0., 0., 0.]),
            LineTo(p) => (1, [p.x, p.y, 0., 0., 0., 0.]),
            QuadTo(p, q) => (2, [p.x, p.y, q.x, q.y, 0., 0.]),
            CubicTo(p, q, r) => (3, [p.x, p.y, q.x, q.y, r.x, r.y]),
            Close => (4, [0.; 6]),
        }
    }};
}

fn bounded_dash<'a>(
    doc: &'a Document,
    input: &patched::Path,
) -> RenderResult<patched::BoundedPath<'a>> {
    let mut intervals = Buffer::new(Some(doc));
    intervals.reserve(DASH.len(), "dash intervals")?;
    for value in DASH {
        intervals.push(value, "dash intervals")?;
    }
    let (data, _charge) = intervals.into_parts();
    let dash = StrokeDash::new(data, 1.25).ok_or(RenderError::Geometry)?;
    input
        .try_dash_bounded(&dash, 1., doc)?
        .ok_or(RenderError::Geometry)
}

fn stroke_comparison(doc: &Document) {
    use patched::{LineCap, LineJoin};
    let source = bounded_path(CURVES, 0, doc).unwrap();
    let base_source = baseline_path(CURVES, 0);
    let dashed = bounded_dash(doc, source.as_path()).unwrap();
    let base_dash = reference::StrokeDash::new(DASH.to_vec(), 1.25).unwrap();
    let base_dashed = base_source.dash(&base_dash, 1.).unwrap();
    let a = dashed.as_path().segments().map(|s| {
        let (kind, points) = segment_key!(s, patched);
        (kind, points.map(f32::to_bits))
    });
    let b = base_dashed.segments().map(|s| {
        let (kind, points) = segment_key!(s, reference);
        (kind, points.map(f32::to_bits))
    });
    assert!(a.eq(b));
    let mut cases = 0;
    for (ours_cap, orig_cap) in [
        (LineCap::Butt, reference::LineCap::Butt),
        (LineCap::Round, reference::LineCap::Round),
        (LineCap::Square, reference::LineCap::Square),
    ] {
        for (ours_join, orig_join) in [
            (LineJoin::Miter, reference::LineJoin::Miter),
            (LineJoin::MiterClip, reference::LineJoin::MiterClip),
            (LineJoin::Round, reference::LineJoin::Round),
            (LineJoin::Bevel, reference::LineJoin::Bevel),
        ] {
            for dashed_case in [false, true] {
                let ours = Stroke {
                    width: 4.25,
                    line_cap: ours_cap,
                    line_join: ours_join,
                    ..Stroke::default()
                };
                let orig = reference::Stroke {
                    width: 4.25,
                    line_cap: orig_cap,
                    line_join: orig_join,
                    dash: dashed_case.then(|| base_dash.clone()),
                    ..reference::Stroke::default()
                };
                let input = if dashed_case {
                    dashed.as_path()
                } else {
                    source.as_path()
                };
                // Uses the upstream outline builder. Its allocations are outside the ledger.
                let outline = input.stroke(&ours, 1.).unwrap();
                for aa in [false, true] {
                    for r in 0..4 {
                        doc.arm(0, 0);
                        let [a, b, c, d, e, f] = matrix(r);
                        let transform = Transform::from_row(a, b, c, d, e, f);
                        let outline = outline.clone().transform(transform).unwrap();
                        let size = patched::IntSize::from_wh(W, W).unwrap();
                        let (mask_bytes, _mask_charge) =
                            Buffer::filled(Some(doc), BYTES / 4, 0, "stroke clip")
                                .unwrap()
                                .into_parts();
                        let mut mask = patched::Mask::from_vec(mask_bytes, size).unwrap();
                        mask.try_fill_bounded(
                            bounded_path(CLIP, r, doc).unwrap().as_path(),
                            FillRule::Winding,
                            aa,
                            doc,
                        )
                        .unwrap();
                        let mut old_mask = reference::Mask::new(W, W).unwrap();
                        old_mask.fill_path(
                            &baseline_path(CLIP, r),
                            reference::FillRule::Winding,
                            aa,
                            reference::Transform::identity(),
                        );
                        let mut observed =
                            Buffer::filled(Some(doc), BYTES, 99, "stroke canvas").unwrap();
                        let mut expected = [99; BYTES];
                        let mut paint = Paint {
                            anti_alias: aa,
                            blend_mode: BlendMode::Multiply,
                            ..Paint::default()
                        };
                        paint.set_color_rgba8(113, 209, 76, 153);
                        let mut old_paint = reference::Paint {
                            anti_alias: aa,
                            blend_mode: reference::BlendMode::Multiply,
                            ..reference::Paint::default()
                        };
                        old_paint.set_color_rgba8(113, 209, 76, 153);
                        let mut old =
                            reference::PixmapMut::from_bytes(&mut expected, W, W).unwrap();
                        old.stroke_path(
                            &base_source,
                            &old_paint,
                            &orig,
                            reference::Transform::from_row(a, b, c, d, e, f),
                            Some(&old_mask),
                        );
                        let mut new = PixmapMut::from_bytes(&mut observed, W, W).unwrap();
                        new.try_fill_bounded(&outline, FillRule::Winding, &paint, Some(&mask), doc)
                            .unwrap();
                        assert_eq!(&*observed, expected);
                        assert!(observed.iter().any(|&x| x != 99));
                        cases += 1;
                    }
                }
            }
        }
    }
    println!("STROKE_ORACLE cases={cases} diff=0");
}

pub(super) fn run() {
    let doc = Document::new(256 << 20);
    let assets = charge_assets(&doc);
    let asset_bytes = DOCUMENT.len() + FONT.len() + PHOTO.len();
    assert_eq!(doc.pool.usage().live, asset_bytes);
    let input = bounded_path(CURVES, 0, &doc).unwrap();
    let baseline = doc.pool.usage().live;
    doc.arm(0, 0);
    let output = Cell::new(None);
    let transaction = |doc: &Document| {
        let out = bounded_dash(doc, input.as_path())?;
        doc.checkpoint()?;
        output.set(Some(out.as_path().segments().count()));
        Ok(())
    };
    transaction(&doc).unwrap();
    let sites = doc.sites.borrow().clone();
    let checkpoints = doc.checkpoint.get();
    let sentinel = Some(usize::MAX);
    output.set(sentinel);
    for (index, site) in sites.iter().enumerate() {
        doc.arm(index + 1, 0);
        assert_eq!(transaction(&doc), Err(RenderError::Allocation(site)));
        assert_eq!(doc.pool.usage().live, baseline);
        assert_eq!(output.get(), sentinel);
    }
    for checkpoint in 1..=checkpoints {
        doc.arm(0, checkpoint);
        assert_eq!(transaction(&doc), Err(RenderError::Cancelled));
        assert_eq!(doc.pool.usage().live, baseline);
        assert_eq!(output.get(), sentinel);
    }
    doc.arm(0, 0);
    transaction(&doc).unwrap();
    assert!(
        output
            .get()
            .is_some_and(|count| count > 0 && count != usize::MAX)
    );
    assert_eq!(doc.pool.usage().live, baseline);
    let mut erased = patched::PathBuilder::new();
    erased.move_to(1., 1.);
    erased.line_to(1., 1.);
    let dash = StrokeDash::new(DASH.to_vec(), 1.25).unwrap();
    assert!(
        erased
            .finish()
            .unwrap()
            .try_dash_bounded(&dash, 1., &doc)
            .unwrap()
            .is_none()
    );

    let tight = Document::new(asset_bytes);
    let _retained = charge_assets(&tight);
    assert!(matches!(
        bounded_dash(&tight, input.as_path()),
        Err(RenderError::Limit)
    ));
    assert_eq!(tight.allocation.get(), 0);
    assert_eq!(tight.pool.usage().live, asset_bytes);
    assert!(matches!(
        Buffer::<PathSegment>::filled(Some(&doc), usize::MAX, PathSegment::Close, "overflow"),
        Err(RenderError::Limit)
    ));

    doc.arm(0, 0);
    stroke_comparison(&doc);
    drop(input);
    drop(assets);
    assert_eq!(doc.pool.usage().live, 0);
    println!(
        "PASS dash allocations={} checkpoints={checkpoints} assets={asset_bytes} peak={}",
        sites.len(),
        doc.pool.usage().peak
    );
}
