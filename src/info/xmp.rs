//! XMP 中與文件資訊相同的欄位。
//!
//! 只讀取 `rdf:Description` 的直接屬性。不讀取外部實體，遇到文件類型宣告就停止。

use quick_xml::XmlVersion;
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::{BytesRef, BytesStart, Event};
use quick_xml::name::{LocalName, ResolveResult};
use quick_xml::reader::NsReader;
use stardust_sea_pdf_engine::info::{Date, Fields};

const RDF: &[u8] = b"http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const DC: &[u8] = b"http://purl.org/dc/elements/1.1/";
const PDF: &[u8] = b"http://ns.adobe.com/pdf/1.3/";
const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/";

const MAX_DEPTH: usize = 64;
/// 所有欄位的項目數。
const MAX_ITEMS: usize = 1024;
/// 一個項目的字元數，以及合併作者或關鍵字後的字元數。
const MAX_CHARS: usize = 1 << 16;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Key {
    Title,
    Author,
    Subject,
    /// `pdf:Keywords`。
    Keywords,
    /// `dc:subject`，沒有 `pdf:Keywords` 時使用。
    Topics,
    Creator,
    Producer,
    Created,
    Modified,
}

impl Key {
    fn new(namespace: &ResolveResult<'_>, local: LocalName<'_>) -> Option<Self> {
        let ResolveResult::Bound(namespace) = namespace else {
            return None;
        };
        Some(match (namespace.as_ref(), local.as_ref()) {
            (DC, b"title") => Self::Title,
            (DC, b"creator") => Self::Author,
            (DC, b"description") => Self::Subject,
            (DC, b"subject") => Self::Topics,
            (PDF, b"Keywords") => Self::Keywords,
            (PDF, b"Producer") => Self::Producer,
            (XMP, b"CreatorTool") => Self::Creator,
            (XMP, b"CreateDate") => Self::Created,
            (XMP, b"ModifyDate") => Self::Modified,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Node {
    Rdf,
    Description,
    Property(Key),
    /// `rdf:Alt`、`rdf:Seq` 或 `rdf:Bag`。
    List(Key),
    Item(Key, Language),
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Language {
    /// `x-default`。
    Default,
    Any,
}

struct Item {
    key: Key,
    language: Language,
    text: String,
}

#[derive(Default)]
struct Found {
    items: Vec<Item>,
}

impl Found {
    fn add(&mut self, key: Key, language: Language, text: &str) {
        let text = text.trim();
        if !text.is_empty() && self.items.len() < MAX_ITEMS {
            self.items.push(Item {
                key,
                language,
                text: text.chars().take(MAX_CHARS).collect(),
            });
        }
    }

    fn known(&self, key: Key) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(move |item| item.key == key)
    }

    /// 只採用一個值，以 `x-default` 為先。
    fn one(&self, key: Key) -> Option<String> {
        let default = self
            .known(key)
            .find(|item| item.language == Language::Default);
        let chosen = default.or_else(|| self.known(key).next());
        chosen.map(|item| item.text.clone())
    }

    fn all(&self, key: Key) -> Option<String> {
        let texts: Vec<&str> = self.known(key).map(|item| item.text.as_str()).collect();
        let joined = texts.join("; ");
        (!texts.is_empty()).then(|| joined.chars().take(MAX_CHARS).collect())
    }

    fn fields(&self) -> Fields {
        let mut fields = Fields::default();
        fields.title = self.one(Key::Title);
        fields.author = self.all(Key::Author);
        fields.subject = self.one(Key::Subject);
        fields.keywords = self.one(Key::Keywords).or_else(|| self.all(Key::Topics));
        fields.creator = self.one(Key::Creator);
        fields.producer = self.one(Key::Producer);
        fields.created = self.one(Key::Created).map(Date::new);
        fields.modified = self.one(Key::Modified).map(Date::new);
        fields
    }
}

/// 讀取 XMP。第二個值為 `false` 時內容損壞，只有損壞處之前的欄位。
pub(super) fn read(bytes: &[u8]) -> (Fields, bool) {
    let mut found = Found::default();
    let is_whole = decoded(bytes).is_some_and(|text| walk(&text, &mut found).is_some());
    (found.fields(), is_whole)
}

/// 依位元組順序記號判斷編碼。沒有記號時，依第一個字元的寫法分辨 UTF-16。
fn decoded(bytes: &[u8]) -> Option<String> {
    let utf16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| unit([pair[0], pair[1]]))
            .collect();
        String::from_utf16(&units).ok()
    };
    match bytes {
        [0xfe, 0xff, rest @ ..] => utf16(rest, u16::from_be_bytes),
        [0xff, 0xfe, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0, b'<', ..] => utf16(bytes, u16::from_be_bytes),
        [b'<', 0, ..] => utf16(bytes, u16::from_le_bytes),
        _ => {
            let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
            std::str::from_utf8(bytes).ok().map(str::to_owned)
        }
    }
}

fn walk(text: &str, found: &mut Found) -> Option<()> {
    let mut reader = NsReader::from_str(text);
    let mut path: Vec<Node> = Vec::new();
    let mut value = String::new();
    loop {
        let (namespace, event) = reader.read_resolved_event().ok()?;
        let is_open = matches!(event, Event::Start(_));
        match event {
            Event::Start(tag) | Event::Empty(tag) => {
                if path.len() >= MAX_DEPTH {
                    return None;
                }
                let node = child(path.last().copied(), &namespace, &tag);
                if node == Node::Description {
                    attributes(&reader, &tag, found)?;
                }
                value.clear();
                if is_open {
                    path.push(node);
                }
            }
            Event::End(_) => {
                match path.pop()? {
                    Node::Property(key) => found.add(key, Language::Any, &value),
                    Node::Item(key, language) => found.add(key, language, &value),
                    _ => {}
                }
                value.clear();
            }
            Event::Text(text) if is_value(&path) => value.push_str(&text.xml10_content().ok()?),
            Event::CData(text) if is_value(&path) => value.push_str(&text.xml10_content().ok()?),
            Event::GeneralRef(entity) if is_value(&path) => value.push_str(&resolved(&entity)?),
            Event::DocType(_) => return None,
            Event::Eof => return path.is_empty().then_some(()),
            _ => {}
        }
    }
}

fn is_value(path: &[Node]) -> bool {
    matches!(path.last(), Some(Node::Property(_) | Node::Item(..)))
}

/// 字元參照與 XML 內建的實體。其他實體需要文件類型宣告，因此無效。
fn resolved(entity: &BytesRef<'_>) -> Option<String> {
    if let Some(ch) = entity.resolve_char_ref().ok()? {
        return Some(ch.into());
    }
    let name = entity.decode().ok()?;
    resolve_predefined_entity(&name).map(str::to_owned)
}

fn child(parent: Option<Node>, namespace: &ResolveResult<'_>, tag: &BytesStart<'_>) -> Node {
    let local = tag.local_name();
    let is_rdf = matches!(namespace, ResolveResult::Bound(found) if found.as_ref() == RDF);
    match (parent, local.as_ref()) {
        // `x:xmpmeta` 可以省略。
        (None | Some(Node::Other), b"RDF") if is_rdf => Node::Rdf,
        (Some(Node::Rdf), b"Description") if is_rdf => Node::Description,
        (Some(Node::Description), _) => {
            Key::new(namespace, local).map_or(Node::Other, Node::Property)
        }
        (Some(Node::Property(key)), b"Alt" | b"Seq" | b"Bag") if is_rdf => Node::List(key),
        (Some(Node::List(key)), b"li") if is_rdf => {
            let mut attributes = tag.attributes().filter_map(Result::ok);
            let is_default = attributes.any(|attribute| {
                attribute.key.as_ref() == b"xml:lang" && &*attribute.value == b"x-default"
            });
            let language = if is_default {
                Language::Default
            } else {
                Language::Any
            };
            Node::Item(key, language)
        }
        _ => Node::Other,
    }
}

/// 簡單的欄位可以寫成 `rdf:Description` 的屬性。
fn attributes(reader: &NsReader<&[u8]>, tag: &BytesStart<'_>, found: &mut Found) -> Option<()> {
    for attribute in tag.attributes() {
        let attribute = attribute.ok()?;
        let (namespace, local) = reader.resolver().resolve_attribute(attribute.key);
        if let Some(key) = Key::new(&namespace, local) {
            let value = attribute.normalized_value(XmlVersion::Implicit1_0).ok()?;
            found.add(key, Language::Any, &value);
        }
    }
    Some(())
}
