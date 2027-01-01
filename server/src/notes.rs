//! What programs wrote into a photo, for the details its sender chose to let come
//! along: XMP, which is a small XML document, and IPTC, a list of numbered texts
//! that only a JPEG holds here.
//!
//! As with a camera's own notes ([`crate::details`]), a request names a detail and
//! its value is copied from the photo, with whatever parts it has inside.

use roxmltree::{Document, Node};

// --------------------------------------------------------------------------
// XMP
// --------------------------------------------------------------------------

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XML: &str = "http://www.w3.org/XML/1998/namespace";

/// Deepest value copied, in elements within one another.
const DEPTH_MAX: usize = 32;

/// One property of a packet, as it is written again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Property(String);

/// The property the form shows under `name`, which is its name without its
/// namespace. Where several go by one, that is the last of them.
pub fn property(packet: &[u8], name: &str) -> Option<Property> {
    // The parser takes no document type, so nothing in it can grow.
    let text = std::str::from_utf8(packet).ok()?;
    let text = text.trim_start_matches('\u{feff}').trim_matches('\0');
    let doc = Document::parse(text.trim()).ok()?;
    let rdf = doc.descendants().find(|n| n.has_tag_name((RDF, "RDF")))?;
    let is = |space: Option<&str>, own| space != Some(RDF) && shown_as(space, own) == name;
    let mut found = None;
    for about in rdf.children().filter(Node::is_element) {
        for a in about.attributes() {
            if is(a.namespace(), a.name()) {
                let mut xml = Writer::default();
                let name = xml.name(about, a.namespace()?, a.name());
                found = Some(xml.property(&format!("<{name}>{}</{name}>", plain(a.value()))));
            }
        }
        for n in about.children().filter(Node::is_element) {
            if is(n.tag_name().namespace(), n.tag_name().name()) {
                let mut xml = Writer::default();
                found = xml.element(n, DEPTH_MAX).map(|all| xml.property(&all));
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

/// Text as XML has it, also within quotation marks.
fn plain(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\r', "&#13;")
}

/// Writes a property out, and remembers the namespaces it used.
#[derive(Default)]
struct Writer {
    /// Each one's prefix and address.
    spaces: Vec<(String, String)>,
}

impl Writer {
    /// A name with its prefix: the one it had, unless that means another here.
    fn name(&mut self, n: Node, space: &str, name: &str) -> String {
        match space {
            XML => return format!("xml:{name}"),
            RDF => return format!("rdf:{name}"),
            _ => {}
        }
        if let Some((prefix, _)) = self.spaces.iter().find(|(_, uri)| uri == space) {
            return format!("{prefix}:{name}");
        }
        let taken = |p: &str| p == "rdf" || p == "x" || self.spaces.iter().any(|(had, _)| had == p);
        let prefix = match n.lookup_prefix(space) {
            Some(own) if !own.is_empty() && !taken(own) => own.to_owned(),
            _ => format!("ns{}", self.spaces.len() + 1),
        };
        self.spaces.push((prefix.clone(), space.to_owned()));
        format!("{prefix}:{name}")
    }

    /// An element and all in it, without comments and the space between elements.
    fn element(&mut self, n: Node, depth: usize) -> Option<String> {
        let name = self.name(n, n.tag_name().namespace()?, n.tag_name().name());
        let mut out = format!("<{name}");
        for a in n.attributes() {
            let name = match a.namespace() {
                Some(space) => self.name(n, space, a.name()),
                None => a.name().to_owned(),
            };
            out.push_str(&format!(" {name}=\"{}\"", plain(a.value())));
        }
        out.push('>');
        let parts = n.children().any(|c| c.is_element());
        for c in n.children() {
            if c.is_element() {
                out.push_str(&self.element(c, depth.checked_sub(1)?)?);
            } else if let Some(text) = c
                .text()
                .filter(|t| c.is_text() && !(parts && t.trim().is_empty()))
            {
                out.push_str(&plain(text));
            }
        }
        out.push_str(&format!("</{name}>"));
        Some(out)
    }

    fn property(&self, xml: &str) -> Property {
        let spaces = self.spaces.iter();
        let spaces: String = spaces
            .map(|(prefix, uri)| format!(" xmlns:{prefix}=\"{}\"", plain(uri)))
            .collect();
        Property(format!(
            "<rdf:Description rdf:about=\"\"{spaces}>{xml}</rdf:Description>"
        ))
    }
}

/// A packet with `properties` and nothing else.
pub fn packet(properties: &[Property]) -> Vec<u8> {
    let all: String = properties.iter().map(|p| p.0.as_str()).collect();
    format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\
         <x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"{RDF}\">{all}\
         </rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>"
    )
    .into_bytes()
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
    // The most one is said to hold, which is also as long as its length can say.
    let fits = |text: &String| text.len() <= 0x7FFF;
    (!found.is_empty() && found.iter().all(fits))
        .then(|| found.into_iter().map(|text| (number, text)).collect())
}

/// A Photoshop segment with a list of `texts` and nothing else.
pub fn segment(texts: &[(u8, String)]) -> Vec<u8> {
    let mut texts: Vec<_> = texts.iter().collect();
    texts.sort_by_key(|(number, _)| *number);
    let mut list = UTF8.to_vec();
    list.extend([0x1C, 2, 0, 0, 2, 0, 4]); // the version of the record
    for (number, text) in texts {
        list.extend([0x1C, 2, *number]);
        list.extend((text.len() as u16).to_be_bytes()); // as `texts` checked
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

    /// Plain ones, lists, one with parts inside, and one in a program's own namespace.
    #[test]
    fn a_property_is_written_as_it_was() {
        let names = ["Rating", "title", "creator", "History", "Code"];
        let all: Vec<_> = names
            .map(|name| property(PACKET.as_bytes(), name).unwrap())
            .into();
        let again = packet(&all);
        for (was, name) in all.iter().zip(names) {
            assert_eq!(property(&again, name).as_ref(), Some(was));
        }
        let text = String::from_utf8(again).unwrap();
        for part in [
            "<rdf:li xml:lang=\"sv\">Sjö</rdf:li>",
            "Lake &amp; sky",
            "<rdf:li rdf:parseType=\"Resource\"><xmp:what>saved</xmp:what></rdf:li>",
            "xmlns:my=\"http://example.com/anna\"><my:Code>17</my:Code>",
        ] {
            assert!(text.contains(part), "{part}");
        }
    }

    #[test]
    fn a_property_comes_along_alone() {
        let one = packet(&[property(PACKET.as_bytes(), "title").unwrap()]);
        let text = String::from_utf8(one).unwrap();
        for gone in ["example.com", "saved", "Anna", "Rating"] {
            assert!(!text.contains(gone), "{gone}");
        }
        for name in ["Label", "about", "Description"] {
            assert_eq!(property(PACKET.as_bytes(), name), None, "{name}");
        }
        for end in 0..PACKET.len() {
            property(&PACKET.as_bytes()[..end], "title");
        }
    }

    /// One prefix for two addresses, one that means something here, and none.
    #[test]
    fn prefixes_do_not_get_mixed_up() {
        let sent = r#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><r:Description>
<a:Of xmlns:a="urn:1"><a:In xmlns:a="urn:2" a:say="&quot;&lt;"/><In xmlns="urn:3"><rdf:X xmlns:rdf="urn:4"/></In></a:Of></r:Description></r:RDF>"#;
        let again = packet(&[property(sent.as_bytes(), "Of").unwrap()]);
        let text = std::str::from_utf8(&again).unwrap();
        let doc = Document::parse(text.trim_start_matches('\u{feff}')).unwrap();
        for (space, name) in [
            ("urn:1", "Of"),
            ("urn:2", "In"),
            ("urn:3", "In"),
            ("urn:4", "X"),
        ] {
            assert!(
                doc.descendants().any(|n| n.has_tag_name((space, name))),
                "{space}"
            );
        }
        assert!(
            doc.descendants()
                .any(|n| n.attribute(("urn:2", "say")) == Some("\"<"))
        );
        // Deeper than anyone writes.
        let deep = ["<a:Of>".repeat(40), "</a:Of>".repeat(40)].concat();
        let deep = format!(
            "<r:RDF xmlns:r=\"{RDF}\" xmlns:a=\"urn:1\"><r:Description>{deep}</r:Description></r:RDF>"
        );
        assert_eq!(property(deep.as_bytes(), "Of"), None);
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
