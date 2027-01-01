//! What programs wrote into a photo, for the details its sender chose to let come
//! along: XMP, which is a small XML document, and IPTC, a list of numbered texts
//! that only a JPEG holds here.
//!
//! As with a camera's own notes ([`crate::details`]), a request names a detail and
//! its value is copied from the photo. Only plain text and lists of it are, which is
//! what the form can show. Something with parts of its own inside is not, nor is one
//! from a namespace that [`SPACES`] does not list, whose address nobody was shown.

use roxmltree::{Document, Node};

use crate::details::readable;

// --------------------------------------------------------------------------
// XMP
// --------------------------------------------------------------------------

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XML: &str = "http://www.w3.org/XML/1998/namespace";

/// The namespaces photo programs and cameras write in, each with its usual prefix.
const SPACES: [(&str, &str); 24] = [
    ("dc", "http://purl.org/dc/elements/1.1/"),
    ("xmp", "http://ns.adobe.com/xap/1.0/"),
    ("xmpRights", "http://ns.adobe.com/xap/1.0/rights/"),
    ("xmpMM", "http://ns.adobe.com/xap/1.0/mm/"),
    ("xmpDM", "http://ns.adobe.com/xmp/1.0/DynamicMedia/"),
    ("photoshop", "http://ns.adobe.com/photoshop/1.0/"),
    ("lr", "http://ns.adobe.com/lightroom/1.0/"),
    ("crs", "http://ns.adobe.com/camera-raw-settings/1.0/"),
    ("aux", "http://ns.adobe.com/exif/1.0/aux/"),
    ("exif", "http://ns.adobe.com/exif/1.0/"),
    ("exifEX", "http://cipa.jp/exif/1.0/"),
    ("tiff", "http://ns.adobe.com/tiff/1.0/"),
    (
        "Iptc4xmpCore",
        "http://iptc.org/std/Iptc4xmpCore/1.0/xmlns/",
    ),
    ("Iptc4xmpExt", "http://iptc.org/std/Iptc4xmpExt/2008-02-29/"),
    ("plus", "http://ns.useplus.org/ldf/xmp/1.0/"),
    ("cc", "http://creativecommons.org/ns#"),
    ("digiKam", "http://www.digikam.org/ns/1.0/"),
    ("MicrosoftPhoto", "http://ns.microsoft.com/photo/1.0/"),
    ("GPano", "http://ns.google.com/photos/1.0/panorama/"),
    ("GCamera", "http://ns.google.com/photos/1.0/camera/"),
    ("HDRGainMap", "http://ns.apple.com/HDRGainMap/1.0/"),
    ("apple_desktop", "http://ns.apple.com/namespace/1.0/"),
    ("acdsee", "http://ns.acdsee.com/iptc/1.0/"),
    ("mediapro", "http://ns.iview-multimedia.com/mediapro/1.0/"),
];

/// Most entries of a list copied.
const LIST_MAX: usize = 50;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    Text(String),
    /// `Alt`, `Bag` or `Seq`, and its entries, each with the language it is in.
    List(&'static str, Vec<(Option<String>, String)>),
}

/// One property of a packet, that can be written again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Property {
    /// Which of [`SPACES`].
    space: usize,
    name: String,
    value: Value,
}

/// The property the form shows under `name`, which is its name without its
/// namespace. Where several go by one, that is the last of them.
pub fn property(packet: &[u8], name: &str) -> Option<Property> {
    // The parser takes no document type, so nothing in it can grow.
    let text = std::str::from_utf8(packet).ok()?;
    let text = text.trim_start_matches('\u{feff}').trim_matches('\0');
    let doc = Document::parse(text.trim()).ok()?;
    let rdf = doc.descendants().find(|n| n.has_tag_name((RDF, "RDF")))?;
    let mut found = None;
    for about in rdf.children().filter(Node::is_element) {
        for a in about.attributes() {
            if shown_as(a.namespace(), a.name()) == name {
                found = of(a.namespace(), a.name(), || {
                    Some(Value::Text(readable(a.value())?.to_owned()))
                });
            }
        }
        for n in about.children().filter(Node::is_element) {
            let (space, own) = (n.tag_name().namespace(), n.tag_name().name());
            if shown_as(space, own) == name {
                found = of(space, own, || value(n));
            }
        }
    }
    found
}

/// As ExifReader has it, where two ratings would else go by one name.
fn shown_as<'a>(space: Option<&str>, name: &'a str) -> &'a str {
    match (space, name) {
        (Some(s), "Rating") if s.starts_with("http://ns.microsoft.com/photo/") => "RatingPercent",
        _ => name,
    }
}

fn of(space: Option<&str>, name: &str, value: impl Fn() -> Option<Value>) -> Option<Property> {
    Some(Property {
        space: SPACES.iter().position(|(_, uri)| Some(*uri) == space)?,
        name: name.to_owned(),
        value: value()?,
    })
}

fn value(n: Node) -> Option<Value> {
    let mut inside = n.children().filter(Node::is_element);
    let Some(list) = inside.next() else {
        return Some(Value::Text(words(n)?));
    };
    let kind = ["Alt", "Bag", "Seq"]
        .into_iter()
        .find(|kind| list.has_tag_name((RDF, *kind)))?;
    if inside.next().is_some() {
        return None;
    }
    let entries: Vec<Node> = list.children().filter(Node::is_element).collect();
    if entries.is_empty() || entries.len() > LIST_MAX {
        return None;
    }
    let entries = entries.into_iter().map(|li| {
        if !li.has_tag_name((RDF, "li")) || li.children().any(|n| n.is_element()) {
            return None;
        }
        let lang = li.attribute((XML, "lang")).map(str::to_owned);
        let plain =
            |l: &String| l.len() <= 20 && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        lang.iter().all(plain).then_some((lang, words(li)?))
    });
    Some(Value::List(kind, entries.collect::<Option<_>>()?))
}

fn words(n: Node) -> Option<String> {
    let all: String = n.children().filter_map(|t| t.text()).collect();
    readable(&all).map(str::to_owned)
}

/// A packet with `properties` and nothing else.
pub fn packet(properties: &[Property]) -> Vec<u8> {
    let plain = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let mut out = format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\
         <x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"{RDF}\">"
    );
    for p in properties {
        let (prefix, uri) = SPACES[p.space];
        let name = format!("{prefix}:{}", p.name);
        let value = match &p.value {
            Value::Text(text) => plain(text),
            Value::List(kind, entries) => {
                let entries: String = entries
                    .iter()
                    .map(|(lang, text)| {
                        let lang = lang.as_ref().map(|l| format!(" xml:lang=\"{l}\""));
                        let (lang, text) = (lang.unwrap_or_default(), plain(text));
                        format!("<rdf:li{lang}>{text}</rdf:li>")
                    })
                    .collect();
                format!("<rdf:{kind}>{entries}</rdf:{kind}>")
            }
        };
        out.push_str(&format!(
            "<rdf:Description rdf:about=\"\" xmlns:{prefix}=\"{uri}\">\
             <{name}>{value}</{name}></rdf:Description>"
        ));
    }
    out.push_str("</rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>");
    out.into_bytes()
}

// --------------------------------------------------------------------------
// IPTC
// --------------------------------------------------------------------------

/// How the segment of a JPEG begins that Photoshop, and everyone after it, keeps
/// these in.
pub const PHOTOSHOP: &[u8] = b"Photoshop 3.0\0";
const BLOCK: &[u8] = b"8BIM\x04\x04";
/// Says that the texts are in UTF-8.
const UTF8: [u8; 8] = [0x1C, 1, 90, 0, 3, 0x1B, b'%', b'G'];

/// The texts of IIM's second record that can come along, by ExifReader's names for
/// them, and whether there can be several.
const TEXTS: [(&str, u8, bool); 50] = [
    ("Object Type Reference", 3, false),
    ("Object Attribute Reference", 4, false),
    ("Object Name", 5, false),
    ("Edit Status", 7, false),
    ("Editorial Update", 8, false),
    ("Urgency", 10, false),
    ("Subject Reference", 12, true),
    ("Category", 15, false),
    ("Supplemental Category", 20, true),
    ("Fixture Identifier", 22, false),
    ("Keywords", 25, true),
    ("Content Location Code", 26, true),
    ("Content Location Name", 27, true),
    ("Release Date", 30, false),
    ("Release Time", 35, false),
    ("Expiration Date", 37, false),
    ("Expiration Time", 38, false),
    ("Special Instructions", 40, false),
    ("Action Advised", 42, false),
    ("Reference Service", 45, true),
    ("Reference Date", 47, true),
    ("Reference Number", 50, true),
    ("Date Created", 55, false),
    ("Time Created", 60, false),
    ("Digital Creation Date", 62, false),
    ("Digital Creation Time", 63, false),
    ("Originating Program", 65, false),
    ("Program Version", 70, false),
    ("Object Cycle", 75, false),
    ("By-line", 80, true),
    ("By-line Title", 85, true),
    ("City", 90, false),
    ("Sub-location", 92, false),
    ("Province/State", 95, false),
    ("Country/Primary Location Code", 100, false),
    ("Country/Primary Location Name", 101, false),
    ("Original Transmission Reference", 103, false),
    ("Headline", 105, false),
    ("Credit", 110, false),
    ("Source", 115, false),
    ("Copyright Notice", 116, false),
    ("Contact", 118, true),
    ("Caption/Abstract", 120, false),
    ("Writer/Editor", 122, true),
    ("Image Type", 130, false),
    ("Image Orientation", 131, false),
    ("Language Identifier", 135, false),
    ("Short Document ID", 186, false),
    ("Unique Document ID", 187, false),
    ("Owner ID", 188, false),
];

pub fn text_names() -> impl Iterator<Item = &'static str> {
    TEXTS.iter().map(|(name, ..)| *name)
}

pub fn text_named(name: &str) -> Option<usize> {
    TEXTS.iter().position(|(known, ..)| *known == name)
}

/// The list in a Photoshop segment.
pub fn list(segment: &[u8]) -> Option<&[u8]> {
    let mut rest = segment.strip_prefix(PHOTOSHOP)?;
    loop {
        // Four letters, a number, a name padded to an even length, and a length.
        let name = usize::from(*rest.get(6)?);
        let at = 6 + 1 + name + (name + 1) % 2;
        let len = u32::from_be_bytes(rest.get(at..at + 4)?.try_into().ok()?);
        let body = rest.get(at + 4..)?;
        let len = usize::try_from(len).ok()?;
        if rest.starts_with(BLOCK) {
            return body.get(..len);
        }
        if !rest.starts_with(b"8BIM") {
            return None;
        }
        rest = body.get(len.checked_add(len % 2)?..)?;
    }
}

/// A text of the list, as often as it is there and can be.
pub fn texts(list: &[u8], which: usize) -> Option<Vec<(u8, String)>> {
    let (_, number, several) = *TEXTS.get(which)?;
    let mut found = Vec::new();
    let mut rest = list;
    while let [0x1C, record, dataset, a, b, after @ ..] = rest {
        let len = usize::from(u16::from_be_bytes([*a, *b]));
        // A length over this says how long the length is; nobody writes those.
        let Some(value) = after.get(..len) else { break };
        if (*record, *dataset) == (2, number) {
            if !several {
                found.clear();
            }
            found.push(match std::str::from_utf8(value) {
                Ok(text) => text.to_owned(),
                Err(_) => value.iter().map(|&b| char::from(b)).collect(),
            });
        }
        rest = &after[len..];
    }
    if found.is_empty() || found.len() > LIST_MAX {
        return None;
    }
    found
        .iter()
        .map(|text| Some((number, readable(text)?.to_owned())))
        .collect()
}

/// A Photoshop segment with a list of `texts` and nothing else.
pub fn segment(texts: &[(u8, String)]) -> Vec<u8> {
    let mut texts: Vec<_> = texts.iter().collect();
    texts.sort_by_key(|(number, _)| *number);
    let mut list = UTF8.to_vec();
    list.extend([0x1C, 2, 0, 0, 2, 0, 4]); // the version of the record
    for (number, text) in texts {
        list.extend([0x1C, 2, *number]);
        list.extend((text.len() as u16).to_be_bytes()); // `readable` is far shorter
        list.extend(text.as_bytes());
    }
    let mut out = [PHOTOSHOP, BLOCK, &[0, 0]].concat();
    out.extend((list.len() as u32).to_be_bytes());
    out.extend(&list);
    out.extend(vec![0; list.len() % 2]);
    out
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const PACKET: &str = r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
<rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/"
  xmlns:my="http://example.com/anna" xmlns:xmpMM="http://ns.adobe.com/xap/1.0/mm/" xmp:Rating="5" my:Code="17">
 <dc:title><rdf:Alt><rdf:li xml:lang="x-default">Lake &amp; sky</rdf:li><rdf:li xml:lang="sv">Sjö</rdf:li></rdf:Alt></dc:title>
 <dc:creator><rdf:Seq><rdf:li>Anna Example</rdf:li></rdf:Seq></dc:creator>
 <xmpMM:History><rdf:Seq><rdf:li rdf:parseType="Resource"><xmp:what>saved</xmp:what></rdf:li></rdf:Seq></xmpMM:History>
</rdf:Description></rdf:RDF></x:xmpmeta><?xpacket end="w"?>"#;

    #[test]
    fn a_property_is_written_as_it_was() {
        let all: Vec<_> = ["Rating", "title", "creator"]
            .map(|name| property(PACKET.as_bytes(), name).unwrap())
            .into();
        let again = packet(&all);
        for (was, name) in all.iter().zip(["Rating", "title", "creator"]) {
            assert_eq!(property(&again, name).as_ref(), Some(was));
        }
        let text = String::from_utf8(again).unwrap();
        assert!(text.contains("<rdf:li xml:lang=\"sv\">Sjö</rdf:li>"));
        assert!(text.contains("Lake &amp; sky"));
        assert!(!text.contains("example.com") && !text.contains("saved"));
    }

    #[test]
    fn what_cannot_be_shown_whole_is_not_copied() {
        // In a namespace of its own, with parts inside, or not there.
        for name in ["Code", "History", "Label"] {
            assert_eq!(property(PACKET.as_bytes(), name), None, "{name}");
        }
        let hides = PACKET.replace("Anna Example", "Anna\u{200b}Example");
        assert_eq!(property(hides.as_bytes(), "creator"), None);
        for end in 0..PACKET.len() {
            property(&PACKET.as_bytes()[..end], "title");
        }
    }

    #[test]
    fn iptc_texts_are_written_as_they_were() {
        let city = text_named("City").unwrap();
        let line = text_named("By-line").unwrap();
        // Latin-1, two authors, and another block before the list.
        let mut sent = [
            PHOTOSHOP,
            b"8BIM\x04\x25\0\0\0\0\0\x03abc\0",
            BLOCK,
            &[0, 0],
        ]
        .concat();
        let list_ = [
            &[0x1C, 2, 80, 0, 4][..],
            b"Anna",
            &[0x1C, 2, 90, 0, 5],
            b"Malm\xF6",
            &[0x1C, 2, 80, 0, 2],
            b"Bo",
        ]
        .concat();
        sent.extend((list_.len() as u32).to_be_bytes());
        sent.extend(&list_);
        let list_ = list(&sent).unwrap();
        let all = [texts(list_, city).unwrap(), texts(list_, line).unwrap()].concat();
        assert_eq!(
            all,
            [(90, "Malmö".into()), (80, "Anna".into()), (80, "Bo".into())]
        );
        let again = segment(&all);
        let again = list(&again).unwrap();
        assert!(again.starts_with(&UTF8));
        assert_eq!(texts(again, city).unwrap(), all[..1]);
        assert_eq!(texts(again, line).unwrap(), all[1..]);
        assert_eq!(texts(again, text_named("Credit").unwrap()), None);
        for end in 0..sent.len() {
            list(&sent[..end]).and_then(|l| texts(l, line));
        }
    }
}
