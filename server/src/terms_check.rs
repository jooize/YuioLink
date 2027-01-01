//! The terms against the code: what the site keeps, and where the terms say so.
//!
//! Each list here names everything of one sort that the code keeps, and the sentence
//! of the current terms that covers it. The code's side is read from the code itself:
//! the database as the migrations leave it, and the source for the rest. So a new
//! column, cookie or stored key fails a test here until it has a line with a sentence,
//! and a sentence that is no longer in the terms fails too.
//!
//! When one fails, do not only add a line: read the sentence, and ask whether it is
//! still true and says enough. If not, the terms need a new version (`legal.rs`).
//!
//! It cannot tell whether the terms are true in every other way, such as what is done
//! with something that was already kept. So every release also has to say, in
//! docs/TERMS.md, that somebody read them against what it changes.

use crate::{again, config, legal, token, web};
use sqlx::Row;
use std::collections::BTreeSet;

const SHARED: &str = "We keep what you share, when you made the link and when it ends, whether it has \
    been opened if it works once, and a fingerprint of the key your browser deletes it with.";
const FILES: &str = "For a file we keep its size, type and checksum, the name it was given, and the \
    caption, keywords, location and other details you chose to share.";
const SENDER: &str = "We also note whether its sender was invited.";
const INVITED: &str = "If you were invited to share files, we keep who the invite was for, until when \
    it lasts, a fingerprint of the cookie in each browser that accepted it, and which files came with it.";
const COUNTS: &str = "We count how many links are made, shown and opened each day.";
const ADDRESS: &str = "Your network address is used to stop abuse. It is held in memory for that, with \
    the names of links to files you shared without an invite,";
const HISTORY: &str = "Your link history stays in your browser. It is saved there, with how you left the \
    page, only if you turn that on.";
const PIN: &str = "If you pin what you see, a readable copy stays in your browser until you unpin it, or \
    the browser clears it, as Safari does after a week in which you don't use this site.";
const RELOAD: &str = "Reloading the page shows a one-time text or address again for up to ten minutes. \
    For that, your browser tab keeps a locked copy, and we keep the key to it, in memory only.";
const COOKIES: &str = "There are three cookies. One lets you see a one-time link you have revealed, and \
    one shows it again on a reload, both for ten minutes. One remembers that you were invited.";
const ONCE: &str = "What a one-time link held is deleted when it is first shown. A file is deleted ten \
    minutes after that, so that it can be downloaded.";
const WEEK: &str = "Every link stops working within seven days. Then we delete what it held, usually \
    within minutes.";
const BACKUPS: &str = "A backup made each night copies what we keep on disk, except the files \
    themselves, and stays for up to seven more nights.";
/// Kept, and nothing about anyone or about what they shared: a number for a row, or
/// how the site handles it.
const NOTHING: &str = "";

/// Every column of the database.
const DATABASE: &[(&str, &str)] = &[
    ("invites.accept_by", INVITED),
    ("invites.accepted", INVITED),
    ("invites.access_seconds", INVITED),
    ("invites.created_at", INVITED),
    ("invites.devices", INVITED),
    ("invites.id", NOTHING),
    ("invites.label", INVITED),
    ("invites.token_hash", INVITED),
    ("links.arriving_size", FILES),
    ("links.arriving_until", NOTHING),
    ("links.clean_type", FILES),
    ("links.content", SHARED),
    ("links.content_type", FILES),
    ("links.copy_size", FILES),
    ("links.copy_type", FILES),
    ("links.created_at", SHARED),
    ("links.creator_token_hash", SHARED),
    ("links.encrypted", NOTHING),
    ("links.expires_at", SHARED),
    ("links.file_caption", FILES),
    ("links.file_chosen", FILES),
    ("links.file_height", FILES),
    ("links.file_holds", FILES),
    ("links.file_keywords", FILES),
    ("links.file_location", FILES),
    ("links.file_name", FILES),
    ("links.file_sha256", FILES),
    ("links.file_size", FILES),
    ("links.file_state", FILES),
    ("links.file_until", ONCE),
    ("links.file_width", FILES),
    ("links.from_anyone", SENDER),
    ("links.id", NOTHING),
    ("links.invite_id", INVITED),
    ("links.kind", SHARED),
    ("links.max_uses", SHARED),
    ("links.name", SHARED),
    ("links.uses", SHARED),
    ("links.view_size", FILES),
    ("links.view_type", FILES),
    ("links.withdrawn", NOTHING),
    ("links.words", NOTHING),
    ("passes.expires_at", INVITED),
    ("passes.id", NOTHING),
    ("passes.invite_id", INVITED),
    ("passes.token_hash", INVITED),
    ("stats.count", COUNTS),
    ("stats.day", COUNTS),
    ("stats.metric", COUNTS),
];

/// What the server holds while it runs, besides its settings: the fields of
/// [`web::AppState`].
const MEMORY: &[(&str, &str)] = &[
    ("again", RELOAD),
    ("base_url", NOTHING),
    ("files", ADDRESS),
    ("limiter", ADDRESS),
    ("max_ttl_secs", NOTHING),
    ("networks", NOTHING),
    ("occupancy", NOTHING),
    ("pool", NOTHING),
    ("secret", NOTHING),
];

const COOKIE_NAMES: &[(&str, &str)] = &[
    ("yl_again", COOKIES),
    ("yl_pass", COOKIES),
    ("yl_reveal", COOKIES),
];

/// What scripts keep in the browser, without the link's name where one follows.
const BROWSER: &[(&str, &str)] = &[
    ("yuiolink:again", RELOAD),
    ("yuiolink:history", HISTORY),
    ("yuiolink:history:open", HISTORY),
    ("yuiolink:history:persist", HISTORY),
    ("yuiolink:pins", PIN),
    ("yuiolink:window-width", HISTORY),
];

/// Every source file of the server and its pages but this one, and the script of
/// others that reads photos.
fn sources() -> Vec<(String, String)> {
    let top = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut all = Vec::new();
    for dir in ["src", "static"] {
        for entry in std::fs::read_dir(top.join(dir)).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap().to_owned();
            if name != "terms_check.rs" && (name.ends_with(".rs") || name.ends_with(".js")) {
                all.push((name, std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    assert!(all.len() > 20, "the sources are not where they were");
    all
}

/// Every name in the sources that starts with `prefix`.
fn named(prefix: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for (_, source) in sources() {
        for (at, _) in source.match_indices(prefix) {
            let rest = &source[at + prefix.len()..];
            let end = rest.find(|c: char| !(c.is_ascii_lowercase() || "_:-".contains(c)));
            let name = rest[..end.unwrap_or(rest.len())].trim_end_matches([':', '-']);
            if !name.is_empty() {
                names.insert(format!("{prefix}{name}"));
            }
        }
    }
    names
}

/// How often `what` is in the files that end in `end`.
fn times(end: &str, what: &str) -> usize {
    let all = sources();
    let of = all.iter().filter(|(name, _)| name.ends_with(end));
    of.map(|(_, s)| s.matches(what).count()).sum()
}

/// That the code keeps just what `listed` has, and the terms have its sentences.
fn covered(sort: &str, listed: &[(&str, &str)], kept: &BTreeSet<String>) {
    let lines: BTreeSet<String> = listed.iter().map(|(what, _)| (*what).to_owned()).collect();
    let new: Vec<_> = kept.difference(&lines).collect();
    let gone: Vec<_> = lines.difference(kept).collect();
    assert!(
        new.is_empty() && gone.is_empty(),
        "{sort}: the code keeps {new:?}, which has no line in terms_check.rs, and no longer keeps \
         {gone:?}. Do the terms still say what is true? See the top of that file."
    );
    for (what, sentence) in listed {
        says(what, sentence);
    }
}

fn says(what: &str, sentence: &str) {
    assert!(
        legal::head().txt.contains(sentence),
        "{what}: the current terms no longer say \"{sentence}\""
    );
}

#[tokio::test]
async fn the_terms_name_what_the_database_keeps() {
    let state = web::tests::test_state().await;
    let rows = sqlx::query(
        "SELECT t.name || '.' || c.name FROM sqlite_master t, pragma_table_info(t.name) c \
         WHERE t.type = 'table' AND t.name NOT LIKE 'sqlite_%' AND t.name != '_sqlx_migrations'",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    let kept = rows.iter().map(|row| row.get(0)).collect();
    covered("The database", DATABASE, &kept);
}

#[test]
fn the_terms_name_what_the_server_holds() {
    let source = include_str!("web.rs");
    let (_, fields) = source.split_once("pub struct AppState {").unwrap();
    let (fields, _) = fields.split_once("\n}").unwrap();
    let fields = fields.lines().filter_map(|l| l.trim().strip_prefix("pub "));
    let kept = fields.map(|l| l.split(':').next().unwrap().to_owned());
    covered("The server's memory", MEMORY, &kept.collect());
}

#[test]
fn the_terms_name_what_a_browser_keeps() {
    covered("Cookies", COOKIE_NAMES, &named("yl_"));
    covered("The browser's storage", BROWSER, &named("yuiolink:"));
    // Each name above goes through one of these, so another is another name, or a way
    // to keep something that the names do not show.
    for (end, way, known) in [
        (".rs", "SET_COOKIE", 4),
        (".js", "setItem(", 2),
        (".js", "document.cookie", 0),
        (".js", "indexedDB", 0),
        (".js", "serviceWorker", 0),
        (".js", "caches.open", 0),
    ] {
        assert_eq!(
            times(end, way),
            known,
            "{way}: is there something new in it?"
        );
    }
}

#[test]
fn the_times_in_the_terms_are_the_codes() {
    const WEEK_SECS: i64 = 7 * 24 * 60 * 60;
    assert_eq!(config::DEFAULT_MAX_TTL_SECS, WEEK_SECS);
    const { assert!(config::DEFAULT_REAP_SECS <= 120) };
    says("The longest time, and the sweep", WEEK);
    assert_eq!((again::SECS, token::TTL_SECS), (600, 600));
    says("A reload", RELOAD);
    says("The cookies", COOKIES);
    // Of a one-time file too (`db::consume_link`).
    says("A one-time file", ONCE);
    let backup = include_str!("../../deploy/yuiolink-backup.bash");
    let timer = include_str!("../../deploy/yuiolink-backup.timer");
    assert!(backup.contains("\nKEEP=7\n") && timer.contains("\nOnCalendar=*-*-* "));
    says("The backups", BACKUPS);
}

/// The newest line of docs/TERMS.md is about this version and these terms.
#[test]
fn this_release_says_the_terms_were_read() {
    let notes = include_str!("../../docs/TERMS.md");
    let newest = notes.lines().find(|l| l.starts_with("| v")).unwrap();
    let cells: Vec<&str> = newest.split('|').map(str::trim).collect();
    assert_eq!(
        cells[1..3],
        [concat!("v", env!("CARGO_PKG_VERSION")), legal::head().id],
        "read the terms against what this release changes, then say so in docs/TERMS.md"
    );
    assert!(cells[3].len() > 40, "say what was read: {newest}");
}
