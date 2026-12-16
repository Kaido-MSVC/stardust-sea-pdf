fn main() {
    render_trial::isolate();
    for (sample, file) in std::env::args_os().skip(1).enumerate() {
        let input = std::fs::read(file).unwrap();
        let cancel = AtomicBool::new(false);
        let mut doc = document::PdfDocument::open(&input, Limits::default(), &cancel).unwrap();
        for index in 0..doc.pages().len() {
            let scene = doc.read_scene(index).unwrap();
            let pool = doc.probe_pool();
            let before = pool.usage().live;
            let high = render_trial::run(pool.clone());
            assert_eq!(pool.usage().live, before);
            let events = scene.events.len();
            drop(scene);
            assert_eq!(pool.usage().live, 0);
            println!(
                "sample={sample} page={index} events={events} scene={before} combined={high} after=0"
            );
        }
    }
}
