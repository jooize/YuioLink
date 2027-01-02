//! Taking what a camera wrote out of a HEIC or AVIF picture, without decoding
//! it.
//!
//! Both are the same container (ISO 23008-12, on ISO 14496-12's boxes): a table
//! of items, some of them pictures and some notes about them (Exif, XMP), and a
//! heap of bytes the table points into. Everything is found by its position in
//! the file, so nothing here moves: what goes is overwritten with zeros where it
//! stands, and the file keeps its length.
//!
//! As for the other formats, there is a list of what stays. A byte of the heap
//! that no picture points to is blanked, so a note nobody here has heard of goes
//! too. A file that does anything unexpected is refused whole.
//!
//! What the sender chose to keep of the notes goes into a heap of its own at the
//! end ([`with_details`]), and the table then points there, so again nothing moves.

use std::ops::Range;

/// Items that are pictures, or put pictures together.
const PICTURES: [&[u8; 4]; 7] = [
    b"hvc1", b"lhv1", b"av01", b"grid", b"iovl", b"iden", b"tmap",
];
/// Boxes of `meta` that say where things are.
const TABLES: [&[u8; 4]; 9] = [
    b"hdlr", b"dinf", b"pitm", b"iinf", b"iloc", b"iref", b"iprp", b"idat", b"grpl",
];
/// Properties of a picture: how to decode it, its size, color and which way up.
const PROPERTIES: [&[u8; 4]; 19] = [
    b"hvcC", b"lhvC", b"av1C", b"a1op", b"a1lx", b"lsel", b"tols", b"oinf", b"ispe", b"pixi",
    b"pasp", b"colr", b"clli", b"mdcv", b"amve", b"irot", b"imir", b"clap", b"auxC",
];
/// Properties that only describe: a caption, when it was made and changed.
const NOTES: [&[u8; 4]; 5] = [b"udes", b"crtt", b"mdft", b"uuid", b"free"];

pub(crate) struct Part {
    pub(crate) kind: [u8; 4],
    /// Where its four-letter kind stands.
    kind_at: usize,
    pub(crate) body: Range<usize>,
}

pub(crate) fn number(buf: &[u8], at: &mut usize, size: usize) -> Option<u64> {
    let end = at.checked_add(size)?;
    let n = buf
        .get(*at..end)?
        .iter()
        .fold(0, |n, &b| (n << 8) | u64::from(b));
    *at = end;
    Some(n)
}

/// The boxes that fill `within`, or `None` when they do not fill it exactly.
pub(crate) fn parts(buf: &[u8], within: Range<usize>) -> Option<Vec<Part>> {
    let mut out = Vec::new();
    let mut start = within.start;
    while start < within.end {
        let mut at = start;
        let short = number(buf, &mut at, 4)?;
        let kind_at = at;
        let kind: [u8; 4] = buf.get(at..at + 4)?.try_into().ok()?;
        at += 4;
        let end = match short {
            0 => within.end,
            1 => start.checked_add(usize::try_from(number(buf, &mut at, 8)?).ok()?)?,
            n => start.checked_add(usize::try_from(n).ok()?)?,
        };
        if end < at || end > within.end {
            return None;
        }
        out.push(Part {
            kind,
            kind_at,
            body: at..end,
        });
        start = end;
    }
    Some(out)
}

/// Turns a box into empty space.
fn blank(buf: &mut [u8], part: &Part) {
    buf[part.kind_at..part.kind_at + 4].copy_from_slice(b"free");
    buf[part.body.clone()].fill(0);
}

/// The one box of `kind`.
fn only<'a>(parts: &'a [Part], kind: &[u8; 4]) -> Option<&'a Part> {
    let mut found = parts.iter().filter(|p| &p.kind == kind);
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

/// The picture with every note blanked, as long as it was. `None` when it is
/// not laid out as expected, or is a sequence or a film.
pub fn without_details(sent: &[u8]) -> Option<Vec<u8>> {
    let mut buf = sent.to_vec();
    let top = parts(&buf, 0..buf.len())?;
    if top.first()?.kind != *b"ftyp" || top.iter().any(|p| p.kind == *b"moov") {
        return None;
    }
    for part in &top {
        if ![b"ftyp", b"meta", b"mdat"].contains(&&part.kind) {
            blank(&mut buf, part);
        }
    }

    // `meta` opens with a version and flags.
    let meta = only(&top, b"meta")?.body.clone();
    let tables = parts(&buf, meta.start.checked_add(4)?..meta.end)?;
    for part in &tables {
        if !TABLES.contains(&&part.kind) {
            blank(&mut buf, part);
        }
    }

    // What wrote the file, by name.
    let handler = only(&tables, b"hdlr")?.body.clone();
    if buf.get(handler.start + 8..handler.start + 12)? != b"pict" {
        return None;
    }
    buf.get_mut(handler.start + 24..handler.end)?.fill(0);

    let pictures = pictures(&mut buf, only(&tables, b"iinf")?.body.clone())?;
    let mut at = only(&tables, b"pitm")?.body.start;
    let version = number(&buf, &mut at, 4)? >> 24;
    let primary = number(&buf, &mut at, if version == 0 { 2 } else { 4 })?;
    if !pictures.contains(&primary) {
        return None;
    }

    properties(&mut buf, only(&tables, b"iprp")?.body.clone())?;

    // The heaps: the file's own, and the small one a table may carry.
    let idat = match tables.iter().filter(|p| p.kind == *b"idat").count() {
        0 => None,
        _ => Some(only(&tables, b"idat")?.body.clone()),
    };
    let mut heaps: Vec<_> = top.iter().filter(|p| p.kind == *b"mdat").collect();
    heaps.extend(tables.iter().filter(|p| p.kind == *b"idat"));
    let mut kept = places(
        &buf,
        only(&tables, b"iloc")?.body.clone(),
        idat.as_ref(),
        &pictures,
    )?;
    kept.sort_by_key(|r| r.start);
    let inside = |r: &Range<usize>| {
        heaps
            .iter()
            .any(|h| h.body.start <= r.start && r.end <= h.body.end)
    };
    if kept.is_empty() || !kept.iter().all(inside) {
        return None;
    }
    for heap in heaps {
        let mut from = heap.body.start;
        for r in kept.iter().filter(|r| heap.body.contains(&r.start)) {
            if r.start > from {
                buf[from..r.start].fill(0);
            }
            from = from.max(r.end);
        }
        buf[from..heap.body.end].fill(0);
    }
    Some(buf)
}

/// What a camera wrote into the picture: its Exif block. `None` when there is
/// none, or it is not where this looks.
pub fn exif(sent: &[u8]) -> Option<Vec<u8>> {
    let out = contents(sent, item(sent, is_exif)?)?;
    // It opens with how far in the block begins.
    let skip = usize::try_from(number(&out, &mut 0, 4)?).ok()?;
    out.get(skip.checked_add(4)?..).map(<[u8]>::to_vec)
}

/// What programs wrote into it: its XMP packet.
pub fn xmp(sent: &[u8]) -> Option<Vec<u8>> {
    contents(sent, item(sent, is_xmp)?)
}

const XMP_TYPE: &[u8] = b"application/rdf+xml";

fn is_exif(kind: &[u8], _: &[u8]) -> bool {
    kind == b"Exif"
}

fn is_xmp(kind: &[u8], names: &[u8]) -> bool {
    kind == b"mime" && names.windows(XMP_TYPE.len()).any(|w| w == XMP_TYPE)
}

/// One of the file's items: its number, and where the names after its kind are.
struct Item {
    id: u64,
    names: Range<usize>,
}

/// The tables in the `meta` box.
fn tables(sent: &[u8]) -> Option<Vec<Part>> {
    let top = parts(sent, 0..sent.len())?;
    let meta = only(&top, b"meta")?.body.clone();
    parts(sent, meta.start.checked_add(4)?..meta.end)
}

/// The first item that is the one, told by its kind and by the names that follow it.
fn item(sent: &[u8], is: impl Fn(&[u8], &[u8]) -> bool) -> Option<Item> {
    let items = only(&tables(sent)?, b"iinf")?.body.clone();
    let mut at = items.start;
    let version = number(sent, &mut at, 4)? >> 24;
    number(sent, &mut at, if version == 0 { 2 } else { 4 })?;
    parts(sent, at..items.end)?.iter().find_map(|item| {
        let mut at = item.body.start;
        let version = number(sent, &mut at, 4)? >> 24;
        let id = number(sent, &mut at, if version == 2 { 2 } else { 4 })?;
        let names = at + 6..item.body.end;
        is(sent.get(at + 2..at + 6)?, sent.get(names.clone())?).then_some(Item { id, names })
    })
}

/// An item's bytes.
fn contents(sent: &[u8], item: Item) -> Option<Vec<u8>> {
    let tables = tables(sent)?;
    let idat = only(&tables, b"idat").map(|p| p.body.clone());
    let iloc = only(&tables, b"iloc")?.body.clone();
    let mut out = Vec::new();
    for place in places(sent, iloc, idat.as_ref(), &[item.id])? {
        out.extend(sent.get(place)?);
    }
    Some(out)
}

/// The cleaned picture with an Exif block and an XMP packet in place of those that
/// were `sent` with it. `None` when it had none to take the place of, or its table
/// has no room to say where the new ones are.
pub fn with_details(
    clean: &[u8],
    sent: &[u8],
    exif: Option<&[u8]>,
    xmp: Option<&[u8]>,
) -> Option<Vec<u8>> {
    let mut out = clean.to_vec();
    let iloc = only(&tables(clean)?, b"iloc")?.body.clone();
    let mut put = |id: u64, note: &[u8]| -> Option<()> {
        out.extend(u32::try_from(note.len() + 8).ok()?.to_be_bytes());
        out.extend(b"mdat");
        let at = out.len();
        out.extend(note);
        point(&mut out, iloc.clone(), id, at, note.len())
    };
    if let Some(exif) = exif {
        // As phones write it: how far in the block begins, and its old heading.
        let note = [&[0, 0, 0, 6], &b"Exif\0\0"[..], exif].concat();
        put(item(sent, is_exif)?.id, &note)?;
    }
    if let Some(xmp) = xmp {
        let Item { id, names } = item(sent, is_xmp)?;
        put(id, xmp)?;
        // It has no name, which ends at once, and then says its type.
        let names = out.get_mut(names)?.get_mut(1..)?;
        names.get_mut(..XMP_TYPE.len())?.copy_from_slice(XMP_TYPE);
    }
    // Read back, as anyone will: a box that says it goes on to the end of the file
    // would have taken the new ones in.
    let same =
        |found: Option<Vec<u8>>, want: Option<&[u8]>| want.is_none() || found.as_deref() == want;
    (same(self::exif(&out), exif) && same(self::xmp(&out), xmp)).then_some(out)
}

/// Points an item to one piece of the file, in the table of places (`iloc`).
fn point(buf: &mut [u8], body: Range<usize>, id: u64, at: usize, len: usize) -> Option<()> {
    let table = Places::open(buf, body)?;
    let entry = table.entries.iter().find(|e| e.id == id)?;
    let [piece] = entry.pieces.as_slice() else {
        return None;
    };
    let mut set = |field: &Range<usize>, n: usize| -> Option<()> {
        // All of it, or its table cannot say so.
        let bytes = (n as u64).to_be_bytes();
        let (over, fits) = bytes.split_at(8 - field.len());
        if over.iter().any(|&b| b != 0) {
            return None;
        }
        buf.get_mut(field.clone())?.copy_from_slice(fits);
        Some(())
    };
    if let Some(method) = &entry.method {
        set(method, 0)?;
    }
    // Where it begins is the two together, and either can be left out.
    match piece.offset.is_empty() {
        true => set(&entry.base, at)?,
        false => {
            set(&entry.base, 0)?;
            set(&piece.offset, at)?;
        }
    }
    set(&piece.length, len)
}

/// Reads the table of items (`iinf`), blanking the names in it, and returns the
/// numbers of those that are pictures.
fn pictures(buf: &mut [u8], body: Range<usize>) -> Option<Vec<u64>> {
    let mut at = body.start;
    let version = number(buf, &mut at, 4)? >> 24;
    number(buf, &mut at, if version == 0 { 2 } else { 4 })?;
    let mut found = Vec::new();
    for item in parts(buf, at..body.end)? {
        let mut at = item.body.start;
        let version = number(buf, &mut at, 4)? >> 24;
        if item.kind != *b"infe" || !(2..=3).contains(&version) {
            return None;
        }
        let id = number(buf, &mut at, if version == 2 { 2 } else { 4 })?;
        at += 2; // whether it is encrypted; then nothing here can draw it
        let kind: [u8; 4] = buf.get(at..at + 4)?.try_into().ok()?;
        buf.get_mut(at + 4..item.body.end)?.fill(0);
        if PICTURES.contains(&&kind) {
            found.push(id);
        }
    }
    Some(found)
}

/// Blanks the properties that only describe. One this does not know is not
/// guessed at, since a picture may need it.
fn properties(buf: &mut [u8], body: Range<usize>) -> Option<()> {
    for part in parts(buf, body)? {
        match &part.kind {
            b"ipma" => {}
            b"ipco" => {
                for p in parts(buf, part.body.clone())? {
                    if NOTES.contains(&&p.kind) {
                        blank(buf, &p);
                    } else if !PROPERTIES.contains(&&p.kind) {
                        return None;
                    }
                }
            }
            _ => blank(buf, &part),
        }
    }
    Some(())
}

/// The table of places (`iloc`), by where each of its numbers stands.
struct Places {
    entries: Vec<Place>,
}

struct Place {
    id: u64,
    /// What the places count from. The first version has none of these.
    method: Option<Range<usize>>,
    /// It is in another file.
    elsewhere: bool,
    base: Range<usize>,
    pieces: Vec<Piece>,
}

struct Piece {
    offset: Range<usize>,
    length: Range<usize>,
}

impl Places {
    fn open(buf: &[u8], body: Range<usize>) -> Option<Self> {
        let buf = buf.get(..body.end)?;
        let mut at = body.start;
        let version = number(buf, &mut at, 4)? >> 24;
        if version > 2 {
            return None;
        }
        let sizes = number(buf, &mut at, 2)? as usize;
        let [offset_size, length_size, base_size, index_size] =
            [sizes >> 12, sizes >> 8, sizes >> 4, sizes].map(|n| n & 15);
        if [offset_size, length_size, base_size, index_size]
            .iter()
            .any(|n| ![0, 4, 8].contains(n))
        {
            return None;
        }
        let field = |at: &mut usize, size: usize| {
            let from = *at;
            number(buf, at, size)?;
            Some(from..*at)
        };
        let id_size = if version < 2 { 2 } else { 4 };
        let mut entries = Vec::new();
        for _ in 0..number(buf, &mut at, id_size)? {
            let id = number(buf, &mut at, id_size)?;
            let method = match version {
                0 => None,
                _ => Some(field(&mut at, 2)?),
            };
            let elsewhere = number(buf, &mut at, 2)? != 0;
            let base = field(&mut at, base_size)?;
            let mut pieces = Vec::new();
            for _ in 0..number(buf, &mut at, 2)? {
                if version > 0 {
                    number(buf, &mut at, index_size)?;
                }
                pieces.push(Piece {
                    offset: field(&mut at, offset_size)?,
                    length: field(&mut at, length_size)?,
                });
            }
            entries.push(Place {
                id,
                method,
                elsewhere,
                base,
                pieces,
            });
        }
        Some(Self { entries })
    }
}

/// Where the bytes of `items` are.
fn places(
    buf: &[u8],
    body: Range<usize>,
    idat: Option<&Range<usize>>,
    items: &[u64],
) -> Option<Vec<Range<usize>>> {
    let value = |field: &Range<usize>| number(buf, &mut field.start.clone(), field.len());
    let mut out = Vec::new();
    for entry in Places::open(buf, body)?.entries {
        if !items.contains(&entry.id) {
            continue;
        }
        let from = match entry.method.as_ref().map_or(Some(0), value)? & 15 {
            0 => 0,
            1 => idat?.start as u64,
            _ => return None,
        };
        for piece in &entry.pieces {
            let length = value(&piece.length)?;
            // In another file, all of this one, or inside another item.
            if entry.elsewhere || length == 0 {
                return None;
            }
            let start = from
                .checked_add(value(&entry.base)?)?
                .checked_add(value(&piece.offset)?)?;
            let end = start.checked_add(length)?;
            out.push(usize::try_from(start).ok()?..usize::try_from(end).ok()?);
        }
    }
    Some(out)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn part(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = (body.len() as u32 + 8).to_be_bytes().to_vec();
        out.extend(kind);
        out.extend(body);
        out
    }

    fn infe(id: u8, kind: &[u8; 4], rest: &[u8]) -> Vec<u8> {
        part(
            b"infe",
            &[&[2, 0, 0, 0, 0, id, 0, 0], &kind[..], rest].concat(),
        )
    }

    /// The shape of a phone's HEIC: a picture, its Exif and its XMP in one heap,
    /// a small picture in `idat`, a caption, and a film appended.
    pub fn phone_heic(brand: &[u8; 4], codec: &[u8; 4], property: &[u8]) -> Vec<u8> {
        let build = |heap_at: u32| {
            let place = |id: u8, method: u8, offset: u32, length: u32| {
                let mut out = vec![0, id, 0, method, 0, 0, 0, 1];
                out.extend(offset.to_be_bytes());
                out.extend(length.to_be_bytes());
                out
            };
            let mut iloc = vec![1, 0, 0, 0, 0x44, 0, 0, 4];
            iloc.extend(place(1, 0, heap_at + 3, 6));
            iloc.extend(place(2, 0, heap_at + 9, 11));
            iloc.extend(place(3, 0, heap_at + 20, 7));
            iloc.extend(place(4, 1, 2, 4));
            let meta = [
                vec![0; 4],
                part(
                    b"hdlr",
                    b"\0\0\0\0\0\0\0\0pict\0\0\0\0\0\0\0\0\0\0\0\0GPS tool\0",
                ),
                part(b"pitm", &[0, 0, 0, 0, 0, 1]),
                part(
                    b"iinf",
                    &[
                        vec![0, 0, 0, 0, 0, 4],
                        infe(1, codec, b"GPS name\0"),
                        infe(2, b"Exif", b"\0"),
                        infe(3, b"mime", b"\0application/rdf+xml\0"),
                        infe(4, b"grid", b"\0"),
                    ]
                    .concat(),
                ),
                part(b"iloc", &iloc),
                part(
                    b"iprp",
                    &[
                        part(
                            b"ipco",
                            &[
                                part(b"ispe", &[0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 2]),
                                part(b"udes", b"GPS caption"),
                                property.to_vec(),
                            ]
                            .concat(),
                        ),
                        part(b"ipma", &[0; 8]),
                    ]
                    .concat(),
                ),
                part(b"idat", b"GPgridGP"),
                part(b"xml ", b"GPS in xml"),
            ]
            .concat();
            [
                part(b"ftyp", &[&brand[..], b"\0\0\0\0mif1", brand].concat()),
                part(b"meta", &meta),
            ]
            .concat()
        };
        let mut out = build(0);
        out = build(out.len() as u32 + 8);
        out.extend(part(b"mdat", b"GPSpixelsExif GPS 59GPS xmpGPS"));
        out.extend(part(b"mpvd", b"a film, GPS and all"));
        out
    }

    fn has(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    #[test]
    fn a_heic_loses_its_notes_and_keeps_its_picture() {
        let sent = phone_heic(b"heic", b"hvc1", &[]);
        let clean = without_details(&sent).unwrap();
        assert_eq!(clean.len(), sent.len());
        for gone in [b"GP".as_slice(), b"xmp", b"film", b"caption"] {
            assert!(!has(&clean, gone), "{}", String::from_utf8_lossy(gone));
        }
        // Where they were, or the table would point beside them.
        for kept in [b"pixels".as_slice(), b"grid", b"ispe"] {
            let at = |b: &[u8]| b.windows(kept.len()).rposition(|w| w == kept);
            assert_eq!(at(&clean), at(&sent));
        }
        assert_eq!(without_details(&clean).unwrap(), clean);
    }

    #[test]
    fn what_is_not_understood_is_refused() {
        let whole = phone_heic(b"heic", b"hvc1", &[]);
        for cut in 0..whole.len() {
            // Never a panic, and never a file cut inside its tables.
            let clean = without_details(&whole[..cut]);
            assert!(clean.is_none() || cut > whole.len() - 40, "{cut}");
        }
        // A property nobody here knows, a film, a picture of no known kind.
        assert!(without_details(&phone_heic(b"heic", b"hvc1", &part(b"zzzz", b"GPS"))).is_none());
        assert!(without_details(&[whole.clone(), part(b"moov", b"")].concat()).is_none());
        assert!(without_details(&phone_heic(b"heic", b"jpeg", &[])).is_none());
        // Every byte, spoiled in turn: refused or cleaned, never a panic.
        for i in 0..whole.len() {
            let mut bad = whole.clone();
            bad[i] ^= 0xFF;
            let _ = without_details(&bad);
        }
    }

    #[test]
    fn a_heic_takes_chosen_notes_in_place_of_its_own() {
        let sent = phone_heic(b"heic", b"hvc1", &[]);
        let clean = without_details(&sent).unwrap();
        let block = crate::details::write(None, &[]);
        let both = with_details(&clean, &sent, Some(&block), Some(b"<x/>")).unwrap();
        assert_eq!(exif(&both).as_deref(), Some(&block[..]));
        assert_eq!(xmp(&both).as_deref(), Some(&b"<x/>"[..]));
        for gone in [b"GP".as_slice(), b"film", b"caption"] {
            assert!(!has(&both, gone));
        }
        // The picture stands where it stood, also when they are taken out again.
        let at = |b: &[u8]| b.windows(6).position(|w| w == b"pixels");
        let again = without_details(&both).unwrap();
        assert!(at(&both) == at(&sent) && at(&again) == at(&sent));
        assert!(!has(&again, b"MM\0*") && !has(&again, b"<x/>"));
        let one = with_details(&clean, &sent, None, Some(b"<x/>")).unwrap();
        assert!(!has(&one, b"II*") && !has(&one, b"MM\0*"));

        // One that never had any has nowhere to put them.
        let mut bare = sent.clone();
        let at = bare.windows(4).position(|w| w == b"Exif").unwrap();
        bare[at..at + 4].copy_from_slice(b"iden");
        let clean = without_details(&bare).unwrap();
        assert_eq!(with_details(&clean, &bare, Some(&block), None), None);
        for end in 0..sent.len() {
            with_details(&sent[..end], &sent, Some(&block), Some(b"<x/>"));
        }
    }
}
