#![forbid(unsafe_code)]

use stardust_sea_pdf_engine::{Limits, content::Event, document::PdfDocument};
use std::{error::Error, fs::File, io::Read, sync::atomic::AtomicBool};

fn main() -> Result<(), Box<dyn Error>> {
    for (sample, path) in std::env::args_os().skip(1).enumerate() {
        let limits = Limits::default();
        let file = File::open(path)?;
        let mut input = Vec::new();
        file.take(limits.input as u64 + 1).read_to_end(&mut input)?;
        let cancel = AtomicBool::new(false);
        let mut document = PdfDocument::open(&input, limits, &cancel)
            .map_err(|e| format!("sample={sample} open={:?}", e.code))?;
        let opened = document.buffer_usage().live;
        for index in 0..document.pages().len() {
            let scene = document
                .read_scene(index)
                .map_err(|e| format!("sample={sample} page={index} read={:?}", e.code))?;
            let (mut glyphs, mut paths, mut images) = (0, 0, 0);
            for event in &scene.events {
                match event {
                    Event::Text(_) => glyphs += 1,
                    Event::Path(_) => paths += 1,
                    Event::Image(_) => images += 1,
                    Event::TextClip(_) => {}
                }
            }
            let together = document.buffer_usage();
            drop(scene);
            let released = document.buffer_usage().live;
            println!(
                "sample={sample} input={} page={index} opened={opened} live={} peak={} after_drop={released} text={glyphs} paths={paths} images={images}",
                input.len(),
                together.live,
                together.peak
            );
        }
    }
    Ok(())
}
