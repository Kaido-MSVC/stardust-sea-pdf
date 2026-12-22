//! 以 Scene 提供的有限 binary64 數為起點，包住反矩陣、合成及多項式映射。
use super::{Error, I, Matrix, Result, Source, Vector, abs, add, sub};

#[derive(Clone, Copy)]
pub(super) struct Affine(pub(super) [I; 6]);

pub(super) fn linear(map: Affine, p: Vector) -> Vector {
    let [a, b, c, d, ..] = map.0;
    [a.mul(p[0]).add(c.mul(p[1])), b.mul(p[0]).add(d.mul(p[1]))]
}
pub(super) fn transform(map: Affine, p: Vector) -> Vector {
    add(linear(map, p), [map.0[4], map.0[5]])
}
impl Affine {
    pub(super) fn new(m: Matrix) -> Result<Self> {
        Self(m.0.map(I::at)).checked()
    }
    pub(super) fn checked(self) -> Result<Self> {
        if self
            .0
            .iter()
            .all(|x| x.lo.is_finite() && x.hi.is_finite() && x.lo <= x.hi && abs(*x) <= 1e7)
        {
            self.determinant()?;
            Ok(self)
        } else {
            Err(Error::Unsupported)
        }
    }
    pub(super) fn determinant(self) -> Result<I> {
        let [a, b, c, d, ..] = self.0;
        let det = a.mul(d).sub(b.mul(c));
        if det.lo > 1e-16 || det.hi < -1e-16 {
            Ok(det)
        } else {
            Err(Error::Unsupported)
        }
    }
    pub(super) fn inverse(self) -> Result<Self> {
        let [a, b, c, d, x, y] = self.0;
        let det = self.determinant()?;
        let neg = |v: I| I::ZERO.sub(v);
        let [a, b, c, d] = [d, neg(b), neg(c), a].map(|v| {
            if det.lo > 0. {
                v.div_positive(det)
            } else {
                neg(v).div_positive(neg(det))
            }
        });
        let m = Self([a, b, c, d, I::ZERO, I::ZERO]);
        let [x, y] = sub([I::ZERO; 2], linear(m, [x, y]));
        Self([a, b, c, d, x, y]).checked()
    }
    pub(super) fn compose(self, inner: Self) -> Result<Self> {
        let [a, b, c, d, x, y] = inner.0;
        let [a, b] = linear(self, [a, b]);
        let [c, d] = linear(self, [c, d]);
        let [x, y] = transform(self, [x, y]);
        Self([a, b, c, d, x, y]).checked()
    }
}
impl Source {
    pub(super) fn mapped(mut self, user: Affine) -> Self {
        let [p, a, b, c] = self.poly.0;
        self.poly.0 = [
            transform(user, p),
            linear(user, a),
            linear(user, b),
            linear(user, c),
        ];
        self.direction = self
            .direction
            .map(|(v, start)| (v.map(|d| linear(user, d)), start));
        self
    }
}

#[test]
fn inverse_reflected_and_near_singular() {
    let m = Affine::new(Matrix([2., 1., 1., -3., 4., -9.])).unwrap();
    let id = m.inverse().unwrap().compose(m).unwrap();
    for (v, x) in id.0.into_iter().zip(super::ID.0) {
        assert!(v.lo <= x && x <= v.hi && v.hi - v.lo < 1e-12);
    }
    assert!(Affine::new(Matrix([1., 1., 1., 1., 0., 0.])).is_err());
}
