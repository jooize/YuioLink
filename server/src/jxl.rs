//! Taking what a camera wrote out of a JPEG XL picture, without decoding it.
//!
//! The picture itself is one stream, its color and which way up it is included.
//! It stands alone, or in a row of boxes (ISO 18181-2), where it is one box or
//! several and the notes about it (Exif, XMP) are others. So the boxes of the
//! picture are copied and no other is: also not `jbrd`, by which the JPEG that
//! a picture was made from can be had back, with what else was in it.
//!
//! What cannot be seen from here is a note inside the stream itself, which has
//! room for names of layers and the like. Nothing known writes such a note.

use std::io::Read;

use crate::heif::{Part, number, parts};

/// How a file of boxes begins: the first box, whole.
const SIGNATURE: &[u8] = b"\0\0\0\x0cJXL \r\n\x87\n";
const FILE_TYPE: &[u8] = b"\0\0\0\x14ftypjxl \0\0\0\0jxl ";
/// How the picture's stream begins.
const STREAM: &[u8] = b"\xff\x0a";
/// Longest a compressed note may become. Small ones can be made to grow without end.
const NOTE_MAX: u64 = 8_000_000;

/// The boxes of a file, or `None` when it is not one of boxes, or ends within one.
fn boxes(sent: &[u8]) -> Option<Vec<Part>> {
    if !sent.starts_with(SIGNATURE) {
        return None;
    }
    let all = parts(sent, 0..sent.len())?;
    (all.get(1)?.kind == *b"ftyp").then_some(all)
}

fn put(out: &mut Vec<u8>, kind: &[u8; 4], body: &[&[u8]]) -> Option<()> {
    let length = 8 + body.iter().map(|b| b.len()).sum::<usize>();
    out.extend(u32::try_from(length).ok()?.to_be_bytes());
    out.extend(kind);
    for part in body {
        out.extend(*part);
    }
    Some(())
}

/// The picture alone. `None` when it is not laid out as expected.
pub fn without_details(sent: &[u8]) -> Option<Vec<u8>> {
    if sent.starts_with(STREAM) {
        return Some(sent.to_vec());
    }
    let mut out = [SIGNATURE, FILE_TYPE].concat();
    let (mut pieces, mut whole) = (0, false);
    for part in boxes(sent)? {
        let body = sent.get(part.body)?;
        let stream = match &part.kind {
            // What a program must be able to do to draw it: one byte.
            b"jxll" if body.len() == 1 && pieces == 0 => {
                put(&mut out, b"jxll", &[body])?;
                continue;
            }
            b"jxlc" if pieces == 0 => {
                whole = true;
                body
            }
            // Numbered from zero, the last one marked.
            b"jxlp" if !whole => {
                let n = number(body, &mut 0, 4)?;
                whole = n >> 31 == 1;
                if n & 0x7fff_ffff != pieces {
                    return None;
                }
                body.get(4..)?
            }
            b"jxll" | b"jxlc" | b"jxlp" => return None,
            _ => continue,
        };
        if pieces == 0 && !stream.starts_with(STREAM) {
            return None;
        }
        pieces += 1;
        put(&mut out, &part.kind, &[body])?;
    }
    whole.then_some(out)
}

/// The first note of a kind, compressed or not.
fn note(sent: &[u8], kind: &[u8; 4]) -> Option<Vec<u8>> {
    boxes(sent)?.into_iter().find_map(|part| {
        let body = sent.get(part.body)?;
        if part.kind == *kind {
            return Some(body.to_vec());
        }
        let small = body.strip_prefix(kind).filter(|_| part.kind == *b"brob")?;
        let mut out = Vec::new();
        brotli_decompressor::Decompressor::new(small, 4096)
            .take(NOTE_MAX + 1)
            .read_to_end(&mut out)
            .ok()?;
        (out.len() as u64 <= NOTE_MAX).then_some(out)
    })
}

/// What a camera wrote into the picture: its Exif block.
pub fn exif(sent: &[u8]) -> Option<Vec<u8>> {
    let out = note(sent, b"Exif")?;
    // It opens with how far in the block begins.
    let skip = usize::try_from(number(&out, &mut 0, 4)?).ok()?;
    out.get(skip.checked_add(4)?..).map(<[u8]>::to_vec)
}

/// What programs wrote into it: its XMP packet.
pub fn xmp(sent: &[u8]) -> Option<Vec<u8>> {
    note(sent, b"xml ")
}

/// The cleaned picture with an Exif block and an XMP packet after it.
pub fn with_details(clean: &[u8], exif: Option<&[u8]>, xmp: Option<&[u8]>) -> Option<Vec<u8>> {
    let mut out = if clean.starts_with(STREAM) {
        let mut out = [SIGNATURE, FILE_TYPE].concat();
        put(&mut out, b"jxlc", &[clean])?;
        out
    } else {
        clean.to_vec()
    };
    if let Some(exif) = exif {
        put(&mut out, b"Exif", &[&[0; 4], exif])?;
    }
    if let Some(xmp) = xmp {
        put(&mut out, b"xml ", &[xmp])?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Made by cjxl 0.13 of photo.jpeg beside it: its notes are compressed, and
    /// it holds what the JPEG can be had back by.
    const PHOTO: &[u8] = include_bytes!("../../tools/gallery/samples/photo.jxl");

    fn kinds(sent: &[u8]) -> Vec<String> {
        let all = boxes(sent).unwrap();
        all.iter()
            .map(|p| String::from_utf8_lossy(&p.kind).into_owned())
            .collect()
    }

    #[test]
    fn only_the_picture_stays() {
        assert_eq!(
            kinds(PHOTO),
            ["JXL ", "ftyp", "jxlp", "jbrd", "brob", "brob", "jxlp"]
        );
        let clean = without_details(PHOTO).unwrap();
        assert_eq!(kinds(&clean), ["JXL ", "ftyp", "jxlp", "jxlp"]);
        assert!(exif(&clean).is_none() && xmp(&clean).is_none());
        assert_eq!(without_details(&clean).as_ref(), Some(&clean));
        let size = imagesize::blob_size(&clean).unwrap();
        assert_eq!((size.width, size.height), (640, 400));
    }

    #[test]
    fn notes_are_read_compressed_or_not_and_written_back() {
        let (exif, xmp) = (exif(PHOTO).unwrap(), xmp(PHOTO).unwrap());
        assert!(exif.starts_with(b"MM\0*") || exif.starts_with(b"II*\0"));
        assert!(String::from_utf8_lossy(&xmp).contains("xmpmeta"));
        let clean = without_details(PHOTO).unwrap();
        // The stream alone gets boxes around it.
        for clean in [clean, b"\xff\x0a stream".to_vec()] {
            let told = with_details(&clean, Some(&exif), Some(&xmp)).unwrap();
            assert_eq!(super::exif(&told), Some(exif.clone()));
            assert_eq!(super::xmp(&told), Some(xmp.clone()));
            assert!(without_details(&told).unwrap().len() < told.len() - exif.len() - xmp.len());
        }
    }

    #[test]
    fn a_stream_alone_is_itself_and_anything_odd_is_refused() {
        let alone = b"\xff\x0a stream".to_vec();
        assert_eq!(without_details(&alone), Some(alone));

        let file = |all: &[(&[u8; 4], &[u8])]| {
            let mut out = [SIGNATURE, FILE_TYPE].concat();
            for (kind, body) in all {
                put(&mut out, kind, &[body]).unwrap();
            }
            without_details(&out)
        };
        let (first, last): (&[u8], &[u8]) = (b"\0\0\0\0\xff\x0aab", b"\x80\0\0\x01cd");
        assert!(file(&[(b"jxlc", b"\xff\x0aab")]).is_some());
        assert!(file(&[(b"jxll", b"\x0a"), (b"jxlp", first), (b"jxlp", last)]).is_some());
        type Boxes<'a> = &'a [(&'a [u8; 4], &'a [u8])];
        let odd: [Boxes; 7] = [
            &[],
            &[(b"jxlc", b"text")],
            &[(b"jxlp", first)],                                   // never ends
            &[(b"jxlp", last), (b"jxlp", first)],                  // the wrong way round
            &[(b"jxlp", first), (b"jxlp", last), (b"jxlp", last)], // goes on
            &[(b"jxlc", b"\xff\x0aab"), (b"jxlc", b"\xff\x0aab")],
            &[(b"jxll", b"a note"), (b"jxlc", b"\xff\x0aab")],
        ];
        for odd in odd {
            assert!(file(odd).is_none(), "{odd:?}");
        }
        for short in [1, 11, 30, PHOTO.len() - 1] {
            assert!(without_details(&PHOTO[..short]).is_none(), "{short}");
        }
    }

    #[test]
    fn a_note_that_grows_without_end_is_left() {
        // 16 MB of zeros, in 14 bytes.
        let mut small = b"xml ".to_vec();
        small.extend(b"\x9f\xff\x23\xf4\xf8\x27\x00\xe2\xb1\x40\x20\x77\x83\x1e");
        let mut out = [SIGNATURE, FILE_TYPE].concat();
        put(&mut out, b"brob", &[&small]).unwrap();
        assert!(xmp(&out).is_none() && without_details(&out).is_none());
    }
}
