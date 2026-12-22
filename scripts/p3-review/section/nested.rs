#[test]
fn adr012_nested_and_unsupported() {
    use PathSegment::{Close, Line, Move};
    let render = |paths: &[PathSegment], limit: f64| -> Result<Vec<u8>> {
        let pool = BufferPool::new(256 << 20);
        let cancel = AtomicBool::new(false);
        let mut meter = Meter::new(&cancel);
        let grid = Grid::new(&pool, &mut meter, [0, 0], [12, 12])?;
        let mut trial = Trial {
            meter,
            grid,
            pool: &pool,
            map: Affine::new(ID).unwrap(),
            r: 0.25,
            det: I::ONE,
            edges: ManagedVec::new(&pool),
            tol: 1e-5,
            max_edges: 0,
            folds: 0,
            passes: 1,
        };
        trial.geometry(paths, Affine::new(ID).unwrap(), limit)?;
        trial.scan()?;
        assert_eq!(trial.finish()?, 0);
        let mask = trial.grid.bytes.to_vec();
        drop(trial);
        assert_eq!(pool.usage().live, 0);
        Ok(mask)
    };
    let mut square = vec![
        Move([1., 1.]),
        Line([11., 1.]),
        Line([11., 11.]),
        Line([1., 11.]),
        Close,
    ];
    let outer = render(&square, 10.).unwrap();
    assert_eq!(outer[0], 16);
    assert_eq!(render(&square, 1.).unwrap()[0], 8);
    square.extend([
        Move([4., 4.]),
        Line([8., 4.]),
        Line([8., 8.]),
        Line([4., 8.]),
        Close,
    ]);
    let same = render(&square, 10.).unwrap();
    square[6..9].reverse();
    assert_eq!(same, render(&square, 10.).unwrap());
    assert_eq!(outer[4 * 12 + 4], 0);
    assert_eq!(same[4 * 12 + 4], 112);
    assert_eq!(render(&square[..3], 10.), Err(Error::Unsupported));
    let cusp = [
        Move([3., -1.]),
        PathSegment::Cubic([[-1., 1.], [-1., -1.], [3., 1.]]),
        Close,
    ];
    assert_eq!(render(&cusp, 10.), Err(Error::Unsupported));
}
