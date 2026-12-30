//! What a camera wrote into a photo, for the few details its sender chose to let
//! come along.
//!
//! The form lists everything a photo says of itself, and its sender can turn some
//! of it on. The request then names those details and nothing more: their values
//! are copied here from the photo itself, so a request cannot write anything into
//! a file. Only what [`KNOWN`] lists can be named, and only a value that reads as
//! what it should be is copied, so nothing rides along behind one.
//!
//! What is written is an Exif block made anew (CIPA DC-008, on TIFF 6.0): which
//! way up the picture is, the chosen details, and the place if that was chosen.

use img_parts::Bytes;

use crate::views;

const ASCII: u16 = 2;
const SHORT: u16 = 3;
const LONG: u16 = 4;
const RATIONAL: u16 = 5;
const UNDEFINED: u16 = 7;
const SRATIONAL: u16 = 10;

const ORIENTATION: u16 = 0x0112;
const EXIF_AT: u16 = 0x8769;
const GPS_AT: u16 = 0x8825;

/// Longest text copied, in bytes.
const TEXT_MAX: usize = 1000;

/// The directory a detail stands in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum In {
    Main,
    Exif,
    Gps,
}

/// The details that can come along, by the names the Exif standard and
/// ExifReader (in the form) give them.
const KNOWN: [(&str, In, u16); 40] = [
    ("Make", In::Main, 0x010F),
    ("Model", In::Main, 0x0110),
    ("Software", In::Main, 0x0131),
    ("DateTime", In::Main, 0x0132),
    ("Artist", In::Main, 0x013B),
    ("Copyright", In::Main, 0x8298),
    ("ExposureTime", In::Exif, 0x829A),
    ("FNumber", In::Exif, 0x829D),
    ("ExposureProgram", In::Exif, 0x8822),
    ("ISOSpeedRatings", In::Exif, 0x8827),
    ("DateTimeOriginal", In::Exif, 0x9003),
    ("DateTimeDigitized", In::Exif, 0x9004),
    ("OffsetTime", In::Exif, 0x9010),
    ("OffsetTimeOriginal", In::Exif, 0x9011),
    ("OffsetTimeDigitized", In::Exif, 0x9012),
    ("ShutterSpeedValue", In::Exif, 0x9201),
    ("ApertureValue", In::Exif, 0x9202),
    ("BrightnessValue", In::Exif, 0x9203),
    ("ExposureBiasValue", In::Exif, 0x9204),
    ("MaxApertureValue", In::Exif, 0x9205),
    ("SubjectDistance", In::Exif, 0x9206),
    ("MeteringMode", In::Exif, 0x9207),
    ("LightSource", In::Exif, 0x9208),
    ("Flash", In::Exif, 0x9209),
    ("FocalLength", In::Exif, 0x920A),
    ("SubSecTime", In::Exif, 0x9290),
    ("SubSecTimeOriginal", In::Exif, 0x9291),
    ("SubSecTimeDigitized", In::Exif, 0x9292),
    ("ExposureMode", In::Exif, 0xA402),
    ("WhiteBalance", In::Exif, 0xA403),
    ("DigitalZoomRatio", In::Exif, 0xA404),
    ("FocalLengthIn35mmFilm", In::Exif, 0xA405),
    ("SceneCaptureType", In::Exif, 0xA406),
    ("CameraOwnerName", In::Exif, 0xA430),
    ("BodySerialNumber", In::Exif, 0xA431),
    ("LensSpecification", In::Exif, 0xA432),
    ("LensMake", In::Exif, 0xA433),
    ("LensModel", In::Exif, 0xA434),
    ("LensSerialNumber", In::Exif, 0xA435),
    ("Contrast", In::Exif, 0xA408),
];

/// Their names, for the form to know which rows get a switch.
pub fn names() -> String {
    KNOWN.map(|(name, ..)| name).join(" ")
}

/// Which details to let come along, as a request names them: `Make,Model`.
/// `None` when one is not known.
pub fn parse(list: &str) -> Option<Vec<usize>> {
    list.split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| KNOWN.iter().position(|(known, ..)| *known == name))
        .collect()
}

/// One detail, its value as it stands in a big-endian block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    place: In,
    tag: u16,
    kind: u16,
    count: u32,
    value: Vec<u8>,
}

impl Field {
    /// Text of a GPS directory's entry, or numbers of it.
    pub fn gps_text(tag: u16, text: &str) -> Self {
        Self::text(In::Gps, tag, text)
    }

    pub fn gps_bytes(tag: u16, value: &[u8]) -> Self {
        const BYTE: u16 = 1;
        Self {
            place: In::Gps,
            tag,
            kind: BYTE,
            count: value.len() as u32,
            value: value.to_vec(),
        }
    }

    pub fn gps_rationals(tag: u16, of: &[(u32, u32)]) -> Self {
        Self {
            place: In::Gps,
            tag,
            kind: RATIONAL,
            count: of.len() as u32,
            value: of
                .iter()
                .flat_map(|(n, d)| [n.to_be_bytes(), d.to_be_bytes()].concat())
                .collect(),
        }
    }

    fn text(place: In, tag: u16, text: &str) -> Self {
        let mut value = text.as_bytes().to_vec();
        value.push(0);
        Self {
            place,
            tag,
            kind: ASCII,
            count: value.len() as u32,
            value,
        }
    }
}

/// Reads a block's directories, in either byte order.
struct Tiff<'a> {
    bytes: &'a [u8],
    little: bool,
}

/// An entry as it stands: its tag, type and count, and its value's bytes.
type Entry<'a> = (u16, u16, u32, &'a [u8]);

impl<'a> Tiff<'a> {
    fn open(bytes: &'a [u8]) -> Option<Self> {
        let little = match bytes.get(..4)? {
            b"II*\0" => true,
            b"MM\0*" => false,
            _ => return None,
        };
        Some(Self { bytes, little })
    }

    fn u16(&self, at: usize) -> Option<u16> {
        let b = self.bytes.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(match self.little {
            true => u16::from_le_bytes(b),
            false => u16::from_be_bytes(b),
        })
    }

    fn u32(&self, at: usize) -> Option<u32> {
        let b = self.bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(match self.little {
            true => u32::from_le_bytes(b),
            false => u32::from_be_bytes(b),
        })
    }

    /// The entries of the directory at `at` whose values can be found.
    fn directory(&self, at: usize) -> Vec<Entry<'a>> {
        let read = |n: usize| -> Option<Entry<'a>> {
            let entry = at.checked_add(2 + n * 12)?;
            let (kind, count) = (self.u16(entry + 2)?, self.u32(entry + 4)?);
            let len = unit(kind)?.0.checked_mul(count as usize)?;
            let from = match len {
                0..=4 => entry + 8,
                _ => self.u32(entry + 8)? as usize,
            };
            let value = self.bytes.get(from..from.checked_add(len)?)?;
            Some((self.u16(entry)?, kind, count, value))
        };
        (0..usize::from(self.u16(at).unwrap_or(0)))
            .filter_map(read)
            .collect()
    }

    fn main(&self) -> Vec<Entry<'a>> {
        self.u32(4)
            .map_or_else(Vec::new, |at| self.directory(at as usize))
    }

    fn exif(&self) -> Vec<Entry<'a>> {
        let at = self.main().into_iter().find(|e| e.0 == EXIF_AT);
        at.and_then(|(_, _, _, value)| self.number(value))
            .map_or_else(Vec::new, |at| self.directory(at as usize))
    }

    /// Four bytes of a value as a number.
    fn number(&self, value: &[u8]) -> Option<u32> {
        let b = value.try_into().ok()?;
        Some(match self.little {
            true => u32::from_le_bytes(b),
            false => u32::from_be_bytes(b),
        })
    }

    /// A value as it is written anew; `None` for one that is not what a detail
    /// here can be.
    fn copy(&self, place: In, (tag, kind, count, value): Entry) -> Option<Field> {
        if kind == ASCII {
            // Up to its end, which is as far as anyone was shown it.
            let end = value.iter().position(|&b| b == 0).unwrap_or(value.len());
            let text = std::str::from_utf8(&value[..end]).ok()?.trim();
            let hides =
                text.chars().any(char::is_control) || views::hidden_counts(text, false).0 > 0;
            return (!text.is_empty() && text.len() <= TEXT_MAX && !hides)
                .then(|| Field::text(place, tag, text));
        }
        // Numbers: one, or the four of a lens.
        if !(1..=4).contains(&count) {
            return None;
        }
        let (_, word) = unit(kind).filter(|_| kind != UNDEFINED)?;
        let value = value
            .chunks(word)
            .flat_map(|w| match self.little {
                true => w.iter().rev().copied().collect::<Vec<_>>(),
                false => w.to_vec(),
            })
            .collect();
        Some(Field {
            place,
            tag,
            kind,
            count,
            value,
        })
    }
}

/// The size of one of a type's values, and of the numbers in it.
fn unit(kind: u16) -> Option<(usize, usize)> {
    Some(match kind {
        1 | ASCII | UNDEFINED => (1, 1),
        SHORT => (2, 2),
        LONG | 9 => (4, 4),
        RATIONAL | SRATIONAL => (8, 4),
        _ => return None,
    })
}

/// Which way up the picture is, 2 to 8. `None` for upright, which needs no
/// saying.
pub fn orientation(exif: &[u8]) -> Option<u16> {
    let tiff = Tiff::open(exif)?;
    let (_, _, _, value) = tiff
        .main()
        .into_iter()
        .find(|e| (e.0, e.1, e.2) == (ORIENTATION, SHORT, 1))?;
    let b = value.try_into().ok()?;
    let turn = match tiff.little {
        true => u16::from_le_bytes(b),
        false => u16::from_be_bytes(b),
    };
    (2..=8).contains(&turn).then_some(turn)
}

/// The chosen details that `exif` holds.
pub fn pick(exif: &[u8], chosen: &[usize]) -> Vec<Field> {
    let Some(tiff) = Tiff::open(exif) else {
        return Vec::new();
    };
    let (main, sub) = (tiff.main(), tiff.exif());
    chosen
        .iter()
        .filter_map(|&n| KNOWN.get(n))
        .filter_map(|&(_, place, tag)| {
            let from = if place == In::Main { &main } else { &sub };
            tiff.copy(place, *from.iter().find(|e| e.0 == tag)?)
        })
        .collect()
}

/// An Exif block with which way up the picture is and `fields`, and nothing else.
pub fn write(turn: Option<u16>, fields: &[Field]) -> Bytes {
    let of = |place: In| -> Vec<Field> {
        let mut own: Vec<_> = fields
            .iter()
            .filter(|f| f.place == place)
            .cloned()
            .collect();
        own.sort_by_key(|f| f.tag);
        own.dedup_by_key(|f| f.tag);
        own
    };
    let number = |tag: u16, kind: u16, value: Vec<u8>| Field {
        place: In::Main,
        tag,
        kind,
        count: 1,
        value,
    };
    let (mut main, mut exif, gps) = (of(In::Main), of(In::Exif), of(In::Gps));
    if let Some(turn) = turn {
        main.push(number(ORIENTATION, SHORT, turn.to_be_bytes().to_vec()));
    }
    if !exif.is_empty() {
        // The version of the standard, without which the directory is not one.
        exif.insert(
            0,
            Field {
                place: In::Exif,
                tag: 0x9000,
                kind: UNDEFINED,
                count: 4,
                value: b"0232".to_vec(),
            },
        );
        exif.sort_by_key(|f| f.tag);
        main.push(number(EXIF_AT, LONG, vec![0; 4]));
    }
    if !gps.is_empty() {
        main.push(number(GPS_AT, LONG, vec![0; 4]));
    }
    main.sort_by_key(|f| f.tag);

    // The directories one after the other, each followed by its longer values.
    let size = |fields: &[Field]| {
        let long = fields.iter().map(|f| f.value.len()).filter(|n| *n > 4);
        2 + 12 * fields.len() + 4 + long.map(|n| n + n % 2).sum::<usize>()
    };
    let exif_at = 8 + size(&main);
    let gps_at = exif_at + if exif.is_empty() { 0 } else { size(&exif) };
    for (tag, at) in [(EXIF_AT, exif_at), (GPS_AT, gps_at)] {
        if let Some(f) = main.iter_mut().find(|f| f.tag == tag) {
            f.value = (at as u32).to_be_bytes().to_vec();
        }
    }
    let mut out = b"MM\0*\0\0\0\x08".to_vec();
    for fields in [main, exif, gps] {
        if fields.is_empty() {
            // The first one is always there, also with nothing in it.
            if out.len() == 8 {
                out.extend([0; 6]);
            }
            continue;
        }
        let mut long = out.len() + 2 + 12 * fields.len() + 4;
        out.extend((fields.len() as u16).to_be_bytes());
        let mut after = Vec::new();
        for f in &fields {
            out.extend(f.tag.to_be_bytes());
            out.extend(f.kind.to_be_bytes());
            out.extend(f.count.to_be_bytes());
            if f.value.len() <= 4 {
                let mut value = f.value.clone();
                value.resize(4, 0);
                out.extend(value);
            } else {
                out.extend((long as u32).to_be_bytes());
                after.extend(&f.value);
                after.resize(after.len() + f.value.len() % 2, 0);
                long += f.value.len() + f.value.len() % 2;
            }
        }
        out.extend([0; 4]); // no further directory
        out.extend(after);
    }
    out.into()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A phone's block, little-endian: its make, a caption, a time, an exposure,
    /// a maker's note, and text that goes on behind its end.
    pub fn phone_exif() -> Vec<u8> {
        let u = |n: u32| n.to_le_bytes().to_vec();
        let entry = |tag: u16, kind: u16, count: u32, value: Vec<u8>| {
            let head = [tag.to_le_bytes(), kind.to_le_bytes()].concat();
            [head, u(count), value].concat()
        };
        // Main: 5 entries at 8, so its values are at 8 + 2 + 60 + 4 = 74.
        let texts = b"Apple\0iPhone 18\0Pro secret\0The lake\0\0".to_vec();
        let exif = 74 + texts.len() as u32;
        // Exif: 4 entries, its values at exif + 2 + 48 + 4.
        let after = exif + 54;
        [
            b"II*\0\x08\0\0\0".to_vec(),
            5u16.to_le_bytes().to_vec(),
            entry(0x010E, ASCII, 9, u(74 + 27)),
            entry(0x010F, ASCII, 6, u(74)),
            entry(0x0110, ASCII, 21, u(80)),
            entry(ORIENTATION, SHORT, 1, u(6)),
            entry(EXIF_AT, LONG, 1, u(exif)),
            u(0),
            texts,
            4u16.to_le_bytes().to_vec(),
            entry(0x829A, RATIONAL, 1, u(after)),
            entry(0x8827, SHORT, 1, u(400)),
            entry(0x9003, ASCII, 20, u(after + 8)),
            entry(0x927C, UNDEFINED, 4, b"NOTE".to_vec()),
            u(0),
            u(1),
            u(250),
            b"2026:12:30 08:00:00\0".to_vec(),
        ]
        .concat()
    }

    fn chosen(list: &str) -> Vec<Field> {
        pick(&phone_exif(), &parse(list).unwrap())
    }

    #[test]
    fn only_what_was_chosen_comes_along() {
        let some = write(None, &chosen("Make,ExposureTime"));
        assert!(some.windows(5).any(|w| w == b"Apple"));
        for gone in [&b"iPhone"[..], b"secret", b"lake", b"2026", b"NOTE"] {
            assert!(!some.windows(gone.len()).any(|w| w == gone));
        }
        // It reads back as the same.
        let again = pick(&some, &parse("Make,Model,ExposureTime").unwrap());
        assert_eq!(again, chosen("Make,ExposureTime"));
        assert_eq!(again[1].value, [0, 0, 0, 1, 0, 0, 0, 250]);
        assert_eq!(orientation(&some), None);
    }

    #[test]
    fn a_value_comes_along_as_far_as_it_is_shown() {
        let model = write(None, &chosen("Model"));
        assert!(model.windows(9).any(|w| w == b"iPhone 18"));
        assert!(!model.windows(6).any(|w| w == b"secret"));
    }

    #[test]
    fn it_can_be_written_with_all_of_it() {
        let all = write(
            orientation(&phone_exif()),
            &chosen(&names().replace(' ', ",")),
        );
        assert_eq!(orientation(&all), Some(6));
        assert_eq!(pick(&all, &(0..KNOWN.len()).collect::<Vec<_>>()).len(), 5);
        assert_eq!(write(None, &[]).len(), 14);
    }

    #[test]
    fn only_known_details_can_be_named() {
        assert_eq!(parse(""), Some(vec![]));
        assert!(parse("Make, Model").is_some());
        for no in ["MakerNote", "GPSLatitude", "ImageDescription", "Make,<x>"] {
            assert_eq!(parse(no), None, "{no}");
        }
    }

    #[test]
    fn a_broken_block_gives_nothing_and_no_panic() {
        let whole = phone_exif();
        let all: Vec<usize> = (0..KNOWN.len()).collect();
        for end in 0..whole.len() {
            pick(&whole[..end], &all);
            orientation(&whole[..end]);
        }
        for at in 0..whole.len() {
            let mut odd = whole.clone();
            odd[at] = 0xFF;
            write(orientation(&odd), &pick(&odd, &all));
        }
    }
}
