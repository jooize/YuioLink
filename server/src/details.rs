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
//! What programs add beside it is in [`crate::notes`].
//!
//! Left out of the list is what nobody can be shown, such as a camera maker's own
//! notes, and what says where the parts of a file are.

use std::sync::LazyLock;

use img_parts::Bytes;

use crate::notes::{self, Property};
use crate::views;

const BYTE: u16 = 1;
const ASCII: u16 = 2;
const SHORT: u16 = 3;
const LONG: u16 = 4;
const RATIONAL: u16 = 5;
const UNDEFINED: u16 = 7;
const SRATIONAL: u16 = 10;
/// Text again, since Exif 3.0.
const UTF8: u16 = 129;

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

/// The details of an Exif block that can come along, by ExifReader's names for
/// them, which are mostly the standard's.
const KNOWN: [(&str, In, u16); 154] = [
    ("DocumentName", In::Main, 0x010D),
    ("ImageDescription", In::Main, 0x010E),
    ("Make", In::Main, 0x010F),
    ("Model", In::Main, 0x0110),
    ("ImageWidth", In::Main, 0x0100),
    ("ImageLength", In::Main, 0x0101),
    ("BitsPerSample", In::Main, 0x0102),
    ("Compression", In::Main, 0x0103),
    ("PhotometricInterpretation", In::Main, 0x0106),
    ("SamplesPerPixel", In::Main, 0x0115),
    ("XResolution", In::Main, 0x011A),
    ("YResolution", In::Main, 0x011B),
    ("PlanarConfiguration", In::Main, 0x011C),
    ("PageName", In::Main, 0x011D),
    ("XPosition", In::Main, 0x011E),
    ("YPosition", In::Main, 0x011F),
    ("ResolutionUnit", In::Main, 0x0128),
    ("PageNumber", In::Main, 0x0129),
    ("Software", In::Main, 0x0131),
    ("DateTime", In::Main, 0x0132),
    ("Artist", In::Main, 0x013B),
    ("HostComputer", In::Main, 0x013C),
    ("WhitePoint", In::Main, 0x013E),
    ("PrimaryChromaticities", In::Main, 0x013F),
    ("TargetPrinter", In::Main, 0x0151),
    ("YCbCrCoefficients", In::Main, 0x0211),
    ("YCbCrSubSampling", In::Main, 0x0212),
    ("YCbCrPositioning", In::Main, 0x0213),
    ("ReferenceBlackWhite", In::Main, 0x0214),
    ("ProcessingSoftware", In::Main, 0x000B),
    ("SubfileType", In::Main, 0x00FE),
    ("Rating", In::Main, 0x4746),
    ("RatingPercent", In::Main, 0x4749),
    ("Copyright", In::Main, 0x8298),
    ("XPTitle", In::Main, 0x9C9B),
    ("XPComment", In::Main, 0x9C9C),
    ("XPAuthor", In::Main, 0x9C9D),
    ("XPKeywords", In::Main, 0x9C9E),
    ("XPSubject", In::Main, 0x9C9F),
    ("UniqueCameraModel", In::Main, 0xC614),
    ("CameraSerialNumber", In::Main, 0xC62F),
    ("PanasonicTitle", In::Main, 0xC6D2),
    ("PanasonicTitle2", In::Main, 0xC6D3),
    ("ExposureTime", In::Exif, 0x829A),
    ("FNumber", In::Exif, 0x829D),
    ("ExposureProgram", In::Exif, 0x8822),
    ("SpectralSensitivity", In::Exif, 0x8824),
    ("ISOSpeedRatings", In::Exif, 0x8827),
    ("TimeZoneOffset", In::Exif, 0x882A),
    ("SelfTimerMode", In::Exif, 0x882B),
    ("SensitivityType", In::Exif, 0x8830),
    ("StandardOutputSensitivity", In::Exif, 0x8831),
    ("RecommendedExposureIndex", In::Exif, 0x8832),
    ("ISOSpeed", In::Exif, 0x8833),
    ("ISOSpeedLatitudeyyy", In::Exif, 0x8834),
    ("ISOSpeedLatitudezzz", In::Exif, 0x8835),
    ("ExifVersion", In::Exif, 0x9000),
    ("DateTimeOriginal", In::Exif, 0x9003),
    ("DateTimeDigitized", In::Exif, 0x9004),
    ("GooglePlusUploadCode", In::Exif, 0x9009),
    ("OffsetTime", In::Exif, 0x9010),
    ("OffsetTimeOriginal", In::Exif, 0x9011),
    ("OffsetTimeDigitized", In::Exif, 0x9012),
    ("ComponentsConfiguration", In::Exif, 0x9101),
    ("CompressedBitsPerPixel", In::Exif, 0x9102),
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
    ("ImageNumber", In::Exif, 0x9211),
    ("SecurityClassification", In::Exif, 0x9212),
    ("ImageHistory", In::Exif, 0x9213),
    ("SubjectArea", In::Exif, 0x9214),
    ("UserComment", In::Exif, 0x9286),
    ("SubSecTime", In::Exif, 0x9290),
    ("SubSecTimeOriginal", In::Exif, 0x9291),
    ("SubSecTimeDigitized", In::Exif, 0x9292),
    ("AmbientTemperature", In::Exif, 0x9400),
    ("Humidity", In::Exif, 0x9401),
    ("Pressure", In::Exif, 0x9402),
    ("WaterDepth", In::Exif, 0x9403),
    ("Acceleration", In::Exif, 0x9404),
    ("CameraElevationAngle", In::Exif, 0x9405),
    ("FlashpixVersion", In::Exif, 0xA000),
    ("ColorSpace", In::Exif, 0xA001),
    ("PixelXDimension", In::Exif, 0xA002),
    ("PixelYDimension", In::Exif, 0xA003),
    ("RelatedSoundFile", In::Exif, 0xA004),
    ("FlashEnergy", In::Exif, 0xA20B),
    ("FocalPlaneXResolution", In::Exif, 0xA20E),
    ("FocalPlaneYResolution", In::Exif, 0xA20F),
    ("FocalPlaneResolutionUnit", In::Exif, 0xA210),
    ("SubjectLocation", In::Exif, 0xA214),
    ("ExposureIndex", In::Exif, 0xA215),
    ("SensingMethod", In::Exif, 0xA217),
    ("FileSource", In::Exif, 0xA300),
    ("SceneType", In::Exif, 0xA301),
    ("CustomRendered", In::Exif, 0xA401),
    ("ExposureMode", In::Exif, 0xA402),
    ("WhiteBalance", In::Exif, 0xA403),
    ("DigitalZoomRatio", In::Exif, 0xA404),
    ("FocalLengthIn35mmFilm", In::Exif, 0xA405),
    ("SceneCaptureType", In::Exif, 0xA406),
    ("GainControl", In::Exif, 0xA407),
    ("Contrast", In::Exif, 0xA408),
    ("Saturation", In::Exif, 0xA409),
    ("Sharpness", In::Exif, 0xA40A),
    ("SubjectDistanceRange", In::Exif, 0xA40C),
    ("ImageUniqueID", In::Exif, 0xA420),
    ("CameraOwnerName", In::Exif, 0xA430),
    ("BodySerialNumber", In::Exif, 0xA431),
    ("LensSpecification", In::Exif, 0xA432),
    ("LensMake", In::Exif, 0xA433),
    ("LensModel", In::Exif, 0xA434),
    ("LensSerialNumber", In::Exif, 0xA435),
    ("ImageTitle", In::Exif, 0xA436),
    ("Photographer", In::Exif, 0xA437),
    ("ImageEditor", In::Exif, 0xA438),
    ("CameraFirmware", In::Exif, 0xA439),
    ("RAWDevelopingSoftware", In::Exif, 0xA43A),
    ("ImageEditingSoftware", In::Exif, 0xA43B),
    ("MetadataEditingSoftware", In::Exif, 0xA43C),
    ("CompositeImage", In::Exif, 0xA460),
    ("SourceImageNumberOfCompositeImage", In::Exif, 0xA461),
    ("Gamma", In::Exif, 0xA500),
    ("OwnerName", In::Exif, 0xFDE8),
    ("SerialNumber", In::Exif, 0xFDE9),
    ("Lens", In::Exif, 0xFDEA),
    ("GPSVersionID", In::Gps, 0x0000),
    ("GPSAltitude", In::Gps, 0x0006),
    ("GPSTimeStamp", In::Gps, 0x0007),
    ("GPSSatellites", In::Gps, 0x0008),
    ("GPSStatus", In::Gps, 0x0009),
    ("GPSMeasureMode", In::Gps, 0x000A),
    ("GPSDOP", In::Gps, 0x000B),
    ("GPSSpeed", In::Gps, 0x000D),
    ("GPSTrack", In::Gps, 0x000F),
    ("GPSImgDirection", In::Gps, 0x0011),
    ("GPSMapDatum", In::Gps, 0x0012),
    ("GPSDestLatitude", In::Gps, 0x0014),
    ("GPSDestLongitude", In::Gps, 0x0016),
    ("GPSDestBearing", In::Gps, 0x0018),
    ("GPSDestDistance", In::Gps, 0x001A),
    ("GPSProcessingMethod", In::Gps, 0x001B),
    ("GPSAreaInformation", In::Gps, 0x001C),
    ("GPSDateStamp", In::Gps, 0x001D),
    ("GPSDifferential", In::Gps, 0x001E),
    ("GPSHPositioningError", In::Gps, 0x001F),
];

/// GPS numbers that mean nothing without another: which side of the sea, the
/// equator or north they are on, or their unit. That one goes with them.
const WITH: [(u16, u16); 8] = [
    (0x06, 0x05),
    (0x0D, 0x0C),
    (0x0F, 0x0E),
    (0x11, 0x10),
    (0x14, 0x13),
    (0x16, 0x15),
    (0x18, 0x17),
    (0x1A, 0x19),
];

/// A detail to let come along, as a request names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chosen {
    /// `Make`, `iptc:City` or `xmp:Rating`.
    pub name: String,
    of: Of,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Of {
    /// Which of [`KNOWN`].
    Exif(usize),
    /// Which of the texts in [`notes`].
    Iptc(usize),
    /// A property of this name.
    Xmp(String),
}

/// The names the form gives a switch, as a JSON list (`/static/details.json`). XMP
/// has no list: what can be shown whole can come along.
pub fn client_table() -> &'static str {
    static TABLE: LazyLock<String> = LazyLock::new(|| {
        let names = names();
        serde_json::to_string(&names.split(',').collect::<Vec<_>>()).expect("names are text")
    });
    &TABLE
}

fn names() -> String {
    let iptc = notes::text_names().map(|name| format!("iptc:{name}"));
    let all: Vec<String> = KNOWN
        .iter()
        .map(|(name, ..)| (*name).to_owned())
        .chain(iptc)
        .collect();
    all.join(",")
}

/// Most details a request can name: more than a photo has.
const NAMED_MAX: usize = 500;

/// Which details to let come along, as a request names them: `Make,iptc:City`.
/// `None` when one is not known.
pub fn parse(list: &str) -> Option<Vec<Chosen>> {
    let names: Vec<&str> = list
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect();
    if names.len() > NAMED_MAX {
        return None;
    }
    let one = |name: &str| {
        let of = if let Some(name) = name.strip_prefix("iptc:") {
            Of::Iptc(notes::text_named(name)?)
        } else if let Some(name) = name.strip_prefix("xmp:") {
            let plain = |b: u8| b.is_ascii_alphanumeric() || b"_-.".contains(&b);
            ((1..=64).contains(&name.len()) && name.bytes().all(plain))
                .then(|| Of::Xmp(name.to_owned()))?
        } else {
            Of::Exif(KNOWN.iter().position(|(known, ..)| *known == name)?)
        };
        Some(Chosen {
            name: name.to_owned(),
            of,
        })
    };
    names.into_iter().map(one).collect()
}

/// Text that reads as what it is, without the space around it: not too long, and
/// with nothing in it that does not show.
pub fn readable(text: &str) -> Option<&str> {
    let text = text.trim();
    let hides = text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        || views::hidden_counts(text, false).0 > 0;
    (!text.is_empty() && text.len() <= TEXT_MAX && !hides).then_some(text)
}

/// What a photo says of itself, as it was sent: each block whole.
#[derive(Debug, Default)]
pub struct Blocks {
    pub exif: Option<Bytes>,
    /// Without the name of its segment's maker ([`notes::list`]).
    pub iptc: Option<Bytes>,
    pub xmp: Option<Bytes>,
}

/// The details to write into a cleaned image.
#[derive(Debug, Default)]
pub struct Notes {
    pub exif: Vec<Field>,
    pub iptc: Vec<(u8, String)>,
    pub xmp: Vec<Property>,
}

/// The most a JPEG holds in one segment, with room for how each one begins.
const BLOCK_MAX: usize = 65_000;

impl Notes {
    pub fn is_empty(&self) -> bool {
        self.exif.is_empty() && self.iptc.is_empty() && self.xmp.is_empty()
    }

    /// The chosen details of a photo, and the names of those that cannot come along:
    /// not there, or not something the form could show as it is.
    pub fn pick(from: &Blocks, chosen: &[Chosen]) -> (Self, Vec<String>) {
        let mut notes = Self::default();
        let mut missing = Vec::new();
        for one in chosen {
            let found = match &one.of {
                Of::Exif(n) => {
                    let found = from.exif.as_ref().map(|e| pick(e, *n)).unwrap_or_default();
                    notes.take(found, |n| &mut n.exif, |n| write(None, &n.exif).len())
                }
                Of::Iptc(n) => {
                    let found = from.iptc.as_ref().and_then(|l| notes::texts(l, *n));
                    let found = found.unwrap_or_default();
                    notes.take(found, |n| &mut n.iptc, |n| notes::segment(&n.iptc).len())
                }
                Of::Xmp(name) => {
                    let found = from.xmp.as_ref().and_then(|p| notes::property(p, name));
                    let found = found.into_iter().collect();
                    notes.take(found, |n| &mut n.xmp, |n| notes::packet(&n.xmp).len())
                }
            };
            if !found {
                missing.push(one.name.clone());
            }
        }
        (notes, missing)
    }

    /// Adds what was found, unless that is nothing or too much for its block.
    fn take<T>(
        &mut self,
        found: Vec<T>,
        to: impl Fn(&mut Self) -> &mut Vec<T>,
        size: impl Fn(&Self) -> usize,
    ) -> bool {
        if found.is_empty() {
            return false;
        }
        let before = to(self).len();
        to(self).extend(found);
        let fits = size(self) <= BLOCK_MAX;
        if !fits {
            to(self).truncate(before);
        }
        fits
    }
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

    /// The directory that the first one says is elsewhere.
    fn below(&self, pointer: u16) -> Vec<Entry<'a>> {
        let at = self.main().into_iter().find(|e| e.0 == pointer);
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
        // Up to its end, which is as far as anyone was shown it.
        let shown = |bytes: &[u8]| -> Option<String> {
            let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
            readable(std::str::from_utf8(&bytes[..end]).ok()?).map(str::to_owned)
        };
        if matches!(kind, ASCII | UTF8) {
            return Some(Field::text(place, tag, &shown(value)?));
        }
        // Text that says what it is written in, and text as Windows has it.
        if matches!(
            (place, tag),
            (In::Exif, 0x9286) | (In::Gps, 0x1B) | (In::Gps, 0x1C)
        ) {
            let (code, text) = value.split_at_checked(8)?;
            let text = match code {
                b"ASCII\0\0\0" => shown(text)?,
                b"UNICODE\0" => wide(text, self.little)?,
                _ => return None,
            };
            let value = match text.is_ascii() {
                true => [b"ASCII\0\0\0", text.as_bytes()].concat(),
                false => {
                    let wide: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
                    [&b"UNICODE\0"[..], &wide].concat()
                }
            };
            return Some(Field {
                place,
                tag,
                kind: UNDEFINED,
                count: value.len() as u32,
                value,
            });
        }
        if place == In::Main && (0x9C9B..=0x9C9F).contains(&tag) {
            let text = wide(value, true)?;
            let value: Vec<u8> = text
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect();
            return Some(Field {
                place,
                tag,
                kind: BYTE,
                count: value.len() as u32,
                value,
            });
        }
        // Numbers, as many as a detail has, and a few bytes that stand for a word.
        let most = if kind == UNDEFINED { 4 } else { 16 };
        if !(1..=most).contains(&count) {
            return None;
        }
        let (_, word) = unit(kind)?;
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
        BYTE | ASCII | 6 | UNDEFINED | UTF8 => (1, 1),
        SHORT | 8 => (2, 2),
        LONG | 9 | 11 => (4, 4),
        RATIONAL | SRATIONAL => (8, 4),
        12 => (8, 8),
        _ => return None,
    })
}

/// Text of two bytes a letter, up to its end.
fn wide(bytes: &[u8], little: bool) -> Option<String> {
    let units = bytes.chunks_exact(2).map(|b| match little {
        true => u16::from_le_bytes([b[0], b[1]]),
        false => u16::from_be_bytes([b[0], b[1]]),
    });
    let units: Vec<u16> = units.take_while(|&u| u != 0).collect();
    readable(&String::from_utf16(&units).ok()?).map(str::to_owned)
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

/// A detail that `exif` holds, by its place in [`KNOWN`], and what it needs beside
/// it. Empty when it is not there, or cannot be copied.
fn pick(exif: &[u8], which: usize) -> Vec<Field> {
    let (Some(tiff), Some(&(_, place, tag))) = (Tiff::open(exif), KNOWN.get(which)) else {
        return Vec::new();
    };
    let entries = match place {
        In::Main => tiff.main(),
        In::Exif => tiff.below(EXIF_AT),
        In::Gps => tiff.below(GPS_AT),
    };
    let copy = |tag: u16| tiff.copy(place, *entries.iter().find(|e| e.0 == tag)?);
    let Some(field) = copy(tag) else {
        return Vec::new();
    };
    let with = WITH.iter().filter(|_| place == In::Gps);
    let with = with.filter(|(of, _)| *of == tag);
    let with = with.filter_map(|(_, with)| copy(*with));
    std::iter::once(field).chain(with).collect()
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
        if !exif.iter().any(|f| f.tag == 0x9000) {
            exif.push(Field {
                place: In::Exif,
                tag: 0x9000,
                kind: UNDEFINED,
                count: 4,
                value: b"0232".to_vec(),
            });
        }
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

    fn picked(exif: &[u8], list: &str) -> Vec<Field> {
        let blocks = Blocks {
            exif: Some(exif.to_vec().into()),
            ..Blocks::default()
        };
        Notes::pick(&blocks, &parse(list).unwrap()).0.exif
    }

    fn chosen(list: &str) -> Vec<Field> {
        picked(&phone_exif(), list)
    }

    #[test]
    fn only_what_was_chosen_comes_along() {
        let some = write(None, &chosen("Make,ExposureTime"));
        assert!(some.windows(5).any(|w| w == b"Apple"));
        for gone in [&b"iPhone"[..], b"secret", b"lake", b"2026", b"NOTE"] {
            assert!(!some.windows(gone.len()).any(|w| w == gone));
        }
        // It reads back as the same.
        let again = picked(&some, "Make,Model,ExposureTime");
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
        let all = write(orientation(&phone_exif()), &chosen(&names()));
        assert_eq!(orientation(&all), Some(6));
        // Its five, the caption, and the version of the standard.
        assert_eq!(picked(&all, &names()).len(), 7);
        assert_eq!(write(None, &[]).len(), 14);
    }

    #[test]
    fn only_known_details_can_be_named() {
        assert_eq!(parse(""), Some(vec![]));
        assert!(parse("Make, Model").is_some());
        assert!(parse("iptc:City,xmp:CreatorTool").is_some());
        for no in [
            "MakerNote",
            "GPSLatitude",
            "StripOffsets",
            "Make,<x>",
            "iptc:Nothing",
            "xmp:",
            "xmp:a b",
        ] {
            assert_eq!(parse(no), None, "{no}");
        }
    }

    #[test]
    fn a_broken_block_gives_nothing_and_no_panic() {
        let whole = phone_exif();
        for end in 0..whole.len() {
            picked(&whole[..end], &names());
            orientation(&whole[..end]);
        }
        for at in 0..whole.len() {
            let mut odd = whole.clone();
            odd[at] = 0xFF;
            write(orientation(&odd), &picked(&odd, &names()));
        }
    }

    /// Text in its odder forms, and a height that needs its side of the sea.
    #[test]
    fn every_kind_of_value_is_copied() {
        let field = |place, tag, kind, value: &[u8], count| Field {
            place,
            tag,
            kind,
            count,
            value: value.to_vec(),
        };
        let all = [
            field(In::Main, 0x9C9B, BYTE, b"S\0j\0\xF6\0\0\0", 8),
            field(In::Exif, 0x9214, SHORT, &[0, 1, 0, 2, 0, 3, 0, 4], 4),
            field(In::Exif, 0x9286, UNDEFINED, b"UNICODE\0\0S\0j\0\xF6", 14),
            field(In::Gps, 5, BYTE, &[1], 1),
            field(In::Gps, 6, RATIONAL, &[0, 0, 0, 12, 0, 0, 0, 1], 1),
        ];
        let block = write(None, &all);
        let list = "XPTitle,SubjectArea,UserComment,GPSAltitude";
        let mut got = picked(&block, list);
        got.sort_by_key(|f| (f.place != In::Main, f.place == In::Gps, f.tag));
        assert_eq!(got, all);

        // What is not there is named, and so is a comment that hides something.
        let hides = field(In::Exif, 0x9286, UNDEFINED, b"ASCII\0\0\0a\x01b", 11);
        let blocks = Blocks {
            exif: Some(write(None, &[hides])),
            ..Blocks::default()
        };
        let asked = parse("UserComment,Make,iptc:City,xmp:Rating").unwrap();
        let (notes, missing) = Notes::pick(&blocks, &asked);
        assert!(notes.is_empty());
        assert_eq!(missing, ["UserComment", "Make", "iptc:City", "xmp:Rating"]);
    }
}
