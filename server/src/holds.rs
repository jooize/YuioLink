//! What a file holds, told by its first bytes, for the one thing its page can
//! warn of: a program, or a name that says something else.
//!
//! This is no check for harm, and the page says so. It is silent when unsure: a
//! plain text file, or a kind nobody here knows, is said nothing about, and a
//! name is only called wrong when both it and the contents are known.

use infer::MatcherType;

/// The kinds told apart. A PNG named `.jpg` is harmless and common, so a kind is
/// as wide as what a person expects to open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holds {
    Program,
    Picture,
    /// Sound or video: many containers hold either.
    Recording,
    Pdf,
    Document,
    Archive,
    WebPage,
    /// Readable text of any sort. Nothing is warned of by it, since keys, exports
    /// and drawings are text under many names.
    Text,
}

/// What the page says of a file beside the usual.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Warning {
    Program,
    Misnamed,
}

/// Endings a double-click runs, on one system or another. Most hold plain text or
/// an archive, so only the name tells.
const RUN: [&str; 32] = [
    "apk", "app", "appimage", "bat", "cmd", "com", "command", "deb", "dll", "dmg", "exe", "hta",
    "jar", "js", "jse", "lnk", "msi", "msix", "pif", "pkg", "ps1", "reg", "rpm", "run", "scpt",
    "scr", "sh", "vbe", "vbs", "workflow", "wsf", "xpi",
];

impl Holds {
    const ALL: [Holds; 8] = [
        Holds::Program,
        Holds::Picture,
        Holds::Recording,
        Holds::Pdf,
        Holds::Document,
        Holds::Archive,
        Holds::WebPage,
        Holds::Text,
    ];

    /// By a file's first few thousand bytes.
    pub fn sniff(head: &[u8]) -> Option<Self> {
        Self::signed(head).or_else(|| is_text(head).then_some(Holds::Text))
    }

    /// By a signature.
    fn signed(head: &[u8]) -> Option<Self> {
        let found = infer::get(head)?;
        // Some signatures are two letters long, which words can start with too.
        // What they stand for has a zero byte soon after, and text has none.
        let binary = head.contains(&0);
        match (found.matcher_type(), found.mime_type()) {
            (_, "text/x-shellscript") => Some(Holds::Program),
            (_, "text/html") => Some(Holds::WebPage),
            (_, "application/pdf") => Some(Holds::Pdf),
            _ if !binary => None,
            // The library counts certificates and disk images as apps too.
            (
                _,
                "application/vnd.microsoft.portable-executable"
                | "application/x-mach-binary"
                | "application/java"
                | "application/vnd.android.dex",
            ) => Some(Holds::Program),
            (_, "application/x-executable") if head.starts_with(b"\x7FELF") => Some(Holds::Program),
            (MatcherType::Image, _) => Some(Holds::Picture),
            (MatcherType::Audio | MatcherType::Video, _) => Some(Holds::Recording),
            (MatcherType::Doc | MatcherType::Book, _) => Some(Holds::Document),
            (
                _,
                "application/zip"
                | "application/gzip"
                | "application/x-7z-compressed"
                | "application/vnd.rar"
                | "application/x-tar"
                | "application/x-bzip2"
                | "application/x-xz"
                | "application/zstd",
            ) => Some(Holds::Archive),
            _ => None,
        }
    }

    /// What a name's ending says, for endings everyone knows.
    fn said(end: &str) -> Option<Self> {
        Some(match end {
            _ if RUN.contains(&end) => Holds::Program,
            "jpg" | "jpeg" | "png" | "gif" | "webp" | "avif" | "heic" | "heif" | "jxl" | "tif"
            | "tiff" | "bmp" => Holds::Picture,
            "mp3" | "m4a" | "aac" | "wav" | "flac" | "ogg" | "opus" | "aiff" | "mp4" | "m4v"
            | "mov" | "avi" | "mkv" | "webm" => Holds::Recording,
            "pdf" => Holds::Pdf,
            "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "ods" | "odp" | "epub"
            | "pages" | "numbers" | "key" => Holds::Document,
            "zip" | "gz" | "tgz" | "7z" | "rar" | "tar" | "bz2" | "xz" | "zst" => Holds::Archive,
            "htm" | "html" => Holds::WebPage,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Holds::Program => "program",
            Holds::Picture => "picture",
            Holds::Recording => "recording",
            Holds::Pdf => "pdf",
            Holds::Document => "document",
            Holds::Archive => "archive",
            Holds::WebPage => "web_page",
            Holds::Text => "text",
        }
    }

    /// Back from the stored column, which only ever holds one of these.
    pub fn from_stored(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|h| h.as_str() == s)
    }

    /// As a sentence has it.
    pub fn words(self) -> &'static str {
        match self {
            Holds::Program => "a program",
            Holds::Picture => "an image",
            Holds::Recording => "sound or video",
            Holds::Pdf => "a PDF",
            Holds::Document => "a document",
            Holds::Archive => "an archive",
            Holds::WebPage => "a web page",
            Holds::Text => "text",
        }
    }
}

/// Whether it all reads as UTF-8, but for a character cut off at the end, with
/// none of the control characters that text does not hold.
fn is_text(head: &[u8]) -> bool {
    let whole = match std::str::from_utf8(head) {
        Ok(_) => head.len(),
        Err(e) if e.error_len().is_none() => e.valid_up_to(),
        Err(_) => return false,
    };
    let text = &head[..whole];
    !text.is_empty()
        && !text
            .iter()
            .any(|b| matches!(b, 0..=8 | 14..=26 | 28..=31 | 127))
}

/// What to warn of in a file called `name` that holds `holds`, if anything.
pub fn warning(name: &str, holds: Option<Holds>) -> Option<Warning> {
    let said = crate::files::extension(name).and_then(|end| Holds::said(&end.to_ascii_lowercase()));
    match (said, holds) {
        // These hold nothing to run, whatever they are called.
        (Some(Holds::Program), Some(Holds::Picture | Holds::Recording | Holds::Pdf)) => {
            Some(Warning::Misnamed)
        }
        (Some(Holds::Program), _) => Some(Warning::Program),
        (None, Some(Holds::Program)) => Some(Warning::Program),
        (Some(said), Some(holds)) if said != holds && holds != Holds::Text => {
            // Office files are archives inside, and spreadsheets are often
            // exported as a web page or an archive under an office name.
            let usual = matches!(
                (said, holds),
                (Holds::Document, Holds::Archive | Holds::WebPage)
                    | (Holds::Archive, Holds::Document)
            );
            (!usual).then_some(Warning::Misnamed)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &[u8] = b"MZ\x90\0\x03\0\0\0\x04\0\0\0\xFF\xFF\0\0";
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\x0DIHDR";
    const ZIP: &[u8] = b"PK\x03\x04\x14\0\0\0\x08\0";

    #[test]
    fn contents_are_told_by_their_bytes() {
        let elf = [b"\x7FELF\x02\x01\x01".as_slice(), &[0; 60]].concat();
        for (head, holds) in [
            (EXE, Some(Holds::Program)),
            (&elf, Some(Holds::Program)),
            (b"\xCF\xFA\xED\xFE\x07\0\0\x01", Some(Holds::Program)),
            (b"#!/bin/sh\nrm -r x\n", Some(Holds::Program)),
            (PNG, Some(Holds::Picture)),
            (ZIP, Some(Holds::Archive)),
            (b"%PDF-1.7 and so on", Some(Holds::Pdf)),
            (b"<!DOCTYPE html><p>", Some(Holds::WebPage)),
            // Words that start like a program, a picture, a library's bytecode
            // and a song.
            (b"MZ is where the header starts", Some(Holds::Text)),
            (b"BMW, or a bus", Some(Holds::Text)),
            (b"BC is a province", Some(Holds::Text)),
            (b"ID3 tags, explained", Some(Holds::Text)),
            (b"-----BEGIN CERTIFICATE-----\n", Some(Holds::Text)),
            (b"cut inside a letter \xC3", Some(Holds::Text)),
            (b"\x01\x02 no text", None),
            (b"latin \xE5 one", None),
            (b"", None),
        ] {
            assert_eq!(Holds::sniff(head), holds, "{}", head.escape_ascii());
        }
        for h in Holds::ALL {
            assert_eq!(Holds::from_stored(h.as_str()), Some(h));
        }
    }

    #[test]
    fn a_warning_needs_both_the_name_and_the_contents() {
        use Warning::{Misnamed, Program};
        for (name, holds, said) in [
            ("setup.exe", Some(Holds::Program), Some(Program)),
            ("Setup.EXE", None, Some(Program)),
            ("photo.jpg.scr", None, Some(Program)),
            ("tool", Some(Holds::Program), Some(Program)),
            ("invoice.pdf", Some(Holds::Program), Some(Misnamed)),
            ("photo.jpg", Some(Holds::Pdf), Some(Misnamed)),
            ("invoice.pdf", Some(Holds::WebPage), Some(Misnamed)),
            ("photo.app", Some(Holds::Picture), Some(Misnamed)),
            // Nothing to say.
            ("invoice.pdf", Some(Holds::Pdf), None),
            ("invoice.pdf", None, None),
            ("plan.docx", Some(Holds::Archive), None),
            ("sales.xls", Some(Holds::WebPage), None),
            ("book.zip", Some(Holds::Document), None),
            ("notes.txt", None, None),
            ("server.key", Some(Holds::Text), None),
            ("drawing.sketch", Some(Holds::Archive), None),
        ] {
            assert_eq!(warning(name, holds), said, "{name} {holds:?}");
        }
    }
}
