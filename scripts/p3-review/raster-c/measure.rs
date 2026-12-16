pub fn run(pool: Rc<BufferPool>) -> usize {
    let mut job = Job {
        peak: 0,
        pool: pool.clone(),
        calls: 0,
        checks: 0,
        reject: 0,
        cancel: 0,
    };
    let mut out = job.alloc(BYTES, 42u8).unwrap();
    let before = pool.usage().live;
    {
        let _held = crate::buffers::DecoderBudget::reserve(
            &pool,
            crate::MAX_MANAGED_BYTES - before - BYTES,
        )
        .unwrap();
        assert_eq!(
            page(&mut job, 0, true, None, (&mut out[..]).try_into().unwrap()),
            Err(Error::Limit)
        );
        assert!(out.iter().all(|&x| x == 42));
    }
    assert_eq!(pool.usage().live, before);
    job.peak = 0;
    page(&mut job, 0, true, None, (&mut out[..]).try_into().unwrap()).unwrap();
    assert!(out.iter().any(|&x| x != 42));
    assert_eq!(pool.usage().live, before);
    job.peak
}

// 固定接角與端帽，分離幾何覆蓋和像素混合。
pub fn isolate() {
    use reference::{BlendMode, FillRule, Mask, Paint, PixmapMut, Transform};
    let mut job = Job {
        pool: BufferPool::new(256 << 20),
        peak: 0,
        calls: 0,
        checks: 0,
        reject: 0,
        cancel: 0,
    };
    // 8 個完整週期，理想面積為 4 × 2。比較同一幾何的實線面積。
    let line = [Move(2., 4.), Line(10., 4.)];
    let mut st = Stroke::new(2.);
    for lengths in [&[][..], &[0.5, 0.5][..], &[2., 2.][..]] {
        st.dash(lengths, 0.);
        let a = mask(&mut job, &line, 0, true, st.into()).unwrap();
        let area: u32 = a.iter().map(|&v| u32::from(v)).sum();
        println!("dash={lengths:?} coverage_sum={area}");
    }
    for aa in [false, true] {
        for (name, path) in [("clip", CLIP), ("paint", PAINT), ("glyph", GLYPH)] {
            let mut base = Mask::new(W, W).unwrap();
            let (r, z) = if name == "glyph" {
                (FillRule::EvenOdd, Fill::EvenOdd)
            } else {
                (FillRule::Winding, Fill::NonZero)
            };
            base.fill_path(&baseline_path(path, 0), r, aa, Transform::identity());
            let other = mask(&mut job, path, 0, aa, z.into()).unwrap();
            let count = base
                .data()
                .iter()
                .zip(&*other)
                .filter(|(a, b)| a != b)
                .count();
            println!("aa={aa} mask={name} delta={count}");
        }
        let mut pixels = [99; BYTES];
        let mut paint = Paint {
            anti_alias: aa,
            blend_mode: BlendMode::Multiply,
            ..Default::default()
        };
        paint.set_color_rgba8(113, 209, 76, 153);
        let rect = [
            Move(2., 2.),
            Line(6., 2.),
            Line(6., 6.),
            Line(2., 6.),
            Close,
        ];
        PixmapMut::from_bytes(&mut pixels, W, W).unwrap().fill_path(
            &baseline_path(&rect, 0),
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
        let mut color = [99; 4];
        over(&mut color, solid(113, 209, 76, 153), 255, true);
        println!(
            "aa={aa} multiply full reference={:?} candidate={color:?}",
            &pixels[776..780]
        );
        for dash in [false, true] {
            let mut b = Mask::new(W, W).unwrap();
            let st = reference::Stroke {
                width: 4.25,
                dash: dash.then(|| reference::StrokeDash::new(DASH.to_vec(), 1.25).unwrap()),
                ..Default::default()
            };
            b.fill_path(
                &baseline_path(CURVES, 0).stroke(&st, 1.).unwrap(),
                FillRule::Winding,
                aa,
                Transform::identity(),
            );
            let mut z = Stroke::new(4.25);
            if dash {
                z.dash(&DASH, 1.25);
            }
            let m = mask(&mut job, CURVES, 0, aa, z.into()).unwrap();
            let pairs = b.data().iter().zip(&*m);
            let opposite = pairs
                .clone()
                .filter(|&(&a, &b)| a.abs_diff(b) == 255)
                .count();
            let delta = pairs.filter(|(a, b)| a != b).count();
            println!("aa={aa} stroke dash={dash} delta={delta} full_vs_empty={opposite}");
        }
    }
}
