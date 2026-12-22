//! 實驗用逐層繞數。先作交集，再積分，最後只量化一次。
use super::*;
pub(super) struct Winding {
    counts: [i32; 65],
    inside: usize,
    nonzero: usize,
}

impl Winding {
    pub(super) fn new(meter: &mut Meter<'_>) -> Result<Self> {
        meter.pay(UNION, 65)?;
        Ok(Self {
            counts: [0; 65],
            inside: 0,
            nonzero: 0,
        })
    }
    pub(super) fn step(&mut self, meter: &mut Meter<'_>, edge: Edge) -> Result<i32> {
        meter.pay(UNION, 3)?;
        let i = edge.layer;
        if i > meter.clips || i >= 65 {
            return Err(Error::InvalidGeometry);
        }
        let member = |v: i32| usize::from(if meter.parity[i] { v % 2 != 0 } else { v != 0 });
        let old = self.counts[i];
        let value = old.checked_add(edge.weight).ok_or(Error::Limit)?;
        self.counts[i] = value;
        self.nonzero = self.nonzero - usize::from(old != 0) + usize::from(value != 0);
        self.inside = self.inside - member(old) + member(value);
        Ok(i32::from(self.inside == meter.clips + 1))
    }
    pub(super) fn closed(&self) -> bool {
        self.nonzero == 0
    }
}

#[test]
fn layered_intersection() {
    // x≥y 與 x≥1−y，交集在第一格內面積為 1/4。
    let low = [[0., 0.], [1., 0.], [1., 1.]];
    let high = [[0., 1.], [1., 0.], [1., 1.]];
    let right = [[0.75, 0.], [1., 0.], [1., 1.], [0.75, 1.]];
    for (repeat, rule, expected) in [(0, false, 64), (3, false, 64), (8, true, 16)] {
        let pool = BufferPool::new(256 << 20);
        let cancel = AtomicBool::new(false);
        let mut meter = Meter::new(&cancel);
        let grid = Grid::new(&pool, &mut meter, [0, 0], [1, 1]).unwrap();
        let mut trial = Trial {
            meter,
            grid,
            pool: &pool,
            map: Affine::new(ID).unwrap(),
            r: 1.,
            det: I::ONE,
            edges: ManagedVec::new(&pool),
            tol: 1e-5,
            max_edges: 0,
            folds: 0,
            passes: 1,
        };
        let line = Source::from([[-1., 0.5], [-1., 0.5], [2., 0.5], [2., 0.5]], "L").unwrap();
        trial.band(line).unwrap();
        let polygon = |t: &mut Trial<'_>, pts: &[[f64; 2]]| {
            for i in 0..pts.len() {
                t.line(
                    pts[i].map(I::at),
                    pts[(i + 1) % pts.len()].map(I::at),
                    1,
                    0.,
                    0.,
                )
                .unwrap();
            }
        };
        for i in 0..repeat + 2 {
            trial.meter.clips += 1;
            polygon(&mut trial, if i == 0 { &low } else { &high });
        }
        trial.meter.parity[trial.meter.clips] = rule;
        if rule {
            polygon(&mut trial, &right);
        }
        trial.scan().unwrap();
        assert_eq!(trial.finish().unwrap(), 0);
        assert_eq!(trial.grid.bytes[0], expected);
        drop(trial);
        assert_eq!(pool.usage().live, 0);
    }
}
