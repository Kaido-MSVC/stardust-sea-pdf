//! 只使用主套件，實際用到所有保留的公開項目，避免不小心破壞 1.x 的介面。
//!
//! 公開介面的完整清單在 `docs/public-api.txt`，[`every_public_item_is_used`] 確認這個檔案沒有遺漏。
//! 這裡無法編譯或必須修改既有的寫法時，表示改動會破壞使用者的程式。

use std::collections::BTreeSet;
use std::fmt::{Debug, Display};
use std::fs;
use std::hash::Hash;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use stardust_sea_pdf::convert::{self, PageSummary, Prepared};
use stardust_sea_pdf::edit::{self, PageItem, PageListError, Rotation, Source, Sources};
use stardust_sea_pdf::info::{
    self, ActionKind, Attachment, Bookmark, Date, DateTime, Destination, Info, PageLink, PageLinks,
    Target, View,
};
use stardust_sea_pdf::output::{self, Picture, PictureFormat};
use stardust_sea_pdf::pages::{self, FontSubstitution, PageReport, Quality, Written};
use stardust_sea_pdf::reader::Reader;
use stardust_sea_pdf::text::{
    self, Char, Invisible, Mapping, Nearest, PageText, Quad, Query, QueryTooLong, Span,
};
use stardust_sea_pdf::{
    AnnotationKind, DecryptWarning, Dpi, Error, InstalledFonts, PageWarning, PageWarningCause,
    Password, PasswordTooLong, Problem, Progress, Result,
};

const PDF: &[u8] =
    include_bytes!("../crates/stardust-sea-pdf-engine/tests/fixtures/p3-font/vertical.pdf");
const ENCRYPTED: &[u8] = include_bytes!(
    "../crates/stardust-sea-pdf-engine/tests/fixtures/encrypted/password-aes-256.pdf"
);

// ---- 編譯期檢查：執行緒與特徵 ----

fn shared<T: Send + Sync + 'static>() {}
fn value<T: Clone + Debug + PartialEq>() {}
fn plain<T: Copy + Debug + PartialEq>() {}
fn key<T: Clone + Debug + Eq + Hash>() {}
fn shown<T: Debug + Display>() {}
fn failure<T: std::error::Error + Send + Sync + 'static>() {}
fn preset<T: Clone + Debug + Default>() {}

/// 型別實作了 `Send` 或 `Sync` 時，[`Local::check`] 會有兩個符合的實作而無法編譯。
trait Local<Marker> {
    fn check() {}
}
impl<T> Local<()> for T {}
impl<T: Send> Local<[(); 1]> for T {}
impl<T: Sync> Local<[(); 2]> for T {}

/// 編譯期檢查。`Reader` 只能在同一個執行緒使用，其餘型別都可以跨執行緒。
#[test]
fn types_can_be_shared_between_threads() {
    <Reader<'static> as Local<_>>::check();
    shared::<AnnotationKind>();
    shared::<DecryptWarning>();
    shared::<Dpi>();
    shared::<Error>();
    shared::<InstalledFonts>();
    shared::<PageWarning>();
    shared::<PageWarningCause>();
    shared::<Password>();
    shared::<PasswordTooLong>();
    shared::<Problem>();
    shared::<Progress>();
    shared::<convert::Options>();
    shared::<PageSummary>();
    shared::<Prepared>();
    shared::<convert::Warning>();
    shared::<convert::WarningCause>();
    shared::<PageItem>();
    shared::<PageListError>();
    shared::<Rotation>();
    shared::<Source<'static>>();
    shared::<Sources<'static>>();
    shared::<edit::Warning>();
    shared::<edit::WarningCause>();
    shared::<ActionKind>();
    shared::<Attachment>();
    shared::<Bookmark>();
    shared::<Date>();
    shared::<DateTime>();
    shared::<Destination>();
    shared::<Info>();
    shared::<PageLink>();
    shared::<PageLinks>();
    shared::<Target>();
    shared::<View>();
    shared::<info::Warning>();
    shared::<info::WarningCause>();
    shared::<info::WarningPart>();
    shared::<Picture>();
    shared::<PictureFormat>();
    shared::<FontSubstitution>();
    shared::<pages::Options>();
    shared::<PageReport>();
    shared::<Quality>();
    shared::<Written>();
    shared::<Char>();
    shared::<Invisible>();
    shared::<Mapping>();
    shared::<Nearest>();
    shared::<text::Options>();
    shared::<PageText>();
    shared::<Quad>();
    shared::<Query>();
    shared::<QueryTooLong>();
    shared::<Span>();
}

/// 編譯期檢查。這裡列出的特徵都不可移除。
#[test]
fn types_keep_their_traits() {
    failure::<Error>();
    failure::<PasswordTooLong>();
    failure::<PageListError>();
    failure::<QueryTooLong>();
    preset::<convert::Options>();
    preset::<pages::Options>();
    preset::<text::Options>();
    preset::<Info>();
    preset::<PageLinks>();

    plain::<Dpi>();
    plain::<Progress>();
    plain::<Rotation>();
    plain::<Quality>();
    plain::<Quad>();
    plain::<Char>();
    plain::<Nearest>();
    plain::<Mapping>();
    plain::<Invisible>();
    plain::<PictureFormat>();
    plain::<DateTime>();
    key::<AnnotationKind>();
    key::<ActionKind>();
    key::<DecryptWarning>();
    key::<PageWarningCause>();
    key::<edit::WarningCause>();
    key::<info::WarningCause>();
    key::<info::WarningPart>();
    value::<PageWarning>();
    value::<Problem>();
    value::<PageSummary>();
    value::<convert::Warning>();
    value::<convert::WarningCause>();
    value::<PageItem>();
    value::<edit::Warning>();
    value::<Attachment>();
    value::<Bookmark>();
    value::<Date>();
    value::<PageLink>();
    value::<PageLinks>();
    value::<Destination>();
    value::<View>();
    value::<Target>();
    value::<info::Warning>();
    value::<FontSubstitution>();
    value::<Written>();
    value::<Span>();
    shown::<AnnotationKind>();
    shown::<ActionKind>();
    shown::<DecryptWarning>();
    shown::<PageWarning>();
    shown::<Problem>();
    shown::<convert::Warning>();
    shown::<edit::Warning>();
    shown::<edit::WarningCause>();
    shown::<info::Warning>();
}

// ---- 列舉的變體與結構的欄位 ----

fn errors(error: &Error) -> Option<usize> {
    let problem: &Problem = match error {
        Error::Cancelled
        | Error::PasswordRequired
        | Error::IncorrectPassword
        | Error::UnsupportedEncryption
        | Error::CopyingProhibited
        | Error::NotEncrypted
        | Error::RestrictionsNeedPassword
        | Error::NoPages
        | Error::SourceChanged => return None,
        Error::NoSuchPage(number) | Error::NoSuchSource(number) => return Some(*number),
        Error::Damaged(problem) | Error::Unsupported(problem) | Error::LimitExceeded(problem) => {
            problem
        }
        Error::Input { path, source, .. } => {
            let _: (&PathBuf, &io::Error) = (path, source);
            return None;
        }
        Error::Source {
            index, name, error, ..
        } => {
            let _: &PathBuf = name;
            return errors(error).or(Some(*index));
        }
        Error::AlreadyExists(path) => {
            let _: &PathBuf = path;
            return None;
        }
        Error::Write { path, source, .. } => {
            let _: (&Option<PathBuf>, &io::Error) = (path, source);
            return None;
        }
        // 日後可能增加種類。
        _ => return error.page(),
    };
    let _: (&Option<String>, bool) = (&problem.feature, problem.try_installed_fonts);
    problem.page
}

fn page_warning(warning: &PageWarning) -> usize {
    use PageWarningCause as Cause;
    let _: (Option<AnnotationKind>, &Option<String>) = (warning.kind, &warning.feature);
    assert_eq!(warning.kind.is_some(), warning.cause.is_annotation());
    let _ = (
        warning.cause.is_annotation(),
        warning.cause.is_document_wide(),
    );
    match warning.cause {
        Cause::ReducedDpi {
            requested, actual, ..
        } => usize::from(requested - actual),
        Cause::MissingAppearance
        | Cause::StaleAppearance
        | Cause::BrokenAppearance
        | Cause::Rebuilt
        | Cause::CopyingProhibited
        | Cause::UsageRestricted
        | Cause::PermissionsMismatch
        | Cause::SkippedContent
        | Cause::ApproximatedContent
        | Cause::MissingResource
        | Cause::BlankImage
        | Cause::PartialImage
        | Cause::PartialContent
        | Cause::PartialPage
        | Cause::DefaultPageSize
        | Cause::IgnoredRotation
        | Cause::MissingGlyphs
        | Cause::PartialShading => warning.count.unwrap_or(0),
        _ => 0,
    }
}

fn converted(warning: &convert::Warning) -> usize {
    use convert::WarningCause as Cause;
    let _: Option<usize> = warning.page;
    match &warning.cause {
        Cause::Document(found) | Cause::Appearance(found) | Cause::Content(found) => {
            page_warning(found)
        }
        Cause::Redrawn { count, .. }
        | Cause::GlyphsAsPicture { count, .. }
        | Cause::ShapesAsPicture { count, .. }
        | Cause::NotDrawn { count, .. }
        | Cause::HiddenText { count, .. }
        | Cause::MissingText { count, .. }
        | Cause::UnmappedText { count, .. } => *count,
        Cause::PageAsPicture => 1,
        _ => 0,
    }
}

fn edited(warning: &edit::Warning) -> usize {
    use edit::WarningCause as Cause;
    let _: usize = warning.source;
    match &warning.cause {
        Cause::MissingPages { count, .. }
        | Cause::BookmarksRemoved { count, .. }
        | Cause::LinksRemoved { count, .. }
        | Cause::DestinationsRemoved { count, .. }
        | Cause::DestinationsRenamed { count, .. }
        | Cause::FieldsRemoved { count, .. }
        | Cause::FieldsRenamed { count, .. }
        | Cause::ActionsRemoved { count, .. }
        | Cause::AttachmentsRenamed { count, .. }
        | Cause::AttachmentsRemoved { count, .. } => *count,
        Cause::RestrictionsRemoved
        | Cause::SignaturesRemoved
        | Cause::ScriptsRemoved
        | Cause::XfaRemoved
        | Cause::StructureRemoved
        | Cause::LayerSettingsRemoved
        | Cause::MetadataRemoved
        | Cause::MetadataUnreadable
        | Cause::LanguageRemoved
        | Cause::OutputIntentsRemoved
        | Cause::ExtrasRemoved
        | Cause::ConformanceUnverified => 1,
        _ => 0,
    }
}

fn information(info: &Info) -> usize {
    let texts: [&Option<String>; 6] = [
        &info.title,
        &info.author,
        &info.subject,
        &info.keywords,
        &info.creator,
        &info.producer,
    ];
    for date in [&info.created, &info.modified].into_iter().flatten() {
        let _: &String = &date.raw;
        if let Some(time) = date.parsed {
            let _: (u16, Option<i16>) = (time.year, time.offset);
            let _: [Option<u8>; 5] = [time.month, time.day, time.hour, time.minute, time.second];
        }
    }
    let _: &Vec<String> = &info.page_labels;
    for file in &info.attachments {
        let _: [&Option<String>; 2] = [&file.name, &file.description];
        let _: (&Option<String>, Option<u64>) = (&file.media_type, file.size);
        let _: (&Option<Date>, &Option<Date>) = (&file.created, &file.modified);
        let _: Option<usize> = file.page;
    }
    info_warnings(&info.warnings);
    texts.into_iter().flatten().count() + bookmarks(&info.bookmarks)
}

fn info_warnings(warnings: &[info::Warning]) -> usize {
    use info::{WarningCause as Cause, WarningPart as Part};
    let counts = warnings.iter().map(|warning| {
        let is_known = matches!(
            warning.part,
            Part::Fields
                | Part::Xmp
                | Part::Bookmarks
                | Part::Destinations
                | Part::Links
                | Part::PageLabels
                | Part::Attachments
        );
        match warning.cause {
            Cause::Skipped { count, .. } if is_known => count,
            Cause::Truncated => 1,
            _ => 0,
        }
    });
    counts.sum()
}

fn bookmarks(items: &[Bookmark]) -> usize {
    let counts = items.iter().map(|item| {
        let _: (&Option<String>, bool) = (&item.title, item.is_open);
        item.target.as_ref().map_or(0, target) + bookmarks(&item.children)
    });
    counts.sum()
}

fn target(target: &Target) -> usize {
    match target {
        Target::Page(place) => {
            let _: [Option<f64>; 2] = [place.x, place.y];
            let is_known = match place.view {
                View::Xyz { zoom, .. } => zoom.is_none_or(f64::is_finite),
                View::FitR(area) => area.iter().all(|side| side.is_finite()),
                View::Fit | View::FitH | View::FitV | View::FitB | View::FitBH | View::FitBV => {
                    true
                }
                _ => false,
            };
            place.page * usize::from(is_known)
        }
        Target::Uri(address) => address.len(),
        Target::Action(action) => usize::from(ACTIONS.contains(action)),
        Target::Missing => 1,
        _ => 0,
    }
}

const ACTIONS: [ActionKind; 14] = [
    ActionKind::GoToR,
    ActionKind::GoToE,
    ActionKind::Launch,
    ActionKind::JavaScript,
    ActionKind::Named,
    ActionKind::SubmitForm,
    ActionKind::ResetForm,
    ActionKind::ImportData,
    ActionKind::Hide,
    ActionKind::Thread,
    ActionKind::Sound,
    ActionKind::Movie,
    ActionKind::Rendition,
    ActionKind::Other,
];

const ANNOTATIONS: [AnnotationKind; 25] = [
    AnnotationKind::TextField,
    AnnotationKind::ButtonField,
    AnnotationKind::ChoiceField,
    AnnotationKind::SignatureField,
    AnnotationKind::Field,
    AnnotationKind::Text,
    AnnotationKind::Link,
    AnnotationKind::FreeText,
    AnnotationKind::Line,
    AnnotationKind::Square,
    AnnotationKind::Circle,
    AnnotationKind::Polygon,
    AnnotationKind::PolyLine,
    AnnotationKind::Highlight,
    AnnotationKind::Underline,
    AnnotationKind::Squiggly,
    AnnotationKind::StrikeOut,
    AnnotationKind::Stamp,
    AnnotationKind::Caret,
    AnnotationKind::Ink,
    AnnotationKind::Popup,
    AnnotationKind::FileAttachment,
    AnnotationKind::Redact,
    AnnotationKind::Watermark,
    AnnotationKind::Other,
];

// ---- 實際執行 ----

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let name = format!("stardust-sea-pdf-api-{name}-{}", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::create_dir(&path).expect("建立資料夾");
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn pages_can_be_exported() {
    let folder = Folder::new("pages");
    let fonts: Arc<InstalledFonts> = Arc::new(InstalledFonts::system());
    let _ = InstalledFonts::from_folders(vec![folder.0.clone()]);
    let options = pages::Options {
        dpi: Dpi::D200,
        quality: Quality::new(80).expect("品質"),
        installed_fonts: Some(fonts),
        password: None,
        ..pages::Options::default()
    };
    let mut last = 0.;
    let on_page = |_: &PageReport, progress: Progress| {
        assert!(progress.completed <= progress.total);
        last = progress.fraction();
    };
    let cancel = AtomicBool::new(false);
    let reports = pages::export(PDF, &folder.0, "a".as_ref(), &options, &cancel, on_page);
    let reports: Vec<PageReport> = reports.expect("輸出");
    assert_eq!(
        (pages::failed(&reports), last.to_bits()),
        (0, 1_f32.to_bits())
    );
    let report = &reports[0];
    let written: &Written = report.result.as_ref().expect("頁面");
    assert_eq!((report.number, written.path.is_file()), (1, true));
    assert!(written.size[0] > 0);
    assert_eq!(report.warnings.iter().map(page_warning).sum::<usize>(), 0);
    for used in &report.substitutions {
        let _: (&String, &String) = (&used.requested, &used.installed);
        let _: (bool, bool) = (used.synthetic_bold, used.synthetic_italic);
    }
    let values = Dpi::ALL.iter().map(|dpi| dpi.value());
    assert_eq!(values.collect::<Vec<_>>(), [144, 200, 300]);
    assert_eq!(Dpi::ALL, [Dpi::D144, Dpi::D200, Dpi::D300]);
}

#[test]
fn documents_can_be_converted() {
    let folder = Folder::new("convert");
    let cancel = AtomicBool::new(false);
    let options = convert::Options {
        picture_dpi: Dpi::D144,
        installed_fonts: None,
        password: None,
        ..convert::Options::default()
    };
    let document: Prepared = convert::prepare(PDF, &options, &cancel, |_| {}).expect("版面");
    let summaries: Vec<PageSummary> = document.summaries();
    let first = &summaries[0];
    assert_eq!((first.page, first.pictures), (1, 0));
    assert!(first.characters > 0);
    assert_eq!(document.picture_pages().count(), 0);
    assert_eq!(document.warnings.iter().map(converted).sum::<usize>(), 0);

    let docx: Vec<u8> = output::write_docx(&document, Vec::new(), &cancel).expect("DOCX");
    let odt: Vec<u8> = output::write_odt(&document, Vec::new(), &cancel).expect("ODT");
    assert!(docx.starts_with(b"PK") && odt.starts_with(b"PK"));
    output::write_markdown(&document, Vec::new(), "a.files", &cancel).expect("Markdown");
    let pictures: Vec<(String, &Picture)> = output::markdown_pictures(&document);
    for (_, picture) in pictures {
        let _: &Vec<u8> = &picture.data;
        assert!(matches!(
            picture.format,
            PictureFormat::Png | PictureFormat::Jpeg
        ));
    }
    let target = |name: &str| folder.0.join(name);
    output::commit_docx(&target("a.docx"), &document, &cancel).expect("DOCX");
    output::commit_odt(&target("a.odt"), &document, &cancel).expect("ODT");
    output::commit_markdown(&target("a.md"), &document, &cancel).expect("Markdown");
}

#[test]
fn text_can_be_read_and_searched() {
    let folder = Folder::new("text");
    let cancel = AtomicBool::new(false);
    let mut reader: Reader<'_> = Reader::open(PDF, None, &cancel).expect("成功");
    let options = text::Options {
        invisible: Invisible::Include,
        ..text::Options::default()
    };
    assert_ne!(options.invisible, Invisible::Exclude);
    let page: PageText = reader.page_text(1, &options).expect("成功");
    assert_eq!((page.number(), page.unmapped()), (1, 0));
    let size: [f64; 2] = page.size();
    let all: Range<usize> = 0..page.chars().len();
    assert_eq!(page.text(), page.text_in(all.clone()));
    let _: [f64; 2] = page.to_pixels(size, [100, 100]);
    let first: &Char = &page.chars()[0];
    let _: (char, bool, f64) = (first.ch, first.visible, first.size);
    let _: ([f64; 2], [f64; 2]) = (first.origin, first.direction);
    assert!(!first.is_generated());
    assert!(matches!(
        first.source,
        Mapping::ToUnicode
            | Mapping::ActualText
            | Mapping::Encoding
            | Mapping::Generated
            | Mapping::Unknown
    ));
    let quads: Vec<Quad> = page.quads(all);
    let [left, top, right, bottom]: [f64; 4] = quads[0].bounds();
    let Quad(corners) = first.quad;
    let found: Nearest = page.nearest(corners[0]).expect("最近的字");
    assert_eq!((found.index, found.caret), (0, 0));
    assert!(found.distance < 1.);
    let span: Option<Span> = page.select([left, top], [right, bottom]);
    assert!(span.is_some_and(|span| !span.quads.is_empty() && !span.range.is_empty()));

    let query = Query::new(&first.ch.to_string()).expect("查詢");
    let query = query.case_sensitive().whole_words();
    for span in page.find(&query) {
        assert_ne!(span.text, "");
    }
    let long = "a".repeat(Query::MAX_CHARS + 1);
    let _: QueryTooLong = Query::new(&long).expect_err("太長");

    let _: (&[PageWarning], &[PageWarning]) = (page.warnings(), reader.warnings());
    assert_ne!(reader.unread_page_warnings(1).expect("成功").len(), 0);
    let (bytes, warnings) =
        output::write_text(&mut reader, &options, Vec::new(), |_| {}).expect("成功");
    let _: Vec<convert::Warning> = warnings;
    let target = folder.0.join("a.txt");
    output::commit_text(&target, &mut reader, &options, |_| {}).expect("成功");
    assert_eq!(fs::read(&target).expect("純文字"), bytes);
}

#[test]
fn information_can_be_read() {
    let cancel = AtomicBool::new(false);
    let mut reader = Reader::open(PDF, None, &cancel).expect("成功");
    assert!(reader.allows_copying() && reader.page_count() == 1);
    let info: Info = reader.info().expect("成功");
    information(&info);
    for file in &info.attachments {
        let limit = Reader::MAX_ATTACHMENT_BYTES;
        let content: Vec<u8> = reader.read_attachment(file, limit).expect("成功");
        let mut out = Vec::new();
        reader
            .write_attachment(file, &mut out, limit)
            .expect("成功");
        assert_eq!(content, out);
    }
    let PageLinks {
        links, warnings, ..
    } = reader.links(1).expect("成功");
    assert_eq!(info_warnings(&warnings), 0);
    for link in &links {
        let _: [f64; 4] = link.bounds;
        target(&link.target);
    }
    assert!(ANNOTATIONS.iter().all(|kind| !kind.to_string().is_empty()));
}

#[test]
fn pages_can_be_arranged() {
    let folder = Folder::new("edit");
    let cancel = AtomicBool::new(false);
    let path = folder.0.join("source.pdf");
    fs::write(&path, PDF).expect("來源");
    let items = vec![
        Source::from_path(&path),
        Source::from_bytes("b.pdf", PDF).with_password(None),
    ];
    assert!(items.len() <= edit::MAX_SOURCES);
    let mut sources: Sources<'_> = Sources::open(items, &cancel).expect("成功");
    assert_eq!((sources.count(), sources.page_count(0)), (2, Some(1)));
    let name: Option<&Path> = sources.name(1);
    assert_eq!(name, Some(Path::new("b.pdf")));
    assert_eq!((sources.name(2), sources.page_count(2)), (None, None));
    assert_eq!(sources.pages(2), []);
    let mut pages: Vec<PageItem> = sources.all_pages();
    assert!(pages.len() <= edit::MAX_OUTPUT_PAGES);
    pages.push(PageItem::new(0, 1).rotated(Rotation::R90));
    let last = &pages[2];
    assert_eq!(
        (last.source, last.page, last.rotation),
        (0, 1, Rotation::R90)
    );
    let numbers: Vec<usize> = edit::parse_pages("1-", 1).expect("頁碼");
    let _: PageListError = edit::parse_pages("x", 1).expect_err("無效");
    edit::rotate_pages(&mut pages, 1, &numbers, Rotation::R180);
    let pages = edit::without_pages(pages, 0, &[]);
    assert_eq!(edit::split_every(pages.clone(), 2).len(), 2);
    let turns = [0, 90, 180, 270].map(Rotation::from_degrees);
    let known = [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270];
    assert_eq!(turns, known.map(Some));

    let (bytes, warnings) =
        output::write_pages(&mut sources, &pages, Vec::new(), |_| {}).expect("成功");
    let _: usize = warnings.iter().map(edited).sum();
    assert!(bytes.starts_with(b"%PDF"));
    let target = folder.0.join("all.pdf");
    let _: Vec<edit::Warning> =
        output::commit_pages(&target, &mut sources, &pages, |_| {}).expect("成功");
    let parts = [(folder.0.join("1.pdf"), sources.pages(0))];
    let _: Vec<Vec<edit::Warning>> =
        output::commit_parts(&mut sources, &parts, |_| {}).expect("成功");
}

#[test]
fn encrypted_files_can_be_opened() {
    let folder = Folder::new("decrypt");
    let cancel = AtomicBool::new(false);
    let _: PasswordTooLong = Password::new("a".repeat(Password::MAX_BYTES + 1)).expect_err("太長");
    let error = Reader::open(ENCRYPTED, None, &cancel).expect_err("需要密碼");
    assert_eq!((errors(&error), error.page()), (None, None));
    let password = Password::new("owner").expect("密碼");
    let password = Some(&password);
    let (bytes, warnings) =
        output::write_decrypted(ENCRYPTED, Vec::new(), password, &cancel, |_| {}).expect("成功");
    assert!(bytes.starts_with(b"%PDF"));
    for warning in warnings {
        assert!(matches!(
            warning,
            DecryptWarning::RestrictionsRemoved | DecryptWarning::SignaturesInvalidated
        ));
    }
    let target = folder.0.join("a.pdf");
    let decrypted: Result<Vec<DecryptWarning>> =
        output::commit_decrypted(&target, ENCRYPTED, password, &cancel, |_| {});
    assert!(decrypted.is_ok());
}

/// `docs/public-api.txt` 中沒有標示 `[hidden]` 的名稱，都要出現在這個檔案。
#[test]
fn every_public_item_is_used() {
    let names = |text: &str| -> BTreeSet<String> {
        let words = text.split(|c: char| !c.is_alphanumeric() && c != '_');
        words.map(ToOwned::to_owned).collect()
    };
    let used = names(include_str!("public_api.rs"));
    let mut unused = Vec::new();
    for line in include_str!("../docs/public-api.txt").lines() {
        let item = line.trim_start();
        let is_private = item.starts_with(".(") || item.starts_with('(');
        if item.is_empty() || is_private || line.contains("[hidden]") {
            continue;
        }
        let name = match item.split_once(' ') {
            Some(("impl", _)) => continue,
            Some(("mod" | "fn" | "const" | "struct" | "enum" | "type", rest)) => rest,
            _ => item.trim_start_matches(['.', '|']),
        };
        let name = name.rsplit("mod ").next().unwrap_or(name);
        let word = |c: char| c.is_alphanumeric() || c == '_' || c == ':';
        let name = name.split(|c| !word(c)).next().unwrap_or_default();
        let name = name
            .trim_end_matches(':')
            .rsplit("::")
            .next()
            .unwrap_or(name);
        if !used.contains(name) {
            unused.push(line);
        }
    }
    assert_eq!(unused, Vec::<&str>::new(), "請在這個檔案使用新增的公開項目");
}
