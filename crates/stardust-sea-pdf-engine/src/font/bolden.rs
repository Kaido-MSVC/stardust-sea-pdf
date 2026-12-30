//! 加粗字形的輪廓。規則與取值見 ADR-032 §6。
//!
//! 每一段沿外側的法線平移，相鄰的段在新的交點相接。隔著空白相對的段依間距減少位移，
//! 內部空白因此不會填滿。

use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use super::embedded::same;
use crate::Result;
use crate::buffers::{BufferPool, Lease, ManagedVec};
use crate::content::PathSegment;
use crate::syntax::object::cancelled;

/// 筆畫每一側增加的寬度與字身的比例。
pub(super) const STRENGTH: f64 = 1. / 85.;

/// 相對的兩側各自最多占用空白的比例，至少保留四成。
const GAP_SHARE: f64 = 0.3;
/// 方向相差約 25 度以上時是交叉的筆畫，交點附近必然相近，不視為相對。
const PARALLEL: f64 = 0.9;
/// 尖角外側的交點最多偏移加粗量的倍數，超過時截角。直角為 √2。
const MITER: f64 = 2.5;
/// 截角的兩點沿原方向多延伸的量，為 tan 22.5°。
const BEVEL: f64 = 0.414;
/// 超過此數量時不計算空白的間距，避免時間隨平方增加。複雜的中文字約五百段。
const MAX_PIECES: usize = 2048;

type Point = [f64; 2];

fn add(a: Point, b: Point, scale: f64) -> Point {
    [a[0] + b[0] * scale, a[1] + b[1] * scale]
}

fn sub(a: Point, b: Point) -> Point {
    add(a, b, -1.)
}

fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn cross(a: Point, b: Point) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

/// 前進方向的右側。
fn right(a: Point) -> Point {
    [a[1], -a[0]]
}

fn unit(a: Point) -> Option<(Point, f64)> {
    let length = a[0].hypot(a[1]);
    (length > 0. && length.is_finite()).then(|| ([a[0] / length, a[1] / length], length))
}

/// 一段輪廓，值為頂點的索引。終點為 0 時回到起點。
#[derive(Debug, Clone, Copy)]
enum Piece {
    Line(usize),
    Cubic([usize; 3]),
}

/// 封閉的輪廓。
#[derive(Debug, Default)]
struct Contour {
    /// 含曲線的控制點。
    points: Vec<Point>,
    pieces: Vec<Piece>,
    /// 每段的位移上限。
    limits: Vec<f64>,
    /// 填色在前進方向左側的證據，負值表示在右側。
    left: f64,
}

/// 用來測量間距的直線。
#[derive(Debug, Clone, Copy)]
struct Edge {
    from: Point,
    to: Point,
    contour: usize,
    piece: usize,
}

/// 由邊上一點向兩側看到的情形。
struct Sight {
    edge: usize,
    length: f64,
    /// 右側的繞行數，左側比它多一。
    winding: i32,
    /// 兩側最近的邊與距離。
    nearest: [Option<(f64, usize)>; 2],
}

impl Contour {
    fn start(point: Point) -> Self {
        Self {
            points: vec![point],
            ..Self::default()
        }
    }

    fn line(&mut self, point: Point) {
        if self.points.last() != Some(&point) {
            self.pieces.push(Piece::Line(self.points.len()));
            self.points.push(point);
        }
    }

    fn cubic(&mut self, [a, b, c]: [Point; 3]) {
        if self
            .points
            .last()
            .is_some_and(|last| [a, b, c] == [*last; 3])
        {
            return;
        }
        let next = self.points.len();
        self.pieces.push(Piece::Cubic([next, next + 1, next + 2]));
        self.points.extend([a, b, c]);
    }

    /// 終點與起點合併為一個頂點。
    fn close(&mut self) {
        let end = self.points.len() - 1;
        if end > 0 && same(self.points[end], self.points[0]) {
            self.points.pop();
            match self.pieces.last_mut() {
                Some(Piece::Line(to) | Piece::Cubic([_, _, to])) => *to = 0,
                None => {}
            }
        } else if end > 0 {
            self.pieces.push(Piece::Line(0));
        }
    }

    /// 每個頂點之後的線段所屬的段。
    fn owners(&self) -> Vec<usize> {
        let mut owners = Vec::with_capacity(self.points.len());
        for (index, piece) in self.pieces.iter().enumerate() {
            let legs = match piece {
                Piece::Line(_) => 1,
                Piece::Cubic(_) => 3,
            };
            owners.extend(std::iter::repeat_n(index, legs));
        }
        owners
    }

    fn edges(&self, contour: usize, edges: &mut Vec<Edge>) {
        let mut from = self.points[0];
        for (piece, shape) in self.pieces.iter().enumerate() {
            let mut push = |to: Point| {
                if !same(to, from) {
                    edges.push(Edge {
                        from,
                        to,
                        contour,
                        piece,
                    });
                    from = to;
                }
            };
            match *shape {
                Piece::Line(to) => push(self.points[to]),
                Piece::Cubic([a, b, c]) => {
                    // 曲線的起點是第一個控制點的前一個頂點。
                    let start = self.points[a - 1];
                    let points = [start, self.points[a], self.points[b], self.points[c]];
                    push(bezier(points, 1. / 3.));
                    push(bezier(points, 2. / 3.));
                    push(points[3]);
                }
            }
        }
    }

    /// 相鄰或相同的段在轉角處必然相近，不代表空白狹窄。
    fn adjoins(&self, a: usize, b: usize) -> bool {
        let gap = a.abs_diff(b);
        gap <= 1 || gap + 1 == self.pieces.len()
    }

    fn area(points: &[Point]) -> f64 {
        let next = points.iter().cycle().skip(1);
        points.iter().zip(next).map(|(a, b)| cross(*a, *b)).sum()
    }

    /// 平移後的頂點。截角的頂點有兩個位置，其他頂點的兩個位置相同。
    fn moved(&self, strength: f64, filled: f64) -> Vec<[Point; 2]> {
        let count = self.points.len();
        let owners = self.owners();
        let legs: Vec<_> = (0..count)
            .map(|index| {
                let next = self.points[(index + 1) % count];
                let shift = self.limits[owners[index]].min(strength);
                unit(sub(next, self.points[index])).map(|(way, length)| (way, length, shift))
            })
            .collect();
        // 退化的線段沒有方向，以前後最近的線段為準。
        let mut before = legs.iter().rev().copied().find_map(|leg| leg);
        let mut after = vec![None; count];
        let mut found = legs.iter().copied().find_map(|leg| leg);
        for (slot, leg) in after.iter_mut().zip(&legs).rev() {
            found = leg.or(found);
            *slot = found;
        }
        let mut moved = Vec::with_capacity(count);
        for (index, &point) in self.points.iter().enumerate() {
            let joint = match (before, after[index]) {
                (Some(entry), Some(exit)) => join(entry, exit, filled),
                _ => [[0.; 2]; 2],
            };
            moved.push(joint.map(|offset| add(point, offset, 1.)));
            before = legs[index].or(before);
        }
        // 曲線的控制點只能有一個位置。
        for piece in &self.pieces {
            if let Piece::Cubic([a, b, _]) = piece {
                for &index in [a, b] {
                    let middle = add(moved[index][0], moved[index][1], 1.);
                    moved[index] = [[middle[0] / 2., middle[1] / 2.]; 2];
                }
            }
        }
        moved
    }

    /// 移除凹角旁平移後會消失的短線段，由前後兩段直接相交。
    ///
    /// 保留短線段時，凹角的位移受它的長度限制，相連的長筆畫會因此傾斜。
    fn without_short_lines(&self, strength: f64, filled: f64) -> Vec<Point> {
        let mut points = self.points.clone();
        let count = points.len();
        let at = |points: &[Point], index: usize| points[index % count];
        let mut index = 0;
        for piece in &self.pieces {
            let start = index;
            index += match piece {
                Piece::Line(_) => 1,
                Piece::Cubic(_) => 3,
            };
            if !matches!(piece, Piece::Line(_)) || count < 5 {
                continue;
            }
            let [before, from, to, after] =
                [count - 1, 0, 1, 2].map(|step| at(&points, start + step));
            let ways = [(before, from), (from, to), (to, after)].map(|(a, b)| unit(sub(b, a)));
            let [Some((entry, near)), Some((way, length)), Some((exit, far))] = ways else {
                continue;
            };
            let bends = [cross(entry, way), cross(way, exit)].map(|bend| bend * filled);
            let turn = cross(entry, exit);
            // 兩端都向外凸時線段會變長，不會消失。
            if length >= strength || bends[0].min(bends[1]) >= 0. || turn.abs() < 0.3 {
                continue;
            }
            let reach = cross(sub(to, from), exit) / turn;
            let corner = add(from, entry, reach);
            let moved = [sub(corner, from), sub(corner, to)].map(|way| way[0].hypot(way[1]));
            if moved[0] < strength.min(near / 2.) && moved[1] < strength.min(far / 2.) {
                points[start] = corner;
                points[(start + 1) % count] = corner;
            }
        }
        points
    }

    /// 加粗後的頂點。輪廓翻轉或幾乎消失時減少位移。
    fn emboldened(&self, strength: f64, filled: f64) -> Vec<[Point; 2]> {
        let area = Self::area(&self.points);
        let tidy = Self {
            points: self.without_short_lines(strength, filled),
            pieces: self.pieces.clone(),
            limits: self.limits.clone(),
            left: self.left,
        };
        for scale in [1., 0.5, 0.25] {
            let moved = tidy.moved(strength * scale, filled);
            let corners: Vec<_> = moved.iter().flatten().copied().collect();
            if Self::area(&corners) * area.signum() > area.abs() * 0.1 {
                return moved;
            }
        }
        self.points.iter().map(|point| [*point; 2]).collect()
    }
}

fn bezier(corners: [Point; 4], t: f64) -> Point {
    let s = 1. - t;
    let weights = [s * s * s, 3. * s * s * t, 3. * s * t * t, t * t * t];
    let mut point = [0.; 2];
    for (corner, weight) in corners.into_iter().zip(weights) {
        point = add(point, corner, weight);
    }
    point
}

/// 兩條線段的交點平移量。`filled` 為 1 表示填色在左側，-1 表示在右側。
fn join(
    (entry, before, enter): (Point, f64, f64),
    (exit, after, leave): (Point, f64, f64),
    filled: f64,
) -> [Point; 2] {
    let outward = |way: Point| {
        let side = right(way);
        [side[0] * filled, side[1] * filled]
    };
    let (first, second) = (outward(entry), outward(exit));
    let cosine = dot(first, second);
    let convex = cross(entry, exit) * filled > 0.;
    let (least, most) = (enter.min(leave), enter.max(leave));
    let rest = 1. - cosine * cosine;
    let offset = if rest > 0.1 {
        let near = add([0.; 2], first, (enter - cosine * leave) / rest);
        add(near, second, (leave - cosine * enter) / rest)
    } else {
        // 方向幾乎相同時交點不穩定，沿平分線平移。
        match unit(add(first, second, 1.)) {
            Some((way, _)) if cosine > 0. => add([0.; 2], way, least),
            _ => [0.; 2],
        }
    };
    if convex {
        if cosine < 0. && offset[0].hypot(offset[1]) > MITER * most || cosine < -0.9 {
            return [
                add(add([0.; 2], first, enter), entry, BEVEL * enter),
                add(add([0.; 2], second, leave), exit, -BEVEL * leave),
            ];
        }
        return [offset; 2];
    }
    // 凹角使兩側的線段縮短，不可超過線段的一半。
    let shrink = dot(offset, exit).max(-dot(offset, entry));
    let room = before.min(after) * 0.5;
    if shrink > room {
        return [add([0.; 2], offset, room / shrink); 2];
    }
    [offset; 2]
}

fn contours(path: &[PathSegment]) -> Vec<Contour> {
    let mut contours: Vec<Contour> = Vec::new();
    for segment in path {
        match (segment, contours.last_mut()) {
            (PathSegment::Move(point), _) => contours.push(Contour::start(*point)),
            (PathSegment::Line(point), Some(contour)) => contour.line(*point),
            (PathSegment::Cubic(points), Some(contour)) => contour.cubic(*points),
            _ => {}
        }
    }
    for contour in &mut contours {
        contour.close();
        contour.limits = vec![f64::INFINITY; contour.pieces.len()];
    }
    contours.retain(|contour| !contour.pieces.is_empty());
    contours
}

/// 由每條邊向兩側看，得知哪一側是空白，以及空白的寬度。
fn sights(edges: &[Edge], em: f64, cancel: &AtomicBool) -> Result<Vec<Sight>> {
    let mut sights = Vec::with_capacity(edges.len());
    for (index, edge) in edges.iter().enumerate() {
        cancelled(cancel)?;
        let Some((way, length)) = unit(sub(edge.to, edge.from)) else {
            continue;
        };
        // 長的邊可能只有一部分與其他筆畫相對。
        let places: &[f64] = if length > em * 0.4 {
            &[0.05, 0.2, 0.35, 0.5, 0.65, 0.8, 0.95]
        } else if length > em * 0.15 {
            &[0.15, 0.5, 0.85]
        } else {
            &[0.5]
        };
        let side = right(way);
        for place in places {
            let origin = add(edge.from, sub(edge.to, edge.from), *place);
            let mut sight = Sight {
                edge: index,
                length,
                winding: 0,
                nearest: [None; 2],
            };
            for (other, wall) in edges.iter().enumerate() {
                let (from, to) = (sub(wall.from, origin), sub(wall.to, origin));
                let (start, end) = (dot(from, way), dot(to, way));
                if (start >= 0.) == (end >= 0.) || other == index {
                    continue;
                }
                let reach = dot(from, side) + dot(sub(to, from), side) * start / (start - end);
                if reach > 0. {
                    sight.winding += if end > start { 1 } else { -1 };
                }
                let nearest = &mut sight.nearest[usize::from(reach < 0.)];
                if nearest.is_none_or(|(known, _)| reach.abs() < known) {
                    *nearest = Some((reach.abs(), other));
                }
            }
            sights.push(sight);
        }
    }
    Ok(sights)
}

/// 填色在左側時為 1，在右側時為 -1。
fn side(evidence: f64) -> f64 {
    if evidence < 0. { -1. } else { 1. }
}

/// 決定每個輪廓的填色方向，並依空白的寬度限制位移。
fn measure(contours: &mut [Contour], em: f64, cancel: &AtomicBool) -> Result<()> {
    let mut edges = Vec::new();
    for (index, contour) in contours.iter().enumerate() {
        contour.edges(index, &mut edges);
    }
    let total: f64 = contours
        .iter()
        .map(|each| Contour::area(&each.points))
        .sum();
    if edges.len() <= MAX_PIECES {
        let sights = sights(&edges, em, cancel)?;
        for sight in &sights {
            let contour = &mut contours[edges[sight.edge].contour];
            match sight.winding {
                0 => contour.left += sight.length,
                -1 => contour.left -= sight.length,
                // 兩側都已填滿，看不出方向。
                _ => {}
            }
        }
        for sight in &sights {
            let edge = edges[sight.edge];
            let outward = if contours[edge.contour].left < 0. {
                (sight.winding == -1).then_some(sight.nearest[1])
            } else {
                (sight.winding == 0).then_some(sight.nearest[0])
            };
            let Some((gap, other)) = outward.flatten() else {
                continue;
            };
            let wall = edges[other];
            let ways = [edge, wall].map(|edge| unit(sub(edge.to, edge.from)));
            let [Some((way, _)), Some((facing, _))] = ways else {
                continue;
            };
            let same = edge.contour == wall.contour;
            if dot(way, facing).abs() < PARALLEL
                || same && contours[edge.contour].adjoins(edge.piece, wall.piece)
            {
                continue;
            }
            for edge in [edge, wall] {
                let limit = &mut contours[edge.contour].limits[edge.piece];
                *limit = limit.min(gap * GAP_SHARE);
            }
        }
    }
    for contour in contours {
        // 完全被其他輪廓蓋住的輪廓，沿用整個字形的方向。
        if contour.left == 0. {
            contour.left = total;
        }
    }
    Ok(())
}

/// 將輪廓的每一側向外平移 `STRENGTH` 個字身。字形以非零繞行規則填色。
pub(super) fn embolden(
    path: &ManagedVec<PathSegment>,
    units_per_em: f64,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<ManagedVec<PathSegment>> {
    // 中間資料每段約需的位元組數，最多是曲線的三個頂點與三條邊。
    const SCRATCH: usize = 1024;
    let _lease = Lease::reserve(pool, path.len().saturating_mul(SCRATCH))?;
    let mut contours = contours(path);
    measure(&mut contours, units_per_em, cancel)?;
    let mut result = ManagedVec::new(pool);
    for contour in &contours {
        cancelled(cancel)?;
        let moved = contour.emboldened(units_per_em * STRENGTH, side(contour.left));
        result.push(PathSegment::Move(moved[0][1]))?;
        for piece in &contour.pieces {
            let to = match *piece {
                Piece::Line(to) => {
                    result.push(PathSegment::Line(moved[to][0]))?;
                    to
                }
                Piece::Cubic([a, b, to]) => {
                    let points = [moved[a][0], moved[b][0], moved[to][0]];
                    result.push(PathSegment::Cubic(points))?;
                    to
                }
            };
            let [entry, exit] = moved[to];
            if !same(entry, exit) {
                result.push(PathSegment::Line(exit))?;
            }
        }
        result.push(PathSegment::Close)?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EM: f64 = 1000.;
    const D: f64 = EM * STRENGTH;

    fn polygon(points: &[Point]) -> Vec<PathSegment> {
        let mut path = vec![PathSegment::Move(points[0])];
        path.extend(points[1..].iter().map(|point| PathSegment::Line(*point)));
        path.push(PathSegment::Close);
        path
    }

    /// 逆時針的矩形。
    fn rectangle([left, bottom, right, top]: [f64; 4]) -> Vec<PathSegment> {
        polygon(&[[left, bottom], [right, bottom], [right, top], [left, top]])
    }

    fn reversed(path: &[PathSegment]) -> Vec<PathSegment> {
        let points = path.iter().filter_map(|segment| match segment {
            PathSegment::Move(point) | PathSegment::Line(point) => Some(*point),
            _ => None,
        });
        polygon(&points.rev().collect::<Vec<_>>())
    }

    fn bold(paths: &[Vec<PathSegment>]) -> Vec<Vec<PathSegment>> {
        let pool = BufferPool::new(16 << 20);
        let mut path = ManagedVec::new(&pool);
        for segment in paths.concat() {
            path.push(segment).expect("容量");
        }
        let cancel = AtomicBool::new(false);
        let result = embolden(&path, EM, &pool, &cancel).expect("加粗");
        let mut contours: Vec<Vec<PathSegment>> = Vec::new();
        for segment in result.iter() {
            if matches!(segment, PathSegment::Move(_)) {
                contours.push(Vec::new());
            }
            contours.last_mut().expect("起點").push(*segment);
        }
        contours
    }

    fn bounds(path: &[PathSegment]) -> [f64; 4] {
        let mut bounds = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for segment in path {
            let points = match segment {
                PathSegment::Move(point) | PathSegment::Line(point) => vec![*point],
                PathSegment::Cubic(points) => points.to_vec(),
                PathSegment::Close => vec![],
            };
            for point in points {
                assert!(point.iter().all(|value| value.is_finite()));
                for axis in 0..2 {
                    bounds[axis] = bounds[axis].min(point[axis]);
                    bounds[axis + 2] = bounds[axis + 2].max(point[axis]);
                }
            }
        }
        bounds
    }

    #[track_caller]
    fn near(actual: [f64; 4], expected: [f64; 4]) {
        let close = actual
            .iter()
            .zip(expected)
            .all(|(a, b)| (a - b).abs() < 1e-6);
        assert!(close, "{actual:?} {expected:?}");
    }

    #[test]
    fn outer_and_inner_contours_move_away_from_the_ink_in_any_direction() {
        let outer = rectangle([100., 100., 700., 700.]);
        let inner = reversed(&rectangle([300., 300., 500., 500.]));
        let grown = [100. - D, 100. - D, 700. + D, 700. + D];
        let shrunk = [300. + D, 300. + D, 500. - D, 500. - D];
        let ring = bold(&[outer.clone(), inner.clone()]);
        near(bounds(&ring[0]), grown);
        near(bounds(&ring[1]), shrunk);
        let ring = bold(&[reversed(&outer), reversed(&inner)]);
        near(bounds(&ring[0]), grown);
        near(bounds(&ring[1]), shrunk);
        // 同方向的內層輪廓仍是填色，不是空白。方向相反的獨立輪廓也都向外。
        let solid = bold(&[outer.clone(), reversed(&inner)]);
        near(bounds(&solid[0]), grown);
        let apart = rectangle([1100., 100., 1300., 700.]);
        let pair = bold(&[outer, reversed(&apart)]);
        near(bounds(&pair[0]), grown);
        near(bounds(&pair[1]), [1100. - D, 100. - D, 1300. + D, 700. + D]);
    }

    #[test]
    fn overlapping_strokes_keep_growing_outwards() {
        let across = [100., 400., 900., 440.];
        let down = [480., 100., 520., 900.];
        let result = bold(&[rectangle(across), rectangle(down)]);
        near(bounds(&result[0]), [100. - D, 400. - D, 900. + D, 440. + D]);
        near(bounds(&result[1]), [480. - D, 100. - D, 520. + D, 900. + D]);
    }

    #[test]
    fn narrow_gaps_keep_part_of_their_white() {
        // 十二條橫線，空白比加粗量的兩倍還窄。
        let gap = D * 1.2;
        let step = 30. + gap;
        let mut strokes = Vec::new();
        let mut bottom = 100.;
        for _ in 0..12 {
            strokes.push(rectangle([100., bottom, 900., bottom + 30.]));
            bottom += step;
        }
        let result = bold(&strokes);
        for pair in result.windows(2) {
            let white = bounds(&pair[1])[1] - bounds(&pair[0])[3];
            assert!(white > gap * 0.39, "{white} {gap}");
            assert!(bounds(&pair[0])[0] < 100. - D * 0.9, "兩端不受限制");
        }
        // 狹小的內部空白縮小但不消失，也不翻轉。
        let hole = reversed(&rectangle([400., 400., 400. + gap, 415.]));
        let result = bold(&[rectangle([100., 100., 900., 900.]), hole]);
        let [left, bottom, right, top] = bounds(&result[1]);
        assert!(right - left > gap * 0.39 && top - bottom > 15. * 0.39);
        // 只有一小段相對時，長的一側同樣讓出空間。
        let dot = rectangle([700., 140. + gap, 740., 200.]);
        let result = bold(&[rectangle([100., 100., 900., 140.]), dot]);
        assert!(bounds(&result[1])[1] - bounds(&result[0])[3] > gap * 0.39);
    }

    #[test]
    fn sharp_corners_are_cut_instead_of_growing_spikes() {
        // 右端夾角約一度。
        let needle = polygon(&[[100., 100.], [900., 107.], [100., 114.]]);
        let [left, _, right, top] = bounds(&bold(&[needle])[0]);
        assert!(right > 900. && right < 900. + D * 2.5, "{right}");
        assert!(
            left < 100. - D * 0.9 && top < 114. + D * 1.6,
            "{left} {top}"
        );
        // 完全折返的線段。
        let folded = polygon(&[[100., 100.], [900., 100.], [100., 100.], [100., 300.]]);
        let grown = bounds(&bold(&[folded])[0]);
        assert!(grown[2] < 900. + D * 1.5);
    }

    #[test]
    fn degenerate_segments_do_not_change_the_result() {
        let plain = bold(&[rectangle([100., 100., 300., 200.])]);
        let mut noisy = vec![
            PathSegment::Move([100., 100.]),
            PathSegment::Line([100., 100.]),
            PathSegment::Cubic([[100., 100.], [300., 100.], [300., 100.]]),
            PathSegment::Cubic([[300., 100.]; 3]),
            PathSegment::Line([300., 200.]),
            PathSegment::Line([300., 200.]),
            PathSegment::Line([100., 200.]),
            PathSegment::Line([100., 100.]),
            PathSegment::Close,
        ];
        near(bounds(&bold(&[noisy.clone()])[0]), bounds(&plain[0]));
        // 單點、只有兩點，以及沒有內容的輪廓都不出錯。
        noisy.extend([PathSegment::Move([500., 500.]), PathSegment::Close]);
        noisy.extend(polygon(&[[600., 600.], [700., 600.]]));
        assert_eq!(bold(&[noisy]).len(), 2);
        assert_eq!(bold(&[]).len(), 0);
    }

    #[test]
    fn short_lines_beside_concave_corners_do_not_tilt_long_strokes() {
        // 橫畫與直畫的交角旁有高度 3 的短線段。
        let shape = polygon(&[
            [100., 100.],
            [900., 100.],
            [900., 140.],
            [500., 140.],
            [500., 143.],
            [506., 400.],
            [460., 400.],
            [460., 140.],
            [100., 140.],
        ]);
        let result = bold(&[shape]);
        let top = result[0].windows(2).any(|pair| match pair {
            [PathSegment::Line(a), PathSegment::Line(b)] => {
                (a[1] - 140. - D).abs() < 1e-6
                    && (b[1] - 140. - D).abs() < 0.3
                    && a[0] > 900.
                    && b[0] < 520.
            }
            _ => false,
        });
        assert!(top, "{:?}", result[0]);
    }

    #[test]
    fn curves_keep_their_shape() {
        // 以四段三次曲線組成的圓。
        let radius = 300.;
        let handle = radius * 0.552_284_75;
        let at = |x: f64, y: f64| [500. + x, 500. + y];
        let circle = vec![
            PathSegment::Move(at(radius, 0.)),
            PathSegment::Cubic([at(radius, handle), at(handle, radius), at(0., radius)]),
            PathSegment::Cubic([at(-handle, radius), at(-radius, handle), at(-radius, 0.)]),
            PathSegment::Cubic([at(-radius, -handle), at(-handle, -radius), at(0., -radius)]),
            PathSegment::Cubic([at(handle, -radius), at(radius, -handle), at(radius, 0.)]),
            PathSegment::Close,
        ];
        let result = bold(&[circle]);
        let mut from = [0.; 2];
        for segment in &result[0] {
            match segment {
                PathSegment::Move(point) => from = *point,
                PathSegment::Cubic([first, second, end]) => {
                    for t in [0., 0.25, 0.5, 0.75, 1.] {
                        let [x, y] = sub(bezier([from, *first, *second, *end], t), [500.; 2]);
                        // 平移控制點是近似，四分之一圓的誤差不到千分之一字身。
                        assert!((x.hypot(y) - (radius + D)).abs() < 1., "{x} {y}");
                    }
                    from = *end;
                }
                PathSegment::Line(_) => panic!("平滑的曲線不應截角"),
                PathSegment::Close => {}
            }
        }
    }

    #[test]
    fn limits_and_cancellation_are_respected() {
        let pool = BufferPool::new(16 << 20);
        let mut path = ManagedVec::new(&pool);
        // 鋸齒數超過測量間距的上限。
        path.push(PathSegment::Move([0., 0.])).expect("容量");
        for index in 0..5000 {
            let x = f64::from(index);
            let y = if index % 2 == 0 { 0. } else { 400. };
            path.push(PathSegment::Line([x, y])).expect("容量");
        }
        path.push(PathSegment::Line([5000., -500.])).expect("容量");
        path.push(PathSegment::Close).expect("容量");
        let run = |cancel: bool| embolden(&path, EM, &pool, &AtomicBool::new(cancel));
        assert!(run(false).is_ok());
        assert!(matches!(run(true), Err(crate::Error::Cancelled)));
        let small = BufferPool::new(1 << 10);
        let result = embolden(&path, EM, &small, &AtomicBool::new(false));
        assert!(matches!(result, Err(crate::Error::Limit)));
        assert_eq!(small.usage().live, 0);
    }
}
