//! What a camera wrote into a photo, for the few details its sender chose to let
//! come along.
//!
//! The form lists everything a photo says of itself, and its sender can turn some
//! of it on. The request then names those details and nothing more: their values
//! are copied here from the photo itself, so a request cannot write anything into
//! a file. Only what [`KNOWN`] lists can be named. What the form cannot show in
//! words, such as a camera maker's own notes, it says the size of.
//!
//! What is written is an Exif block made anew (CIPA DC-008, on TIFF 6.0): which
//! way up the picture is, the chosen details, and the place if that was chosen. It
//! has the byte order of the photo's own, so that every value is the same bytes.
//! What programs add beside it is in [`crate::notes`].
//!
//! Left out of the list is what says where the parts of a file are.

use std::sync::LazyLock;

use img_parts::Bytes;

use crate::notes::{self, Property};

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

/// What a camera maker writes for its own programs. It often points into itself by
/// how far into the block something is, so it stays as far in as it was.
const MAKER_NOTE: u16 = 0x927C;
/// The one text with two parts: the photographer's and the editor's.
const COPYRIGHT: u16 = 0x8298;

/// The directory a detail stands in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum In {
    Main,
    Exif,
    Gps,
}

/// The details of an Exif block that can come along, by ExifReader's names for
/// them, which are mostly the standard's.
const KNOWN: [(&str, In, u16); 155] = [
    ("MakerNote", In::Exif, MAKER_NOTE),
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
    /// not there, or too long for the block they go in.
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

/// One detail, its value as it stands in a block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    place: In,
    tag: u16,
    kind: u16,
    count: u32,
    value: Vec<u8>,
    /// Whether its numbers have their low byte first.
    little: bool,
    /// How far into the block it was, where that matters.
    at: Option<usize>,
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
            little: false,
            at: None,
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
            little: false,
            at: None,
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
            little: false,
            at: None,
        }
    }

    /// Its value with its numbers in this byte order.
    fn bytes(&self, little: bool) -> Vec<u8> {
        let word = unit(self.kind).map_or(1, |(_, word)| word);
        if self.little == little || word == 1 {
            return self.value.clone();
        }
        let words = self.value.chunks(word);
        words.flat_map(|w| w.iter().rev().copied()).collect()
    }
}

/// Reads a block's directories, in either byte order.
struct Tiff<'a> {
    bytes: &'a [u8],
    little: bool,
}

/// An entry as it stands.
#[derive(Clone, Copy)]
struct Entry<'a> {
    tag: u16,
    kind: u16,
    count: u32,
    value: &'a [u8],
    /// Where its value is.
    at: usize,
}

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
            Some(Entry {
                tag: self.u16(entry)?,
                kind,
                count,
                value: self.bytes.get(from..from.checked_add(len)?)?,
                at: from,
            })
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
        let at = self.main().into_iter().find(|e| e.tag == pointer);
        at.and_then(|e| self.number(e.value))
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

    /// A value as it is written again. A text goes up to its end, which is as far as
    /// anyone was shown it.
    fn copy(&self, place: In, e: Entry) -> Field {
        let text = matches!(e.kind, ASCII | UTF8) && e.tag != COPYRIGHT;
        let end = e.value.iter().position(|&b| text && b == 0);
        let value = end.map_or(e.value, |end| &e.value[..=end]).to_vec();
        Field {
            place,
            tag: e.tag,
            kind: e.kind,
            count: if text { value.len() as u32 } else { e.count },
            value,
            little: self.little,
            at: (e.tag == MAKER_NOTE).then_some(e.at),
        }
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

/// Which way up the picture is, 2 to 8. `None` for upright, which needs no
/// saying.
pub fn orientation(exif: &[u8]) -> Option<u16> {
    let tiff = Tiff::open(exif)?;
    let found = tiff
        .main()
        .into_iter()
        .find(|e| (e.tag, e.kind, e.count) == (ORIENTATION, SHORT, 1))?;
    let b = found.value.try_into().ok()?;
    let turn = match tiff.little {
        true => u16::from_le_bytes(b),
        false => u16::from_be_bytes(b),
    };
    (2..=8).contains(&turn).then_some(turn)
}

/// A detail that `exif` holds, by its place in [`KNOWN`], and what it needs beside
/// it. Empty when it is not there.
fn pick(exif: &[u8], which: usize) -> Vec<Field> {
    let (Some(tiff), Some(&(_, place, tag))) = (Tiff::open(exif), KNOWN.get(which)) else {
        return Vec::new();
    };
    let entries = match place {
        In::Main => tiff.main(),
        In::Exif => tiff.below(EXIF_AT),
        In::Gps => tiff.below(GPS_AT),
    };
    let copy = |tag: u16| {
        let entry = entries
            .iter()
            .find(|e| e.tag == tag && !e.value.is_empty())?;
        Some(tiff.copy(place, *entry))
    };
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
    // That of the photo's own block, if anything is from there.
    let little = fields.iter().any(|f| f.little);
    let short = |n: u16| match little {
        true => n.to_le_bytes(),
        false => n.to_be_bytes(),
    };
    let long = |n: usize| match little {
        true => (n as u32).to_le_bytes(),
        false => (n as u32).to_be_bytes(),
    };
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
    let own = |place: In, tag: u16, kind: u16, count: u32, value: &[u8]| Field {
        place,
        tag,
        kind,
        count,
        value: value.to_vec(),
        little,
        at: None,
    };
    let (mut main, mut exif, gps) = (of(In::Main), of(In::Exif), of(In::Gps));
    if let Some(turn) = turn {
        main.push(own(In::Main, ORIENTATION, SHORT, 1, &short(turn)));
    }
    if !exif.is_empty() {
        // The version of the standard, without which the directory is not one.
        if !exif.iter().any(|f| f.tag == 0x9000) {
            exif.push(own(In::Exif, 0x9000, UNDEFINED, 4, b"0232"));
        }
        exif.sort_by_key(|f| f.tag);
        main.push(own(In::Main, EXIF_AT, LONG, 1, &[0; 4]));
    }
    if !gps.is_empty() {
        main.push(own(In::Main, GPS_AT, LONG, 1, &[0; 4]));
    }
    main.sort_by_key(|f| f.tag);

    let mut out = if little { *b"II*\0" } else { *b"MM\0*" }.to_vec();
    out.extend([0; 4]);
    // What has its place comes first, with nothing before it, and all else after.
    for f in exif.iter().filter(|f| f.value.len() > 4) {
        if let Some(at) = f.at {
            out.resize(at.max(out.len()), 0);
            out.extend(&f.value);
            out.resize(out.len().next_multiple_of(2), 0);
        }
    }

    // The directories one after the other, each followed by its longer values.
    let apart = |f: &Field| f.value.len() > 4 && f.at.is_none();
    let size = |fields: &[Field]| {
        let long = fields.iter().filter(|f| apart(f));
        let long = long.map(|f| f.value.len().next_multiple_of(2));
        2 + 12 * fields.len() + 4 + long.sum::<usize>()
    };
    let main_at = out.len();
    out[4..8].copy_from_slice(&long(main_at));
    let exif_at = main_at + size(&main);
    let gps_at = exif_at + if exif.is_empty() { 0 } else { size(&exif) };
    for (tag, at) in [(EXIF_AT, exif_at), (GPS_AT, gps_at)] {
        if let Some(f) = main.iter_mut().find(|f| f.tag == tag) {
            f.value = long(at).to_vec();
        }
    }
    for (n, fields) in [main, exif, gps].iter().enumerate() {
        // The first one is always there, also with nothing in it.
        if n > 0 && fields.is_empty() {
            continue;
        }
        let mut next = out.len() + 2 + 12 * fields.len() + 4;
        out.extend(short(fields.len() as u16));
        let mut after = Vec::new();
        for f in fields {
            out.extend(short(f.tag));
            out.extend(short(f.kind));
            out.extend(long(f.count as usize));
            let mut value = f.bytes(little);
            if value.len() <= 4 {
                value.resize(4, 0);
                out.extend(value);
            } else if let Some(at) = f.at {
                out.extend(long(at));
            } else {
                out.extend(long(next));
                value.resize(value.len().next_multiple_of(2), 0);
                next += value.len();
                after.extend(value);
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
        // Exif: 4 entries, its values at exif + 2 + 48 + 4. The note is the last.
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
            entry(MAKER_NOTE, UNDEFINED, 9, u(after + 28)),
            u(0),
            u(1),
            u(250),
            b"2026:12:30 08:00:00\0".to_vec(),
            b"NOTE of 9".to_vec(),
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
        assert_eq!(again[1].bytes(false), [0, 0, 0, 1, 0, 0, 0, 250]);
        assert_eq!(some[..2], *b"II");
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
        // Its six, the caption among them, and the version of the standard.
        assert_eq!(picked(&all, &names()).len(), 8);
        assert_eq!(write(None, &[]).len(), 14);
    }

    /// It points into itself by how far into the block something is.
    #[test]
    fn a_makers_note_stays_where_it_was() {
        let sent = phone_exif();
        let at = |b: &[u8]| b.windows(9).position(|w| w == b"NOTE of 9");
        for list in ["MakerNote", "MakerNote,Make,Model", &names()] {
            let kept = write(Some(6), &chosen(list));
            assert_eq!(at(&kept), at(&sent), "{list}");
            assert_eq!(picked(&kept, "MakerNote"), chosen("MakerNote"));
            assert_eq!(orientation(&kept), Some(6));
        }
        // Too far in for a block that holds nothing else.
        let mut far = b"II*\0\x08\0\0\0\x01\0\x69\x87\x04\0\x01\0\0\0\x1A\0\0\0\0\0\0\0".to_vec();
        far.extend(b"\x01\0\x7C\x92\x07\0\x09\0\0\0\0\0\x01\0\0\0\0\0");
        far.resize(0x10000, 0);
        far.extend(b"NOTE of 9");
        let blocks = Blocks {
            exif: Some(far.into()),
            ..Blocks::default()
        };
        let (notes, missing) = Notes::pick(&blocks, &parse("MakerNote").unwrap());
        assert!(notes.is_empty());
        assert_eq!(missing, ["MakerNote"]);
    }

    #[test]
    fn only_known_details_can_be_named() {
        assert_eq!(parse(""), Some(vec![]));
        assert!(parse("Make, Model").is_some());
        assert!(parse("iptc:City,xmp:CreatorTool").is_some());
        for no in [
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
            little: false,
            at: None,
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

        // With the place, which is always written high byte first here, beside them.
        let mixed = [chosen("ExposureTime"), vec![all[1].clone()]].concat();
        let block = write(None, &mixed);
        let got = picked(&block, "ExposureTime,SubjectArea");
        assert!(
            got.iter()
                .zip(&mixed)
                .all(|(a, b)| a.bytes(false) == b.bytes(false))
        );

        // Also one that hides something, since the form marks that. What is not there
        // is named.
        let hides = field(In::Exif, 0x9286, UNDEFINED, b"ASCII\0\0\0a\x01b", 11);
        let blocks = Blocks {
            exif: Some(write(None, &[hides])),
            ..Blocks::default()
        };
        let asked = parse("UserComment,Make,iptc:City,xmp:Rating").unwrap();
        let (notes, missing) = Notes::pick(&blocks, &asked);
        assert_eq!(notes.exif.len(), 1);
        assert_eq!(missing, ["Make", "iptc:City", "xmp:Rating"]);
    }
}
