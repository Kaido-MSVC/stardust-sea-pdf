// 僅在後續輪次，對完全錯開未決像素的法向片封口。
impl Trial<'_> {
    fn skip_patch(
        &mut self,
        f: Frame,
        first: Frame,
        end: Frame,
        last: &mut [f64; 2],
    ) -> Result<bool> {
        self.meter.pay(REFINE, 4)?;
        let interval = I {
            lo: -self.r,
            hi: self.r,
        };
        let bbox = transform(self.map, add(f.p, mul(f.n, interval)));
        if bbox.iter().any(|z| !z.lo.is_finite() || !z.hi.is_finite()) {
            return Err(Error::InvalidGeometry);
        }
        let [xs, ys] = [0, 1].map(|i| span(bbox[i], self.grid.hi[i]));
        for y in ys.start.max(self.grid.lo[1])..ys.end {
            self.meter.pay(REFINE, 1)?;
            for x in xs.start.max(self.grid.lo[0])..xs.end {
                self.meter.pay(REFINE, 1)?;
                if self.grid.pending[self.grid.id(x, y)] {
                    return Ok(false);
                }
            }
        }
        for (offset, weight) in rails(self.r, *last) {
            self.line(
                transform(self.map, first.point(offset)),
                transform(self.map, first.p),
                weight,
                0.,
                0.,
            )?;
        }
        *last = [-self.r, self.r];
        self.line(
            transform(self.map, end.point(self.r)),
            transform(self.map, end.point(-self.r)),
            1,
            0.,
            0.,
        )?;
        Ok(true)
    }
}
