//! 驗證解譯器與通用元件之間的數值契約，輸入是已解析欄位。
#![forbid(unsafe_code)]
use std::io::{self, Read};
use std::time::Instant;

struct Metrics {
    widths: Option<(u16, f64)>,
    dw: Option<f64>,
    w2: Option<(u16, [f64; 3])>,
    dw2: Option<[f64; 2]>,
}
impl Metrics {
    fn horizontal(&self, cid: u16) -> f64 {
        self.widths
            .filter(|entry| entry.0 == cid)
            .map_or(self.dw.unwrap_or(1000.), |entry| entry.1)
    }
    fn vertical(&self, cid: u16) -> [f64; 3] {
        let [vy, dy] = self.dw2.unwrap_or([880., -1000.]);
        self.w2
            .filter(|entry| entry.0 == cid)
            .map_or([dy, self.horizontal(cid) / 2., vy], |entry| entry.1)
    }
}

#[test]
fn identity_v_uses_cid_for_width_and_separate_glyph_and_text_maps() {
    let code = [0, 42];
    let cid = u16::from_be_bytes(code);
    let gid = 1;
    let unicode = "fi";
    let mut m = Metrics {
        widths: Some((42, 640.)),
        dw: Some(720.),
        w2: Some((42, [-900., 320., 840.])),
        dw2: Some([850., -930.]),
    };
    assert_eq!(m.horizontal(cid), 640.);
    assert_eq!(m.horizontal(gid), 720.);
    assert_eq!(m.vertical(cid), [-900., 320., 840.]);
    assert_eq!(m.vertical(43), [-930., 360., 850.]);
    m.w2 = None;
    m.dw2 = None;
    assert_eq!(m.vertical(cid), [-1000., 320., 880.]);
    assert_eq!(unicode.chars().count(), 2);
    let [dy, vx, vy] = m.vertical(cid);
    let size = 10.;
    let origin = [100. - vx * size / 1000., 200. - vy * size / 1000.];
    assert_eq!(origin, [96.8, 191.2]);
    assert_eq!(200. + dy * size / 1000., 190.);
}

#[test]
fn simple_widths_override_native_and_type3_uses_its_matrix() {
    let native_width = 540.;
    let widths = [625.];
    let advance = |code: usize| widths.get(code - 65).copied().unwrap_or(400.);
    assert_ne!(advance(65), native_width);
    assert_eq!(advance(66), 400.);
    let matrix = [0.002, 0., 0., 0.001, 3., 4.];
    let [a, b, c, d, e, f] = matrix;
    let point = |x: f64, y: f64| [a * x + c * y + e, b * x + d * y + f];
    assert_eq!(point(100., 100.), [3.2, 4.1]);
    assert_eq!(a * advance(65) * 12., 15.);
}

#[test]
fn progressive_budget_accounts_for_coefficients_and_queued_rows() {
    // 僅限 4:2:0、半尺寸、8 位元三分量。每 MCU 有 6 個區塊。
    let reservation = |w: u64, h: u64| {
        let blocks = w.div_ceil(16) * h.div_ceil(16) * 6;
        let target = w.div_ceil(2) * h.div_ceil(2);
        blocks * (2 * 128 + 16) + target * (3 + 4)
    };
    assert_eq!(reservation(4096, 2048), 68_157_440);
    assert!(reservation(6000, 6000) > 256 << 20);
}

struct LastRead<'a> {
    rest: &'a [u8],
    cancelled: Option<Instant>,
}
impl Read for LastRead<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.cancelled.is_some() {
            return Err(io::Error::other("cancel"));
        }
        let n = self.rest.read(out)?;
        if self.rest.is_empty() {
            self.cancelled = Some(Instant::now())
        }
        Ok(n)
    }
}
#[test]
fn post_decode_gate_observes_cancel_after_last_read() {
    let dir = std::path::PathBuf::from(std::env::var_os("P3_INPUT").expect("P3_INPUT"));
    for file in ["progressive.jpg", "large.jpg"] {
        let data = std::fs::read(dir.join(file)).unwrap();
        let mut reader = LastRead {
            rest: &data,
            cancelled: None,
        };
        let mut decoder = jpeg_decoder::Decoder::new(&mut reader);
        decoder.read_info().unwrap();
        let info = decoder.info().unwrap();
        decoder.scale(info.width.div_ceil(2), u16::MAX).unwrap();
        let decoded = decoder.decode();
        let lag = reader.cancelled.expect("已讀至 EOI").elapsed();
        println!(
            "{file} last-read to return {lag:?}, returned pixels={}",
            decoded.is_ok()
        );
        let accepted = decoded.ok().filter(|_| reader.cancelled.is_none());
        assert!(accepted.is_none());
    }
}

#[test]
fn bounded_glyph_drops_partial_paths() {
    use skrifa::{
        FontRef, GlyphId, MetadataProvider,
        instance::{LocationRef, Size},
        outline::{DrawSettings, Hinting},
        raw::model::pen::OutlinePen,
    };
    struct Gate {
        remaining: usize,
        cancel_at: Option<usize>,
        status: Result<(), &'static str>,
    }
    impl Gate {
        fn emit(&mut self) {
            if self.status.is_err() {
                return;
            }
            if self.cancel_at == Some(self.remaining) {
                self.status = Err("Cancelled");
            } else if self.remaining == 0 {
                self.status = Err("Limit");
            } else {
                self.remaining -= 1;
            }
        }
    }
    impl OutlinePen for Gate {
        fn move_to(&mut self, _: f32, _: f32) {
            self.emit()
        }
        fn line_to(&mut self, _: f32, _: f32) {
            self.emit()
        }
        fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {
            self.emit()
        }
        fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {
            self.emit()
        }
        fn close(&mut self) {
            self.emit()
        }
    }
    let dir = std::path::PathBuf::from(std::env::var_os("P3_INPUT").expect("P3_INPUT"));
    for file in ["test.ttf", "test.otf"] {
        let data = std::fs::read(dir.join(file)).unwrap();
        let run = |bytes: &[u8], budget: usize, remaining: usize, cancel_at: Option<usize>| {
            let font = FontRef::new(bytes).map_err(|_| "Malformed")?;
            let glyph = font
                .outline_glyphs()
                .get(GlyphId::new(1))
                .ok_or("Missing")?;
            let n = glyph.draw_memory_size(Hinting::None);
            if n > budget {
                return Err("Limit");
            }
            let mut scratch = vec![0; n];
            let mut gate = Gate {
                remaining,
                cancel_at,
                status: Ok(()),
            };
            glyph
                .draw(
                    DrawSettings::unhinted(Size::unscaled(), LocationRef::default())
                        .with_memory(Some(&mut scratch)),
                    &mut gate,
                )
                .map_err(|_| "Render")?;
            gate.status
        };
        assert_eq!(run(&data[..4], 125, 8, None), Err("Malformed"));
        assert_eq!(run(&data, 125, 8, None), Ok(()));
        assert_eq!(run(&data, 125, 1, None), Err("Limit"));
        assert_eq!(run(&data, 125, 8, Some(7)), Err("Cancelled"));
        if file == "test.ttf" {
            assert_eq!(run(&data, 124, 8, None), Err("Limit"));
        }
    }
}
