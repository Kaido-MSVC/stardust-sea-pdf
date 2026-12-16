#![forbid(unsafe_code)]
use reference::{LineCap, LineJoin, PathBuilder, Stroke};

fn main() {
    let mut b = PathBuilder::new();
    b.move_to(28., 70.);
    b.cubic_to(75., 30., 51., 28., 52., 72.);
    let input = b.finish().unwrap();
    for scale in [1., 4., 16., 64.] {
        let outline = input
            .stroke(
                &Stroke {
                    width: 4.25,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                },
                scale,
            )
            .unwrap();
        println!(
            "scale={scale} input_verbs={} input_points={} outline_verbs={} outline_points={}",
            input.verbs().len(),
            input.points().len(),
            outline.verbs().len(),
            outline.points().len()
        );
    }
}
