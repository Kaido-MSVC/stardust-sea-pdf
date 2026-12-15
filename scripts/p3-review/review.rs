//! 僅供合成資料的架構驗證。
#![forbid(unsafe_code)]
use rawzip::ZipArchiveWriter;
use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    instance::{LocationRef, Size},
    outline::{DrawSettings, Hinting},
    raw::{model::pen::OutlinePen, ps::cff::CffFontRef},
};
use std::io::{self, Read, Write};
use std::time::Instant;
use tiny_skia::{FillRule, Mask, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

fn plan(w: u32, h: u32, left: u32) -> Option<(u32, u32)> {
    if w == 0 || h == 0 || w.checked_mul(h)? > 36_000_000 {
        return None;
    }
    for d in [1, 2, 4, 8] {
        let x = w.div_ceil(d);
        let y = h.div_ceil(d);
        if x.max(y) <= 3000 {
            return (x * y <= left).then_some((x, y));
        }
    }
    None
}
struct Reader<'a> {
    data: &'a [u8],
    stop: usize,
    signal: Option<Instant>,
}
impl Read for Reader<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.data.len() <= self.stop {
            self.signal.get_or_insert_with(Instant::now);
            return Err(io::Error::other("cancel"));
        }
        let n = out.len().min(4096);
        self.data.read(&mut out[..n])
    }
}
fn jpeg(name: &str, cancel: bool) -> Vec<u8> {
    let data = std::fs::read(format!("{name}.jpg")).unwrap();
    let mut reader = Reader {
        data: &data,
        stop: if cancel { data.len() / 3 } else { 0 },
        signal: None,
    };
    let mut decoder = jpeg_decoder::Decoder::new(&mut reader);
    decoder.read_info().unwrap();
    let info = decoder.info().unwrap();
    let (x, y) = plan(info.width.into(), info.height.into(), 24_000_000).unwrap();
    let request = if info.width >= info.height {
        (x as u16, u16::MAX)
    } else {
        (u16::MAX, y as u16)
    };
    assert_eq!(
        decoder.scale(request.0, request.1).unwrap(),
        (x as u16, y as u16)
    );
    let n = (x * y) as usize * info.pixel_format.pixel_bytes();
    decoder.set_max_decoding_buffer_size(n);
    let start = Instant::now();
    let result = decoder.decode();
    if cancel {
        assert!(result.is_err());
        println!("cancel {name} {:?}", reader.signal.unwrap().elapsed());
        return vec![];
    }
    let pixels = result.unwrap();
    assert_eq!(pixels.len(), n);
    let expected: &[u8] = if name == "gray" {
        &[96]
    } else {
        &[200, 100, 50]
    };
    assert!(
        pixels.starts_with(expected)
            || pixels
                .iter()
                .zip(expected)
                .all(|(a, b)| a.abs_diff(*b) <= 3)
    );
    println!("{name} {x}x{y} {n} {:?}", start.elapsed());
    pixels
}
#[derive(Default)]
struct Pen(PathBuilder);
impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y)
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y)
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        self.0.quad_to(a, b, x, y)
    }
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        self.0.cubic_to(a, b, c, d, x, y)
    }
    fn close(&mut self) {
        self.0.close()
    }
}
fn fonts() -> tiny_skia::Path {
    let gid = GlyphId::new(1);
    for name in ["test.ttf", "test.otf"] {
        let bytes = std::fs::read(name).unwrap();
        assert!(FontRef::new(&bytes[..4]).is_err());
        let font = FontRef::new(&bytes).unwrap();
        let size = Size::unscaled();
        let loc = LocationRef::default();
        assert_eq!(font.glyph_metrics(size, loc).advance_width(gid), Some(540.));
        let glyph = font.outline_glyphs().get(gid).unwrap();
        let n = glyph.draw_memory_size(Hinting::None);
        assert!(n <= 65536);
        let mut scratch = vec![0; n];
        let mut pen = Pen::default();
        glyph
            .draw(
                DrawSettings::unhinted(size, loc).with_memory(Some(&mut scratch)),
                &mut pen,
            )
            .unwrap();
        assert_eq!(pen.0.finish().unwrap().bounds().width(), 100.);
        println!("{name} scratch={n}")
    }
    for name in ["simple.cff", "cid.cff"] {
        let bytes = std::fs::read(name).unwrap();
        let font = CffFontRef::new_cff(&bytes, 0, None).unwrap();
        assert_eq!(font.is_cid(), name == "cid.cff");
        if font.is_cid() {
            assert_eq!(font.charset().unwrap().string_id(gid).unwrap().to_u16(), 42)
        }
        let sub = font.subfont(font.subfont_index(gid).unwrap(), &[]).unwrap();
        let mut pen = Pen::default();
        assert_eq!(
            font.draw(&sub, gid, &[], None, &mut pen).unwrap(),
            Some(500.)
        );
        let path = pen.0.finish().unwrap();
        assert_eq!(path.bounds().width(), 100.);
        if font.is_cid() {
            return path;
        }
    }
    unreachable!()
}
fn render() -> Vec<u8> {
    let mut canvas = Pixmap::new(128, 128).unwrap();
    let mut mask = Mask::new(128, 128).unwrap();
    let id = Transform::identity();
    let mut builder = PathBuilder::new();
    for side in [120., 20.] {
        builder.push_rect(Rect::from_xywh(0., 0., side, side).unwrap())
    }
    mask.fill_path(&builder.finish().unwrap(), FillRule::EvenOdd, false, id);
    let mut paint = Paint::default();
    paint.set_color_rgba8(200, 100, 50, 128);
    let path = fonts();
    canvas.fill_path(&path, &paint, FillRule::Winding, id, Some(&mask));
    assert_eq!(canvas.pixel(10, 5).unwrap().alpha(), 0);
    assert_eq!(canvas.pixel(60, 30).unwrap().alpha(), 128);
    canvas.stroke_path(
        &path,
        &paint,
        &Stroke {
            width: 4.,
            ..Default::default()
        },
        id,
        Some(&mask),
    );
    assert!(canvas.pixel(99, 50).unwrap().alpha() > 128);
    let rgb = jpeg("rgb", false);
    let mut photo = Pixmap::new(64, 32).unwrap();
    for (p, c) in photo.pixels_mut().iter_mut().zip(rgb.chunks_exact(3)) {
        *p = tiny_skia::PremultipliedColorU8::from_rgba(c[0], c[1], c[2], 255).unwrap()
    }
    canvas.draw_pixmap(0, 64, photo.as_ref(), &Default::default(), id, Some(&mask));
    assert_eq!(canvas.pixel(32, 74).unwrap().alpha(), 255);
    let mut rgba = Vec::new();
    for p in canvas.pixels() {
        let c = p.demultiply();
        rgba.extend([c.red(), c.green(), c.blue(), c.alpha()])
    }
    rgba
}
struct Bound {
    bytes: Vec<u8>,
    limit: usize,
}
impl Write for Bound {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if b.len() > self.limit - self.bytes.len() {
            return Err(io::Error::other("limit"));
        }
        self.bytes.extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn png_bytes(data: &[u8], limit: usize, stop: usize) -> io::Result<Vec<u8>> {
    let mut out = Bound {
        bytes: Vec::with_capacity(limit),
        limit,
    };
    let mut enc = png::Encoder::new(&mut out, 128, 128);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header()?;
    let mut stream = writer.stream_writer_with_size(4096)?;
    for (i, row) in data.chunks_exact(512).enumerate() {
        if i == stop {
            return Err(io::Error::other("cancel"));
        }
        stream.write_all(row)?
    }
    stream.finish()?;
    writer.finish()?;
    Ok(out.bytes)
}
fn main() {
    assert_eq!(plan(6001, 6000, 24_000_000), None);
    assert_eq!(plan(6000, 6000, 8_999_999), None);
    assert_eq!(plan(24001, 1, 24_000_000), None);
    assert_eq!(plan(12001, 1, 24_000_000), Some((1501, 1)));
    let mode = std::env::args().nth(1).unwrap_or_default();
    if !mode.is_empty() {
        jpeg(&mode, false);
        return;
    }
    for name in ["gray", "half", "progressive"] {
        jpeg(name, false);
    }
    jpeg("progressive", true);
    let rgba = render();
    let png = png_bytes(&rgba, 100000, 129).unwrap();
    assert!(png_bytes(&rgba, png.len() - 1, 129).is_err());
    assert!(png_bytes(&rgba, 100000, 1).is_err());
    let mut decoder = png::Decoder::new(io::Cursor::new(&png))
        .read_info()
        .unwrap();
    let mut output = vec![0; rgba.len()];
    decoder.next_frame(&mut output).unwrap();
    assert_eq!(rgba, output);
    package(&png).unwrap();
    println!("PASS PNG {} bytes", png.len());
}
struct Capped<W> {
    inner: W,
    left: usize,
}

impl<W: Write> Write for Capped<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > self.left {
            return Err(io::Error::other("DOCX 超出輸出大小上限"));
        }
        let written = self.inner.write(data)?;
        self.left -= written;
        Ok(written)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn part<W: Write>(
    zip: &mut ZipArchiveWriter<W>,
    remaining: &mut usize,
    name: &str,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    let (mut entry, config) = zip
        .new_file(name)
        .compression_method(rawzip::CompressionMethod::DEFLATE)
        .start()
        .map_err(io::Error::other)?;
    let encoder = flate2::write::DeflateEncoder::new(&mut entry, flate2::Compression::default());
    let mut stream = config.wrap(encoder);
    let mut out = Capped {
        inner: &mut stream,
        left: *remaining,
    };
    write(&mut out)?;
    *remaining = out.left;
    let (encoder, descriptor) = stream.finish().map_err(io::Error::other)?;
    encoder.finish()?;
    entry.finish(descriptor).map_err(io::Error::other)?;
    Ok(())
}

fn package(png: &[u8]) -> io::Result<()> {
    let mut archive = ZipArchiveWriter::new(Vec::new());
    let mut left = 128 << 20;
    let relationships = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let rels = |kind: &str, target: &str| {
        format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{relationships}/{kind}" Target="{target}"/></Relationships>"#
        )
    };
    let types = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="png" ContentType="image/png"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#;
    let document = format!(
        r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="{relationships}" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture">
<w:body><w:p><w:r><w:drawing><wp:inline><wp:extent cx="812800" cy="812800"/><wp:docPr id="1" name="Probe"/>
<a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
<pic:pic><pic:nvPicPr><pic:cNvPr id="1" name="probe.png"/><pic:cNvPicPr/></pic:nvPicPr>
<pic:blipFill><a:blip r:embed="rId1"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill>
<pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="812800" cy="812800"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr>
</pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p></w:body></w:document>"#
    );
    for (name, data) in [
        ("[Content_Types].xml", types.to_owned()),
        ("_rels/.rels", rels("officeDocument", "word/document.xml")),
        (
            "word/_rels/document.xml.rels",
            rels("image", "media/probe.png"),
        ),
        ("word/document.xml", document),
    ] {
        part(&mut archive, &mut left, name, |w| {
            w.write_all(data.as_bytes())
        })?
    }
    part(&mut archive, &mut left, "word/media/probe.png", |w| {
        w.write_all(png)
    })?;
    let bytes = archive.finish().map_err(io::Error::other)?;
    println!("DOCX {} bytes", bytes.len());
    if let Some(path) = std::env::var_os("PROBE_DOCX") {
        std::fs::write(path, bytes)?
    }
    Ok(())
}
