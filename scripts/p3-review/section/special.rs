mod special {
    use super::*;
    use crate::render::coverage::Rational as Q;
    use std::cmp::Ordering;

    fn mask(
        dims: [usize; 2],
        radius: f64,
        map: Matrix,
        build: impl FnOnce(&mut Trial<'_>) -> Result<()>,
    ) -> Result<Vec<u8>> {
        let pool = BufferPool::new(256 << 20);
        let cancel = AtomicBool::new(false);
        let mut meter = Meter::new(&cancel);
        let grid = Grid::new(&pool, &mut meter, [0, 0], dims)?;
        let map = Affine::new(map)?;
        let mut job = Trial {
            meter,
            grid,
            pool: &pool,
            map,
            r: radius,
            det: I::at(abs(map.determinant()?)),
            edges: ManagedVec::new(&pool),
            tol: 1e-5,
            max_edges: 0,
            folds: 0,
            passes: 1,
        };
        build(&mut job)?;
        job.scan()?;
        if job.finish()? != 0 {
            return Err(Error::Limit);
        }
        let data = job.grid.bytes.to_vec();
        drop(job);
        assert_eq!(pool.usage().live, 0);
        Ok(data)
    }

    // 圓弧由不超過四分之一圓的短弧組成。端點為單位向量的區間。
    fn arc(t: &mut Trial<'_>, p: Vector, a: Vector, b: Vector, depth: u8) -> Result<()> {
        t.meter.pay(REFINE, 1)?;
        let d = sub(a, b);
        let sq = dot(d, d);
        let sag = sq.mul(I::at(0.25)).mul(I::at(t.r));
        let e = I {
            lo: -sag.hi,
            hi: sag.hi,
        };
        let dev = extent(linear(t.map, [e, e]));
        if dev <= t.tol {
            let length = I::at(up(sq.hi.sqrt())).mul(I::at(t.r));
            let err = length.mul(sag).mul(t.det).hi;
            return t.line(
                transform(t.map, add(p, scale(a, t.r))),
                transform(t.map, add(p, scale(b, t.r))),
                1,
                dev,
                err,
            );
        }
        if depth == 24 {
            return Err(Error::Limit);
        }
        let u = add(a, b);
        let l = dot(u, u);
        if l.lo <= 0. {
            return Err(Error::Unsupported);
        }
        let half = mul(
            u,
            I::ONE.div_positive(I {
                lo: -up(-l.lo.sqrt()),
                hi: up(l.hi.sqrt()),
            }),
        );
        arc(t, p, a, half, depth + 1)?;
        arc(t, p, half, b, depth + 1)
    }

    fn cap(t: &mut Trial<'_>, end: Frame, start: bool, kind: u8) -> Result<()> {
        t.meter.pay(BUILD, 1)?;
        if kind == 0 {
            return Ok(());
        }
        let a = scale(end.n, if start { 1. } else { -1. });
        let b = scale(a, -1.);
        let outward = [I::ZERO.sub(a[1]), a[0]];
        let p = end.p;
        let u = add(p, scale(a, t.r));
        let v = add(p, scale(b, t.r));
        let line =
            |t: &mut Trial<'_>, x, y| t.line(transform(t.map, x), transform(t.map, y), 1, 0., 0.);
        line(t, p, u)?;
        match kind {
            1 => {
                arc(t, p, a, outward, 0)?;
                arc(t, p, outward, b, 0)?;
            }
            2 => {
                let offset = scale(outward, t.r);
                line(t, u, add(u, offset))?;
                line(t, add(u, offset), add(v, offset))?;
                line(t, add(v, offset), v)?;
            }
            _ => return Err(Error::Unsupported),
        }
        line(t, v, p)
    }

    fn open(t: &mut Trial<'_>, curve: Source, kind: u8) -> Result<()> {
        let [a, b] = t.band(curve)?;
        cap(t, a, true, kind)?;
        cap(t, b, false, kind)
    }

    // 兩個二次導數分量不成比例時，消去二次項後以有理數確認共同根。
    fn split_cusp(t: &mut Trial<'_>, points: Cubic) -> Result<()> {
        t.meter.pay(BUILD, 128)?;
        let diff = |j: usize| -> Result<[Q; 3]> {
            let [a, b, c, d] = points.map(|v| Q::from_f64(v[j]));
            let (a, b, c, d) = (a?, b?, c?, d?);
            let (u, v, w) = (b.sub(a)?, c.sub(b)?, d.sub(c)?);
            Ok([u, v.sub(u)?.mul(Q::new(2, 1)?)?, w.sub(v)?.sub(v.sub(u)?)?])
        };
        let [a, b, c] = diff(0)?;
        let [d, e, f] = diff(1)?;
        let root = c.mul(d)?.sub(f.mul(a)?)?.div(f.mul(b)?.sub(c.mul(e)?)?)?;
        if root.sign() != Ordering::Greater || root.compare(Q::ONE) != Ordering::Less {
            return Err(Error::Unsupported);
        }
        for [u, v, w] in [[a, b, c], [d, e, f]] {
            if w.mul(root)?.add(v)?.mul(root)?.add(u)?.sign() != Ordering::Equal {
                return Err(Error::Unsupported);
            }
        }
        let r = I::rational(root);
        let [a, b, c, d] = points.map(|pt| pt.map(I::at));
        let mix = |x, y| add(mul(x, I::ONE.sub(r)), mul(y, r));
        let l = mix(a, b);
        let h = mix(c, d);
        let tip = mix(l, mix(b, c));
        // 在尖點兩邊分別提出 1-t 與 t，保留精確零導數的代數關係。
        for (p, q, s, z, start) in [(a, l, tip, tip, false), (tip, tip, h, d, true)] {
            let u = sub(q, p);
            let v = sub(s, q);
            let w = sub(z, s);
            let poly = Polynomial([
                p,
                scale(u, 3.),
                scale(sub(v, u), 3.),
                sub(sub(w, v), sub(v, u)),
            ]);
            let (x, y) = if start {
                (scale(v, 6.), scale(w, 3.))
            } else {
                (scale(u, 3.), scale(v, 6.))
            };
            t.band(Source {
                poly,
                direction: Some(([x, sub(y, x)], start)),
            })?;
        }
        Ok(())
    }

    #[test]
    fn non_dyadic_cusp() {
        let points = [[3., -1.], [-3., 2.], [0., -4.], [12., 8.]];
        let map = Matrix([16., 0., 0., 16., -11.5, 0.5]);
        let bytes = mask([1, 1], 1., map, |t| split_cusp(t, points)).unwrap();
        assert_eq!(bytes, [255]);
        let mut regular = points;
        regular[2][1] += 0.125;
        assert_eq!(
            mask([1, 1], 1., map, |t| split_cusp(t, regular)),
            Err(Error::Unsupported)
        );
    }

    #[test]
    fn open_caps_and_device_hairline() {
        let line = Source::from([[1., 1.], [1., 1.], [3., 1.], [3., 1.]], "L").unwrap();
        for (kind, corner) in [(0, 0), (1, 13), (2, 16)] {
            let data = mask([4, 2], 0.25, ID, |t| open(t, line, kind)).unwrap();
            assert_eq!(data, [corner, 64, 64, corner].repeat(2));
        }
        let to_device = Affine::new(Matrix([2., 0., 0., 0.5, 0., 0.])).unwrap();
        let data = mask([8, 1], 0.5, ID, |t| open(t, line.mapped(to_device), 0)).unwrap();
        assert_eq!(data, [0, 0, 255, 255, 255, 255, 0, 0]);
    }

    #[test]
    fn line_dash_union() {
        // 長度 6 的直線，虛線 [1,1]，相位為零。端帽重疊處只覆蓋一次。
        for (r, expected) in [
            (0.1875, vec![96, 36, 96, 36, 96, 18]),
            (0.75, vec![255, 255, 255, 255, 255, 191]),
        ] {
            let data = mask([6, 1], r, ID, |t| {
                for x in [0., 2., 4.] {
                    let a = [x, 0.5];
                    let b = [x + 1., 0.5];
                    open(
                        t,
                        Source::from([a, a, b, b], "L").ok_or(Error::Unsupported)?,
                        2,
                    )?;
                }
                Ok(())
            })
            .unwrap();
            assert_eq!(data, expected);
        }
    }
}
