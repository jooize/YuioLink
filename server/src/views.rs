//! HTML views, rendered with maud (escaped by default).
//!
//! The markup leans on semantic elements — `header`/`main`/`footer`, `fieldset`/
//! `legend` for the radio groups, `output` for created links, `code`/`pre` for
//! machine text — and reserves classes for genuinely styled components.

use std::time::{SystemTime, UNIX_EPOCH};

use maud::{DOCTYPE, Markup, PreEscaped, html};
use unicode_segmentation::UnicodeSegmentation;

use crate::emoji;
use crate::files::{self, Fidelity, Image};
use crate::holds::Warning;
use crate::joining;
use crate::phone;
use crate::uploads::FileInfo;
use crate::urlview::{self, Hazard, IdnWarning, Piece, Role, Tier, UriView};
use crate::variation;

/// The crate version, shown in the footer beside the GitHub link.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The date the footer shows beside the version, as `YYYY-MM-DD`. A constant
/// rather than a build timestamp on purpose: builds stay reproducible, and a
/// visitor wants to know when the site last changed, not when this binary was
/// compiled. Bump it alongside the workspace version.
const RELEASE_DATE: &str = "2027-01-01";

/// A static asset's URL, stamped with the release it belongs to and a
/// fingerprint of the embedded assets.
///
/// The stamp is what lets the handlers answer `immutable` with a year of
/// `max-age`: a deploy changes the query, which is a new cache key, so a client
/// picks up new CSS without ever revalidating the old. Unversioned URLs and a
/// long `max-age` are the combination that strands a stale stylesheet — and so
/// was the version alone: iterative deploys at one version served the old CSS
/// until a forced reload. The fingerprint changes when the bytes do, which is
/// the actual question a cache key answers.
fn asset_url(path: &str) -> String {
    format!("{path}?v={VERSION}-{stamp}", stamp = asset_stamp())
}

/// An FNV-1a fingerprint over every embedded static asset, computed once per
/// process. Not cryptographic — it only has to change when the bytes do. One
/// combined stamp for all of them keeps every page's references in step;
/// the files are small enough that over-busting the others costs nothing.
fn asset_stamp() -> &'static str {
    static STAMP: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    STAMP.get_or_init(|| {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for file in [
            include_str!("../static/app.css"),
            include_str!("../static/app.js"),
            include_str!("../static/text.js"),
            include_str!("../static/preview.js"),
            include_str!("../static/photo.js"),
            include_str!("../static/arriving.js"),
            include_str!("../static/again.js"),
            crate::variation::client_table(),
            crate::joining::client_table(),
            crate::details::client_table(),
        ] {
            for byte in file.bytes() {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        format!("{hash:016x}")
    })
}

/// The inline head script: everything that has to be true before the first paint.
///
/// It marks the document as scripted, so the stylesheet can draw the JS-on state
/// directly instead of app.js rearranging the page after the fact — folding the
/// exact-expiry field away from script was once the site's largest layout shift,
/// and as a CSS rule it costs nothing.
///
/// It then does the same for saved history. Those rows come from `localStorage`,
/// which the server cannot see, so the page grows the moment app.js renders them.
/// Reading the count here (and the open/closed choice with it) lets the CSS
/// reserve the rows' height at first paint; app.js fills the space it finds. Live
/// rows are taller than tombstones, so they are counted apart, and so are the
/// pixels shown Text is known to add (its line breaks up to ten, a cut row's
/// note; app.js's `knownExtraPx`, whose rules this repeats).
///
/// Last, a window width dragged wider on the front page (saved, like the rest,
/// only while Local History is on) goes on the root before the window is drawn,
/// so the page never lays out at the default width first.
///
/// What is pinned (again.js) stands in the same list, saved history or not, and is
/// counted as covered rows, which is how it starts.
///
/// The keys and the shape are app.js's (`HISTORY_KEY` and friends); this is the
/// one other place that knows them, so they move together. A miscount is a
/// smaller shift, never a broken page: everything is inside one `try`, and app.js
/// rewrites `--history-rows` with the real number as soon as it renders.
const PRE_PAINT_JS: &str = "\
document.documentElement.classList.add('js');\
try{var d=document.documentElement,o=localStorage.getItem('yuiolink:history:persist')==='1';\
var p=Object.keys(JSON.parse(localStorage.getItem('yuiolink:pins')||'{}')).length;if(o||p){\
var w=o?Number(localStorage.getItem('yuiolink:window-width')):0;\
if(w>480)d.style.setProperty('--window-width-user',Math.min(720,Math.round(w))+'px');\
var s=JSON.parse(o&&localStorage.getItem('yuiolink:history')||'[]');\
var n=Array.isArray(s)?s.filter(function(e){return e&&e.tombstone!=='cleared'}).length:0;\
var c=Array.isArray(s)?s.filter(function(e){return e&&e.tombstone!=='cleared'&&!e.tombstone}).length:0;\
var x=0;if(Array.isArray(s))s.forEach(function(e){\
if(e&&!e.tombstone&&e.kind==='text'&&typeof e.snippet==='string'&&!(e.expires&&new Date(e.expires)<=Date.now())\
&&!(e.cover!=null?e.cover:(e.secret||e.uses===1))){var k=e.snippet.split('\\n').length,m=Math.min(10,k);\
x+=(m-1)*19+(k>10?23:0)}});\
n+=p;c+=p;if(n){d.classList.add('has-history');\
d.style.setProperty('--history-rows',n);d.style.setProperty('--history-live',c);d.style.setProperty('--history-extra',x);\
if(o&&localStorage.getItem('yuiolink:history:open')==='0')d.classList.add('history-collapsed')}}}catch(e){}";

/// A `<script src>` for one of our own files, carrying this response's CSP nonce.
///
/// Every script tag on the site goes through here or through [`document_shell`]:
/// the policy allows script by nonce alone, so a tag written without one is a tag
/// that does not run.
fn script_tag(path: &str) -> Markup {
    html! { script src=(asset_url(path)) nonce=(crate::security::nonce().as_ref()) {} }
}

/// The shared page shell: head, the main bubble (`.app-window`), and the masthead.
///
/// `below` is what stands under the main bubble on the sheet, as bubbles of its
/// own; only the front page has any (its history). The page is then marked
/// `front`, the one whose column follows the width its window was dragged to.
///
/// Every page passes its own `<title>` — there is no bare "YuioLink" fallback,
/// because a tab or a history entry that says only the site name is the one place
/// the visitor cannot tell two of them apart. The masthead `<h1>` is plain text,
/// not a home link: clicking it on the create page would discard whatever the
/// user had typed, so it is no longer a navigation target.
fn document_shell(
    title: &str,
    head_extra: Markup,
    masthead: bool,
    centered: bool,
    body: Markup,
    below: Option<Markup>,
    scripts: Markup,
) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover";
                meta name="color-scheme" content="light dark";
                title { (title) }
                // The pre-paint marker (see `PRE_PAINT_JS`). Inline and in the
                // head on purpose: it must run before first paint, and being part
                // of this response it cannot fail on its own. If app.js itself
                // never arrives the slider still posts natively — only the typed
                // exact value is out of reach.
                script nonce=(crate::security::nonce().as_ref()) { (PreEscaped(PRE_PAINT_JS)) }
                link rel="stylesheet" href=(asset_url("/static/app.css"));
                (head_extra)
            }
            body {
                main.stack.front[below.is_some()] {
                    div.app-window {
                        // One wrapper around everything the bubble shows, so a phone
                        // can center its content with a single auto margin.
                        div.sheet-body.centered[centered] {
                            @if masthead {
                                header {
                                    // Two-tone wordmark, matching the share card: the accent
                                    // lives inside the name rather than in a separate mark.
                                    h1 { "Yuio" span.wm-link { "Link" } }
                                }
                            }
                            (body)
                        }
                    }
                    @if let Some(below) = below { (below) }
                }
                (scripts)
            }
        }
    }
}

pub(crate) fn document_full(
    title: &str,
    head_extra: Markup,
    body: Markup,
    scripts: Markup,
) -> Markup {
    document_shell(title, head_extra, true, false, body, None, scripts)
}

/// A short page that gets the wordmark but is allowed to float to the middle of a
/// phone sheet: the tombstones and errors, which are a line or two of text.
pub(crate) fn document_short(title: &str, body: Markup, scripts: Markup) -> Markup {
    document_shell(title, html! {}, true, true, body, None, scripts)
}

/// A page about one link. It carries its own heading (`link_heading`) instead of
/// the wordmark, and centers on a phone.
fn document_link(title: &str, head_extra: Markup, body: Markup, scripts: Markup) -> Markup {
    // First, since it copies what a later script changes. It is on all of them
    // because a name is used again, and an older link's may have been pinned.
    let scripts = html! { (script_tag("/static/again.js")) (scripts) };
    document_shell(title, head_extra, false, true, body, None, scripts)
}

/// The link name — the last path segment, minus any `#fragment` — shown as the hero.
fn link_name(url: &str) -> &str {
    url.split('#')
        .next()
        .unwrap_or(url)
        .rsplit('/')
        .next()
        .unwrap_or(url)
}

/// Split a shoutkey name into its alternating-case words: `runnyDUSK` -> `runny`,
/// `DUSK`. A boundary is any adjacent pair of ASCII letters whose case differs;
/// hyphens (the lone `yo-yo`) stay within their word.
fn name_words(name: &str) -> Vec<&str> {
    let b = name.as_bytes();
    let mut words = Vec::new();
    let mut start = 0;
    for i in 1..b.len() {
        let (p, c) = (b[i - 1], b[i]);
        if (p.is_ascii_lowercase() && c.is_ascii_uppercase())
            || (p.is_ascii_uppercase() && c.is_ascii_lowercase())
        {
            words.push(&name[start..i]);
            start = i;
        }
    }
    if start < b.len() {
        words.push(&name[start..]);
    }
    words
}

/// Render a shoutkey name with each word in an alternating color, so a multi-word
/// name reads as separate words (`braveOTTER`), grouped into two halves (`.nwg`).
/// Mirrors the client's `nameSpans`.
///
/// The halves are the only places a hero name may break, so a name too wide for
/// its line wraps between whole words — and a four-word name wraps two-and-two
/// instead of shedding its last word onto a line of its own. An odd count leans
/// the extra word onto the first line (`2 + 1`), which is where the eye starts.
fn highlight_name(name: &str) -> Markup {
    let words = name_words(name);
    let split = words.len().div_ceil(2);
    html! {
        @for (half, group) in [&words[..split], &words[split..]].into_iter().enumerate() {
            @if !group.is_empty() {
                span.nwg {
                    @for (i, word) in group.iter().enumerate() {
                        span class=(format!("nw nw-{}", (split * half + i) % 2)) { (word) }
                    }
                }
            }
        }
    }
}

/// The result panel's hero: the name's words in lowercase, in two blues that no
/// neighbors share, on one line or, from three words, on two. Mirrors app.js's `heroName`.
///
/// Lowercase because the capitals are only there to mark word boundaries in the
/// URL, where nothing else can; here the color and the gap do that, and names
/// are case-insensitive, so the hero reads as words rather than a code. The URL
/// under it keeps its capitals, since that is the text that gets pasted.
fn hero_name(name: &str) -> Markup {
    let words = name_words(name);
    // Up to two words stand on one line, more in two columns. Monospace advance
    // ~0.6em a letter, 0.4em a gap (see `.result-word`).
    let column = |n: usize| {
        let lengths = words.iter().skip(n).step_by(2).map(|w| w.len());
        lengths.max().unwrap_or_default()
    };
    let width = fit_bucket((column(0) + column(1)) * 6 + if words.len() > 1 { 4 } else { 0 } + 2);
    html! {
        code.result-word #link-word.many[words.len() > 2] data-w=(width) {
            @for (i, word) in words.iter().enumerate() {
                span class=(format!("nw nw-{}", i % 2)) { (word.to_lowercase()) }
            }
        }
    }
}

/// The width of a one-line text in half-em steps, from its width in tenths of
/// an em, rounded up. The stylesheet turns it into a font size that fits the
/// line (`[data-w]` in app.css): the CSP allows no inline style, so the size
/// travels as one of a fixed set of values instead. Capped at the largest the
/// stylesheet knows. Mirrors app.js's `fitBucket`.
fn fit_bucket(tenths: usize) -> usize {
    tenths.div_ceil(5).min(60)
}

/// The `<title>` for a page about one link: `YuioLink Redirect: line`.
///
/// Brand first, like every other page here, then the kind, then the name — so a
/// tab or a history entry says what the thing is before it says which one.
///
/// A **public** link also names its destination. Nothing about a public link is
/// secret (its name is one word from a list anyone can walk), and the domain is
/// already on the page, so the tab may as well be useful. A **secret** or
/// **one-time** name stops at the name: those are held by people who chose an
/// unguessable link, and a destination in a tab strip or a history entry outlives
/// the glance it was meant for.
fn link_title(kind: &str, name: &str, destination: Option<&str>) -> String {
    let public = name_words(name).len() < yuiolink_core::LIMITED_WORDS;
    match destination.filter(|_| public) {
        Some(domain) => format!("YuioLink {kind}: {name} → {domain}"),
        None => format!("YuioLink {kind}: {name}"),
    }
}

/// The down arrow between a preview's source line and its destination. An
/// inline SVG rather than a U+2193 character: the text glyph comes from the
/// OS UI font, so it is wide and substantial under SF Pro but thin and small
/// under Segoe UI, and the preview should look the same everywhere. The
/// geometry matches SF Pro's arrow — a stem into a 45-degree, round-capped
/// head — and inherits `currentColor` so the accent color still applies.
fn pv_arrow() -> Markup {
    html! {
        span.pv-arrow aria-hidden="true" {
            svg width="16" height="18" viewBox="0 0 16 18" fill="none" {
                path d="M8 1.5v15M2.25 10.75 8 16.5l5.75-5.75"
                    stroke="currentColor"
                    stroke-width="2.2"
                    stroke-linecap="round"
                    stroke-linejoin="round" {}
            }
        }
    }
}

/// The top-left way out to the site root: a circular glass chip in the
/// window's corner, mirroring the keyboard-help "?" chip on the right. It
/// holds a diagonal up-left arrow, not a back chevron, on purpose: many of
/// these pages are entered cold (a shared link, a bookmark), where "back"
/// would promise a return to a page the visitor has never seen — the arrow
/// points out and up to the root instead, and reads fine either way. The
/// wording lives on as the tooltip and accessible name.
pub(crate) fn home_chip(href: &str, label: &str) -> Markup {
    html! {
        a.home-chip href=(href) aria-label=(label) title=(label) {
            svg width="12" height="12" viewBox="0 0 13 13" fill="none" aria-hidden="true" {
                path d="M10.5 10.5 2.5 2.5M9 2.5H2.5V9"
                    stroke="currentColor"
                    stroke-width="1.8"
                    stroke-linecap="round"
                    stroke-linejoin="round" {}
            }
        }
    }
}

/// The "this link leaves YuioLink" mark: a box with an arrow leaving its top-right
/// corner, the convention every OS and browser already uses for it. An inline SVG
/// rather than U+2197 or U+29C9, so it has one shape everywhere and takes the link's
/// own color; `aria-hidden` because the destination is already in the link text.
pub(crate) fn external_mark() -> Markup {
    html! {
        svg.ext-mark width="10" height="10" viewBox="0 0 12 12" fill="none" aria-hidden="true" {
            // The box, open at the corner the arrow leaves through.
            path d="M7 1.5H10.5V5M10.5 1.5 6.75 5.25M9 7v3.5H1.5V3H5"
                stroke="currentColor"
                stroke-width="1.4"
                stroke-linecap="round"
                stroke-linejoin="round" {}
        }
    }
}

/// The display host (no scheme, no trailing slash) of the public base URL, e.g.
/// `https://yuio.link/` -> `yuio.link`. Used for the interstitial source line.
pub fn host_from_base(base_url: &str) -> &str {
    base_url
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/')
}

// --------------------------------------------------------------------------
// Time helpers (SQLite stores UTC "YYYY-MM-DD HH:MM:SS")
// --------------------------------------------------------------------------

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Parse SQLite's `datetime()` form ("YYYY-MM-DD HH:MM:SS", always UTC) to a Unix
/// timestamp. Uses Howard Hinnant's days-from-civil algorithm (proleptic
/// Gregorian) so it needs no date library.
fn parse_sqlite_utc(s: &str) -> Option<i64> {
    let (date, time) = s.trim().split_once(' ')?;
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    let mut t = time.split(':');
    let hour: i64 = t.next()?.parse().ok()?;
    let min: i64 = t.next()?.parse().ok()?;
    let sec: i64 = t.next().unwrap_or("0").parse().ok()?;

    let y = if month <= 2 { year - 1 } else { year };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400; // [0, 399]
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    let days = era * 146097 + doe - 719468; // since 1970-01-01
    Some(days * 86400 + hour * 3600 + min * 60 + sec)
}

/// Seconds from now until `expires_at` (negative if already past).
pub fn seconds_until(expires_at: &str) -> i64 {
    parse_sqlite_utc(expires_at)
        .map(|e| e - now_unix())
        .unwrap_or(0)
}

/// A coarse, friendly relative expiry like `7 days`, `5 hours`, `48 min`. The
/// view prepends "Expires in " / "frees up in ". Never shows seconds.
///
/// **Days round to the nearest**; minutes and hours still floor. Flooring days
/// made a seven-day link read "Expires in 6 days" from the moment it existed,
/// which reads as a mistake even though it is true, so a day-scale figure holds
/// the number that was asked for through the first half of the day and then
/// steps down. Minutes and hours keep flooring on purpose: near the end, saying
/// more time remains than there is would be the harmful direction of wrong.
/// (This is the server-rendered coarse line only — the live JS countdown in
/// `app.js` has its own set-value-grace scheme and is not touched by this.)
pub fn humanize_expires_in(expires_at: &str) -> String {
    let secs = seconds_until(expires_at).max(0);
    if secs < 60 {
        "less than a minute".to_string()
    } else if secs < 3600 {
        format!("{} min", secs / 60)
    } else if secs < 86400 {
        let n = secs / 3600;
        format!("{n} hour{}", if n == 1 { "" } else { "s" })
    } else {
        // Halves up: 6 d 12 h reads "7 days", 6 d 11 h reads "6 days".
        let n = (secs + 86400 / 2) / 86400;
        format!("{n} day{}", if n == 1 { "" } else { "s" })
    }
}

/// An absolute date for share-card / OG copy, e.g. `Jun 29, 2026`.
pub fn format_card_date(expires_at: &str) -> String {
    let date = expires_at.split([' ', 'T']).next().unwrap_or(expires_at);
    let mut p = date.split('-');
    let year = p.next();
    let month = p.next().and_then(|m| m.parse::<usize>().ok());
    let day = p.next().and_then(|d| d.parse::<u32>().ok());
    match (year, month, day) {
        (Some(y), Some(m), Some(d)) if (1..=12).contains(&m) => {
            const MON: [&str; 12] = [
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ];
            format!("{} {}, {}", MON[m - 1], d, y)
        }
        _ => date.to_string(),
    }
}

/// When a link ends, for a page that cannot count down: `Jan 1, 19:26 UTC`.
fn until_utc(expires_at: &str) -> String {
    let date = format_card_date(expires_at);
    let day = date.split(", ").next().unwrap_or(&date);
    match format_card_time(expires_at) {
        Some(time) => format!("{day}, {time}"),
        None => day.to_owned(),
    }
}

/// The footer's release date, short enough for one line on a phone: the day in
/// the year it falls in (`Nov 27`), the month once that year is over (`Nov 2026`).
fn format_release_date(date: &str, this_year: i64) -> String {
    let full = format_card_date(date);
    let Some((day, year)) = full.split_once(", ") else {
        return full;
    };
    if year.parse() == Ok(this_year) {
        return day.to_string();
    }
    let month = day.split(' ').next().unwrap_or(day);
    format!("{month} {year}")
}

/// The UTC calendar year of a Unix timestamp: the year half of Howard Hinnant's
/// civil-from-days, the inverse of [`parse_sqlite_utc`].
fn year_of_unix(secs: i64) -> i64 {
    let days = secs.div_euclid(86400) + 719468;
    let era = days.div_euclid(146097);
    let doe = days.rem_euclid(146097); // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365], from March 1
    // January and February belong to the next civil year.
    yoe + era * 400 + i64::from(doy >= 306)
}

/// The clock part of a stored expiry, e.g. `14:30 UTC`. `expires_at` comes from
/// SQLite's `datetime('now', ...)`, which is always UTC, so the zone is a
/// constant rather than something to derive. `None` when the value carries no
/// usable time, leaving the caller to fall back to the date alone.
///
/// A card is the one place a link's expiry is read cold, hours or days after it
/// was shared and possibly out of a crawler's cache, so it states an absolute
/// instant — "in 3 hours" would be a lie the moment the card is cached. The
/// minute matters: a TTL can be as short as an hour, and a bare date would say
/// nothing at all about those.
pub fn format_card_time(expires_at: &str) -> Option<String> {
    let time = expires_at.split([' ', 'T']).nth(1)?;
    let mut p = time.split(':');
    let (h, m) = (p.next()?, p.next()?);
    let two_digits = |s: &str| s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit());
    (two_digits(h) && two_digits(m)).then(|| format!("{h}:{m} UTC"))
}

/// Humanize a TTL ceiling for display, e.g. 604800 -> "7 days". Also used by
/// `web::check_ttl` to phrase the out-of-range error in days/hours, not seconds.
pub fn humanize_duration(secs: i64) -> String {
    let (n, unit) = if secs % 86400 == 0 {
        (secs / 86400, "day")
    } else if secs % 3600 == 0 {
        (secs / 3600, "hour")
    } else {
        (secs / 60, "minute")
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

// --------------------------------------------------------------------------
// Landing + created-link result
// --------------------------------------------------------------------------

/// What a new link holds, for the history row app.js records from the result
/// page: the opening of it, and the size of the whole, so a covered row can say
/// how much is under it (numbers only).
#[derive(Clone, Copy)]
struct Snippet<'a> {
    text: &'a str,
    chars: usize,
    lines: usize,
    /// The row's display tree ([`url_display`], [`text_display`]) as JSON.
    display: Option<&'a str>,
    /// The cast entries a Text row's marks open ([`text_display`]) as JSON.
    cast: Option<&'a str>,
    /// What was shared, when it was a file; `text` is then its name.
    file: Option<&'a FileInfo>,
}

/// A link just made, as the panel shows it. `None` is the empty panel the front
/// page carries for app.js to fill.
struct Made<'a> {
    url: &'a str,
    /// "Redirect", "Text", "File" or "Image".
    kind: &'a str,
    /// `public`, `secret` or `once`: the link's type, as the form posts it.
    link_type: &'static str,
    expires_at: &'a str,
    note: Option<&'a str>,
    snippet: Snippet<'a>,
}

/// What each type means for a link, under the composer and under the made link.
fn type_says(link_type: &str) -> &'static str {
    match link_type {
        "secret" => "Four-word link, practically impossible to guess.",
        "once" => "Unguessable link, deleted after one use.",
        _ => "Short link, easy to say. Anyone can find it.",
    }
}

fn type_label(link_type: &str) -> &'static str {
    match link_type {
        "secret" => "Secret",
        "once" => "One-Time",
        _ => "Public",
    }
}

/// The mark of a type, as the composer's menu has it (app.js `globeIcon`, `lockIcon`
/// and `flameIcon`): for the radios that stand in for the menu without script.
fn type_icon(link_type: &str) -> Markup {
    let (view, mark) = match link_type {
        "secret" => (
            "0 0 14 14",
            html! {
                rect x="3" y="6.2" width="8" height="5.8" rx="1.4" {}
                path d="M4.9 6.2V4.6a2.1 2.1 0 0 1 4.2 0v1.6" {}
            },
        ),
        "once" => (
            "0 0 14 14",
            html! {
                path fill="currentColor" stroke="none" d="M7.2 1c.5 2.6 3.8 4 3.8 7.6A4 4 0 0 1 3 8.6c0-2 1.2-3.3 2.2-4 0 1.4.5 2.5 1.5 3C6.4 5.4 6.8 3.2 7.2 1Z" {}
            },
        ),
        _ => (
            "0 0 16 16",
            html! {
                circle cx="8" cy="8" r="6.2" {}
                path d="M1.9 8h12.2M8 1.8c1.8 1.7 2.7 3.8 2.7 6.2S9.8 12.5 8 14.2C6.2 12.5 5.3 10.4 5.3 8S6.2 3.5 8 1.8Z" {}
            },
        ),
    };
    html! {
        svg viewBox=(view) fill="none" stroke="currentColor" stroke-width="1.5"
            stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" { (mark) }
    }
}

/// The mark of what a link holds, 26 pixels: app.js `kindIcon` draws the same.
fn kind_icon(kind: &str) -> Markup {
    match kind {
        "Redirect" => html! {
            svg width="26" height="26" viewBox="0 0 14 14" fill="none" aria-hidden="true" {
                path d="M2 7h9.6M7.6 3l4 4-4 4" stroke="currentColor" stroke-width="1.7"
                    stroke-linecap="round" stroke-linejoin="round" {}
            }
        },
        "Text" => html! {
            svg width="26" height="26" viewBox="0 0 14 14" fill="currentColor" aria-hidden="true" {
                path d="M2 8.6C2 6 3.3 4.2 5.6 3.3l.5.9C4.8 4.9 4.1 5.9 4 7h1.2c.8 0 1.4.6 1.4 1.4v1.8c0 .8-.6 1.4-1.4 1.4H3.4C2.6 11.6 2 11 2 10.2V8.6Zm5.4 0c0-2.6 1.3-4.4 3.6-5.3l.5.9C10.2 4.9 9.5 5.9 9.4 7h1.2c.8 0 1.4.6 1.4 1.4v1.8c0 .8-.6 1.4-1.4 1.4H8.8c-.8 0-1.4-.6-1.4-1.4V8.6Z" {}
            }
        },
        _ => file_icon(26),
    }
}

/// The result `<output>`: the composer's own bubble, holding the link instead of
/// the field. It stands in the form's place (CSS hides the form while it shows),
/// with Copy where Create Link was, and New brings the form back. app.js fills it
/// in place; without script the page after `POST /` has it filled here.
fn result_output(made: Option<&Made>) -> Markup {
    // The terms receipt for the no-JS path: the result page carries the version
    // and fingerprint of the terms this link was created under, and app.js (if
    // it later runs) copies them into the local-history entry. The JS create
    // path takes the same receipt from the API response instead.
    let terms = crate::legal::receipt();
    let snippet = made.map(|m| &m.snippet);
    let file = snippet.and_then(|s| s.file);
    // Same-origin, so the CSP's `img-src 'self'` covers it; app.js points it at
    // the new name on the in-place path.
    let qr = made.map(|m| format!("/{}/qr.svg", link_name(m.url)));
    let stroke = |d: &'static str| {
        html! {
            svg width="18" height="18" viewBox="0 0 18 18" fill="none" aria-hidden="true" {
                path d=(d) stroke="currentColor" stroke-width="1.5" stroke-linecap="round"
                    stroke-linejoin="round" {}
            }
        }
    };
    html! {
        output.result #link-panel tabindex="-1" hidden[made.is_none()]
            data-terms-version=(terms.version) data-terms-sha256=(terms.sha256)
            data-kind=[made.map(|m| m.kind)] data-type=[made.map(|m| m.link_type)]
            data-expires=[made.map(|m| m.expires_at)]
            data-snippet=[snippet.map(|s| s.text)] data-chars=[snippet.map(|s| s.chars)]
            data-lines=[snippet.map(|s| s.lines)] data-display=[snippet.and_then(|s| s.display)]
            data-cast=[snippet.and_then(|s| s.cast)]
            data-size=[file.map(|f| f.size)] data-image=[file.and_then(|f| f.image)] {
            div.composer {
                div.made-head {
                    // What was shared, small: the picture, or its kind's mark.
                    span.result-thumb #result-thumb
                        data-kind=[made.map(|m| m.kind)] role="img" aria-label=[made.map(|m| m.kind)] {
                        @if let Some(m) = made {
                            @match file.and_then(|f| f.path.as_deref().filter(|_| f.image.is_some())) {
                                Some(path) => { img src=(path) alt=""; }
                                None => { (kind_icon(m.kind)) }
                            }
                        }
                    }
                    div.result-id {
                        @if let Some(m) = made { (hero_name(link_name(m.url))) }
                        @else { code.result-word #link-word {} }
                        // In full for whoever has no script to copy it with.
                        code.result-url #link-element { @if let Some(m) = made { (m.url) } }
                        small.result-meta #link-expiry {
                            @if let Some(m) = made {
                                (type_label(m.link_type)) " \u{b7} until " (until_utc(m.expires_at))
                            }
                        }
                    }
                }
                // The other way a link leaves this page: a phone held up to it.
                // Behind its button with script, in the open without.
                div.result-code #result-code {
                    img #link-qr src=[qr.as_deref()] alt="QR code of this link" width="200" height="200";
                }
                // Filled by app.js when Delete is pressed: a prompt and the two ways
                // out. Deleting never frees the name — the row becomes a tombstone
                // and the name stays reserved until the link would have expired — so
                // the prompt promises only that the link stops working.
                div.result-confirm #result-confirm hidden {}
                div.composer-bar {
                    a.setting #new-link href="/" title="Make another link" { "New" }
                    button.made-act #show-qr type="button" aria-expanded="false"
                        aria-controls="result-code" aria-label="QR Code" title="QR Code" {
                        (stroke("M3.8 2.6h2.6c.7 0 1.2.5 1.2 1.2v2.6c0 .7-.5 1.2-1.2 1.2H3.8c-.7 0-1.2-.5-1.2-1.2V3.8c0-.7.5-1.2 1.2-1.2ZM11.6 2.6h2.6c.7 0 1.2.5 1.2 1.2v2.6c0 .7-.5 1.2-1.2 1.2h-2.6c-.7 0-1.2-.5-1.2-1.2V3.8c0-.7.5-1.2 1.2-1.2ZM3.8 10.4h2.6c.7 0 1.2.5 1.2 1.2v2.6c0 .7-.5 1.2-1.2 1.2H3.8c-.7 0-1.2-.5-1.2-1.2v-2.6c0-.7.5-1.2 1.2-1.2ZM10.6 10.6h1.6v1.6M15.2 10.6v1.2M10.6 15.2h1.2M15.2 14.4v.8h-1"))
                    }
                    // This link's own page, so the creator sees what a recipient will.
                    a.made-act #preview-result href=[made.map(|m| m.url)] target="_blank"
                        rel="noopener noreferrer" aria-label="Preview" title="Preview in a new tab" {
                        (stroke("M5 13 13 5M6.6 5H13v6.4"))
                    }
                    // Withdrawing needs the creation token, which only the JavaScript
                    // path holds — so this ships hidden and app.js reveals it.
                    button.made-act #delete-result type="button" hidden
                        aria-label="Delete" title="Stop this link working" {
                        (stroke("M3.4 5h11.2M7 5V3.6c0-.5.4-.9.9-.9h2.2c.5 0 .9.4.9.9V5M5 5l.6 9c0 .6.5 1.1 1.1 1.1h4.6c.6 0 1.1-.5 1.1-1.1L13 5"))
                    }
                    // A real link to the created URL (right-click gives Copy Link);
                    // app.js turns a left click into a copy.
                    a.result-copy #copy-result href=[made.map(|m| m.url)] hidden {
                        (stroke("M8.4 6h4.8c1.3 0 2.4 1.1 2.4 2.4v4.8c0 1.3-1.1 2.4-2.4 2.4H8.4c-1.3 0-2.4-1.1-2.4-2.4V8.4C6 7.1 7.1 6 8.4 6ZM3.6 12A2 2 0 0 1 2.4 10V4.4a2 2 0 0 1 2-2H10a2 2 0 0 1 1.9 1.2"))
                        span.label { "Copy Link" }
                    }
                }
            }
            // How far a file has been sent (app.js).
            div.sending-line #result-sending hidden {}
            // What people will find there, for a file.
            div.file-row #result-file hidden[file.is_none()] {
                @if let Some(f) = file { (file_row(f)) }
            }
            // What became of it that the sender should know; app.js fills it too.
            p.result-note #result-note hidden[made.is_none_or(|m| m.note.is_none())] {
                @if let Some(n) = made.and_then(|m| m.note) { (n) }
            }
        }
    }
}

/// A setting in the composer's line: a word that opens a menu (app.js). `label` is
/// for assistive tech, since on screen the value says what it is.
fn setting_button(id: &str, label: &str, value: &str) -> Markup {
    html! {
        button.setting id=(id) type="button" aria-haspopup="menu" aria-expanded="false" {
            span.visually-hidden { (label) }
            span.setting-value { (value) }
            svg.chev width="10" height="10" viewBox="0 0 10 10" aria-hidden="true" {
                path d="M2 3.5 L5 6.5 L8 3.5" fill="none" stroke="currentColor"
                    stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" {}
            }
        }
    }
}

/// A sheet with a folded corner, a file's mark: app.js `fileIcon`.
fn file_icon(size: u8) -> Markup {
    html! {
        svg width=(size) height=(size) viewBox="0 0 14 14" fill="none" aria-hidden="true"
            stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" {
            path d="M3 2.6c0-.8.6-1.4 1.4-1.4h3.7L11 4.1v7.3c0 .8-.6 1.4-1.4 1.4H4.4c-.8 0-1.4-.6-1.4-1.4Z" {}
            path d="M7.9 1.4v2.8h2.9" {}
        }
    }
}

/// What the visitor of the front page may share.
pub struct MayShare {
    /// The largest file there is room for, in bytes.
    pub most: u64,
    /// Without an invite, the most a file's size times its time may be, in bytes
    /// times seconds.
    pub amount: Option<u64>,
}

/// The control that picks a file. The input works by itself; with script it is
/// drawn as the paper clip of its label, and app.js shows what was picked, takes
/// a file dropped or pasted on the composer, and says when one is too large
/// before it is sent.
fn file_control(share: &MayShare) -> Markup {
    let max = share.most;
    let limit = crate::files::human_size(max);
    html! {
        span.attach {
            input #file type="file" name="file" data-max=(max) data-limit=(limit)
                data-amount=[share.amount]
                data-image-max=(files::IMAGE_MAX)
                data-reader=(asset_url("/static/photo.js"))
                data-can-keep=(asset_url("/static/details.json"))
                data-image-limit=(files::human_size(files::IMAGE_MAX))
                aria-label={ "File or image to share, up to " (limit) };
            label for="file" title={ "Add a file or image, up to " (limit) } {
                svg width="17" height="17" viewBox="0 0 17 17" fill="none" aria-hidden="true" {
                    path d="M14.2 7.9 8.5 13.6a3.6 3.6 0 0 1-5.1-5.1l5.9-5.9a2.4 2.4 0 0 1 3.4 3.4l-5.9 5.9a1.2 1.2 0 0 1-1.7-1.7l5.2-5.2"
                        stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" {}
                }
            }
            // With script the chosen file asks these itself (app.js).
            label.file-rename {
                span { "Filename" }
                input type="text" name="name" maxlength="200" autocomplete="off"
                    placeholder="Optional";
            }
            label.file-rename {
                span { "Caption" }
                input type="text" name="caption" maxlength=(files::CAPTION_MAX)
                    autocomplete="off" placeholder="Optional";
            }
            label.keep-original {
                input #original type="checkbox" name="original" value="true";
                span { "Keep an image\u{2019}s filename and hidden details" }
            }
        }
    }
}

/// The landing page. Works without JavaScript (the form posts to `POST /` and a
/// result page comes back); `app.js` progressively enhances it with live type
/// detection, keyboard shortcuts, an in-place result, and copy.
///
/// `share` is what this visitor may share of files, or `None` for a visitor who may not: the page then has no file control at all.
pub fn index_page(max_ttl_secs: i64, share: Option<&MayShare>) -> Markup {
    let body = html! {
        p { "Wieldy Ephemeral Links" }

        // Keyboard-shortcuts help: a quiet "?" in the window corner opening a
        // native <dialog>. The shortcuts only exist with JavaScript, so both ship
        // hidden and app.js un-hides the button (and fills in ⌘/Ctrl per platform).
        button.kbd-help #kbd-help type="button" hidden
            aria-label="Keyboard shortcuts" title="Keyboard shortcuts" { "?" }
        dialog.kbd-dialog #kbd-dialog aria-label="Keyboard shortcuts" {
            h2 { "Keyboard Shortcuts" }
            dl.kbd-list {
                dt { kbd { "Enter" } }
                dd { "Create the link (when the input is a link)" }
                dt { kbd { "Shift" } " " kbd { "Enter" } }
                dd { "Insert a new line" }
                dt { kbd.k-mod { "⌘" } " " kbd { "Enter" } }
                dd { "Create a text link" }
                dt { "Hold " kbd.k-alt { "⌥" } }
                dd { "Share a link as text instead" }
                dt { kbd.k-mod { "⌘" } " " kbd { "C" } }
                dd { "Copy the link you just created" }
                dt { kbd { "?" } }
                dd { "Show this overview" }
                dt { kbd { "Esc" } }
                dd { "Close this overview" }
            }
            form method="dialog" {
                button.btn.btn-block type="submit" { "Done" }
            }
        }

        // The created link (latest), shown above the input. app.js fills it in place;
        // the no-JS path reloads to a result page.
        (result_output(None))

        // Multipart only where there is a file control, since a file travels in
        // no other form encoding.
        form #create-form method="post" action="/"
            enctype=[share.map(|_| "multipart/form-data")] {
            label.visually-hidden for="content" { "Link or text to share" }
            // One bubble to write in: the field, then a line with what kind of link
            // it will be, how long it lasts, and the button that makes it.
            div.composer {
                // The wrapper holds the hidden-character marks app.js draws
                // over the field.
                div.hc-field #hc-field {
                    textarea #content.form-control name="content" rows="1"
                        autocomplete="off" autocapitalize="off" spellcheck="false"
                        placeholder=(if share.is_some() { "Link, text or file to share" } else { "Link or text to share" })
                        autofocus {}
                }
                // Stands in for the field while a file is chosen (app.js).
                @if share.is_some() {
                    div.attached #attached role="group" aria-label="File to share" hidden {}
                }
                // Shown by CSS once there is something to clear, and only with
                // script, which it needs.
                button.composer-clear #clear type="button" aria-label="Clear" title="Clear" {
                    svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true" {
                        path d="M1.5 1.5 8.5 8.5M8.5 1.5 1.5 8.5" fill="none" stroke="currentColor"
                            stroke-width="1.8" stroke-linecap="round" {}
                    }
                }
                div.composer-bar {
                    @if let Some(share) = share { (file_control(share)) }
                    // Each opens a menu (app.js) that sets the real controls
                    // under the composer. Without script those are shown instead.
                    (setting_button("set-type", "Link type: ", "Public"))
                    (setting_button("set-time", "Expires after: ", "A Week"))
                    button #submit.btn type="submit" { "Create Link" }
                }
            }
            // How long a chosen file may stay, where its size decides (app.js).
            @if share.is_some_and(|s| s.amount.is_some()) { p.form-note #file-stay hidden {} }
            // Why input that looks like an address will be a text link (app.js).
            p.form-note #form-note aria-live="polite" hidden {}
            p.form-error #form-error role="alert" hidden {}
            // How much of a chosen picture's quality to keep, and what it says of itself
            // (app.js).
            @if share.is_some() {
                div.quality #quality hidden {}
                div.details #details hidden {}
            }

            // The type, as plain radios: all there is without script, and what the
            // composer's menu sets with it (CSS hides them then).
            fieldset.picker.type-picker {
                legend.visually-hidden { "Link Type" }
                div.segmented {
                    input.seg-radio #type-public type="radio" name="link_type" value="public" checked;
                    label.seg-label.t-public for="type-public" { (type_icon("public")) "Public" }
                    input.seg-radio #type-secret type="radio" name="link_type" value="secret";
                    label.seg-label.t-secret for="type-secret" { (type_icon("secret")) "Secret" }
                    input.seg-radio #type-once type="radio" name="link_type" value="once";
                    label.seg-label.t-once for="type-once" { (type_icon("once")) "One-Time" }
                }
            }
            // What the chosen type means for the link, in its color. CSS shows the
            // one that is checked, so it follows the choice without script too.
            p.type-say aria-live="polite" {
                span.for-public { (type_says("public")) }
                span.for-secret { (type_says("secret")) }
                span.for-once { (type_says("once")) }
            }

            // Hidden with script until the time menu's Specify… asks for it.
            fieldset.picker #ttl-picker {
                legend { "Expires after" }
                // With script: a bar to fill, which is the control and says what it
                // is set to. The range input is what the keyboard and assistive tech
                // work; app.js moves it by touch and draws the rest.
                div.ttl-bar #ttl-bar {
                    input.ttl-slider #ttl-slider type="range" min="0" max=(crate::anyone::STOPS.len() - 1) step="1"
                        value=(crate::anyone::STOPS.len() - 1)
                        aria-label="Expires after";
                    span.ttl-fill {}
                    span.ttl-not {}
                    span.ttl-says aria-hidden="true" { b #ttl-dur {} span #ttl-until {} }
                }
                p.ttl-most aria-hidden="true" { (humanize_duration(max_ttl_secs)) }
                // Without: a number and its unit.
                div.custom-field {
                    input #ttl-custom-value.custom-num name="ttl_custom" type="number"
                        min="1" step="1" inputmode="numeric" value="7"
                        aria-label="Expires after, how many";
                    div.segmented.unit-segmented {
                        input.seg-radio #ttl-unit-m type="radio" name="ttl_unit" value="m";
                        label.seg-label for="ttl-unit-m" { "minutes" }
                        input.seg-radio #ttl-unit-h type="radio" name="ttl_unit" value="h";
                        label.seg-label for="ttl-unit-h" { "hours" }
                        input.seg-radio #ttl-unit-d type="radio" name="ttl_unit" value="d" checked;
                        label.seg-label for="ttl-unit-d" { "days" }
                    }
                    small.custom-hint { "Up to " (humanize_duration(max_ttl_secs)) }
                }
            }

        }

        // One line of small print closing the bubble: the site's own pages on the
        // left, the project on the right. The arrow says the link leaves the site,
        // and the version is plain text, since GitHub right beside it leads there.
        footer.foot {
            nav aria-label="Site" {
                a href="/help" { "Help" }
                " · "
                a href="/stats" { "Statistics" }
                " · "
                a href="/legal" { "Legal" }
            }
            span {
                a.ext href="https://github.com/jooize/YuioLink" {
                    "GitHub" (external_mark())
                }
                " · v" (VERSION) " · "
                time datetime=(RELEASE_DATE)
                    title={ "Released " (format_card_date(RELEASE_DATE)) } {
                    (format_release_date(RELEASE_DATE, year_of_unix(now_unix())))
                }
            }
        }
    };
    let below = html! {
        // Created-link history, on the sheet under the main bubble. Kept in memory
        // for the session unless the user ticks "Save on this device", which opts
        // into localStorage.
        //
        // Both of its states live on the root element, not here: `has-history`
        // shows the section at all (so a page with no script, or no links, never
        // shows an empty one), `history-collapsed` folds the list away. The
        // pre-paint script sets them from storage; app.js keeps them true after.
        section.history #history {
            div.history-head {
                button.history-toggle #history-toggle type="button" {
                    span.history-chevron aria-hidden="true" { "›" }
                    span.history-title { "Local History" }
                }
                // The localStorage opt-in, right beside the heading: a bare HIG
                // switch (state by color + knob position; app.js drives it).
                button.history-persist #history-persist type="button" hidden
                    title="Save history on this device" {}
                div.history-head-actions {
                    // Conceals every row's contents at once, or puts them back as
                    // they started; app.js names it for whichever it will do.
                    button.history-hide #history-hide type="button" hidden {}
                    // "Clear…" folds the two destructive actions away until asked for;
                    // app.js toggles it open to reveal Clear Expired / Clear All.
                    button.history-clear-open #history-clear-open type="button" { "Clear…" }
                    // Clear All sits leftmost so it never lands where "Clear…" was —
                    // the spot under the pointer belongs to the safe green action.
                    button.history-clear #history-clear type="button" hidden { "Clear All" }
                    button.history-clear-expired #history-clear-expired type="button" hidden { "Clear Expired" }
                }
            }
            // Shown by app.js when the user turns local history off from THIS switch
            // while links exist — the twin above sits under the top pill's toggle.
            p.storage-warning.at-history #storage-warning-history hidden {
                "Local history is off — these links will be gone when you close this page."
            }
            div.history-body {
                ul.history-list #history-list {}
            }
        }
    };
    let scripts = script_tag("/static/app.js");
    document_shell(
        "YuioLink — Wieldy Ephemeral Links",
        html! {
            meta name="description" content="Redirects and text snippets that always expire — never permanent, and every link shows where it leads before you go.";
            // The schemes a redirect may use, for app.js's kind detection, so
            // the list lives in one place (core's allowlist).
            meta name="yuiolink-schemes" content=(yuiolink_core::DEFAULT_ALLOWED_SCHEMES.join(" "));
            // The hidden characters, for the form's marks (char_table).
            meta name="yuiolink-chars" content=(char_table());
        },
        true,
        false,
        body,
        Some(below),
        scripts,
    )
}

/// The no-JS result page shown after `POST /` creates a link. "Open Link" leads
/// to the link's own interstitial (the always-preview), not straight out.
/// What the no-JS result page needs to offer "the same content, the other kind".
///
/// The no-JS path has no way to change a link after the fact — it is issued no
/// creator token, since there is nowhere to keep one — so the offer creates a
/// second link rather than converting the first. The copy has to say so: the
/// redirect stays until it expires. This is the whole override on that path,
/// standing in for the Option key, which does not exist on a phone and does not
/// exist without JavaScript.
pub struct ResultRedo<'a> {
    /// The exact content that was just submitted, re-posted verbatim.
    pub content: &'a str,
    /// Expiry to reuse, in seconds, so the second link matches the first
    /// instead of silently falling back to the default.
    pub ttl_seconds: i64,
    /// `public` / `secret` / `once`, likewise carried over.
    pub link_type: &'a str,
}

/// The link a no-JS create just made, as its result page shows it.
pub struct CreatedLink<'a> {
    pub url: &'a str,
    /// What the form posted; the page passes its opening to app.js for the
    /// local-history row.
    pub content: &'a str,
    /// The row's display tree ([`url_display`], [`text_display`]), for the
    /// same row.
    pub display: Option<serde_json::Value>,
    /// The cast entries a Text row's marks open ([`text_display`]).
    pub cast: Option<serde_json::Value>,
    pub kind_label: &'a str,
    /// The file, when that is what was shared; `content` is then its name.
    pub file: Option<&'a FileInfo>,
    pub expires_at: &'a str,
    pub max_uses: Option<i64>,
    pub secret: bool,
    /// Words in the name, to explain a public link longer than one.
    pub words: usize,
}

pub fn result_page(link: &CreatedLink, redo: Option<&ResultRedo>) -> Markup {
    let &CreatedLink {
        url,
        content,
        ref display,
        ref cast,
        kind_label,
        file,
        expires_at,
        max_uses,
        secret,
        words,
    } = link;
    // A public link is normally one word; more means the short tiers are crowded.
    // Input that tried to be an address but could not be one became Text; say
    // why, as the form does with JavaScript before it is sent.
    let refusal = (kind_label == "Text")
        .then(|| yuiolink_core::address_refusal(content))
        .flatten()
        .map(|e| match e {
            yuiolink_core::UriError::SchemeNotAllowed(scheme) => {
                format!("Links can't redirect to {scheme}: addresses, so this became a text link.")
            }
            yuiolink_core::UriError::Invalid => {
                "This isn't a valid address, so it became a text link.".to_owned()
            }
        });
    let crowded = (max_uses.is_none() && !secret && words > 1).then(|| {
        format!("Short names are in high demand right now, so this link uses {words} words.")
    });
    let details = file.and_then(|f| f.not_shown).map(not_shown_note);
    let warned = file
        .and_then(|f| f.warning)
        .map(|w| warned_note(w).to_owned());
    let notes: Vec<String> = [refusal, details, warned, crowded]
        .into_iter()
        .flatten()
        .collect();
    let note = (!notes.is_empty()).then(|| notes.join(" "));
    let trimmed = content.trim();
    let snippet: String = trimmed.chars().take(1000).collect();
    let display = display.as_ref().map(ToString::to_string);
    let cast = cast.as_ref().map(ToString::to_string);
    let snippet = Snippet {
        text: &snippet,
        // A file's size is its own, in the text app.js keeps for the row.
        chars: file.map_or_else(|| trimmed.chars().count(), |_| 0),
        lines: file.map_or_else(|| trimmed.lines().count(), |_| 0),
        file,
        display: display.as_deref(),
        cast: cast.as_deref(),
    };
    let body = html! {
        (home_chip("/", "Create New Link"))
        // What the link holds, for the local-history row app.js records from this
        // page. Cut here rather than there, so a long Text link is not sent back
        // twice; app.js trims it to the row's own ten lines.
        (result_output(Some(&Made {
            url,
            kind: kind_label,
            link_type: match (max_uses, secret) {
                (Some(_), _) => "once",
                (None, true) => "secret",
                (None, false) => "public",
            },
            expires_at,
            note: note.as_deref(),
            snippet,
        })))
        a.btn.btn-block href=(url) { "Open Link" }
        // Only offered after a Redirect: a non-URL is already Text, so there is
        // no other kind to offer it as.
        @if let Some(r) = redo {
            form.redo-form method="post" action="/" {
                input type="hidden" name="content" value=(r.content);
                input type="hidden" name="kind" value="text";
                input type="hidden" name="ttl_seconds" value=(r.ttl_seconds);
                input type="hidden" name="link_type" value=(r.link_type);
                // The address was created as written, so its hidden
                // characters, if any, were already answered for.
                input type="hidden" name="hidden_chars" value="keep";
                button.redo-btn type="submit" { "Share as a Text Link Instead" }
            }
            p.meta.redo-note {
                "Creates a second link with the same content. The redirect above "
                "keeps working until it expires."
            }
        }
        // No "Create another" link: the back chip in the corner already goes to
        // the create page, and it said the same thing twice.
    };
    let scripts = script_tag("/static/app.js");
    // The destination is what the creator just typed, so naming it here would tell
    // them nothing; the title identifies which link they are looking at.
    document_full(
        &link_title(kind_label, link_name(url), None),
        html! {},
        body,
        scripts,
    )
}

/// The no-JS form's question before it creates a link whose text holds
/// hidden characters that hide things: what [`hidden_step_page`] shows and
/// posts back.
pub struct HiddenStep<'a> {
    /// The text as submitted, in the field again.
    pub content: &'a str,
    /// True when the text is an address, which the page calls it.
    pub address: bool,
    /// The red-marked hidden characters, which Remove takes out.
    pub hidden: usize,
    /// The soft kinds (no-break spaces, soft hyphens), which stay.
    pub soft: usize,
    /// The kind the form forced, re-posted (only the redo form sends one).
    pub kind: Option<&'a str>,
    /// Expiry in seconds and `public` / `secret` / `once`, re-posted, so the
    /// link made from here is the one the person asked for.
    pub ttl_seconds: i64,
    pub link_type: &'a str,
}

/// Nothing is created yet: the text again, editable, its hidden characters
/// marked and named as the Text page marks and names them, and two answers.
/// Remove takes out the red-marked ones (the soft kinds stay, as with the
/// form's Remove); Create As Is keeps the text as written.
pub fn hidden_step_page(s: &HiddenStep) -> Markup {
    let r = Reading::of(s.content, s.address);
    let entries = text_cast(s.content, r);
    let what = if s.address {
        "This address"
    } else {
        "This text"
    };
    let rows = s.content.lines().count().clamp(2, 8);
    let body = html! {
        (home_chip("/", "Create New Link"))
        form.hidden-step method="post" action="/" {
            label.visually-hidden for="content" { "Link or text to share" }
            // A textarea drops one line feed right after its start tag, so
            // one goes there for the text's own to survive.
            textarea #content.form-control name="content" rows=(rows)
                autocomplete="off" autocapitalize="off" spellcheck="false" {
                "\n" (s.content)
            }
            p.hidden-step-head {
                (alert_icon())
                (what) " holds " (count_of(s.hidden, "hidden character")) "."
            }
            @if s.soft > 0 {
                p.hidden-step-head.soft {
                    (info_icon())
                    "It also holds " (count_of(s.soft, "special character"))
                    ", such as no-break spaces. They stay either way."
                }
            }
            div.text-wrap #text-wrap {
                // A pre drops one line feed right after its start tag. The
                // step loads no script, so its joiners in words go unmarked.
                pre.text-body #text-body { "\n" (marked_text(s.content, r, true, Words::Listed).html) }
            }
            @if !entries.is_empty() {
                // The whole list, script or not: here it is the explanation.
                div.pv-cast.whole {
                    @for e in &entries {
                        (cast_entry(e, EntryDress { soft: true, url: s.address, ..EntryDress::default() }))
                    }
                }
            }
            @if let Some(k) = s.kind {
                input type="hidden" name="kind" value=(k);
            }
            input type="hidden" name="ttl_seconds" value=(s.ttl_seconds);
            input type="hidden" name="link_type" value=(s.link_type);
            div.hidden-step-actions {
                button.btn type="submit" name="hidden_chars" value="remove" {
                    "Remove and Create"
                }
                button.btn.btn-quiet type="submit" name="hidden_chars" value="keep" {
                    "Create As Is"
                }
            }
        }
    };
    document_full("YuioLink — Hidden Characters", html! {}, body, html! {})
}

/// "1 hidden character", "3 hidden characters".
fn count_of(n: usize, thing: &str) -> String {
    if n == 1 {
        format!("1 {thing}")
    } else {
        format!("{n} {thing}s")
    }
}

// --------------------------------------------------------------------------
// Interstitial (always-preview)
// --------------------------------------------------------------------------

/// What the interstitial is gating.
pub enum Target<'a> {
    /// A redirect, with its destination already cut into parts for display and
    /// the canonical stored string that an `href` would carry.
    Redirect { uri: &'a UriView, href: &'a str },
    /// A limited Text link — only its existence is shown until revealed.
    TextSnippet,
    /// A limited file link, likewise: not its name, its size or that it is an
    /// image.
    File,
}

pub struct Interstitial<'a> {
    pub base_host: &'a str,
    pub name: &'a str,
    pub short_url: &'a str,
    pub expires_at: &'a str,
    pub max_uses: Option<i64>,
    pub target: Target<'a>,
}

/// The mandatory preview shown for `GET /:name`. Spends no use; revealing is a
/// separate POST. An unlimited redirect shows the full destination and a real
/// amber `<a href>` — a link, not a form, so nothing about following it can be
/// blocked by the CSP's `form-action`; a one-time link discloses nothing at all
/// until its Reveal button spends the use.
///
/// `max_uses` is only ever `None` or `Some(1)` (the create surfaces reject
/// anything else), so "limited" and "one-time" are the same condition here.
pub fn interstitial_page(i: Interstitial) -> Markup {
    let one_time = i.max_uses.is_some();

    let kind = match &i.target {
        Target::Redirect { .. } => Kind::Redirect,
        Target::TextSnippet => Kind::Text,
        Target::File => Kind::File,
    };
    let body = html! {
        (link_heading(kind, i.name, i.base_host, home_chip("/", "Go to YuioLink")))
        (pv_arrow())
        @match &i.target {
            _ if one_time => (blind_reveal_block(&i)),
            Target::Redirect { uri, href } => (redirect_card(&i, uri, href)),
            Target::TextSnippet | Target::File => (blind_reveal_block(&i)),
        }
    };
    // noindex: link pages must never end up in a search index — a public link
    // being crawlable would defeat "nothing indexes the name" for everyone.
    let head = html! {
        meta name="robots" content="noindex, nofollow";
        (interstitial_head(&i, one_time))
    };
    let title = match &i.target {
        Target::Redirect { uri, .. } => link_title("Redirect", i.name, Some(&uri.card_domain())),
        Target::TextSnippet => link_title("Text", i.name, None),
        Target::File => link_title("File", i.name, None),
    };
    // preview.js only wires ⌘C to the destination, and no-ops when there is no
    // destination on the page (a limited link shows just the domain).
    document_link(&title, head, body, script_tag("/static/preview.js"))
}

/// `<head>` Open Graph / theme-color tags so a shared link unfurls trustworthily.
fn interstitial_head(i: &Interstitial, one_time: bool) -> Markup {
    match &i.target {
        Target::Redirect { uri, .. } => {
            // A one-time link names no destination here either. The page is
            // blind until the use is spent, and an unfurl runs on every chat
            // server the link passes through: naming the domain in an og tag
            // would disclose it to all of them, for free, and leave the
            // recipient's 410 no longer meaning "someone opened it".
            let title = if one_time {
                "One-time link on YuioLink".to_string()
            } else {
                format!("Redirect to {}", uri.card_domain())
            };
            let date = format_card_date(i.expires_at);
            let kind = if one_time { "Single-use" } else { "Ephemeral" };
            let expiry = match format_card_time(i.expires_at) {
                Some(time) => format!("{kind} redirect that expires {date} at {time}."),
                None => format!("{kind} redirect that expires {date}."),
            };
            let desc = if one_time {
                format!("{expiry} {BLIND_LINE}")
            } else {
                expiry
            };
            let card = format!("{}/card.png", i.short_url);
            html! {
                meta property="og:site_name" content="YuioLink";
                meta property="og:type" content="website";
                meta property="og:title" content=(title);
                meta property="og:description" content=(desc);
                meta property="og:url" content=(i.short_url);
                meta property="og:image" content=(card);
                meta property="og:image:width" content="1200";
                meta property="og:image:height" content="630";
                meta name="twitter:card" content="summary_large_image";
                meta name="twitter:title" content=(title);
                meta name="twitter:description" content=(desc);
                meta name="theme-color" content="#007aff";
            }
        }
        Target::TextSnippet => html! {
            meta property="og:site_name" content="YuioLink";
            meta property="og:title" content="Text snippet on YuioLink";
            meta property="og:description" content="An ephemeral text snippet shared via YuioLink.";
            meta name="theme-color" content="#007aff";
        },
        Target::File => file_head("File"),
    }
}

/// How a shared file link unfurls: that it is a file or an image, never which.
/// The picture is not offered as the card, since a chat service keeps its own
/// copy of a card for as long as it likes, and this one promised to expire.
fn file_head(kind: &str) -> Markup {
    html! {
        meta property="og:site_name" content="YuioLink";
        meta property="og:title" content={ (kind) " on YuioLink" };
        meta property="og:description" content={ "An ephemeral " (kind.to_lowercase()) " shared via YuioLink." };
        meta name="theme-color" content="#007aff";
    }
}

/// What a file link is called: an image has a page that shows it.
pub fn file_kind(image: bool) -> &'static str {
    if image { "Image" } else { "File" }
}

/// A sheet of paper with the file's extension on it, as a desktop draws a file:
/// app.js `fileSheet`. A long one would not fit, and the name has it anyway.
fn file_sheet(name: &str) -> Markup {
    let end = files::extension(name).filter(|e| e.chars().count() <= 5);
    html! {
        svg.file-sheet viewBox="0 0 64 80" aria-hidden="true" {
            path.sheet d="M8 1.5h33L62.5 23v49a6.5 6.5 0 0 1-6.5 6.5H8A6.5 6.5 0 0 1 1.5 72V8A6.5 6.5 0 0 1 8 1.5Z" {}
            path.fold d="M41 1.5V16.5A6.5 6.5 0 0 0 47.5 23H62.5Z" {}
            @if let Some(end) = end {
                text x="32" y="58" text-anchor="middle" { (end.to_uppercase()) }
            }
        }
    }
}

/// The made link's file in the sender's own view: a file as a list of files shows
/// it, then its caption and whether it is the original. app.js draws the same.
fn file_row(f: &FileInfo) -> Markup {
    html! {
        (file_sheet(&f.name))
        div {
            p.file-name dir="auto" { (f.name) }
            p.file-about { (f.about) }
            @if let Some(caption) = f.caption.as_deref() {
                p.file-said dir="auto" { (caption) }
            }
            // An original needs no words: its sender knows what they sent.
            @if f.state != Fidelity::Original {
                p.file-state { (f.state_says) }
            }
        }
    }
}

/// A checksum in two halves, each a box, so that where one line cannot hold it, it
/// breaks in the middle. (Safari takes no `wbr` where nothing else may wrap.) `of` says which download it is of, where there are two.
fn checksum(sum: &str, of: Option<Image>) -> Markup {
    let (a, b) = sum.split_at_checked(32).unwrap_or((sum, ""));
    html! {
        div.file-sum title="A download with the same SHA-256 checksum arrived whole and unchanged." {
            span { "SHA-256" @if let Some(of) = of { " of the " (of.label()) } }
            code { span { (a) } span { (b) } }
        }
    }
}

/// What the sender is told of a file its page warns of; app.js says the same.
fn warned_note(warning: Warning) -> &'static str {
    match warning {
        Warning::Program => "Whoever opens the link is told that it appears to be a program.",
        Warning::Misnamed => {
            "Its name does not match what is in it, and whoever opens the link is told so."
        }
    }
}

/// What a file's page warns of, before the line that is on all of them.
fn file_warning(f: &FileInfo) -> Option<String> {
    let end = files::extension(&f.name);
    match (f.warning?, end, f.holds) {
        (Warning::Misnamed, Some(end), Some(holds)) => Some(format!(
            "Its name ends in .{end}, but it appears to be {}. ",
            holds.words()
        )),
        _ => Some(
            "This appears to be a program. Once you run it, it can do anything you can on your device. "
                .into(),
        ),
    }
}

/// What it says instead when an image had to become a file.
fn not_shown_note(why: files::NotShown) -> String {
    match why {
        files::NotShown::TooLarge => format!(
            "This image is over {}, too large to clean here, so it was shared as the original \
             file, with hidden details, such as where it was taken.",
            files::human_size(files::IMAGE_MAX)
        ),
        files::NotShown::Unreadable => {
            "This image could not be cleaned, so it was shared as the original file, with \
             hidden details, such as where it was taken."
                .to_owned()
        }
    }
}

/// A file's page: an unlimited link's, or a one-time link's for the browser that
/// just revealed it.
pub struct FileView<'a> {
    pub base_host: &'a str,
    pub name: &'a str,
    pub short_url: &'a str,
    pub expires_at: &'a str,
    /// For a revealed one-time link, when the file is deleted.
    pub gone_at: Option<&'a str>,
    pub file: &'a FileInfo,
}

/// The image itself, or the file's name, then what it is and a way to save it.
pub fn file_page(v: &FileView) -> Markup {
    let image = v.file.image.and_then(Image::from_media_type);
    let kind = if image.is_some() {
        Kind::Image
    } else {
        Kind::File
    };
    let src = v.file.path.as_deref().unwrap_or_default();
    // A photo few browsers draw is shown by the picture its sender's made of it.
    let view = v.file.view_path.as_deref();
    let shown = view.unwrap_or(src);
    let made = view.filter(|_| image.is_some());
    let body = html! {
        (link_heading(kind, v.name, v.base_host, home_chip("/", "Go to YuioLink")))
        @if image.is_some() {
            // Its size in pixels is on the element, so the page keeps the room
            // and nothing moves when the picture arrives.
            a.file-shot href=(shown) title="Open the image by itself" {
                img src=(shown) alt="The shared image" width=[v.file.width] height=[v.file.height];
            }
        } @else if let Some(view) = view {
            div.file-icon { img src=(view) alt="What the photo shows"; }
        } @else {
            div.file-icon { (file_sheet(&v.file.name)) }
        }
        // Under its picture, as a desktop has it.
        p.file-name dir="auto" { (v.file.name) }
        p.file-about { (v.file.about) }
        @if let Some(at) = v.file.location.as_deref().and_then(files::Location::parse) {
            p.file-about {
                "Taken at "
                a href=(at.map_url()) target="_blank" rel="noopener noreferrer"
                    title="Open the map at openstreetmap.org" { (at.words()) }
            }
        }
        @if !v.file.keywords.is_empty() {
            p.file-about dir="auto" { "Keywords: " (v.file.keywords.join(", ")) }
        }
        @if let Some(caption) = v.file.caption.as_deref() {
            // Said to be one, or it could pass for the file's name.
            figure.file-caption {
                figcaption { "Caption" }
                p dir="auto" { (caption) }
            }
        }
        // First what every device opens, then the photo it was made from.
        @if let (Some(made), Some(image), Some(own)) = (made, image, v.file.cleaned) {
            a.btn.btn-block href=(made)
                download={ (files::stem(&v.file.name)) "." (image.extension()) } {
                "Download " (image.label())
            }
            p.file-state {
                "Opens on any device. Made from the photo in the browser it was sent from, "
                "which can lose a little quality."
                @if v.file.chosen || v.file.location.is_some() {
                    " It holds the details the sender chose to share."
                }
            }
            a.file-clean href=(src) download=(v.file.name) { "Download " (own.label()) }
        } @else {
            a.btn.btn-block href=(src) download=(v.file.name) { "Download" }
        }
        // An original goes without saying, unless a lesser copy stands beside it.
        @if v.file.state != Fidelity::Original || v.file.clean_path.is_some() {
            p.file-state { (v.file.state_says) }
        }
        @if let Some(clean) = v.file.clean_path.as_deref() {
            a.file-clean href=(clean) download { "Download Cleaned Copy" }
            p.file-state { "Not the original: its name and hidden details are removed." }
        }
        @if let Some(gone_at) = v.gone_at {
            p.pv-revealed {
                "Only this browser can open it, for " (humanize_expires_in(gone_at))
                ". Then it is deleted from the server."
            }
        } @else {
            p.pv-meta { "Expires in " (humanize_expires_in(v.expires_at)) }
        }
        (checksum(&v.file.sha256, v.file.cleaned.filter(|_| made.is_some())))
        @if image.is_some() {
            @if let Some(warning) = file_warning(v.file) {
                span.pv-caution.single { strong { (warning) } }
            }
        } @else {
            span.pv-caution.single {
                @if let Some(warning) = file_warning(v.file) { strong { (warning) } }
                "YuioLink does not check files for harm. Open it only if you trust who sent it."
                @if v.file.clean_path.is_some() {
                    " This is the original photo, which may say where and when it was taken."
                }
            }
        }
    };
    let head = html! {
        meta name="robots" content="noindex, nofollow";
        // A revealed page is one browser's; nothing else ever fetches it.
        @if v.gone_at.is_none() {
            (file_head(kind.label()))
            meta property="og:url" content=(v.short_url);
        }
    };
    document_link(
        &link_title(kind.label(), v.name, None),
        head,
        body,
        html! {},
    )
}

/// A file link's page while its file is on its way.
pub struct ArrivingView<'a> {
    pub base_host: &'a str,
    pub name: &'a str,
    pub short_url: &'a str,
    pub expires_at: &'a str,
    pub one_time: bool,
    /// Only of a public link; the others say it once the file is here.
    pub file_name: Option<&'a str>,
    pub progress: files::Progress,
}

/// Says how far the file has come. With script the page follows it by itself and
/// becomes the file's own page (arriving.js); without, a link looks again.
pub fn arriving_page(v: &ArrivingView) -> Markup {
    let files::Progress {
        state,
        received,
        size,
    } = v.progress;
    let percent = received.saturating_mul(100).checked_div(size).unwrap_or(0);
    let state_key = serde_json::to_value(state).unwrap_or_default();
    let body = html! {
        (link_heading(Kind::File, v.name, v.base_host, home_chip("/", "Go to YuioLink")))
        div.file-icon { (file_sheet(v.file_name.unwrap_or_default())) }
        @if let Some(name) = v.file_name { p.file-name dir="auto" { (name) } }
        p.file-about { (files::human_size(size)) }
        div.arriving #arriving data-state=[state_key.as_str()] {
            progress max="1" value=(format!("{:.3}", received as f64 / size.max(1) as f64))
                aria-label="Uploaded" {}
            p.arriving-say {
                @match state {
                    files::Arrival::Arriving => { "Still uploading, " (percent) "%" }
                    files::Arrival::Finishing => { "Almost there" }
                    files::Arrival::CutOff => { "The upload was cut off" }
                }
            }
            p.arriving-left {
                @if state == files::Arrival::CutOff {
                    "Whoever sent it can try again for a few minutes."
                }
            }
        }
        a.btn.btn-block.arriving-again href=(format!("/{}", v.name)) { "Look Again" }
        @if v.one_time { div.pv-badge-wrap { span.pv-badge.once { "Opens Once" } } }
        p.pv-meta { "Expires in " (humanize_expires_in(v.expires_at)) }
    };
    let head = html! {
        meta name="robots" content="noindex, nofollow";
        (file_head("File"))
        meta property="og:url" content=(v.short_url);
    };
    document_link(
        &link_title("File", v.name, None),
        head,
        body,
        script_tag("/static/arriving.js"),
    )
}

/// The heading every page about one link now carries: a quiet "YuioLink Redirect"
/// kicker over the link name, with the bare host beneath. It replaces both the
/// generic wordmark and the old `yuio.link/<name>` source line — the name was the
/// only thing that line added, and it says it far better as the hero.
///
/// The kind word takes the color it already has in the history list (Redirect
/// accent blue, Text orange) and is the only color on the kicker; the name stays
/// grayscale, its alternating case doing the work of separating the words. The
/// whole block is one `<h1>`: it is one heading, and it reads as one.
///
/// The back chip is a sibling, not part of the heading — assistive tech should not
/// hear "Go to YuioLink" inside the page title — but it lives in this block so that
/// it travels with the content when the phone sheet centers it.
fn link_heading(kind: Kind, name: &str, host: &str, back: Markup) -> Markup {
    html! {
        div.pv-head {
            (back)
            h1 {
                span.kicker {
                    "YuioLink "
                    span class=(format!("kind kind-{}", kind.slug())) { (kind.label()) }
                }
                span.pv-name { (highlight_name(name)) }
            }
            span.pv-hostline { (host) }
        }
    }
}

/// What a link is, for the heading and the `<title>`.
#[derive(Clone, Copy)]
pub enum Kind {
    Redirect,
    Text,
    File,
    Image,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Kind::Redirect => "Redirect",
            Kind::Text => "Text",
            Kind::File => "File",
            Kind::Image => "Image",
        }
    }

    fn slug(self) -> &'static str {
        match self {
            Kind::Redirect => "redirect",
            Kind::Text => "text",
            Kind::File | Kind::Image => "file",
        }
    }
}

/// What a one-time link says instead of a destination, on the page and in the
/// unfurl. It states what will happen rather than that something is being
/// withheld, because the server genuinely has not disclosed anything yet.
pub const BLIND_LINE: &str = "The destination is shown when revealed.";

/// The same, shortened for the share card's hero line.
pub const BLIND_HERO: &str = "Shown when revealed";

/// The one-time card, for every kind. It discloses nothing — not the domain,
/// not the scheme — because disclosing it without spending the use would let
/// anyone holding the link learn where it points invisibly, and the spent use
/// is the whole tamper-evidence a one-time link offers. The line says what will
/// happen rather than that something is being withheld: the server genuinely
/// has not given anything away yet.
fn blind_reveal_block(i: &Interstitial) -> Markup {
    let (what, line, button) = match i.target {
        Target::Redirect { .. } => (None, BLIND_LINE, "Reveal Destination"),
        Target::TextSnippet => (
            Some("A text snippet"),
            "The text is shown when revealed.",
            "Reveal Text",
        ),
        Target::File => (
            Some("A file"),
            "The file can be opened when revealed, for ten minutes, by this browser only.",
            "Reveal File",
        ),
    };
    html! {
        @if let Some(what) = what { span.pv-host.plain { (what) } }
        span.pv-blind { (line) }
        form.pv-form method="post" action=(format!("/{}/reveal", i.name)) {
            button class=(REVEAL_BTN) type="submit" { (button) }
            // Asks for a reload to work for a while, which takes script: again.js
            // enables it. A file has its own ten minutes.
            @if !matches!(i.target, Target::File) {
                input #again-ask type="hidden" name="again" value="1" disabled;
            }
        }
        // Without script nothing can be kept, so say it while there is time.
        @if !matches!(i.target, Target::File) {
            p.pv-meta.no-script { "It is shown once. Copy what you need before you leave the page." }
        }
        div.pv-badge-wrap { span.pv-badge.once { "Opens Once" } }
        p.pv-meta { "Expires in " (humanize_expires_in(i.expires_at)) }
        span.pv-caution.single { "If this page says the link is gone (410), someone already opened it." }
    }
}

// --------------------------------------------------------------------------
// The redirect card
// --------------------------------------------------------------------------
//
// Three registers, and every character of the stored string appears in at
// least one of them:
//
//   headline    what the link IS, formatted for reading
//   slices      what it CARRIES, each row a verbatim cut
//   exact line  what is STORED, character for character
//
// The headline may be formatted precisely because the exact line sits
// underneath; where the headline already is the stored string, character for
// character, there is nothing to prove and no exact line appears.

/// The whole card for a live redirect, from the tier down to the caution.
fn redirect_card(i: &Interstitial, uri: &UriView, href: &str) -> Markup {
    // Render-time allowlist check. It is the only thing standing between a
    // stored string and an `href`, on this page and on the revealed one, so it
    // runs where the markup is written rather than in a handler that a future
    // route could bypass.
    if uri.tier == Tier::Refused || !is_linkable(href) {
        return html! {
            (refusal_block(uri))
            p.pv-meta { "Expires in " (humanize_expires_in(i.expires_at)) }
        };
    }
    html! {
        (card_body(uri, href))
        p.pv-meta { "Expires in " (humanize_expires_in(i.expires_at)) }
        span.pv-caution {
            // "Will", not "may": reuse is the design, not an accident, and the
            // caution's job is to make the reader believe it.
            "Once expired, this link will lead elsewhere. "
            strong { "Always check the destination." }
        }
    }
}

/// Everything between the arrow and the expiry line, shared by the preview page
/// and the revealed page so a one-time link's second screen is the same card.
fn card_body(uri: &UriView, href: &str) -> Markup {
    let numbers = phone_numbers(uri);
    html! {
        (headline(uri, &numbers))
        @if let Some(w) = uri.idn_warning() { (idn_panel(w)) }
        (chip_row(uri, &numbers))
        // A chip with more to say answers on click: its note appears here
        // (the user's call, 2026-08-24). No-JS shows the notes in full.
        (hazard_notes(uri))
        // On http(s) the cast answers directly under the hero: click a
        // marked character and its entry appears here (the fold that used
        // to house it is gone — design note 30, round 3). The no-JS page
        // shows the list in full.
        @if uri.tier == Tier::Web { (cast_list(uri, true)) }
        (slice_section(uri))
        (notes(uri))
        (exact_line(uri))
        (action_button(uri, href, &numbers))
        @if uri.tier == Tier::Handoff {
            // The one hedge, once. "If anything" is load-bearing: a magnet
            // with nothing registered does nothing at all, and we cannot see
            // the reader's machine to know.
            span.pv-hedge { "What opens it, if anything, is up to your device." }
        }
    }
}

/// Tier 3: printed, never linked, and given no control at all — not a disabled
/// one. The panel stays neutral; red lives only in the 16px symbol, because the
/// red fill belongs to the lookalike-domain warning, where an actual attack is
/// on the page.
fn refusal_block(uri: &UriView) -> Markup {
    html! {
        code.pv-url.inert { (url_line_parts(uri)) }
        div.pv-refuse-alert {
            svg.sym width="16" height="16" viewBox="0 0 16 16" fill="none" aria-hidden="true" {
                circle cx="8" cy="8" r="6.6" stroke="currentColor" stroke-width="1.4" {}
                path d="M8 4.6v4.2" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" {}
                circle cx="8" cy="11.2" r=".95" fill="currentColor" {}
            }
            p.msg {
                b { "An Instruction, Not an Address" }
                "What is stored here would tell your browser to do something rather than go "
                "somewhere, so YuioLink shows it, gives it no button, and stops there."
            }
        }
    }
}

/// True when a stored destination may be emitted as an `href`. This is the
/// render-time replacement for the check that used to live in the deleted
/// `POST /:name/go` handler, and it covers the revealed page too — that page
/// emitted `href=(content)` with no check of its own.
fn is_linkable(target: &str) -> bool {
    yuiolink_core::validate_redirect(target, yuiolink_core::DEFAULT_ALLOWED_SCHEMES).is_ok()
}

// --------------------------------------------------------------------------
// Register 1: the headline
// --------------------------------------------------------------------------

/// Schemes whose headline is the stored string, character for character. They
/// wear it as one inline run (`.pv-line`) so a selection across a soft wrap
/// still copies one unbroken string — and they carry no exact line, because
/// there is nothing about them left to prove.
fn is_one_run(scheme: &str) -> bool {
    matches!(
        scheme,
        "spotify" | "matrix" | "irc" | "ircs" | "ftp" | "ftps"
    )
}

fn headline(uri: &UriView, numbers: &[phone::Number]) -> Markup {
    match uri.scheme.as_str() {
        // The hero carries the parts model when anything is removable: it is
        // the editor now (design note 30, round 3) — preview.js wires each
        // `data-slice` wrapper to strike on click and rebuild the button.
        "http" | "https" => html! {
            code.pv-url #destination data-card=[web_model(uri)] { (url_line_parts(uri)) }
        },
        _ if is_one_run(&uri.scheme) => html! {
            code.pv-line #destination {
                span.sch-big { (uri.scheme) span.colon { ":" } }
                wbr;
                (one_run_body(uri))
            }
        },
        // A magnet IS its list, so the slices are the hero and the plate is the
        // whole headline.
        "magnet" => scheme_plate(&uri.scheme),
        "tel" | "sms" => html! {
            (scheme_plate(&uri.scheme))
            @if numbers.len() > 1 { (number_stack(uri, numbers)) }
            @else if let Some(n) = numbers.first() { (number_value(uri, n)) }
        },
        "mailto" => html! {
            (scheme_plate(&uri.scheme))
            (address_headline(uri))
        },
        _ => html! {
            (scheme_plate(&uri.scheme))
            @if let Some(body) = uri.first(Role::Opaque).filter(|s| !s.value.is_empty()) {
                span.pv-value { (pieces(&body.display, PieceStyle::Headline)) }
            }
        },
    }
}

/// The scheme, large and plain bold. It does not take the accent wash: the
/// wash appears exactly once per page and belongs to the registrable domain,
/// which is who you are dealing with. Size is this one's emphasis.
fn scheme_plate(scheme: &str) -> Markup {
    html! { span.pv-scheme { (scheme) span.colon { ":" } } }
}

/// The body of a one-run headline, with a `<wbr>` after each delimiter so a
/// narrow card breaks at the joints rather than mid-token. Soft wraps are
/// layout, not characters — the clipboard never sees them.
fn one_run_body(uri: &UriView) -> Markup {
    html! {
        @for slice in &uri.slices {
            @match slice.role {
                Role::Host => {
                    span.dl { "//" } wbr;
                    // The one-run promise is character-identity with storage,
                    // so the host renders from the stored characters — never
                    // from the decoded reading the http(s) hero uses.
                    (pieces(&urlview::host_pieces(&slice.value), PieceStyle::Headline))
                }
                Role::Port => { span.dl { ":" } span.port { (slice.value) } }
                Role::Path => (path_run(&slice.value)),
                _ => {
                    @if !slice.delim.is_empty() { span.dl { (slice.delim) } wbr; }
                    @if let Some(k) = &slice.key {
                        span.k { (pieces(&urlview::key_reading(k), PieceStyle::Headline)) }
                    }
                    @if slice.equals { span.dl { "=" } }
                    (pieces(&slice.display, PieceStyle::Headline))
                }
            }
        }
    }
}

/// Recipients as the headline. One address reads as a value; several read as a
/// comma-joined inline run, character-identical to the stored list so a
/// selection across it copies the list unbroken, wrapping one address per line
/// on a phone.
fn address_headline(uri: &UriView) -> Markup {
    let to: Vec<&urlview::Slice> = uri.recipients().collect();
    html! {
        @if to.len() == 1 {
            span.pv-value { (pieces(&to[0].display, PieceStyle::Headline)) }
        } @else if to.len() > 1 {
            code.pv-list {
                @for (n, slice) in to.iter().enumerate() {
                    @if n > 0 { span.dl { "," } wbr; }
                    (pieces(&slice.display, PieceStyle::Headline))
                }
            }
        }
    }
}

/// One number, dressed the way its own country's tables dress it: the country
/// code recedes, the separators go tertiary, the national digits keep the bold.
/// Recede what routes, bold what identifies.
fn number_value(uri: &UriView, n: &phone::Number) -> Markup {
    html! {
        span.pv-value {
            @if let Some(cc) = &n.country_code { span.cc { (cc) } " " }
            (number_parts(&n.national))
            // libphonenumber's own rendering of an extension, riding the
            // number rather than sitting in a table of its own.
            @if let Some(ext) = uri.slices.iter().find(|s| s.key.as_deref() == Some("ext")) {
                span.ext { "ext. " (ext.value) }
            }
        }
    }
}

/// Several numbers, one per line. A phone list read as a comma-joined run is
/// messy, and a stack can align: country codes right into the seam, national
/// numbers sharing a left edge, tabular digits under each other. Each number
/// carries its own facts, because a Premium Rate warning has to point at ITS
/// number — a pooled row cannot say which is which.
fn number_stack(uri: &UriView, numbers: &[phone::Number]) -> Markup {
    let to: Vec<&urlview::Slice> = uri.recipients().collect();
    html! {
        div.pv-stack2 {
            @for (n, number) in numbers.iter().enumerate() {
                @let at = to.get(n).map(|s| index_of(uri, s));
                span.cc data-slice=[at] { (number.country_code.as_deref().unwrap_or("")) }
                span.nn data-slice=[at] { (number_parts(&number.national)) }
                span.facts data-slice=[at] { (number_chips(number)) }
            }
        }
    }
}

fn number_parts(national: &str) -> Markup {
    html! {
        @for part in phone::parts(national) {
            @match part {
                phone::Part::Digits(d) => { (d) }
                phone::Part::Separator(s) => { span.sep { (s) } }
            }
        }
    }
}

/// Every recipient of a `tel:`/`sms:` URI, read against the numbering plans.
/// `tel:` has exactly one by RFC 3966, and it is the opaque body rather than a
/// recipient slice.
fn phone_numbers(uri: &UriView) -> Vec<phone::Number> {
    match uri.scheme.as_str() {
        "tel" => uri
            .first(Role::Opaque)
            .map(|s| vec![phone::read(&s.value)])
            .unwrap_or_default(),
        "sms" => uri.recipients().map(|s| phone::read(&s.value)).collect(),
        _ => Vec::new(),
    }
}

// --------------------------------------------------------------------------
// Register 2: the slices
// --------------------------------------------------------------------------

/// The rows — non-web schemes only, listed outright, because on those cards
/// the parts are most of what there is to read. http(s) has no section at all
/// any more: the hero is the reading and the editor (design note 30, round 3),
/// and the fold that used to live here is gone.
fn slice_section(uri: &UriView) -> Markup {
    if uri.tier == Tier::Web {
        return html! {};
    }
    let rows: Vec<&urlview::Slice> = uri.rows().collect();
    if rows.is_empty() {
        return html! {};
    }
    // The rule follows the parts, never the scheme: a section that could only
    // restate a row nobody can act on has not earned its line. That is what
    // leaves the plain ftp card and the tel card with no rows at all.
    if !uri.fold_is_worth_it() {
        return html! {};
    }
    html! {
        (cast_list(uri, false))
        (slice_rows(uri, &rows))
    }
}

fn slice_rows(uri: &UriView, rows: &[&urlview::Slice]) -> Markup {
    html! {
        div.pv-slices data-card=(card_model(uri)) {
            @for slice in rows {
                div class=(slice_class(slice)) data-slice=(index_of(uri, slice)) {
                    span.txt {
                        @if !slice.delim.is_empty() { span.dl { (slice.delim) } }
                        @if let Some(k) = &slice.key {
                            span.k { (pieces(&urlview::key_reading(k), PieceStyle::Slice)) }
                        }
                        @if slice.equals { span.dl { "=" } }
                        // The value is one inline block, so a long one (a
                        // magnet hash) drops to its own line whole instead of
                        // orphaning its last three characters, and only breaks
                        // inside itself when a line genuinely cannot hold it.
                        span class=(value_class(slice)) {
                            @if slice.role == Role::Path { (path_slices_markup(&slice.display)) }
                            @else { (pieces(&slice.display, PieceStyle::Slice)) }
                        }
                    }
                }
            }
        }
    }
}

/// The extra class a slice's value carries, if any.
///
/// Only the port has one. An explicit port is unusual, and it decides which
/// server actually answers, so it gets a color of its own rather than another
/// shade of the same gray — see `--c-port` in app.css.
fn value_class(slice: &urlview::Slice) -> &'static str {
    if slice.role == Role::Port {
        "val port"
    } else {
        "val"
    }
}

fn slice_class(slice: &urlview::Slice) -> String {
    let mut c = String::from("pv-slice");
    if slice.role == Role::Userinfo {
        c.push_str(" usr");
    }
    c
}

fn index_of(uri: &UriView, slice: &urlview::Slice) -> usize {
    uri.slices
        .iter()
        .position(|s| std::ptr::eq(s, slice))
        .unwrap_or(0)
}

// --------------------------------------------------------------------------
// Register 3: the exact line
// --------------------------------------------------------------------------

/// "Exactly as stored" — the record, wherever the headline is a *rendering*:
/// a formatted number, a comma-joined address list, a decoded value.
///
/// On an http(s) card the record lives behind the small "Stored Form"
/// disclosure (design note 30, round 3). On a one-run card the headline is
/// the stored string outright, so the record never appears. Everywhere else
/// it is unconditional and never collapsed.
fn exact_line(uri: &UriView) -> Markup {
    match uri.scheme.as_str() {
        "http" | "https" => stored_details(uri),
        s if is_one_run(s) => html! {},
        _ => raw_record(uri),
    }
}

/// The record behind a small native disclosure, with the drift line beside it
/// (round 3 picks: record = link, driftnote = line). `<details>`, so the
/// no-JS page keeps its path to the bytes. It appears only when the reading
/// differs from storage beyond receipted `%20` spaces — an undecoded card
/// would only restate the hero, and a spaces-only card's receipt and cast
/// entry already name the stored form (the user's call, 2026-08-20).
fn stored_details(uri: &UriView) -> Markup {
    if !uri.decoding_changed_more_than_spaces() {
        return html! {};
    }
    html! {
        details.pv-stored {
            summary.pv-stored-lid { "Stored Form" }
            (raw_record(uri))
            // The drift, named once, where the bytes live: the hero is a
            // reading, so a selection copies the readable characters.
            span.pv-drift {
                "Selecting text copies the readable form; the Copy button "
                "copies the link exactly as stored."
            }
        }
    }
}

fn raw_record(uri: &UriView) -> Markup {
    html! {
        code.rawline {
            span.lbl { "Exactly as Stored" }
            span.str { (stored_markup(uri)) }
        }
    }
}

/// The stored string in the shared syntax dress: scheme tertiary, delimiters
/// accent, keys bold, percent escapes dimmed to the encoding noise they are,
/// registrable domains bold but never washed. Nothing here is decoded — this
/// line's whole job is to be the characters.
fn stored_markup(uri: &UriView) -> Markup {
    html! {
        span.sch { (uri.prefix) }
        @for slice in &uri.slices {
            @if !slice.delim.is_empty() { span.dl { (slice.delim) } }
            @if let Some(k) = &slice.key { span.k { (k) } }
            @if slice.equals { span.dl { "=" } }
            (stored_value(&slice.value, slice.role))
        }
    }
}

fn stored_value(value: &str, role: Role) -> Markup {
    let escapes = escape_runs(value);
    html! {
        @for (text, is_escape) in escapes {
            @if is_escape { span.pct { (text) } }
            @else if role == Role::Userinfo { span.usr { (text) } }
            @else if role == Role::Port { span.port { (text) } }
            @else { (text) }
        }
    }
}

/// Split a stored value into alternating plain and `%NN`-escape runs.
fn escape_runs(value: &str) -> Vec<(String, bool)> {
    let bytes = value.as_bytes();
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let escape = bytes[i] == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit();
        let take = if escape {
            3
        } else {
            value[i..].chars().next().map_or(1, char::len_utf8)
        };
        let chunk = &value[i..i + take];
        match out.last_mut() {
            Some((prev, was)) if *was == escape => prev.push_str(chunk),
            _ => out.push((chunk.to_string(), escape)),
        }
        i += take;
    }
    out
}

// --------------------------------------------------------------------------
// The cast: naming the marked characters
// --------------------------------------------------------------------------

/// Why a marked character is in the cast at all — the story its entry tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CastKind {
    /// A space stored as `%20` (the dotted receipt).
    Space,
    /// Literal spaces used as padding (the red run).
    Padding,
    /// An escape decoding to something invisible or direction-changing.
    Hidden,
    /// A structure character kept escaped so it cannot redraw the URI.
    Kept,
    /// An escape whose bytes are not valid text — nothing honest to name.
    Undecodable,
    /// A hidden character in a Text snippet: kept in the text, marked by its
    /// escape, and explained by what it does.
    Snippet,
    /// A joiner in a Text snippet where spelling puts one ([`spelled`]):
    /// marked in the quiet word tier, named and written out as a Snippet is.
    Spelling,
    /// A variation selector completing a registered sequence with the
    /// character before it: drawn as part of that character, never marked,
    /// listed under the Variant Forms fact.
    Variant,
}

/// Where an entry's character sits, for the "in the path" clause.
#[derive(Clone, PartialEq, Eq)]
enum CastPlace {
    Path,
    Username,
    Fragment,
    Query,
    Address,
    Key(String),
}

/// One uncommon character the card marked, named. Identical characters
/// collapse to one entry with a count; every mark that drew the character
/// points here through its `data-tell`.
struct CastEntry {
    id: String,
    ch: char,
    /// The character a [`CastKind::Variant`] selector picks a form of.
    base: Option<char>,
    stored: String,
    kind: CastKind,
    count: usize,
    places: Vec<CastPlace>,
}

/// What [`char_dress`] names a code point with no character behind it.
const UNASSIGNED: &str = "unassigned code point";

/// The Unicode-chart dress for a character you cannot see: the short symbol
/// worn by the dotted tile, and a lowercase name for the prose. Characters
/// outside the table keep their hex digits as the symbol.
fn char_dress(c: char) -> (String, String) {
    let (sym, name) = match c {
        ' ' => ("SP", "space"),
        '\t' => ("TAB", "tab"),
        '\n' => ("LF", "line feed"),
        '\r' => ("CR", "carriage return"),
        // The other controls by their Unicode aliases (NameAliases.txt): the
        // abbreviation for the tile, the control name for the prose.
        '\u{0000}' => ("NUL", "null"),
        '\u{0001}' => ("SOH", "start of heading"),
        '\u{0002}' => ("STX", "start of text"),
        '\u{0003}' => ("ETX", "end of text"),
        '\u{0004}' => ("EOT", "end of transmission"),
        '\u{0005}' => ("ENQ", "enquiry"),
        '\u{0006}' => ("ACK", "acknowledge"),
        '\u{0007}' => ("BEL", "alert"),
        '\u{0008}' => ("BS", "backspace"),
        '\u{000b}' => ("VT", "line tabulation"),
        '\u{000c}' => ("FF", "form feed"),
        '\u{000e}' => ("SO", "shift out"),
        '\u{000f}' => ("SI", "shift in"),
        '\u{0010}' => ("DLE", "data link escape"),
        '\u{0011}' => ("DC1", "device control one"),
        '\u{0012}' => ("DC2", "device control two"),
        '\u{0013}' => ("DC3", "device control three"),
        '\u{0014}' => ("DC4", "device control four"),
        '\u{0015}' => ("NAK", "negative acknowledge"),
        '\u{0016}' => ("SYN", "synchronous idle"),
        '\u{0017}' => ("ETB", "end of transmission block"),
        '\u{0018}' => ("CAN", "cancel"),
        '\u{0019}' => ("EOM", "end of medium"),
        '\u{001a}' => ("SUB", "substitute"),
        '\u{001c}' => ("FS", "information separator four"),
        '\u{001d}' => ("GS", "information separator three"),
        '\u{001e}' => ("RS", "information separator two"),
        '\u{001f}' => ("US", "information separator one"),
        '\u{001b}' => ("ESC", "escape character"),
        '\u{007f}' => ("DEL", "delete"),
        '\u{0080}' => ("PAD", "padding character"),
        '\u{0081}' => ("HOP", "high octet preset"),
        '\u{0082}' => ("BPH", "break permitted here"),
        '\u{0083}' => ("NBH", "no break here"),
        '\u{0084}' => ("IND", "index"),
        '\u{0085}' => ("NEL", "next line"),
        '\u{0086}' => ("SSA", "start of selected area"),
        '\u{0087}' => ("ESA", "end of selected area"),
        '\u{0088}' => ("HTS", "character tabulation set"),
        '\u{0089}' => ("HTJ", "character tabulation with justification"),
        '\u{008a}' => ("VTS", "line tabulation set"),
        '\u{008b}' => ("PLD", "partial line forward"),
        '\u{008c}' => ("PLU", "partial line backward"),
        '\u{008d}' => ("RI", "reverse line feed"),
        '\u{008e}' => ("SS2", "single shift two"),
        '\u{008f}' => ("SS3", "single shift three"),
        '\u{0090}' => ("DCS", "device control string"),
        '\u{0091}' => ("PU1", "private use one"),
        '\u{0092}' => ("PU2", "private use two"),
        '\u{0093}' => ("STS", "set transmit state"),
        '\u{0094}' => ("CCH", "cancel character"),
        '\u{0095}' => ("MW", "message waiting"),
        '\u{0096}' => ("SPA", "start of guarded area"),
        '\u{0097}' => ("EPA", "end of guarded area"),
        '\u{0098}' => ("SOS", "start of string"),
        '\u{0099}' => ("SGC", "single graphic character introducer"),
        '\u{009a}' => ("SCI", "single character introducer"),
        '\u{009b}' => ("CSI", "control sequence introducer"),
        '\u{009c}' => ("ST", "string terminator"),
        '\u{009d}' => ("OSC", "operating system command"),
        '\u{009e}' => ("PM", "privacy message"),
        '\u{009f}' => ("APC", "application program command"),
        '\u{00a0}' => ("NBSP", "no-break space"),
        '\u{00ad}' => ("SHY", "soft hyphen"),
        '\u{034f}' => ("CGJ", "combining grapheme joiner"),
        '\u{061c}' => ("ALM", "Arabic letter mark"),
        '\u{180e}' => ("MVS", "Mongolian vowel separator"),
        '\u{2000}' => ("NQSP", "en quad"),
        '\u{2001}' => ("MQSP", "em quad"),
        '\u{2002}' => ("ENSP", "en space"),
        '\u{2003}' => ("EMSP", "em space"),
        '\u{2004}' => ("3/MSP", "three-per-em space"),
        '\u{2005}' => ("4/MSP", "four-per-em space"),
        '\u{2006}' => ("6/MSP", "six-per-em space"),
        '\u{2007}' => ("FSP", "figure space"),
        '\u{2008}' => ("PSP", "punctuation space"),
        '\u{2009}' => ("THSP", "thin space"),
        '\u{200a}' => ("HSP", "hair space"),
        '\u{200b}' => ("ZWSP", "zero-width space"),
        '\u{200c}' => ("ZWNJ", "zero-width non-joiner"),
        '\u{200d}' => ("ZWJ", "zero-width joiner"),
        '\u{200e}' => ("LRM", "left-to-right mark"),
        '\u{200f}' => ("RLM", "right-to-left mark"),
        '\u{2028}' => ("LS", "line separator"),
        '\u{2029}' => ("PS", "paragraph separator"),
        '\u{202a}' => ("LRE", "left-to-right embedding"),
        '\u{202b}' => ("RLE", "right-to-left embedding"),
        '\u{202c}' => ("PDF", "pop directional formatting"),
        '\u{202d}' => ("LRO", "left-to-right override"),
        '\u{202e}' => ("RLO", "right-to-left override"),
        '\u{202f}' => ("NNBSP", "narrow no-break space"),
        '\u{205f}' => ("MMSP", "medium mathematical space"),
        '\u{2060}' => ("WJ", "word joiner"),
        '\u{2066}' => ("LRI", "left-to-right isolate"),
        '\u{2067}' => ("RLI", "right-to-left isolate"),
        '\u{2068}' => ("FSI", "first strong isolate"),
        '\u{2069}' => ("PDI", "pop directional isolate"),
        '\u{3000}' => ("IDSP", "ideographic space"),
        '\u{3164}' => ("HF", "Hangul filler"),
        '\u{feff}' => ("BOM", "byte order mark"),
        '&' => ("&", "ampersand"),
        '=' => ("=", "equals sign"),
        '#' => ("#", "number sign"),
        '%' => ("%", "percent sign"),
        '\u{180b}' => ("FVS1", "Mongolian free variation selector one"),
        '\u{180c}' => ("FVS2", "Mongolian free variation selector two"),
        '\u{180d}' => ("FVS3", "Mongolian free variation selector three"),
        '\u{180f}' => ("FVS4", "Mongolian free variation selector four"),
        '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}' => {
            let n = match c as u32 {
                v @ 0xfe00..=0xfe0f => v - 0xfe00 + 1,
                v => v - 0xe0100 + 17,
            };
            return (format!("VS{n}"), format!("variation selector-{n}"));
        }
        // A tag character mirrors an ASCII one, which its name shows: a run
        // of them can spell text no one sees.
        '\u{e0020}' => return (format!("{:04X}", c as u32), "tag space".to_string()),
        '\u{e0021}'..='\u{e007e}' => {
            let ascii = char::from_u32(c as u32 - 0xe0000).unwrap_or('?');
            return (format!("{:04X}", c as u32), format!("tag {ascii}"));
        }
        // Unicode's own names, where it gives no abbreviation.
        _ => {
            let name = match c {
                '\u{115f}' => "Hangul choseong filler",
                '\u{1160}' => "Hangul jungseong filler",
                '\u{17b4}' => "Khmer vowel inherent AQ",
                '\u{17b5}' => "Khmer vowel inherent AA",
                '\u{2061}' => "function application",
                '\u{2062}' => "invisible times",
                '\u{2063}' => "invisible separator",
                '\u{2064}' => "invisible plus",
                '\u{206a}' => "inhibit symmetric swapping",
                '\u{206b}' => "activate symmetric swapping",
                '\u{206c}' => "inhibit Arabic form shaping",
                '\u{206d}' => "activate Arabic form shaping",
                '\u{206e}' => "national digit shapes",
                '\u{206f}' => "nominal digit shapes",
                '\u{ffa0}' => "halfwidth Hangul filler",
                '\u{fff9}' => "interlinear annotation anchor",
                '\u{fffa}' => "interlinear annotation separator",
                '\u{fffb}' => "interlinear annotation terminator",
                '\u{e0001}' => "language tag",
                '\u{e007f}' => "cancel tag",
                // The rest of the hidden ranges: slots Unicode has not filled.
                _ => UNASSIGNED,
            };
            return (format!("{:04X}", c as u32), name.to_string());
        }
    };
    (sym.to_string(), name.to_string())
}

/// The `data-tell` id and hover title for a marked escape run. The run's
/// first character names it, so every mark drawing the same character points
/// at the same cast entry.
fn mark_meta(run: &str) -> (String, String) {
    match urlview::escape_run_pairs(run).first() {
        Some((c, _)) if *c == char::REPLACEMENT_CHARACTER => {
            ("ufffd".to_string(), "undecodable bytes".to_string())
        }
        Some((c, _)) => {
            let (_, name) = char_dress(*c);
            (
                format!("u{:04x}", *c as u32),
                format!("{name} U+{:04X}", *c as u32),
            )
        }
        None => (String::new(), String::new()),
    }
}

fn place_of(slice: &urlview::Slice) -> CastPlace {
    if let Some(k) = &slice.key {
        return CastPlace::Key(k.clone());
    }
    match slice.role {
        Role::Path => CastPlace::Path,
        Role::Userinfo => CastPlace::Username,
        Role::Fragment => CastPlace::Fragment,
        Role::Query => CastPlace::Query,
        _ => CastPlace::Address,
    }
}

/// Walk the same display pieces the card draws and collect one entry per
/// distinct marked character. Hosts and ports never render marks (the host
/// has the IDN machinery instead), so they contribute nothing.
fn cast_entries(uri: &UriView) -> Vec<CastEntry> {
    let mut out: Vec<CastEntry> = Vec::new();
    let mut note = |ch: char,
                    base: Option<char>,
                    stored: String,
                    kind: CastKind,
                    place: CastPlace,
                    n: usize| {
        let id = match (kind, base) {
            (CastKind::Padding, _) => "pad".to_string(),
            (CastKind::Variant, Some(b)) => variant_id(b, ch),
            _ => mark_id(ch),
        };
        match out.iter_mut().find(|e| e.id == id) {
            Some(e) => {
                e.count += n;
                if !e.places.contains(&place) {
                    e.places.push(place);
                }
            }
            None => out.push(CastEntry {
                id,
                ch,
                base,
                stored,
                kind,
                count: n,
                places: vec![place],
            }),
        }
    };
    for slice in &uri.slices {
        if matches!(slice.role, Role::Host | Role::Port) {
            continue;
        }
        let place = place_of(slice);
        // A key's hidden characters mark red in the render (key_reading), so
        // they answer here like any other mark. Keys are otherwise verbatim —
        // only the invisible arm can produce an entry.
        if let Some(k) = &slice.key {
            for piece in urlview::key_reading(k) {
                if let Piece::BadEscape(s) = piece {
                    for (c, raw) in urlview::escape_run_pairs(&s) {
                        note(c, None, raw, CastKind::Hidden, place.clone(), 1);
                    }
                }
            }
        }
        for piece in &slice.display {
            match piece {
                Piece::DecodedSpace => {
                    note(
                        ' ',
                        None,
                        "%20".to_string(),
                        CastKind::Space,
                        place.clone(),
                        1,
                    );
                }
                Piece::Padding(s) => {
                    note(
                        ' ',
                        None,
                        s.clone(),
                        CastKind::Padding,
                        place.clone(),
                        s.chars().count(),
                    );
                }
                Piece::Escape(s) => {
                    for (c, raw) in urlview::escape_run_pairs(s) {
                        let kind = if c == char::REPLACEMENT_CHARACTER {
                            CastKind::Undecodable
                        } else {
                            CastKind::Kept
                        };
                        note(c, None, raw, kind, place.clone(), 1);
                    }
                }
                Piece::BadEscape(s) => {
                    for (c, raw) in urlview::escape_run_pairs(s) {
                        note(c, None, raw, CastKind::Hidden, place.clone(), 1);
                    }
                }
                Piece::Variant(s) => {
                    let mut pair = s.chars();
                    if let (Some(b), Some(c)) = (pair.next(), pair.next()) {
                        note(
                            c,
                            Some(b),
                            String::new(),
                            CastKind::Variant,
                            place.clone(),
                            1,
                        );
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// The cast, in note 28's dress: for an invisible character, the dotted-square
/// symbol tile every Unicode chart uses beside one plain field holding the
/// actual character — which appears empty, on purpose. A printable kept escape
/// is its own proof and gets one plain tile.
///
/// With the script running (the user's call, 2026-08-20): a sole entry shows
/// outright — one character to explain needs no ceremony — while several
/// collapse to a compact index of clickable symbol tiles, each opening the
/// entry that names it, the same wiring the marks in the values use. The
/// no-JS page shows the list in full and drops the index instead — that split
/// lives in the stylesheet, keyed on `html.js`.
///
/// `bare` is the http(s) dress (design note 30, round 3): the cast sits on
/// the open card under the hero, so it stays entirely quiet until a marked
/// character is clicked — no index row, no solo pre-show — and the marks in
/// the hero are the whole affordance.
fn cast_list(uri: &UriView, bare: bool) -> Markup {
    let entries = cast_entries(uri);
    let solo = !bare && entries.len() == 1;
    html! {
        @if !entries.is_empty() {
            div.pv-cast {
                @if !bare && entries.len() > 1 { (cast_index(&entries)) }
                @for e in &entries {
                    (cast_entry(e, EntryDress { solo, ..EntryDress::default() }))
                }
            }
        }
    }
}

/// The index a many-character cast opens with: every entry's symbol tile in
/// one row, each carrying the `data-tell` that preview.js already wires — so
/// clicking a tile answers exactly the way clicking the character in the
/// value does.
fn cast_index(entries: &[CastEntry]) -> Markup {
    html! {
        div.pv-index {
            @for e in entries {
                @let (sym, name) = char_dress(e.ch);
                @let title = match e.kind {
                    CastKind::Undecodable => "undecodable bytes".to_string(),
                    CastKind::Padding => format!("{name} U+{:04X}, padding", e.ch as u32),
                    _ => format!("{name} U+{:04X}", e.ch as u32),
                };
                @let warn = matches!(e.kind, CastKind::Hidden | CastKind::Padding | CastKind::Snippet);
                @if e.kind == CastKind::Kept {
                    span.tile.lit data-tell=(e.id) title=(title) { (e.ch) }
                } @else if e.kind == CastKind::Undecodable {
                    span.tile.sym data-tell=(e.id) title=(title) { "?" }
                } @else if warn {
                    span.tile.sym.warn data-tell=(e.id) title=(title) { (sym) }
                } @else {
                    span.tile.sym data-tell=(e.id) title=(title) { (sym) }
                }
            }
        }
    }
}

/// How a cast entry is dressed where it is drawn.
#[derive(Clone, Copy, Default)]
struct EntryDress {
    /// Shown outright: the one entry there is.
    solo: bool,
    /// The soft kinds in gray, as the create form draws them, where the page
    /// treats them apart from the rest (the no-JS step).
    soft: bool,
    /// The text is an address, so a hidden character's percent form is the
    /// one it stores ([`copy_forms`]).
    url: bool,
}

/// A text's hidden character is named, written three ways ([`copy_forms`]),
/// and explained, as the create form's entry does it. The other kinds keep
/// one sentence.
fn cast_entry(e: &CastEntry, dress: EntryDress) -> Markup {
    let EntryDress { solo, soft, url } = dress;
    let snippet = matches!(e.kind, CastKind::Snippet | CastKind::Spelling);
    // A spelling joiner is always gray: no page counts it with the rest.
    let soft =
        e.kind == CastKind::Spelling || (soft && e.kind == CastKind::Snippet && is_soft(e.ch));
    let warn = !soft
        && matches!(
            e.kind,
            CastKind::Hidden | CastKind::Padding | CastKind::Snippet
        );
    let (sym, name) = char_dress(e.ch);
    let name = if e.kind == CastKind::Undecodable {
        "undecodable bytes".to_string()
    } else {
        name
    };
    let mut class = String::from("entry");
    if warn {
        class.push_str(" warn");
    }
    if soft {
        class.push_str(" soft");
    }
    if e.kind == CastKind::Spelling {
        class.push_str(" word");
    }
    if solo {
        class.push_str(" solo");
    }
    html! {
        div class=(class) data-name=(e.id) {
            span.tiles {
                @if e.kind == CastKind::Kept {
                    span.tile.lit { (e.ch) }
                } @else if e.kind == CastKind::Undecodable {
                    // No character exists to put in a box — a replacement
                    // mark here would claim one does. The dotted square asks
                    // the question instead.
                    span.tile.sym { "?" }
                } @else if let (CastKind::Variant, Some(base)) = (e.kind, e.base) {
                    // The pair together: the box shows the form it picks.
                    span.tile.sym { (sym) }
                    span.tile.raw { (base) (e.ch) }
                } @else {
                    span.tile.sym { (sym) }
                    // HTML cannot carry a NUL (the parser makes it U+FFFD),
                    // so its box stays empty rather than show a mark.
                    span.tile.raw { @if e.ch != '\0' { (e.ch) } }
                }
            }
            @if snippet {
                span.what {
                    b { (name) }
                    (copy_forms(e.ch, url))
                    span.after {
                        @if e.kind == CastKind::Spelling { (SPELLING_MEANING) } @else { (char_meaning(e.ch)) } "."
                        @if e.count == 2 { " It appears twice." }
                        @else if e.count > 2 { " It appears " (e.count) " times." }
                        " The empty box is the character."
                    }
                }
            } @else {
                span.what {
                    b { (name) } " "
                    @if e.kind != CastKind::Undecodable {
                        span.cp { "U+" (format!("{:04X}", e.ch as u32)) } " "
                    }
                    "— " (cast_prose(e)) (cast_tail(e))
                    @if e.kind == CastKind::Hidden { ". The empty box is the character." }
                    @if e.kind == CastKind::Variant { ". The box shows the form it picks." }
                }
            }
        }
    }
}

/// The three ways to write a hidden character, each over a caption saying
/// where it is written that way, in the create form's order. The one this
/// kind of link stores wears the mark's red: the percent form in an address,
/// the code escape in a text. Plain text without the script, to select;
/// app.js and text.js make each a button that copies it.
fn copy_forms(c: char, url: bool) -> Markup {
    let pct: String = c
        .encode_utf8(&mut [0; 4])
        .bytes()
        .map(|b| format!("%{b:02X}"))
        .collect();
    let forms = [
        (format!("U+{:04X}", c as u32), "in Unicode", false),
        (format!("\\u{{{:X}}}", c as u32), "in code", !url),
        (pct, "in a URL", url),
    ];
    html! {
        span.forms {
            @for (text, place, bad) in forms {
                span.form {
                    code class=[bad.then_some("bad")] { (text) }
                    small { span.now { (place) } }
                }
            }
        }
    }
}

fn cast_prose(e: &CastEntry) -> Markup {
    html! {
        @match e.kind {
            CastKind::Space => { "stored as " code { "%20" } }
            CastKind::Padding => { "literal, used as padding" }
            CastKind::Hidden => { "stored as " code { (e.stored) } }
            // Written out by copy_forms instead.
            CastKind::Snippet | CastKind::Spelling => {}
            CastKind::Variant => { (variant_phrase(e.base, e.ch)) }
            CastKind::Kept => {
                "kept escaped as " code { (e.stored) }
                " so it cannot read as " (structure_reason(e.ch))
            }
            CastKind::Undecodable => {
                "kept escaped as " code { (e.stored) }
                " — the bytes are not valid text"
            }
        }
    }
}

/// What a joiner does where spelling puts it ([`spelled`]), in place of
/// [`char_meaning`]'s warning.
const SPELLING_MEANING: &str = "It sets how the letters beside it join or combine. Persian, Hindi \
     and many other languages write it inside words, and here it sits where that spelling puts it";

/// What a hidden character in a snippet does, in one sentence: the reason it
/// is marked at all.
fn char_meaning(c: char) -> &'static str {
    match c {
        '\0' => "Many programs stop reading at it, so the text after it can vanish",
        '\r' => {
            "In a terminal it returns to the start of the line, so the text after it \
             can print over the text before it"
        }
        '\u{00ad}' => "It shows only where a line happens to break",
        '\u{00a0}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}' => {
            "It looks like a space but is a different character"
        }
        '\u{061c}'
        | '\u{200e}'
        | '\u{200f}'
        | '\u{202a}'..='\u{202e}'
        | '\u{2066}'..='\u{2069}' => {
            "It changes the direction of the text around it, so the order you see \
             can differ from the order stored"
        }
        '\u{2028}' | '\u{2029}' => "Some programs break the line here and others do not",
        '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}' => {
            "It changes how the character before it is drawn, and a run of them can \
             carry hidden data"
        }
        '\u{e0000}'..='\u{e007f}' => {
            "It is a tag character: it draws nothing, and a run of them can spell hidden text"
        }
        '\u{0000}'..='\u{001f}' | '\u{007f}'..='\u{009f}' => {
            "It is a control code with no visible form"
        }
        _ => "It draws nothing, so two texts that look the same can differ",
    }
}

/// The kinds pasted text often holds for a reason: spaces that do not break,
/// and soft hyphens. The create form gives them a gray tick, counts them
/// apart from the rest, and its Remove leaves them in.
pub(crate) fn is_soft(c: char) -> bool {
    matches!(
        c,
        '\u{00a0}' | '\u{00ad}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

/// True when a hidden character inside a domain is dropped by the URL
/// parser (IDNA ignores it), so the address still parses, to the domain
/// without it. Every other hidden character makes the address invalid.
pub(crate) fn host_drops(c: char) -> bool {
    url::Url::parse(&format!("https://exa{c}mple.com/"))
        .is_ok_and(|u| u.host_str() == Some("example.com"))
}

/// What app.js needs to mark the create form's hidden characters as this
/// server marks a snippet, as JSON for the landing page's `yuiolink-chars`
/// meta: the hidden code points and the soft ones, as `[first, last]`
/// ranges; the ones a domain drops; the bases VS15 and VS16 complete (the
/// emoji list registers both styles for each); where to fetch the joining
/// table ([`joining::client_table`]) and what a joiner spelling puts in a
/// word does; each character's name where
/// it has one beyond the formula app.js shares (variation selectors, tag
/// characters, hex digits); what each one does; and where to fetch the other registered
/// variation sequences. Built once, from the same functions the server marks
/// by, so the two never disagree.
pub(crate) fn char_table() -> &'static str {
    static TABLE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let hidden: Vec<char> = (0..=0x10ffff_u32)
            .filter_map(char::from_u32)
            .filter(|&c| urlview::is_invisible(c))
            .collect();
        let ranges = |keep: &dyn Fn(char) -> bool| {
            let mut out: Vec<[u32; 2]> = Vec::new();
            for &c in hidden.iter().filter(|&&c| keep(c)) {
                match out.last_mut() {
                    Some(r) if r[1] + 1 == c as u32 => r[1] = c as u32,
                    _ => out.push([c as u32, c as u32]),
                }
            }
            out
        };
        let names: serde_json::Map<String, serde_json::Value> = hidden
            .iter()
            .filter_map(|&c| {
                let (sym, name) = char_dress(c);
                let formula = name == UNASSIGNED
                    || name.starts_with("variation selector-")
                    || ('\u{e0020}'..='\u{e007e}').contains(&c);
                (!formula).then(|| ((c as u32).to_string(), serde_json::json!([sym, name])))
            })
            .collect();
        let mut meanings: Vec<(&str, Vec<[u32; 2]>)> = Vec::new();
        for &c in &hidden {
            let text = char_meaning(c);
            if !meanings.iter().any(|(t, _)| *t == text) {
                meanings.push((text, ranges(&|d| char_meaning(d) == text)));
            }
        }
        serde_json::json!({
            "hidden": ranges(&|_| true),
            "soft": ranges(&is_soft),
            "hostDrops": ranges(&host_drops),
            "emojiBases": variation::emoji_bases('\u{fe0f}'),
            "joining": asset_url("/static/joining.json"),
            "variants": asset_url("/static/variations.json"),
            "names": names,
            "meanings": meanings,
            "spelling": SPELLING_MEANING,
        })
        .to_string()
    })
}

/// The count and place clauses: "…, twice, in the path".
fn cast_tail(e: &CastEntry) -> Markup {
    html! {
        @if e.count == 2 { ", twice" }
        @else if e.count > 2 { ", " (e.count) " times" }
        @if e.places.len() == 1 { ", in " (place_markup(&e.places[0])) }
        @else if e.places.len() > 1 { ", in " (e.places.len()) " places" }
    }
}

/// The place words wear the role ink of the region they name, matching the
/// hero: path green, fragment teal, the query the key violet (the nearest hue
/// the region has), the username the danger red its own render uses. The
/// address — the non-web catch-all — stays plain.
fn place_markup(p: &CastPlace) -> Markup {
    html! {
        @match p {
            CastPlace::Path => { span.pl-path { "the path" } }
            CastPlace::Username => { span.pl-user { "the username" } }
            CastPlace::Fragment => { span.pl-frag { "the fragment" } }
            CastPlace::Query => { span.pl-query { "the query" } }
            CastPlace::Address => { "the address" }
            // The key wears its own ink here too, matching the hero — read
            // through key_reading, so a hidden character inside the key is
            // red here exactly as it is up there, and the rest stays violet.
            CastPlace::Key(k) => { code.k { (pieces(&urlview::key_reading(k), PieceStyle::Slice)) } }
        }
    }
}

/// What decoding this structure character would have redrawn.
fn structure_reason(c: char) -> &'static str {
    match c {
        '&' => "a new parameter",
        '=' => "a key taking a value",
        '#' => "a fragment starting",
        '%' => "another escape starting",
        _ => "the URL's own structure",
    }
}

// --------------------------------------------------------------------------
// Chips
// --------------------------------------------------------------------------

/// Facts keep the pill; warnings are the card speaking plainly — a bare red
/// icon and words, no background. The contrast carries the meaning.
fn chip_row(uri: &UriView, numbers: &[phone::Number]) -> Markup {
    let pooled = numbers.len() == 1;
    let entries = cast_entries(uri);
    let variants = variant_ids(&entries);
    let chips = html! {
        @for hazard in &uri.hazards { (warn_chip(*hazard, &entries)) }
        @if let Some(ids) = &variants { (variant_fact(ids)) }
        @if pooled { (number_chips(&numbers[0])) }
    };
    let empty = uri.hazards.is_empty() && variants.is_none() && !pooled;
    html! { @if !empty { div.pv-facts { (chips) } } }
}

/// The ids of every registered-sequence entry, for the Variant Forms fact to
/// step through; `None` when there are none.
fn variant_ids(entries: &[CastEntry]) -> Option<String> {
    let ids: Vec<&str> = entries
        .iter()
        .filter(|e| e.kind == CastKind::Variant)
        .map(|e| e.id.as_str())
        .collect();
    (!ids.is_empty()).then(|| ids.join(" "))
}

/// A fact, not a warning: the text holds registered variation sequences,
/// drawn as the forms they pick. Clicking steps through their entries, so a
/// selector stays discoverable even where the font cannot draw its form.
fn variant_fact(ids: &str) -> Markup {
    html! { span.pv-fact data-cast=(ids) { "Variant Forms" } }
}

/// A number's own chips: where it is, and what kind of line it is. Premium Rate
/// is the one that warns — and it warns for `sms:` as well as `tel:`, because
/// reverse-billed messaging is a real subscription trap.
fn number_chips(n: &phone::Number) -> Markup {
    html! {
        @if let Some(r) = &n.region {
            // A flag is a region's own mark, and it carries its own shape --
            // boxing it in a pill as well reads as two containers around one
            // fact. The chip stands bare; the type chip beside it keeps the pill.
            span.pv-fact.region { span.flag { (r.flag) } " " (r.name) }
        }
        @if let Some(class) = n.class {
            @if class.is_warning() {
                span.pv-fact.warn { (alert_icon()) (class.label()) }
            } @else {
                span.pv-fact { (class.label()) }
            }
        }
    }
}

fn warn_chip(hazard: Hazard, entries: &[CastEntry]) -> Markup {
    let words = match hazard {
        Hazard::NotEncrypted => "Not Encrypted",
        Hazard::UsernameInTheAddress => "Username in the Address",
        Hazard::HiddenCharacters => "Hidden Characters",
        Hazard::PaddedWithSpaces => "Padded With Spaces",
        Hazard::CarriesAnotherAddress => "Carries Another Address",
    };
    // The chips with a note behind them carry its name; preview.js makes
    // them controls, and without the script the note shows in full anyway.
    let note = match hazard {
        Hazard::UsernameInTheAddress => Some("user"),
        Hazard::CarriesAnotherAddress => Some("carries"),
        _ => None,
    };
    // The chips whose evidence lives in the cast carry their entries' ids;
    // preview.js steps through them on click, the same deck the marks open.
    let cast = match hazard {
        Hazard::HiddenCharacters => {
            let ids: Vec<&str> = entries
                .iter()
                .filter(|e| e.kind == CastKind::Hidden)
                .map(|e| e.id.as_str())
                .collect();
            (!ids.is_empty()).then(|| ids.join(" "))
        }
        Hazard::PaddedWithSpaces => entries
            .iter()
            .any(|e| e.kind == CastKind::Padding)
            .then(|| "pad".to_string()),
        _ => None,
    };
    html! {
        span.pv-fact.warn data-note=[note] data-cast=[cast] {
            @if hazard == Hazard::NotEncrypted { (open_padlock_icon()) } @else { (alert_icon()) }
            (words)
        }
    }
}

fn alert_icon() -> Markup {
    html! {
        svg width="12" height="12" viewBox="0 0 16 16" fill="none" aria-hidden="true" {
            circle cx="8" cy="8" r="6.6" stroke="currentColor" stroke-width="1.4" {}
            path d="M8 4.6v4.2" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" {}
            circle cx="8" cy="11.2" r=".95" fill="currentColor" {}
        }
    }
}

/// A ringed "i": the soft kinds, noted rather than warned about.
fn info_icon() -> Markup {
    html! {
        svg width="12" height="12" viewBox="0 0 16 16" fill="none" aria-hidden="true" {
            circle cx="8" cy="8" r="6.6" stroke="currentColor" stroke-width="1.4" {}
            circle cx="8" cy="4.9" r=".95" fill="currentColor" {}
            path d="M8 7.4v4" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" {}
        }
    }
}

/// A wedge, the shape a joiner's mark takes: the joiners spelling puts in
/// words.
fn wedge_icon() -> Markup {
    html! {
        svg width="12" height="12" viewBox="0 0 16 16" fill="none" aria-hidden="true" {
            path d="M3.2 4.4h9.6L8 11.2z" fill="currentColor" {}
        }
    }
}

fn open_padlock_icon() -> Markup {
    html! {
        svg width="12" height="12" viewBox="0 0 16 16" fill="none" aria-hidden="true" {
            path d="M4.4 7.2V5.1a3.6 3.6 0 0 1 6.4-2.2" stroke="currentColor"
                stroke-width="1.5" stroke-linecap="round" {}
            rect x="3.1" y="7.2" width="9.8" height="6.4" rx="1.8" stroke="currentColor"
                stroke-width="1.5" {}
        }
    }
}

// --------------------------------------------------------------------------
// Notes
// --------------------------------------------------------------------------

/// A note appears only where the standard opens a gap between what is shown and
/// what is true. Nowhere else: a sentence under every card would train the eye
/// to skip the ones that matter.
fn notes(uri: &UriView) -> Markup {
    let mut out: Vec<Markup> = Vec::new();
    match uri.scheme.as_str() {
        "magnet" => out.push(html! {
            "Only " code { "xt" } " identifies the data. " code { "dn" } " is a name the "
            "link's creator chose, and it does not have to match what arrives."
        }),
        "mailto" => {
            if uri.recipients().count() > 1 || uri.param("cc").is_some() {
                out.push(html! {
                    "Every address listed receives the message, and each can see the others."
                    @if uri.param("bcc").is_some() {
                        " A " code { "bcc" } " address receives it hidden from the others."
                    }
                });
            }
            let subject = uri.param("subject").is_some();
            let body = uri.param("body").is_some();
            if subject || body {
                out.push(html! {
                    "The "
                    @if subject { code { "subject" } }
                    @if subject && body { " and " }
                    @if body { code { "body" } }
                    @if subject && body { " are" } @else { " is" }
                    " pre-written by the link's creator — a message sent from here goes out "
                    "as you."
                });
            }
        }
        "sms" => {
            if uri.recipients().count() > 1 {
                out.push(html! {
                    "One message goes to every number listed — anything sent goes out from "
                    "your number."
                });
            } else if uri.param("body").is_some() {
                out.push(html! {
                    "The " code { "body" } " is the text of the message, written by the "
                    "link's creator — anything sent goes out from your number."
                });
            }
        }
        "tel" => {
            if let Some(ext) = uri.slices.iter().find(|s| s.key.as_deref() == Some("ext")) {
                out.push(html! {
                    "The extension, " (ext.value) ", is dialed after the call connects."
                });
            }
        }
        _ => {}
    }

    html! { @for note in out { span.pv-note { (note) } } }
}

/// The two hazard notes fold behind their chips (the user's call,
/// 2026-08-24): the chip warns, clicking it explains. preview.js wires the
/// chips; the no-JS page shows the notes in full — the split lives in the
/// stylesheet, keyed on `html.js`, the same deck the cast uses.
fn hazard_notes(uri: &UriView) -> Markup {
    let mut out: Vec<(&str, Markup)> = Vec::new();
    if uri.has(Hazard::UsernameInTheAddress) {
        let domain = uri.card_domain();
        out.push((
            "user",
            html! {
                "Text before the " code { "@" } " is a login name, not part of "
                "the address. The destination is " code { (domain) } "."
            },
        ));
    }
    if uri.has(Hazard::CarriesAnotherAddress) {
        out.push((
            "carries",
            html! {
                "One parameter is itself a complete web address on a different domain."
            },
        ));
    }
    html! {
        @if !out.is_empty() {
            div.pv-notes {
                @for (id, note) in &out { span.pv-note data-note-for=(id) { (note) } }
            }
        }
    }
}

// --------------------------------------------------------------------------
// The button
// --------------------------------------------------------------------------

/// The lead verb and the line under it.
///
/// The rule the whole tier rests on: **describe the scheme, never predict the
/// outcome.** We cannot see the reader's machine, so "opens your mail app" is a
/// claim about an unseen device. "An email address" is a published fact about
/// the string, and it is true whatever happens next.
struct Action {
    lead: String,
    what: String,
}

fn action(uri: &UriView, numbers: &[phone::Number]) -> Action {
    let generic = |what: &str| Action {
        lead: String::new(),
        what: what.to_string(),
    };
    match uri.scheme.as_str() {
        "mailto" => {
            let to: Vec<&urlview::Slice> = uri.recipients().collect();
            let cc = uri.param("cc").is_some();
            let count = to.len() + usize::from(cc);
            match count {
                0 => Action {
                    lead: "Draft a Message".into(),
                    what: "An email with no recipient".into(),
                },
                1 => Action {
                    lead: format!(
                        "Write to {}",
                        to.first()
                            .map(|s| s.value.clone())
                            .or_else(|| uri.param("cc").map(|s| s.value.clone()))
                            .unwrap_or_default()
                    ),
                    what: "An email address".into(),
                },
                n => Action {
                    lead: format!("Write to {n} addresses"),
                    what: "Email addresses".into(),
                },
            }
        }
        "tel" => Action {
            lead: format!(
                "Call {}",
                numbers.first().map(|n| n.headline.as_str()).unwrap_or("")
            ),
            what: "A phone number".into(),
        },
        // "Message", not "Text": Text is one of this site's two link kinds, and
        // a button that says it would be naming the wrong thing.
        "sms" => match numbers.len() {
            0 | 1 => Action {
                lead: format!(
                    "Message {}",
                    numbers.first().map(|n| n.headline.as_str()).unwrap_or("")
                ),
                what: "A phone number, for a message".into(),
            },
            n => Action {
                lead: format!("Message {n} numbers"),
                what: "Phone numbers, for one message".into(),
            },
        },
        "magnet" => generic("A file identified by its hash"),
        "ftp" | "ftps" => generic("An address on a file server"),
        "spotify" => generic(match uri.type_segment.as_deref() {
            Some("track") => "A track in Spotify's catalog",
            Some("album") => "An album in Spotify's catalog",
            Some("artist") => "An artist in Spotify's catalog",
            Some("playlist") => "A playlist in Spotify's catalog",
            Some("show") => "A show in Spotify's catalog",
            Some("episode") => "An episode in Spotify's catalog",
            _ => "Something in Spotify's catalog",
        }),
        "xmpp" => generic(if uri.param("join").is_some() {
            "A chat room on XMPP"
        } else {
            "An XMPP chat address"
        }),
        "matrix" => generic(match uri.type_segment.as_deref() {
            Some("u") => "A user on Matrix",
            Some("r") | Some("roomid") => "A room on Matrix",
            Some("e") => "An event in a Matrix room",
            _ => "A room, user, or event on Matrix",
        }),
        "irc" | "ircs" => generic(
            if uri
                .type_segment
                .as_deref()
                .is_some_and(|t| t.contains(",isnick"))
            {
                "A person on IRC"
            } else {
                "An IRC server or channel"
            },
        ),
        _ => generic("An address"),
    }
}

/// The action, full width. `preview.js` splits a blue Copy segment off the
/// right-hand end; without it this stays one button and the page still works.
fn action_button(uri: &UriView, href: &str, numbers: &[phone::Number]) -> Markup {
    if uri.tier == Tier::Web {
        return html! {
            a class=(GO_BTN) href=(href) rel="noopener noreferrer" { (continue_label(uri)) }
        };
    }
    let a = action(uri, numbers);
    html! {
        a class=(GO_BTN_2) href=(href) rel="noopener noreferrer" {
            span.lead {
                @if a.lead.is_empty() {
                    "Open Link " span.mid { "\u{b7}" } " "
                    span.sch-tag { (uri.scheme) ":" }
                } @else {
                    (a.lead)
                }
            }
            span.what { (a.what) }
        }
    }
}

/// Amber "Continue" (leave the site) and blue "Reveal" (stay, spend the use)
/// button class sets. Continue is an anchor; Reveal stays a POST form
/// (Post/Redirect/Get), so a link-unfurl crawler — which only GETs — can never
/// spend a use.
const GO_BTN: &str = "btn btn--go btn-block pv-btn btn-link go";
const GO_BTN_2: &str = "btn btn--go btn-block btn-2 pv-btn btn-link go";
const REVEAL_BTN: &str = "btn btn-block pv-btn";

fn continue_label(uri: &UriView) -> String {
    // Never print the deceptive domain on the button; say "Continue Anyway".
    if uri.idn_warning().is_some() {
        "Continue Anyway".to_string()
    } else {
        format!("Continue to {}", uri.card_domain())
    }
}

// --------------------------------------------------------------------------
// Values, in three dresses
// --------------------------------------------------------------------------

/// Which palette a value is being drawn in. The three registers share one
/// language and differ only in emphasis.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PieceStyle {
    /// The URL line: delimiters accent, escapes dim, the host washed once.
    Url,
    /// A headline: the local part at full color, the domain bold and washed.
    Headline,
    /// A slice row: the same, one size down and never washed.
    Slice,
}

/// A registered pair, drawn as the one character it is and wrapped so a click
/// opens the cast entry naming its form.
fn variant_span(pair: &str) -> Markup {
    let mut it = pair.chars();
    let (Some(base), Some(sel)) = (it.next(), it.next()) else {
        return html! { (pair) };
    };
    let (_, name) = char_dress(sel);
    html! {
        span.var data-tell=(variant_id(base, sel)) title=(format!("{name} U+{:04X}", sel as u32)) { (pair) }
    }
}

fn pieces(parts: &[Piece], style: PieceStyle) -> Markup {
    html! {
        @for p in parts {
            @match p {
                Piece::Text(s) => { (s) }
                Piece::Variant(s) => { (variant_span(s)) }
                // A space that was stored as %20 wears a dotted underline: a
                // receipt saying "this space is an escape in the link".
                //
                // Every mark also names itself: `data-tell` points at the cast
                // entry for its character (preview.js wires the click) and the
                // title is the hover crumb the no-JS page keeps.
                //
                // `.bad` is the hidden-character mark and nothing else wears
                // it: a padding run is plain spaces, so it is only `.pad`.
                Piece::DecodedSpace => { span.dsp data-tell="u0020" title="space U+0020" { " " } }
                Piece::Padding(s) => { span.pad data-tell="pad" title="space U+0020, padding" { (s) } }
                Piece::Escape(s) => {
                    @let (tell, title) = mark_meta(s);
                    @if style == PieceStyle::Url { span.pe data-tell=(tell) title=(title) { (s) } }
                    @else { span.pct data-tell=(tell) title=(title) { (s) } }
                }
                Piece::BadEscape(s) => {
                    @let (tell, title) = mark_meta(s);
                    span.bad data-tell=(tell) title=(title) { (s) }
                }
                Piece::Delim(s) => { span.dl { (s) } }
                Piece::Local(s) => {
                    @if style == PieceStyle::Url { (s) } @else { span.lp { (s) } }
                }
                Piece::Domain(s) => { span.reg { (s) } }
            }
        }
    }
}

/// How much of a destination the history row keeps, in characters: as much as
/// its ten lines show, the same cap app.js puts on a row's contents.
const DISPLAY_MAX_CHARS: usize = 1000;

/// A destination as the preview's URL line draws it, for the local-history row
/// to paint: the line's own markup read back into a tree, so the row wears
/// exactly the hero's dress with no second renderer to drift from it.
///
/// Only classes cross. The preview's edit wrapper (`hp`) keeps its place but
/// not its class, since in a row it is not a control. Text stops at
/// [`DISPLAY_MAX_CHARS`].
pub fn url_display(stored: &str) -> serde_json::Value {
    let html = url_line_parts(&urlview::parse_uri(stored)).into_string();
    markup_tree(
        &html,
        DISPLAY_MAX_CHARS,
        &TreeRules {
            drop_class: &["hp"],
            unwrap: &[],
            keep: &[],
        },
    )
}

/// The lines a Text row keeps: the ten it shows and one more, so a longer
/// text can end in a fade. app.js's `snippetOf` keeps the same.
const SNIPPET_LINES: usize = 11;

/// The opening of a Text link that its history row holds, cut as app.js's
/// `snippetOf` cuts it: trimmed, its first lines joined by bare line feeds,
/// at most [`DISPLAY_MAX_CHARS`] characters.
fn history_snippet(text: &str) -> String {
    text.trim()
        .split('\n')
        .take(SNIPPET_LINES)
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect::<Vec<_>>()
        .join("\n")
        .chars()
        .take(DISPLAY_MAX_CHARS)
        .collect()
}

/// A Text link as a history row draws it: the Text page's marked snippet as a
/// tree, and the cast entry each of its marks opens, both read back from the
/// page's own markup. `None` when nothing in it is marked: the row then draws
/// the text plainly. `whole` keeps all of it (a row opened to its full
/// contents); otherwise it is cut to the row's opening ([`history_snippet`]).
///
/// A mark keeps `data-label`, `data-tell` (its entry), for a cluster
/// `data-inner` and, for a NUL, `data-cp`; an entry keeps its `data-name`. A mark sheds `rest`: app.js
/// groups the row's runs again after it leaves out a tier, so a mark that
/// followed another here can start a run there. A registered variant form
/// is plain text in a row, so its wrapper is dropped and only the pair stays.
pub fn text_display(text: &str, whole: bool) -> Option<(serde_json::Value, serde_json::Value)> {
    let cut;
    let text = if whole {
        text
    } else {
        cut = history_snippet(text);
        &cut
    };
    let r = Reading::of(text, false);
    let entries: Vec<CastEntry> = text_cast(text, r)
        .into_iter()
        .filter(|e| matches!(e.kind, CastKind::Snippet | CastKind::Spelling))
        .collect();
    if entries.is_empty() {
        return None;
    }
    let rules = TreeRules {
        drop_class: &["rest"],
        unwrap: &["var"],
        keep: &["label", "tell", "inner", "cp", "name"],
    };
    let tree = markup_tree(
        &marked_text(text, r, false, Words::Wrapped)
            .html
            .into_string(),
        usize::MAX,
        &rules,
    );
    let cast = entries
        .iter()
        .flat_map(|e| {
            let dress = EntryDress {
                solo: true,
                ..EntryDress::default()
            };
            let html = cast_entry(e, dress).into_string();
            match markup_tree(&html, usize::MAX, &rules) {
                serde_json::Value::Array(nodes) => nodes,
                other => vec![other],
            }
        })
        .collect();
    Some((tree, serde_json::Value::Array(cast)))
}

/// What may cross from a page's markup into a display tree.
struct TreeRules<'a> {
    /// Classes an element sheds while keeping its place.
    drop_class: &'a [&'a str],
    /// Classes whose element is dropped and its children kept in its place.
    unwrap: &'a [&'a str],
    /// The `data-*` attributes that cross, named without the prefix.
    keep: &'a [&'a str],
}

/// Read maud's own markup back into a tree a client builds as elements.
///
/// A node is a text string, `["wbr"]`, or `[class, child, ...]`. An element
/// that is not a `span`, or that keeps an attribute, has an object after its
/// class: `tag`, and each kept `data-*` attribute by its bare name. No markup
/// crosses: the client creates elements and sets text, from a short list of
/// tags and attributes (the CSP's Trusted Types would refuse `innerHTML`
/// anyway). Text stops after `budget` characters.
fn markup_tree(html: &str, mut budget: usize, rules: &TreeRules) -> serde_json::Value {
    let mut stack: Vec<Vec<serde_json::Value>> = vec![Vec::new()];
    // Per open element: whether it made a node (an unwrapped one did not).
    let mut open: Vec<bool> = Vec::new();
    let mut rest = html;
    while !rest.is_empty() && budget > 0 {
        if let Some(r) = rest.strip_prefix("<wbr>") {
            stack
                .last_mut()
                .expect("root")
                .push(serde_json::json!(["wbr"]));
            rest = r;
        } else if rest.starts_with("</") {
            let end = rest.find('>').expect("maud closes its tags");
            if open.pop() == Some(true) {
                close_node(&mut stack);
            }
            rest = &rest[end + 1..];
        } else if let Some(tag) = rest.strip_prefix('<') {
            let end = tag.find('>').expect("maud closes its tags");
            let (name, attrs) = tag[..end].split_once(' ').unwrap_or((&tag[..end], ""));
            rest = &tag[end + 1..];
            let attrs = parse_attrs(attrs);
            let class = attrs
                .iter()
                .find(|(k, _)| *k == "class")
                .map_or("", |(_, v)| v.as_str());
            if class.split(' ').any(|c| rules.unwrap.contains(&c)) {
                open.push(false);
                continue;
            }
            let class: Vec<&str> = class
                .split(' ')
                .filter(|c| !c.is_empty() && !rules.drop_class.contains(c))
                .collect();
            let mut node = vec![serde_json::json!(class.join(" "))];
            let mut extra = serde_json::Map::new();
            if name != "span" {
                extra.insert("tag".into(), serde_json::json!(name));
            }
            for (k, v) in &attrs {
                if let Some(k) = k.strip_prefix("data-")
                    && rules.keep.contains(&k)
                {
                    extra.insert(k.into(), serde_json::json!(v));
                }
            }
            if !extra.is_empty() {
                node.push(serde_json::Value::Object(extra));
            }
            stack.push(node);
            open.push(true);
        } else {
            let end = rest.find('<').unwrap_or(rest.len());
            let text = unescape_html(&rest[..end]);
            let text: String = text.chars().take(budget).collect();
            budget -= text.chars().count();
            stack
                .last_mut()
                .expect("root")
                .push(serde_json::json!(text));
            rest = &rest[end..];
        }
    }
    while stack.len() > 1 {
        close_node(&mut stack);
    }
    serde_json::Value::Array(stack.pop().expect("root"))
}

/// An element's attributes as maud writes them: `name="value"`, each value
/// escaped, so a quote never appears inside one.
fn parse_attrs(s: &str) -> Vec<(&str, String)> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some((name, after)) = rest.split_once("=\"") {
        let (value, r) = after.split_once('"').unwrap_or((after, ""));
        out.push((name.trim(), unescape_html(value)));
        rest = r;
    }
    out
}

/// Pop the open element into its parent as `[class, children...]`.
fn close_node(stack: &mut Vec<Vec<serde_json::Value>>) {
    if stack.len() > 1 {
        let node = stack.pop().expect("an open element");
        stack
            .last_mut()
            .expect("root")
            .push(serde_json::Value::Array(node));
    }
}

/// Undo maud's text escaping (it escapes exactly these four), and the one
/// reference [`marked_text`] writes itself: a carriage return.
fn unescape_html(s: &str) -> String {
    s.replace("&#13;", "\r")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

/// The full destination URL, colored by part. Built from the same slices the
/// model lists, so userinfo and an explicit port can no longer go missing — the
/// old renderer had no branch for either, which quietly dropped `alice@` and
/// `:8443` from the line and from its copy.
fn url_line_parts(uri: &UriView) -> Markup {
    html! {
        span class=(if uri.scheme == "http" { "sch insecure" } else { "sch" }) { (uri.scheme) }
        span.pn { (uri.prefix.trim_start_matches(&uri.scheme)) }
        @for (n, slice) in uri.slices.iter().enumerate() {
            @match slice.role {
                // The username goes danger red, co-firing with its chip. Not
                // amber: amber is the button language for "you leave", and
                // this is not that.
                Role::Userinfo => (hero_part(n, slice, html! { span.usr { (slice.value) } })),
                Role::Host => (host_markup(uri)),
                Role::Port => { span.pn { ":" } span.port { (slice.value) } },
                // The path reads at full strength: it is the part of the line
                // that says what opens.
                Role::Path => (path_markup(&slice.display)),
                Role::Opaque => span.seg { (pieces(&slice.display, PieceStyle::Url)) },
                // A keyless fragment is one literal segment; a keyed part is a
                // key, an `=`, and a value.
                // A `<wbr>` after each delimiter: when the line wraps, it
                // prefers to break where the URL has a joint, so a line ends
                // on a character that visibly cannot end a URL (design note
                // 29). No text, so a selection or a copy never picks it up.
                _ if slice.key.is_none() => (hero_part(n, slice, html! {
                    span.pn { (slice.delim) } wbr;
                    span class=(hero_value_class(slice, "seg fg")) {
                        (pieces(&slice.display, PieceStyle::Url))
                    }
                })),
                _ => (hero_part(n, slice, html! {
                    span.pn { (slice.delim) } wbr;
                    // A tail's key is a signpost, so it takes the bold the
                    // raw lines have always given it. `.seg` is left to the
                    // port, which is not a key and must not read as one.
                    // Read through key_reading: verbatim, except an
                    // invisible goes red with its mark.
                    @if let Some(k) = &slice.key {
                        span.qk { (pieces(&urlview::key_reading(k), PieceStyle::Url)) }
                    }
                    @if slice.equals { span.pn { "=" } wbr; }
                    span class=(hero_value_class(slice, "qv")) {
                        (pieces(&slice.display, PieceStyle::Url))
                    }
                })),
            }
        }
    }
}

/// A removable part of the hero, wrapped so preview.js can make it a control:
/// click to strike, click again to restore (design note 30 round 3 — editing
/// lives in the hero, the checkbox table is the other schemes' dress). Fixed
/// parts render unwrapped; without the script the wrapper is inert text.
fn hero_part(n: usize, slice: &urlview::Slice, inner: Markup) -> Markup {
    html! {
        @if slice.removable {
            span.hp data-slice=(n) { (inner) }
        } @else {
            (inner)
        }
    }
}

/// The value's classes: `base`, plus the capsule when the reading earned one —
/// the visible boundary that lets a value's inner `&`, `=`, `?`, `#`, or a
/// whole carried address read as the value's own rather than the URL's.
fn hero_value_class(slice: &urlview::Slice, base: &str) -> String {
    if urlview::needs_capsule(&slice.display) {
        format!("{base} cv")
    } else {
        base.to_string()
    }
}

/// The parts model rides the hero only when something is removable — a bare
/// path has nothing to edit and gets no attribute at all.
fn web_model(uri: &UriView) -> Option<String> {
    uri.slices
        .iter()
        .any(|s| s.removable)
        .then(|| card_model(uri))
}

/// The host, with the accent wash on the registrable domain — the once-per-page
/// mark saying who you are actually dealing with.
fn host_markup(uri: &UriView) -> Markup {
    html! {
        @if let Some(h) = &uri.host {
            @if !h.subdomain.is_empty() { span.sub { (h.subdomain) "." } }
            span.reg { (h.registrable) }
        }
    }
}

/// A path inside a one-run headline: the slashes dim, each segment a token, and
/// a `<wbr>` at every joint so a narrow card steps down whole tokens.
fn path_run(path: &str) -> Markup {
    html! {
        @for (n, part) in path.split('/').enumerate() {
            @if n > 0 { span.dl { "/" } wbr; }
            @if !part.is_empty() { span.ps { (part) } }
        }
    }
}

/// A path's display pieces, split at its `/` separators with every piece's
/// dress intact — flattening to text here used to strip a dotted space or a
/// red escape in the path of its marking (and its color in the hero).
fn split_path_segments(display: &[Piece]) -> Vec<Vec<Piece>> {
    let mut segments: Vec<Vec<Piece>> = vec![Vec::new()];
    for piece in display {
        match piece {
            Piece::Text(s) if s.contains('/') => {
                for (n, part) in s.split('/').enumerate() {
                    if n > 0 {
                        segments.push(Vec::new());
                    }
                    if !part.is_empty() {
                        segments
                            .last_mut()
                            .expect("segments starts non-empty")
                            .push(Piece::Text(part.to_string()));
                    }
                }
            }
            p => segments
                .last_mut()
                .expect("segments starts non-empty")
                .push(p.clone()),
        }
    }
    segments
}

/// A path inside a slice row: same idea, the row's own delimiter color.
fn path_slices_markup(display: &[Piece]) -> Markup {
    let segments = split_path_segments(display);
    html! {
        @for (n, seg) in segments.iter().enumerate() {
            @if n > 0 { span.dl { "/" } }
            (pieces(seg, PieceStyle::Slice))
        }
    }
}

fn path_markup(display: &[Piece]) -> Markup {
    let segments = split_path_segments(display);
    html! {
        @for (n, seg) in segments.iter().enumerate() {
            @if n > 0 { span.pn { "/" } wbr; }
            @if !seg.is_empty() { span.ps { (pieces(seg, PieceStyle::Url)) } }
        }
    }
}

/// What a lookalike domain looks like and what it is, one above the other, with
/// the letters that are from another alphabet marked in it.
fn idn_panel(w: &IdnWarning) -> Markup {
    let odd = w.displays_as.chars().filter(|c| !c.is_ascii()).count();
    html! {
        div.pv-idn {
            p.pv-idn-head { (alert_icon()) "Lookalike domain" }
            dl {
                dt { "Looks like" }
                dd {
                    @for c in w.displays_as.chars() {
                        @if c.is_ascii() { (c) } @else { span.odd { (c) } }
                    }
                }
                dt { "Really is" }
                dd { (w.real) }
            }
            p {
                @match odd {
                    0 => { "Its characters can pass for another name\u{2019}s." }
                    1 => { "The marked letter comes from another alphabet." }
                    _ => { "The marked letters come from another alphabet." }
                }
            }
        }
    }
}

// --------------------------------------------------------------------------
// What preview.js is handed
// --------------------------------------------------------------------------

/// The parts model, as JSON on the slices container.
///
/// A data attribute rather than a `<script>` block: it is data, and putting it
/// in a script tag would raise a CSP question for something that is not code.
/// `preview.js` reads it to inject the checkboxes, rebuild the string as they
/// are unticked, and keep the button honest about what it would open.
///
/// Every slice ships as `(class, text)` runs rather than as markup. The site's
/// CSP carries `require-trusted-types-for 'script'` and the site creates no
/// policy, so an `innerHTML` assignment would throw outright — the script has to build
/// elements and set `textContent`. That is the stricter arrangement anyway: no
/// HTML crosses this boundary at all, in either direction.
fn card_model(uri: &UriView) -> String {
    let parts: Vec<serde_json::Value> = uri
        .slices
        .iter()
        .enumerate()
        .map(|(n, s)| {
            serde_json::json!({
                "i": n,
                "role": role_key(s.role),
                "d": s.delim,
                "k": s.key,
                "e": s.equals,
                "v": s.value,
                "fixed": !s.removable,
                "row": s.is_row(),
                "label": recipient_label(uri, s),
                "p": stored_runs(s),
            })
        })
        .collect();
    serde_json::json!({
        "scheme": uri.scheme,
        "prefix": uri.prefix,
        "prefixRuns": [["sch", uri.prefix]],
        // What "After your edits" is compared against before it shows itself.
        "stored": uri.raw(),
        // RFC 5724 needs at least one recipient, so the last number standing
        // locks. RFC 6068 needs none, so a mailto never locks -- empty the list
        // and the button offers a draft.
        "floor": u8::from(uri.scheme == "sms"),
        "parts": parts,
    })
    .to_string()
}

fn role_key(role: Role) -> &'static str {
    match role {
        Role::Userinfo => "user",
        Role::Host => "host",
        Role::Port => "port",
        Role::Path => "path",
        Role::PathParam => "pathparam",
        Role::Query => "query",
        Role::Fragment => "fragment",
        Role::Recipient => "recipient",
        Role::Opaque => "opaque",
    }
}

/// How the button names this recipient when it is the only one left: an address
/// as itself, a number in its own country's formatting.
fn recipient_label(uri: &UriView, slice: &urlview::Slice) -> Option<String> {
    (slice.role == Role::Recipient).then(|| {
        if uri.scheme == "sms" {
            phone::read(&slice.value).headline
        } else {
            slice.value.clone()
        }
    })
}

/// One slice in the exact line's dress, as `(class, text)` runs: a bold key, an
/// accent `=`, then the value with its percent escapes dimmed to the encoding
/// noise they are. An empty class means a bare text node.
fn stored_runs(slice: &urlview::Slice) -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = Vec::new();
    if let Some(k) = &slice.key {
        out.push(("k", k.clone()));
    }
    if slice.equals {
        out.push(("dl", "=".to_string()));
    }
    let plain = match slice.role {
        Role::Userinfo => "usr",
        Role::Port => "port",
        _ => "",
    };
    for (text, is_escape) in escape_runs(&slice.value) {
        out.push((if is_escape { "pct" } else { plain }, text));
    }
    out
}

// --------------------------------------------------------------------------
// Revealed view (token-gated, after a use was spent)
// --------------------------------------------------------------------------

pub enum RevealedTarget<'a> {
    /// A redirect: show the full URL and a plain Continue link (going is free now,
    /// the use was spent at reveal). `href` is the canonical destination.
    Redirect { uri: &'a UriView, href: &'a str },
    /// The revealed text body.
    Text(&'a str),
}

pub struct RevealedView<'a> {
    pub base_host: &'a str,
    pub name: &'a str,
    pub target: RevealedTarget<'a>,
    pub again: Option<Again>,
}

/// That a reload shows a revealed link again (see [`crate::again`]).
pub struct Again {
    /// Until when, in Unix seconds.
    pub until: i64,
    /// The locked copy for the tab to keep; `None` when it has it already.
    pub locked: Option<String>,
}

/// In the corner opposite the way home: keeps what a one-time link showed in this
/// browser, readable, until it is pressed again (`again.js`). Its needle points down
/// and to the left, and it is filled while something is pinned.
fn pin_chip() -> Markup {
    html! {
        button.home-chip.pin-chip #revealed-pin type="button" aria-pressed="false"
            aria-label="Pin in This Browser" title="Pin in This Browser" {
            svg width="15" height="15" viewBox="0 0 16 16" fill="none" aria-hidden="true" {
                g transform="rotate(38 8 8)" stroke="currentColor" stroke-width="1.5"
                    stroke-linecap="round" stroke-linejoin="round" {
                    path.pin-head d="M5.3 1.8h5.4M6.1 1.8v4L4 8.9h8L9.9 5.8v-4" {}
                    path d="M8 8.9v5.3" {}
                }
            }
        }
    }
}

/// The page a reload of a revealed link gets. `again.js` puts the link's contents
/// in its place, or says that another tab has them.
pub fn again_page(base_host: &str, name: &str, kind: &str, until: i64) -> Markup {
    let kind = if kind == "text" {
        Kind::Text
    } else {
        Kind::Redirect
    };
    let body = html! {
        (link_heading(kind, name, base_host, home_chip("/", "Create New Link")))
        div.block-text #again-here { p { "Opening it again\u{2026}" } }
        div.block-text #again-elsewhere hidden {
            p { "You opened this link in another tab. Only that tab can show it again." }
        }
        (revealed_note(Some(&Again { until, locked: None })))
    };
    document_link(
        &link_title(kind.label(), name, None),
        html! { meta name="robots" content="noindex, nofollow"; },
        body,
        html! {},
    )
}

/// The token-gated revealed page. This is a one-time render: the destination or
/// content was just deleted from the server (see `db::reveal_and_redact`), so a
/// refresh or revisit won't show it again — the page says so up front.
pub fn revealed_page(r: RevealedView) -> Markup {
    let back = html! { (home_chip("/", "Create New Link")) (pin_chip()) };
    let note = revealed_note(r.again.as_ref());
    match r.target {
        RevealedTarget::Redirect { uri, href } => {
            // The same render-time allowlist check the interstitial makes. This
            // page used to emit `href=(content)` with no check at all, so an
            // off-allowlist scheme that somehow reached storage would have been
            // handed to the browser as a live link here even while the
            // interstitial refused it. Both gaps close in one place.
            let linkable = uri.tier != Tier::Refused && is_linkable(href);
            let body = html! {
                (link_heading(Kind::Redirect, r.name, r.base_host, back))
                (pv_arrow())
                // A one-time link is spent to LOOK, never to be thrown: what
                // arrives here is the whole card, with the button waiting.
                @if linkable { (card_body(uri, href)) } @else { (refusal_block(uri)) }
                (note)
                @if linkable {
                    span.pv-caution.single { strong { "Always check the destination." } }
                }
            };
            document_link(
                &link_title("Redirect", r.name, Some(&uri.card_domain())),
                html! {},
                body,
                script_tag("/static/preview.js"),
            )
        }
        RevealedTarget::Text(text) => {
            let body = html! {
                (link_heading(Kind::Text, r.name, r.base_host, back))
                (text_body(text))
                (note)
            };
            document_link(
                &link_title("Text", r.name, None),
                html! {},
                body,
                script_tag("/static/text.js"),
            )
        }
    }
}

/// What became of a one-time link's contents, under them, and whether a reload
/// shows them again. `again.js` keeps it true as time goes; its buttons need script.
fn revealed_note(again: Option<&Again>) -> Markup {
    let left = again.map(|a| (a.until - now_unix()).max(0));
    html! {
        div.pv-revealed #revealed data-until=[again.map(|a| a.until)]
            data-locked=[again.and_then(|a| a.locked.as_deref())] {
            p #revealed-say {
                "Deleted from the server. "
                @if let Some(left) = left {
                    "Reloading shows it again for " (humanize_left(left)) "."
                } @else {
                    "Reloading won\u{2019}t bring it back."
                }
            }
            div.pv-revealed-do {
                button #revealed-forget type="button" hidden[again.is_none()] { "Delete Now" }
            }
        }
    }
}

/// How much longer a reload works, as `again.js` says it too.
fn humanize_left(secs: i64) -> String {
    match (secs + 59) / 60 {
        0 | 1 => "one more minute".to_owned(),
        n => format!("{n} more minutes"),
    }
}

/// A plaintext Text link, rendered immediately (unlimited text). The body is an
/// escaped `<pre>` — maud escapes it, so a `<script>` in the content shows as text
/// and never executes. We never emit it as live HTML.
pub fn text_view_page(base_host: &str, name: &str, text: &str) -> Markup {
    let body = html! {
        (link_heading(Kind::Text, name, base_host, home_chip("/", "Go to YuioLink")))
        (text_body(text))
    };
    document_link(
        &link_title("Text", name, None),
        html! {},
        body,
        script_tag("/static/text.js"),
    )
}

/// The snippet itself, plus the Copy button that is dead without JavaScript.
///
/// No height cap here: the collapse and its "Show all" control are applied by
/// `text.js`, so a visitor without JavaScript gets the whole snippet in flow and
/// scrolls the page, rather than a box they cannot open.
fn text_body(text: &str) -> Markup {
    let r = Reading::of(text, false);
    let crlf = r.crlf;
    let entries = text_cast(text, r);
    let ids = |pick: &dyn Fn(&CastEntry) -> bool| {
        entries
            .iter()
            .filter(|e| pick(e))
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    };
    // The soft kinds in gray, apart from the kinds that hide things, as the
    // create form and History draw them. text.js reads which ids are soft
    // from the Special Characters fact.
    let hidden = ids(&|e| e.kind == CastKind::Snippet && !is_soft(e.ch));
    let special = ids(&|e| e.kind == CastKind::Snippet && is_soft(e.ch));
    let spelling = ids(&|e| e.kind == CastKind::Spelling);
    let joiners: usize = entries
        .iter()
        .filter(|e| e.kind == CastKind::Spelling)
        .map(|e| e.count)
        .sum();
    let variants = variant_ids(&entries);
    let marked = marked_text(text, r, true, Words::Listed);
    let (hard, soft) = hidden_counts(text, false);
    html! {
        // Above the box, one line per kind: its name, which steps through
        // its entries, and a verb (Remove, or Show for the joiners
        // spelling puts in words); beside them, how marks are drawn. The
        // entry a name or a mark opens joins this head (text.js moves the
        // deck here), so a long text scrolls under both. Without the
        // script the names are facts and the verbs and the switch are
        // not shown; drawn here, they take their room from the start and
        // nothing moves when the script arrives.
        @if crlf || !entries.is_empty() {
            div.text-head #text-head {
                div.text-ctrl {
                    div.text-chips {
                        @if hard > 0 {
                            span.pair data-tier="hard" {
                                span.chip.name data-cast=(hidden) {
                                    (alert_icon()) (count_of(hard, "Hidden Character"))
                                }
                                button.chip.verb type="button" title=(take_out_title(hard, "hidden")) { "· Remove" }
                            }
                        }
                        @if soft > 0 {
                            span.pair data-tier="soft" {
                                span.chip.name.soft data-cast=(special) {
                                    (info_icon()) (count_of(soft, "Special Character"))
                                }
                                button.chip.verb type="button" title=(take_out_title(soft, "special")) { "· Remove" }
                            }
                        }
                        @if joiners > 0 {
                            span.pair data-tier="word" {
                                span.chip.name.word data-cast=(spelling) {
                                    (wedge_icon()) (joiners_in_words(joiners))
                                }
                                button.chip.verb type="button" title="Show where the joiners are" { "· Show" }
                            }
                        }
                        @if let Some(ids) = &variants {
                            span.pair data-tier="var" {
                                span.chip.name.var data-cast=(ids) { "Variant Forms" }
                            }
                        }
                        @if crlf { span.chip.fact { "CRLF Line Endings" } }
                    }
                    @if hard + soft > 0 {
                        span.seg role="group" aria-label="Draw marks as" {
                            button type="button" aria-pressed="true" { "Labels" }
                            button type="button" aria-pressed="false" { "Ticks" }
                        }
                    }
                }
            }
        }
        div.text-wrap #text-wrap {
            // A pre drops one line feed right after its start tag, so one goes
            // there for the text's own to survive.
            pre.text-body #text-body data-words=[marked.words_attr()] { "\n" (marked.html) }
        }
        // Without the script, the full list under the text. With it, a deck
        // that text.js moves into the head, quiet until a name or a mark
        // asks.
        @if !entries.is_empty() {
            div.pv-cast.text-cast {
                @for e in &entries {
                    (cast_entry(e, EntryDress { soft: true, ..EntryDress::default() }))
                }
            }
        }
        // text.js adds what it takes under the label, while the text holds
        // hidden or special characters.
        button.btn.btn-block #copy-text type="button" hidden { span.copy-label { "Copy" } }
    }
}

/// The Remove button's tooltip, named by what it takes out: "Take the
/// hidden character out of the text", "Take the 4 special characters ...".
fn take_out_title(n: usize, kind: &str) -> String {
    if n == 1 {
        format!("Take the {kind} character out of the text")
    } else {
        format!("Take the {n} {kind} characters out of the text")
    }
}

/// "1 Joiner in a Word", "5 Joiners in Words".
fn joiners_in_words(n: usize) -> String {
    if n == 1 {
        "1 Joiner in a Word".to_string()
    } else {
        format!("{n} Joiners in Words")
    }
}

/// One cast entry per distinct marked character, and one per distinct
/// registered variation sequence, in order of first appearance, each counting
/// how often the snippet holds it.
fn text_cast(text: &str, r: Reading) -> Vec<CastEntry> {
    let mut out: Vec<CastEntry> = Vec::new();
    let mut prev: Option<char> = None;
    for (i, c) in text.char_indices() {
        let entry = if text_mark(text, i, c, r) {
            Some(if spelled(text, i, c, r) {
                (word_id(c), None, CastKind::Spelling)
            } else {
                (mark_id(c), None, CastKind::Snippet)
            })
        } else if variation::completes(prev, c) {
            prev.map(|b| (variant_id(b, c), Some(b), CastKind::Variant))
        } else {
            None
        };
        prev = Some(c);
        let Some((id, base, kind)) = entry else {
            continue;
        };
        match out.iter_mut().find(|e| e.id == id) {
            Some(e) => e.count += 1,
            None => out.push(CastEntry {
                id,
                ch: c,
                base,
                stored: String::new(),
                kind,
                count: 1,
                places: Vec::new(),
            }),
        }
    }
    out
}

/// The `data-tell` id that ties a snippet's marks to the cast entry naming
/// their character.
fn mark_id(c: char) -> String {
    format!("u{:04x}", c as u32)
}

/// The `data-tell` id of a joiner where spelling puts one: an entry apart
/// from the same character's red one, which says something else.
fn word_id(c: char) -> String {
    format!("w{:04x}", c as u32)
}

/// The cast id of a registered sequence: base and selector together, since
/// the same selector picks different forms of different characters.
fn variant_id(base: char, selector: char) -> String {
    format!("v{:04x}-{:04x}", base as u32, selector as u32)
}

/// What a registered selector does to the character before it, in the words
/// of the list that registers the pair.
fn variant_phrase(base: Option<char>, selector: char) -> Markup {
    let Some((base, v)) = base.and_then(|b| variation::registered(b, selector).map(|v| (b, v)))
    else {
        return html! { "picks a form of the character before it" };
    };
    let cp = html! { span.cp { "U+" (format!("{:04X}", base as u32)) } };
    html! {
        @match v.registry {
            variation::Registry::Emoji => {
                "picks the " (v.description) " of " (base) " " (cp)
            }
            variation::Registry::Ideographic => {
                "picks a registered glyph of " (base) " " (cp) " (" (v.description) ")"
            }
            variation::Registry::Standardized => {
                @if let Some(compat) = v.description.strip_prefix("CJK COMPATIBILITY IDEOGRAPH-") {
                    "picks the form of " (base) " " (cp) " also encoded as "
                    span.cp { "U+" (compat) }
                } @else {
                    "picks a registered form of " (base) " " (cp) " (" (v.description) ")"
                }
            }
        }
    }
}

/// True when every line feed has a carriage return directly before it: the
/// text's line-ending convention, stated once as a fact beside the snippet
/// instead of marked on every line. A text with no line feed has no convention.
fn uniform_crlf(text: &str) -> bool {
    let b = text.as_bytes();
    text.contains('\n')
        && b.iter()
            .enumerate()
            .all(|(i, &c)| c != b'\n' || (i > 0 && b[i - 1] == b'\r'))
}

/// How a snippet is read for its marks: whether its line breaks are the
/// uniform CRLF convention, and whether it is an address.
#[derive(Clone, Copy)]
struct Reading {
    crlf: bool,
    address: bool,
}

impl Reading {
    fn of(text: &str, address: bool) -> Self {
        Reading {
            crlf: uniform_crlf(text),
            address,
        }
    }
}

/// True when a character in a snippet is marked, false when it shows as
/// itself. Line feeds and tabs are layout in a snippet; a carriage return is
/// layout only as the uniform CRLF convention. Every other invisible or
/// direction-changing character is marked.
fn text_mark(text: &str, i: usize, c: char, r: Reading) -> bool {
    match c {
        '\n' | '\t' => false,
        '\r' if r.crlf && text.as_bytes().get(i + 1) == Some(&b'\n') => false,
        // A selector completing a registered sequence draws as part of the
        // character before it: listed as a variant form, never marked.
        c if variation::completes(text[..i].chars().next_back(), c) => false,
        // A joiner or tag inside an emoji draws as part of the picture. In an
        // address it is marked all the same, as the preview card marks it:
        // where a destination is at stake, the form and the card fail closed.
        c if !r.address && emoji::in_emoji(text, i, c) => false,
        c => urlview::is_invisible(c),
    }
}

/// True when a marked character is a joiner where spelling puts one: the
/// quiet word tier ([`joining::spells`]). Never in an address, where every
/// hidden character is red, as the preview card marks it.
fn spelled(text: &str, i: usize, c: char, r: Reading) -> bool {
    !r.address && joining::spells(text, i, c)
}

/// The graphemes of `text` that hold a mark with a character drawn after it,
/// as byte ranges: an emoji's joiners in an address, the joiner in an Indic
/// conjunct. Such a grapheme is marked whole (`span.hid.cluster`), as app.js's
/// `runsOfMarks` draws it in the create form: a span around the mark alone
/// splits the grapheme's shaping (the family emoji fell apart into three
/// people, the conjunct into a half letter). A CR LF pair is never one: its
/// carriage return keeps its own mark.
fn mark_clusters(text: &str, r: Reading) -> Vec<(usize, usize)> {
    text.grapheme_indices(true)
        .filter(|(_, g)| g.chars().nth(1).is_some() && !g.contains('\r'))
        .filter_map(|(at, g)| {
            let mut marked = false;
            let mut drawn_after = false;
            for (j, c) in g.char_indices() {
                if text_mark(text, at + j, c, r) {
                    marked = true;
                    drawn_after = false;
                } else if marked {
                    drawn_after = true;
                }
            }
            drawn_after.then_some((at, at + g.len()))
        })
        .collect()
}

/// What a run of marks side by side says, as app.js's `runLabel` says it:
/// the text a run of tag characters spells (`tags spelling "hi"`), else the
/// character's name, counted when it repeats ("3 × zero-width space"), else
/// how many characters of how many kinds.
fn run_label(run: &[char]) -> String {
    const SPELLED_MAX: usize = 40;
    let Some(&first) = run.first() else {
        return String::new();
    };
    if run.len() > 1 && run.iter().all(|c| ('\u{e0020}'..='\u{e007e}').contains(c)) {
        // A long message stops short; its entry still lists each character.
        let spelled: String = run
            .iter()
            .take(SPELLED_MAX)
            .filter_map(|&c| char::from_u32(c as u32 - 0xe0000))
            .collect();
        let more = if run.len() > SPELLED_MAX { "…" } else { "" };
        return format!("tags spelling \"{spelled}{more}\"");
    }
    if run.iter().all(|&c| c == first) {
        let (_, name) = char_dress(first);
        return match run.len() {
            1 => name,
            n => format!("{n} × {name}"),
        };
    }
    let mut kinds = run.to_vec();
    kinds.sort_unstable();
    kinds.dedup();
    format!("{} hidden characters of {} kinds", run.len(), kinds.len())
}

/// How many of `text`'s hidden characters are marked, as a snippet marks
/// them: the ones that hide things, then the soft kinds ([`is_soft`]). The
/// joiners spelling puts in words ([`spelled`]) count as neither.
pub(crate) fn hidden_counts(text: &str, address: bool) -> (usize, usize) {
    let r = Reading::of(text, address);
    text.char_indices()
        .filter(|&(i, c)| text_mark(text, i, c, r) && !spelled(text, i, c, r))
        .fold((0, 0), |(hard, soft), (_, c)| {
            if is_soft(c) {
                (hard, soft + 1)
            } else {
                (hard + 1, soft)
            }
        })
}

/// `text` without the marked hidden characters that hide things, as the
/// create form's Remove takes them out: a line or paragraph separator becomes
/// a line feed, and the soft kinds and the joiners spelling puts in words
/// stay.
pub(crate) fn without_hidden(text: &str, address: bool) -> String {
    let r = Reading::of(text, address);
    let mut out = String::with_capacity(text.len());
    for (i, c) in text.char_indices() {
        match c {
            c if is_soft(c) || !text_mark(text, i, c, r) || spelled(text, i, c, r) => out.push(c),
            '\u{2028}' | '\u{2029}' => out.push('\n'),
            _ => {}
        }
    }
    out
}

/// The snippet as the reader sees it: every character stays in the text, so a
/// selection or the Copy button takes exactly what is stored, and a hidden
/// character gets a mark — a `span.hid` whose label (`data-label`) app.css
/// draws beside it as generated content, never selected or copied.
///
/// Marks side by side make a run, which wears one label, on its first mark
/// ([`run_label`]); the rest are `span.hid.rest`, with none. Where `soft`
/// dresses the soft kinds gray, a run is gray when all of it is soft. A
/// joiner where spelling puts it ([`spelled`]) is a run of its own, with
/// its own entry ([`word_id`]): `span.hid.word` or plain text, as `words`
/// says ([`Words`]).
///
/// A registered variation sequence is wrapped whole in a `span.var` with the
/// `data-tell` of its cast entry: real text, so a drag or a copy is unchanged.
///
/// A grapheme holding a mark with a character drawn after it
/// ([`mark_clusters`]) is one `span.hid.cluster` around the whole grapheme,
/// and a run of its own: its label names every mark inside, `data-tell` is
/// the first red one's entry (else the first's), and `data-inner` lists each
/// mark's id in order, for
/// app.js to count and leave them out; an id says its mark's tier (`w` for a
/// joiner spelling puts there, [`word_id`]). Inside it a variant form is plain
/// text. It is red unless all its marks are spelling (`word`), and then
/// plain text too when `words` lists them: the soft kinds are spaces and the
/// soft hyphen, which end a grapheme, so none is ever inside one.
///
/// Two characters cannot travel raw through HTML. The parser turns a carriage
/// return into a line feed, so it goes out as `&#13;`; it turns a NUL into
/// U+FFFD even as a reference, so a NUL's mark is empty and carries the code
/// point in `data-cp`, which text.js puts back when copying.
fn marked_text(text: &str, r: Reading, soft: bool, words: Words) -> Marked {
    let mut out = String::with_capacity(text.len());
    let mut listed = Vec::new();
    // Where byte `i` falls in the text the page holds, in UTF-16 units, the
    // way a script counts: every character but a NUL, whose mark is empty.
    // Asked in order, so it counts each stretch once.
    let mut cursor = (0, 0);
    let mut dom = |i: usize| {
        cursor.1 += text[cursor.0..i]
            .chars()
            .filter(|&c| c != '\0')
            .map(char::len_utf16)
            .sum::<usize>();
        cursor.0 = i;
        cursor.1
    };
    // Start of the run of characters that show as themselves.
    let mut start = 0;
    let mut prev: Option<(usize, char)> = None;
    // Where the last mark ended, and whether its run is gray: a mark that
    // starts there continues the run.
    let mut run_end = usize::MAX;
    let mut run_soft = false;
    let clusters = mark_clusters(text, r);
    let starts_cluster = |i: usize| clusters.binary_search_by_key(&i, |&(from, _)| from);
    // The end of the cluster being passed over.
    let mut skip = 0;
    for (i, c) in text.char_indices() {
        if i < skip {
            continue;
        }
        if let Ok(k) = starts_cluster(i) {
            let (from, to) = clusters[k];
            let at: Vec<(usize, char)> = text[from..to]
                .char_indices()
                .filter(|&(j, d)| text_mark(text, from + j, d, r))
                .collect();
            let marks: Vec<char> = at.iter().map(|&(_, d)| d).collect();
            // Each mark's id says its tier: a conjunct's joiner, where
            // spelling puts it, is quiet, and the cluster with it when all
            // its marks are. Its entry is the first red one's, if any.
            let ids: Vec<String> = at
                .iter()
                .map(|&(j, d)| {
                    if spelled(text, from + j, d, r) {
                        word_id(d)
                    } else {
                        mark_id(d)
                    }
                })
                .collect();
            let word = ids.iter().all(|id| id.starts_with('w'));
            let tell = ids.iter().find(|id| id.starts_with('u')).unwrap_or(&ids[0]);
            if word && words == Words::Listed {
                // Plain text, left in the stretch being passed over.
                listed.push((dom(from), dom(to), tell.clone()));
                skip = to;
                prev = None;
                run_end = usize::MAX;
                continue;
            }
            let class = if word {
                "hid cluster word"
            } else {
                "hid cluster"
            };
            out.push_str(&html! { (&text[start..from]) }.into_string());
            out.push_str(
                &html! {
                    span class=(class) data-label=(run_label(&marks)) data-tell=(tell)
                        data-inner=(ids.join(" ")) { (&text[from..to]) }
                }
                .into_string(),
            );
            start = to;
            skip = to;
            prev = None;
            run_end = usize::MAX;
            continue;
        }
        // A registered base is never marked, so it is still in the pending
        // run; the check only keeps a slice from ever running backward.
        let base = prev.filter(|&(at, b)| at >= start && variation::completes(Some(b), c));
        prev = Some((i, c));
        if let Some((at, _)) = base {
            out.push_str(&html! { (&text[start..at]) }.into_string());
            start = i + c.len_utf8();
            out.push_str(&variant_span(&text[at..start]).into_string());
            // The pair is drawn; nothing after it may pair with its selector.
            prev = None;
            continue;
        }
        let mark = text_mark(text, i, c, r);
        if !mark && c != '\r' {
            continue;
        }
        // A joiner spelling puts in a word is a run of its own, quiet.
        let word = mark && spelled(text, i, c, r);
        if word && words == Words::Listed {
            let at = dom(i);
            listed.push((at, at + c.len_utf16(), word_id(c)));
            run_end = usize::MAX;
            continue;
        }
        out.push_str(&html! { (&text[start..i]) }.into_string());
        start = i + c.len_utf8();
        let raw = match c {
            '\r' => PreEscaped("&#13;".to_string()),
            '\0' => PreEscaped(String::new()),
            c => html! { (c) },
        };
        if !mark {
            out.push_str(&raw.into_string());
            continue;
        }
        let label = if i == run_end && !word {
            None
        } else if word {
            run_soft = false;
            Some(run_label(&[c]))
        } else {
            // A cluster or a spelling joiner is a run of its own, so this one
            // stops at it.
            let run: Vec<char> = text[i..]
                .char_indices()
                .map_while(|(j, d)| {
                    (starts_cluster(i + j).is_err()
                        && text_mark(text, i + j, d, r)
                        && !spelled(text, i + j, d, r))
                    .then_some(d)
                })
                .collect();
            run_soft = soft && run.iter().all(|&d| is_soft(d));
            Some(run_label(&run))
        };
        run_end = if word { usize::MAX } else { start };
        let mut class = String::from("hid");
        if label.is_none() {
            class.push_str(" rest");
        }
        if run_soft {
            class.push_str(" soft");
        }
        if word {
            class.push_str(" word");
        }
        let cp = (c == '\0').then_some("0");
        let tell = if word { word_id(c) } else { mark_id(c) };
        out.push_str(
            &html! { span class=(class) data-label=[label] data-tell=(tell) data-cp=[cp] { (raw) } }
                .into_string(),
        );
    }
    out.push_str(&html! { (&text[start..]) }.into_string());
    Marked {
        html: PreEscaped(out),
        words: listed,
    }
}

/// Where [`marked_text`] puts the joiners spelling puts in words: in the
/// markup as `span.hid.word` (a History row's tree, which app.js draws as
/// data), or nowhere in it (a page). An element around a character inside
/// a word changes how the word is drawn (WebKit splits shaping at any
/// element, Chromium at a generated box), and these sit inside words by
/// definition. So a page leaves them as plain text, and a script that can
/// measure draws their wedges beside it ([`Marked::words`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Words {
    Wrapped,
    Listed,
}

/// A snippet as [`marked_text`] marks it.
struct Marked {
    html: Markup,
    /// The joiners left as plain text ([`Words::Listed`]), each as where it
    /// starts and ends in the page's text, in UTF-16 units (a script's
    /// string offsets), and its entry's id. A grapheme marked whole is one,
    /// spanning the grapheme.
    words: Vec<(usize, usize, String)>,
}

impl Marked {
    /// The `data-words` a page's snippet carries for text.js: the listed
    /// joiners as JSON, `[[start, end, id], ...]`; none when there are none.
    fn words_attr(&self) -> Option<String> {
        (!self.words.is_empty())
            .then(|| serde_json::to_string(&self.words).expect("plain numbers and strings"))
    }
}

// --------------------------------------------------------------------------
// Tombstones + errors
// --------------------------------------------------------------------------

/// 410 Gone: the link was real but is now spent or withdrawn. Its name stays
/// reserved until expiry, so it cannot be silently repurposed in the meantime.
pub fn gone_page(expires_at: Option<&str>) -> Markup {
    let body = html! {
        (home_chip("/", "Go to YuioLink"))
        p.error-code { "410" }
        div.block-text {
            p { "This link has been used or withdrawn." }
            @if let Some(exp) = expires_at {
                p.meta { "Its name stays reserved for " (humanize_expires_in(exp)) "." }
            }
        }
        a.btn.btn-block href="/" { "Create a New Link" }
    };
    document_short("YuioLink — Link Gone", body, script_tag("/static/again.js"))
}

/// 404 Not Found: nothing here — expired, recycled, or never existed. Framed as
/// by-design, since every YuioLink is ephemeral.
pub fn not_found_page() -> Markup {
    let body = html! {
        (home_chip("/", "Go to YuioLink"))
        p.error-code { "404" }
        div.block-text {
            p { "This link has expired or never existed — links on YuioLink are ephemeral." }
        }
        a.btn.btn-block href="/" { "Create a New Link" }
    };
    document_short(
        "YuioLink — Link Not Found",
        body,
        script_tag("/static/again.js"),
    )
}

/// `GET /help` — the usage page: why links expire, what the three types and two
/// kinds are for, worked examples, and the terminal endpoint.
///
/// Type and kind names are capitalized only where they name an on-screen control
/// (the picker segments, the kind chip). In prose they are ordinary adjectives —
/// "a secret link", "a text link" — because the names were chosen to describe
/// themselves, and title case would claim a precision the words do not need.
///
/// `base_url` ends in `/`, so `{base_url}create` is the terminal endpoint and
/// `host_from_base` gives the bare host for the example name.
pub fn help_page(base_url: &str) -> Markup {
    let host = host_from_base(base_url);
    let body = html! {
        (home_chip("/", "Back to YuioLink"))
        h2.help-title { "How to use YuioLink" }
        p.help-lead {
            "Paste a link or some text, choose how long it should last, and you get a "
            "short name to pass on — " code { (host) "/braveOTTER" } ". Whoever opens it "
            "sees where it leads before they go. When the time runs out the link is gone, "
            "and what it held goes with it."
        }
        // The capitals exist only to mark word boundaries in a URL, where nothing
        // else can; someone who only ever sees the URL could take them as required.
        p.help-p {
            "Capitals are optional. They only show where one word ends and the next "
            "begins, so type the name however you like: " code { (host) "/braveotter" }
            " opens the same link."
        }

        h3.help-h { "Everything expires" }
        p.help-p {
            "There are no permanent links here. Seven days is the longest life a link can "
            "have, and what a link gets unless you choose less — pick the shortest span that "
            "still does the job. Expiry is deletion, not hiding: the row "
            "is erased, and the name goes back into the pool for someone else."
        }

        h3.help-h #types { "The three types" }
        ul.help-types {
            li {
                span.help-type.dot.t-public { "Public" }
                " — one word, or two or three while short names are in demand. Short enough "
                "to read out or type from the back of a room. The "
                a href="/wordlist.txt" { "wordlist" }
                " is public, so anyone can walk the whole list and turn up every public link. "
                "For convenience, never for secrets."
            }
            li {
                span.help-type.dot.t-secret { "Secret" }
                " — four random words out of about 143 trillion combinations. Nothing lists "
                "or indexes it, so reaching the link means guessing its exact name before it "
                "expires. The name is the secret, and it exists only until the link does. The "
                "server can still read the destination — this hides the link, not its contents."
            }
            li {
                span.help-type.dot.t-once { "One-Time" }
                " — four words as well, and the content is erased the moment it is revealed. "
                "The recipient sees a preview first and chooses to reveal, so a chat unfurler "
                "or a prefetch cannot burn it on the way. If they find it already spent, "
                "someone else opened it first — which is worth knowing. "
                "For ten minutes, a reload shows it again in the same browser tab: the tab keeps a "
                "locked copy, and the server only the key to it. To keep it longer, pin it with "
                "the button in the corner. A readable copy then stays in that browser, listed on the "
                "front page, until it is unpinned. Safari clears it after a week without a visit. "
                "Without JavaScript the link is shown once."
            }
        }

        h3.help-h { "The two kinds" }
        p.help-p {
            "Paste something that looks like an address and you get a redirect; paste anything "
            "else and you get text, shown escaped and never rendered as HTML. If you wanted the "
            "address itself shown rather than followed, the page you land on after creating "
            "offers to share it as a text link instead."
        }

        h3.help-h #files { "Files and images" }
        p.help-p {
            "Whoever runs this site decides who may share files: anyone, or only people on a "
            "network they trust and people they invite. If you may, a paper clip shows in the "
            "form, and you can drop or paste a file there too. Without an invite, the larger a "
            "file is, the shorter it can stay. An invite is a link you open once, in the "
            "browser you want to share from. " a href="/invite" { "See whether this browser may" } "."
        }
        p.help-p {
            "A file expires with its link, like everything here. An image shows on the link's "
            "page, without its name and without the place, time and camera details saved in it, as long "
            "as it is no larger than " (files::human_size(files::IMAGE_MAX)) ". A photo that knows "
            "where it was taken says so in the form: turn Location on to share that too. "
            "Anything else is a file to download, exactly as it was, with its name and whatever "
            "is hidden in it: a document can say who wrote it, and a video where it was made. To "
            "share a photo that way, open the menu beside its size and pick File."
        }
        p.help-p {
            "Any file can have a caption, which shows on the link's page. If a photo already "
            "carries one, it stands in the form for you to change or remove. A line under the form "
            "says how many hidden details a photo has. It opens a list of them, where you can turn "
            "on the ones you want to share, such as the camera or the place. Quality makes an "
            "image smaller: your browser saves it again as a JPEG, and only what you can see is "
            "left, besides what you turned on. A file\u{2019}s page "
            "says when it appears to be a program, or something else than its name says. "
            "That is not a check for harm. It also says whether you get the original, exactly as "
            "it was sent, and has a checksum to compare a download with."
        }
        p.help-p {
            "Few browsers show a HEIC photo. Where yours can, as Safari does, it makes a JPEG to "
            "go with the photo, and the link\u{2019}s page shows that and offers both. "
            "Elsewhere the photo is a file to download, still without its hidden details. An iPhone "
            "might do the same by itself when you pick a photo, before this site gets it, and "
            "then the site cannot tell. A one-time "
            "file can be opened for ten minutes by the browser that revealed it, and is then "
            "deleted. A download that has started finishes."
        }
        p.help-p {
            "You get the link before the file is sent, so you can pass it on while a long upload "
            "runs. Whoever opens it sees how far the file is and about how long is left. Keep the "
            "page open until it is done."
        }
        p.help-p {
            "The link can come to lead to something else once it has expired and its name is "
            "used again. An image\u{2019}s own address cannot: it shows that image or nothing, so "
            "you can put it on another page. Open the image and copy its address."
        }

        h3.help-h #hidden { "Hidden characters" }
        p.help-p {
            "Some characters draw nothing: zero-width spaces, direction overrides, tag "
            "characters. The form puts a small tick where each one sits, names it when the "
            "caret is beside it, and can remove them before you create the link. The page your "
            "recipient opens marks them too. Joiners that Persian, Hindi and many other "
            "languages write inside words get a quieter gray mark. The "
            a href="/demo" { "demo page" }
            " shows every case on sample text."
        }
        p.help-p {
            "In a domain, the URL standard that browsers follow decides. It ignores a few "
            "hidden characters, such as the zero-width space, so the link goes to the domain "
            "without them. It forbids the rest, such as joiners and direction overrides, so the "
            "address is not a valid one and the link becomes text. Letters beyond plain ASCII "
            "are a separate case: they are visible, and DNS stores them as punycode, an ASCII "
            "form that starts with xn--. A redirect's page shows that form only when a name "
            "mixes scripts, as lookalike domains do."
        }

        h3.help-h { "What it is for" }
        dl.help-cases {
            dt { "A long address onto your phone" }
            dd { "Public, ten minutes. Type one word instead of mailing it to yourself." }
            dt { "The guest Wi-Fi password" }
            dd {
                "Secret text, until the end of the day. You hand out the name; nobody walking "
                "the wordlist finds it."
            }
            dt { "A credential, handed over once" }
            dd {
                "One-time text, an hour or two. If it reads as already spent when they open "
                "it, rotate the credential."
            }
            dt { "A link on a slide" }
            dd {
                "Public, a few hours. Readable from the back of the room, and gone before the "
                "recording goes up."
            }
            dt { "Notes, a log, an error message" }
            dd { "Text, for as long as the conversation needs. Paste it, or pipe a file in." }
        }

        h3.help-h { "From a terminal" }
        pre.help-code {
            span.c { "# a redirect, lasting the default one day" } "\n"
            "curl -d url=https://example.com/a/very/long/path " (base_url) "create\n\n"
            span.c { "# ten minutes instead" } "\n"
            "curl -d url=https://example.com -d ttl=10m " (base_url) "create\n\n"
            span.c { "# a file, as a one-time text link" } "\n"
            "curl --data-binary @notes.txt -d uses=1 " (base_url) "create\n\n"
            span.c { "# a URL with its own & or = in the query" } "\n"
            "curl --data-urlencode 'url=https://example.com/?a=1&b=2' " (base_url) "create\n\n"
            span.c { "# a file or image, from a network that may share them" } "\n"
            "curl -F file=@photo.jpg -F ttl=2h " (base_url) "create\n"
        }
        p.help-p.help-note {
            code { "ttl" } " and " code { "uses" } " have to come last: everything before them "
            "is the content, so a plain URL keeps its own query string. If that query has an "
            "ampersand of its own, reach for " code { "--data-urlencode" }
            " — the value is decoded once on arrival, so the link is stored exactly as you "
            "typed it. A piped file is taken as raw bytes and never decoded. The reply is the "
            "short URL, or JSON with " code { "Accept: application/json" } ". This endpoint "
            "makes public and one-time links — a secret one needs the "
            a href="/api/v0/openapi.yaml" { "API" }
            "."
        }

        h3.help-h { "What the server knows" }
        p.help-p {
            "Destinations, text and files are stored as you gave them, so whoever runs the server can "
            "read them. That is true of every link shortener, and it is why the secret type is "
            "about the name rather than the payload. The counters record nothing about you — no "
            "addresses, no agents, no referrers, no per-event row to correlate — and all of them "
            "are on the " a href="/stats" { "statistics page" } ". Local history stays in your "
            "browser and is never sent."
        }

        footer { a href="/" { "Back to YuioLink" } }
    };
    document_full(
        "YuioLink — Help",
        html! {
            meta name="description" content="How YuioLink works: why every link expires, what the public, secret, and one-time types are for, and how to create a link from a terminal.";
        },
        body,
        html! {},
    )
}

/// The samples on `/demo`: a title, what to notice, and the text. Each one
/// shows one thing the form does with hidden characters.
pub(crate) const DEMO_SAMPLES: &[(&str, &str, &str)] = &[
    (
        "One hidden character",
        "A zero-width space between two letters. Its tick stands where it is. Put the caret beside it to see its name.",
        "pass\u{200b}word",
    ),
    (
        "A run",
        "Hidden characters side by side make one run: one tick and a count.",
        "pass\u{200b}\u{200b}\u{200b}word",
    ),
    (
        "Crowded runs",
        "Where a count has no room, the bar thickens instead. The flag still says how many.",
        "x\u{200b}\u{200b}x\u{200c}\u{200c}x\u{2060}\u{2060}x",
    ),
    (
        "Special characters",
        "No-break spaces and soft hyphens often belong in pasted text. They get a gray tick and a gray line of their own.",
        "10\u{a0}km, co\u{ad}operate",
    ),
    (
        "Both kinds",
        "Each kind has its own line. Remove one and the other stays, and Put Back undoes it.",
        "pass\u{200b}word in 10\u{a0}km",
    ),
    (
        "Direction",
        "A right-to-left override reverses what follows it, so the order you see differs from the order stored.",
        "abc\u{202e}def",
    ),
    (
        "In a domain, forbidden",
        "The URL standard forbids a joiner in a domain, so the address is not a valid one and the link becomes a text link.",
        "https://exa\u{200d}mple.com/login",
    ),
    (
        "In a domain, ignored",
        "The URL standard ignores a zero-width space in a domain, so the link goes to example.com.",
        "https://exa\u{200b}mple.com/login",
    ),
    (
        "In an address",
        "A redirect stores a hidden character percent-encoded, so its URL form is the one in red.",
        "https://example.com/pay\u{200b}ment",
    ),
    (
        "Joiners in words",
        "Persian writes a zero-width non-joiner inside many words. Hindi and Sinhala put a joiner after a virama to pick a letter form, and Kannada puts one before it. A Persian abbreviation ends on a joiner to keep a letter's joined shape. Where spelling puts one, it is counted on a gray line of its own and never removed, and its small gray wedge shows only when you ask with Show. Between Latin letters the same character is red.",
        "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645} \u{915}\u{94d}\u{200d}\u{937} \u{dc3}\u{dca}\u{200d}\u{dba} \u{cb0}\u{200d}\u{ccd}\u{caf} \u{647}\u{200d}. sig\u{200c}ned",
    ),
    (
        "Emoji",
        "The joiners inside a family emoji and the tags of a subdivision flag are part of the emoji, so in text nothing is marked.",
        "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} \u{1f3f4}\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}\u{e007f} \u{1f3f3}\u{fe0f}\u{200d}\u{1f308}",
    ),
    (
        "Emoji in an address",
        "In an address the same joiners are marked, as the redirect's page marks them: a cap over the whole picture, with the wedge hanging from it. Where a destination is at stake, nothing hidden passes unmarked.",
        "https://example.com/\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}",
    ),
    (
        "Variation selectors",
        "A selector that picks a registered form (an emoji style, a math or Han glyph) belongs to its character. Any other is marked.",
        "\u{2764}\u{fe0f} 0\u{fe00} \u{845b}\u{e0100} a\u{fe00}",
    ),
    (
        "Controls and tags",
        "Controls carry their Unicode names. Tag characters mirror ASCII, so a run of them can spell text no one sees.",
        "bell\u{7} hi\u{e0068}\u{e0069}",
    ),
];

/// The sample on `/demo/text`: several kinds at once.
const DEMO_TEXT: &str = "Wi-Fi: pass\u{200b}word\nRoom: 10\u{a0}km away\nFamily: \u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\nFile: abc\u{202e}def\u{202c}\nBell: \u{7}\nPersian: \u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}\nAbbreviation: \u{628}\u{647}\u{200d}.\nHindi: \u{915}\u{94d}\u{200d}\u{937}\nKannada: \u{cb0}\u{200d}\u{ccd}\u{caf}\nSinhala: \u{dc3}\u{dca}\u{200d}\u{dba}";

/// The sample on `/demo/redirect`: a hidden character in the path, a
/// direction override in the query, an emoji's joiners in the fragment.
pub(crate) const DEMO_ADDRESS: &str = "https://example.com/pay\u{200b}ment?to=abc\u{202e}def#\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";

/// `/demo`: every way YuioLink shows hidden characters, on sample text. The
/// form's field is live (app.js marks each copy as it marks the real one,
/// and nothing here can create a link). Each field's text travels as JSON in
/// `data-sample`, since HTML cannot carry every character as written (a NUL
/// becomes U+FFFD, a CR a line feed); the field's content is the fallback
/// without JavaScript. A link's pages are their own: text.js and preview.js
/// each wire a whole page, so the samples of both live at `/demo/text` and
/// `/demo/redirect`.
pub fn demo_page() -> Markup {
    let body = html! {
        (home_chip("/", "Back to YuioLink"))
        h2.help-title { "Hidden Characters" }
        p.help-lead {
            "Some characters draw nothing, or look like others. YuioLink marks them "
            "wherever it shows text you or someone else typed. These samples show "
            "each case. Nothing on this page creates a link."
        }
        h3.help-h { "In the form" }
        p.help-p {
            "Each field works like the one on the front page. Move the caret beside a "
            "tick to see what it is, hover over one to peek, and try Remove and Put Back."
        }
        @for (title, note, text) in DEMO_SAMPLES {
            section.demo-case {
                h4.demo-title { (title) }
                p.help-p.demo-note { (note) }
                div.hc-field {
                    textarea.form-control.demo-field rows="1" autocomplete="off"
                        autocapitalize="off" spellcheck="false" aria-label=(title)
                        data-sample=(serde_json::to_string(text).unwrap_or_default()) { (text) }
                }
            }
        }
        h3.help-h { "On a link's page" }
        p.help-p {
            "A link's page marks the same characters. Click a mark, or a count above "
            "the text, to see each one, written three ways to copy. Two sample pages show it: a "
            a href="/demo/text" { "text link" }
            " and a "
            a href="/demo/redirect" { "redirect" }
            "."
        }
    };
    let scripts = script_tag("/static/app.js");
    document_full(
        "YuioLink — Demo",
        html! {
            meta name="description" content="How YuioLink shows characters you cannot see.";
            meta name="yuiolink-schemes" content=(yuiolink_core::DEFAULT_ALLOWED_SCHEMES.join(" "));
            meta name="yuiolink-chars" content=(char_table());
        },
        body,
        scripts,
    )
}

/// What the demo's link pages say in place of an expiry: they are samples.
const DEMO_LINE: &str = "A sample page. Nothing is stored, and it never expires.";

/// `/demo/text`: a text link's page, as the server renders one, on
/// [`DEMO_TEXT`]. Its name is `demo`, a reserved word no link can have, so the
/// heading never stands for someone's real link.
pub fn demo_text_page(base_host: &str) -> Markup {
    let body = html! {
        (link_heading(Kind::Text, "demo", base_host, home_chip("/demo", "Back to Demo")))
        (text_body(DEMO_TEXT))
        p.pv-meta { (DEMO_LINE) }
    };
    document_link(
        &link_title("Text", "demo", None),
        html! {},
        body,
        script_tag("/static/text.js"),
    )
}

/// `/demo/redirect`: a redirect's preview page on [`DEMO_ADDRESS`], stored as
/// a create would store it. Its button goes where the sample points, as a real
/// one would.
pub fn demo_redirect_page(base_host: &str) -> Markup {
    let href =
        yuiolink_core::validate_redirect(DEMO_ADDRESS, yuiolink_core::DEFAULT_ALLOWED_SCHEMES)
            .unwrap_or_else(|_| DEMO_ADDRESS.to_string());
    let uri = urlview::parse_uri(&href);
    let body = html! {
        (link_heading(Kind::Redirect, "demo", base_host, home_chip("/demo", "Back to Demo")))
        (pv_arrow())
        (card_body(&uri, &href))
        p.pv-meta { (DEMO_LINE) }
    };
    document_link(
        &link_title("Redirect", "demo", Some(&uri.card_domain())),
        html! {},
        body,
        script_tag("/static/preview.js"),
    )
}

/// `GET /colophon` — what YuioLink is made of: the license it is offered under,
/// and the third-party work it carries that the license does not cover.
///
/// A page rather than a section of `/help` because the two answer different
/// questions, and because CC-BY-3.0 §4(c) asks that the credit appear "in a
/// manner at least as prominent" as other authorship credit. The front page names
/// no author; `/legal` is where the credits are, and it links here by name.
///
/// The old printer's sense of the word: the note at the end of a book saying who
/// set it, and in what type. That is exactly this page, fonts included.
pub fn colophon_page() -> Markup {
    let body = html! {
        (home_chip("/", "Back to YuioLink"))
        h2.help-title { "Colophon" }
        p.help-lead {
            "What this site is made of — the terms it is offered under, and the work it "
            "carries that those terms do not cover."
        }

        h3.help-h #license { "License" }
        p.help-p {
            "YuioLink is dual-licensed "
            a.ext href="https://github.com/jooize/YuioLink/blob/main/LICENSE-MIT" {
                "MIT" (external_mark())
            }
            " or "
            a.ext href="https://github.com/jooize/YuioLink/blob/main/LICENSE-APACHE" {
                "Apache-2.0" (external_mark())
            }
            ", at your option — take whichever suits you. The source is on "
            a.ext href="https://github.com/jooize/YuioLink" { "GitHub" (external_mark()) }
            ". The full license texts of YuioLink and of everything below are at "
            a href="/license" { "/license" }
            "."
        }

        h3.help-h #words { "The words" }
        p.help-p {
            "Link names are drawn from a list derived from the "
            a.ext href="https://www.eff.org/deeplinks/2016/07/new-wordlists-random-passphrases" {
                "EFF passphrase wordlists" (external_mark())
            }
            " — © Electronic Frontier Foundation, licensed "
            a.ext href="https://creativecommons.org/licenses/by/3.0/us/" {
                "CC-BY-3.0-US" (external_mark())
            }
            " — together with the BIP-0039 English wordlist. What ships here is a "
            "length-capped, hand-curated subset of those, not a copy of any of them: "
            "sound-alike pairs were dropped so a name survives being read aloud. The "
            "list is at "
            a href="/wordlist.txt" { "/wordlist.txt" }
            "."
        }

        h3.help-h #numbers { "The numbers" }
        p.help-p {
            "A preview of a phone link says which country a number belongs to, and whether "
            "it is a mobile, a toll-free, or a premium-rate line — facts read off Google's "
            a.ext href="https://github.com/google/libphonenumber" {
                "libphonenumber" (external_mark())
            }
            " numbering plans through the "
            a.ext href="https://github.com/whisperfish/rust-phonenumber" {
                "phonenumber" (external_mark())
            }
            " crate, both Apache-2.0. The tables are compiled into the binary, so reading a "
            "number asks nothing of anyone: no lookup leaves this server. The way each "
            "country groups its digits comes from the same tables, which is why a Swedish "
            "number arrives wearing its hyphen and a French one its pairs."
        }

        h3.help-h #type { "The type" }
        p.help-p {
            "The share-card images are drawn server-side with the "
            a.ext href="https://dejavu-fonts.github.io/" { "DejaVu fonts" (external_mark()) }
            " — descended from Bitstream Vera (© 2003 Bitstream, Inc.) and Arev "
            "(© 2006 Tavmjong Bah), with the DejaVu changes in the public domain. They are "
            "embedded in the binary, so a card renders the same with no fonts installed on "
            "the server at all. A domain in a script DejaVu lacks (Han, Arabic, Devanagari, "
            "Thai and many more) or an emoji is drawn with the "
            a.ext href="https://notofonts.github.io/" { "Noto fonts" (external_mark()) }
            " (© The Noto Project Authors, Google, and Adobe for the CJK set), under the "
            "SIL Open Font License. The pages themselves ask for whatever your system calls "
            "its interface font, and are not sent any."
        }

        h3.help-h #characters { "The characters" }
        p.help-p {
            "Hidden characters are told apart from registered variation sequences, such as "
            "an emoji's style or a registered kanji glyph, with data from the "
            a.ext href="https://www.unicode.org/ucd/" { "Unicode Character Database" (external_mark()) }
            " and the "
            a.ext href="https://www.unicode.org/ivd/" {
                "Ideographic Variation Database" (external_mark())
            }
            ", © Unicode, Inc., under the Unicode License v3."
        }

        h3.help-h #code { "The code" }
        p.help-p {
            "The server is built on about 230 open-source Rust crates, nearly all under "
            "MIT or Apache-2.0. Each one, with its license, is listed at "
            a href="/license#crates" { "/license" }
            "."
        }

        footer { a href="/" { "Back to YuioLink" } }
    };
    document_full(
        "YuioLink — Colophon",
        html! {
            meta name="description" content="What YuioLink is made of: the MIT/Apache-2.0 license it is offered under, the EFF and BIP-0039 wordlists its link names come from, the DejaVu and Noto fonts its share cards are drawn with, and the Unicode data and Rust crates it is built on.";
        },
        body,
        html! {},
    )
}

/// Generic terse error page (used for 400 on the no-JS form and 500).
/// What `/stats` reports. Every field is an aggregate: a live count, or a tally of
/// events per UTC day. Nothing in here is per-link or per-visitor.
pub struct StatsView<'a> {
    /// Links resolvable right now.
    pub live: i64,
    /// All-time totals, keyed by `db::Stat::key()`.
    pub totals: &'a [(String, i64)],
    /// Per-day rows, oldest first: `(day, created, opened)`.
    pub days: &'a [(String, i64, i64)],
}

/// `GET /stats` — the public, aggregate-only counters.
///
/// The page states what is *not* counted as prominently as what is. The site
/// promises no tracking, and a statistics page is exactly where a visitor is
/// entitled to be suspicious, so the disclosure belongs next to the numbers
/// rather than buried in a privacy page nobody opens.
pub fn stats_page(s: &StatsView) -> Markup {
    let total = |key: &str| {
        s.totals
            .iter()
            .find(|(m, _)| m == key)
            .map(|(_, n)| *n)
            .unwrap_or(0)
    };
    let created = total("created_public") + total("created_secret") + total("created_once");

    let body = html! {
        (home_chip("/", "Back to YuioLink"))
        h2.stats-h { "Statistics" }
        p { "Aggregate counts, nothing else. No visitor is measured." }

        div.stats-grid {
            div.stat-cell {
                span.stat-num { (s.live) }
                span.stat-label { "live right now" }
            }
            div.stat-cell {
                span.stat-num { (created) }
                span.stat-label { "links created" }
            }
            div.stat-cell {
                span.stat-num { (total("opened")) }
                span.stat-label { "links opened" }
            }
            div.stat-cell {
                span.stat-num { (total("expired")) }
                span.stat-label { "expired and erased" }
            }
        }

        h3.stats-h { "By type" }
        ul.stats-list {
            li { span.dot.t-public { "Public" } span.stats-n { (total("created_public")) } }
            li { span.dot.t-secret { "Secret" } span.stats-n { (total("created_secret")) } }
            li { span.dot.t-once { "One-Time" } span.stats-n { (total("created_once")) } }
        }

        h3.stats-h { "By kind" }
        ul.stats-list {
            li { span { "Redirect" } span.stats-n { (total("created_redirect")) } }
            li { span { "Text" } span.stats-n { (total("created_text")) } }
            li { span { "File" } span.stats-n { (total("created_file")) } }
        }

        // The preview page's own tallies. They live here, and only here: the
        // per-link counter that used to sit on the row is gone, so this is the
        // whole of what is known about how often a preview is seen.
        h3.stats-h { "Previews" }
        ul.stats-list {
            li { span { "Previews shown" } span.stats-n { (total("previewed")) } }
            li { span { "Destinations revealed" } span.stats-n { (total("revealed")) } }
        }

        h3.stats-h { "Last 7 days" }
        @if s.days.is_empty() {
            p { "Nothing counted yet." }
        } @else {
            table.stats-table {
                thead {
                    tr { th { "Day (UTC)" } th { "Created" } th { "Opened" } }
                }
                tbody {
                    @for (day, created, opened) in s.days {
                        tr {
                            td { (day) }
                            td { (created) }
                            td { (opened) }
                        }
                    }
                }
            }
        }

        div.stats-note {
            p {
                strong { "What is not recorded." }
                " No IP addresses, no user agents, no referrers, no cookies, no sessions. "
                "Link names and destinations never reach these counters, and there is no "
                "per-event row to correlate: a counter only says that something happened "
                "a number of times on a day."
            }
            p {
                "Days are UTC, and a day is the finest resolution kept — anything finer "
                "would start placing a person at a moment, which is the line this page "
                "exists not to cross."
            }
        }

        footer { a href="/" { "Back to YuioLink" } }
    };
    document_full(
        "YuioLink — Statistics",
        html! {
            meta name="description" content="Aggregate, anonymous counters for YuioLink — links created, opened, and expired. No visitors are measured.";
        },
        body,
        html! {},
    )
}

pub fn error_page(code: u16, message: &str) -> Markup {
    error_page_list(code, &[message])
}

/// As [`error_page`], but with one line per message — the no-JS form reports
/// every validation problem at once, not just the first.
pub fn error_page_list(code: u16, messages: &[&str]) -> Markup {
    let body = html! {
        (home_chip("/", "Go to YuioLink"))
        p.error-code { (code) }
        div.block-text {
            @for message in messages {
                p { (message) }
            }
        }
        footer { a href="/" { "Back to YuioLink" } }
    };
    document_full(
        &format!("YuioLink — Error {code}"),
        html! {},
        body,
        html! {},
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_release_date_shortens_with_the_year() {
        assert_eq!(super::format_release_date("2026-11-27", 2026), "Nov 27");
        assert_eq!(super::format_release_date("2026-11-27", 2027), "Nov 2026");
        let year = |s| super::year_of_unix(super::parse_sqlite_utc(s).unwrap());
        for (when, y) in [
            ("1970-01-01 00:00:00", 1970),
            ("2024-02-29 12:00:00", 2024),
            ("2026-12-31 23:59:59", 2026),
            ("2027-01-01 00:00:00", 2027),
            ("2027-03-01 00:00:00", 2027),
        ] {
            assert_eq!(year(when), y, "{when}");
        }
    }

    use super::*;

    /// The text of one display node: a string, `["wbr"]` (nothing), or an
    /// element whose children follow its class.
    fn node_text(v: &serde_json::Value) -> String {
        match v {
            serde_json::Value::String(t) => t.clone(),
            serde_json::Value::Array(a) if a.len() == 1 && a[0] == "wbr" => String::new(),
            serde_json::Value::Array(a) => a.iter().skip(1).map(node_text).collect(),
            _ => String::new(),
        }
    }

    fn classes(v: &serde_json::Value, out: &mut Vec<String>) {
        if let serde_json::Value::Array(a) = v {
            if let Some(serde_json::Value::String(c)) = a.first()
                && (a.len() > 1 || c == "wbr")
            {
                out.push(c.clone());
            }
            for child in a.iter().skip(1) {
                classes(child, out);
            }
        }
    }

    #[test]
    fn url_display_is_the_preview_line_as_a_tree() {
        let tree = url_display("https://www.example.com/a/b?utm_source=x&q=caf%C3%A9#top");
        let root = tree.as_array().expect("root array");
        let text: String = root.iter().map(node_text).collect();
        assert_eq!(
            text,
            "https://www.example.com/a/b?utm_source=x&q=caf\u{e9}#top"
        );
        let mut seen = Vec::new();
        for n in root {
            classes(n, &mut seen);
        }
        for want in ["sch", "reg", "ps", "qk", "qv", "wbr"] {
            assert!(
                seen.iter().any(|c| c.split(' ').any(|x| x == want)),
                "missing {want}: {seen:?}"
            );
        }
        assert!(
            !seen.iter().any(|c| c.split(' ').any(|x| x == "hp")),
            "the edit wrapper's class stays behind"
        );
    }

    #[test]
    fn url_display_stops_at_the_row_cap() {
        let long = format!("https://example.com/{}", "a".repeat(5000));
        let json = url_display(&long).to_string();
        assert!(
            json.matches('a').count() < DISPLAY_MAX_CHARS + 50,
            "{} chars",
            json.len()
        );
    }

    #[test]
    fn url_display_unescapes_text() {
        let json = url_display("https://example.com/?a=1&b=%3Cx%3E").to_string();
        assert!(!json.contains("&amp;"), "{json}");
    }

    /// The text a row's tree holds, as app.js reads it back: a mark's
    /// `data-cp` stands in for the NUL HTML cannot carry.
    fn tree_text(v: &serde_json::Value) -> String {
        match v {
            serde_json::Value::String(t) => t.clone(),
            serde_json::Value::Array(a) => {
                if let Some(cp) = a.get(1).and_then(|o| o.get("cp")).and_then(|c| c.as_str()) {
                    let cp: u32 = cp.parse().unwrap();
                    return char::from_u32(cp).unwrap().to_string();
                }
                a.iter().skip(1).map(tree_text).collect()
            }
            _ => String::new(),
        }
    }

    #[test]
    fn text_display_is_nothing_for_text_with_nothing_to_mark() {
        assert!(text_display("Lunch at noon?\r\nThe usual place.", false).is_none());
        // A registered variant form is drawn as itself, not marked.
        assert!(text_display("thanks \u{2764}\u{fe0f}", false).is_none());
    }

    #[test]
    fn text_display_marks_hidden_characters_and_keeps_them_in_the_text() {
        let text = "Ref: INV\u{200b}-2291 \u{2764}\u{fe0f}\ninvoice\u{202e}fdp.exe\u{0}x\ry";
        let (tree, cast) = text_display(text, false).expect("marked");
        let text_of: String = tree.as_array().unwrap().iter().map(tree_text).collect();
        assert_eq!(text_of, text);
        let json = tree.to_string();
        assert!(
            json.contains(
                "[\"hid\",{\"label\":\"zero-width space\",\"tell\":\"u200b\"},\"\u{200b}\"]"
            ),
            "{json}"
        );
        // The override is marked, and the NUL's mark is empty with its code
        // point beside it; the lone CR is the character itself.
        assert!(json.contains(r#""tell":"u202e""#), "{json}");
        assert!(
            json.contains(r#"["hid",{"cp":"0","label":"null","tell":"u0000"}]"#),
            "{json}"
        );
        assert!(json.contains(r#""tell":"u000d"},"\r"]"#), "{json}");
        // The variant form's wrapper is gone; the pair is plain text.
        assert!(!json.contains("var"), "{json}");
        assert!(json.contains("\u{2764}\u{fe0f}"), "{json}");

        let entries = cast.as_array().unwrap();
        let names: Vec<&str> = entries
            .iter()
            .map(|e| e[1]["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["u200b", "u202e", "u0000", "u000d"]);
        assert_eq!(entries[0][0], "entry warn solo");
        assert_eq!(entries[0][1]["tag"], "div");
        let cast = cast.to_string();
        assert!(
            cast.contains(r#"{"tag":"b"},"zero-width space"]"#),
            "{cast}"
        );
        assert!(cast.contains(r#"{"tag":"code"},"\\u{200B}"]"#), "{cast}");
    }

    #[test]
    fn text_display_cuts_to_the_rows_opening_unless_whole() {
        let lines: Vec<String> = (1..=14).map(|n| format!("line {n}\u{200b}")).collect();
        let text = lines.join("\r\n");
        let (tree, _) = text_display(&text, false).unwrap();
        let cut: String = tree.as_array().unwrap().iter().map(tree_text).collect();
        assert_eq!(cut, lines[..11].join("\n"));
        let (tree, _) = text_display(&text, true).unwrap();
        let whole: String = tree.as_array().unwrap().iter().map(tree_text).collect();
        assert_eq!(whole, text);

        let long = format!("\u{200b}{}", "a".repeat(3000));
        let (tree, _) = text_display(&long, false).unwrap();
        let cut: String = tree.as_array().unwrap().iter().map(tree_text).collect();
        assert_eq!(cut.chars().count(), DISPLAY_MAX_CHARS);
    }

    #[test]
    fn the_result_hero_is_lowercase_in_two_columns() {
        let hero = hero_name("zombieWALRUSyodelJIGSAW").into_string();
        assert!(
            hero.contains(r#"<span class="nw nw-1">walrus</span>"#),
            "{hero}"
        );
        // Six letters over five beside six over six, and a gap: 7.8em, stamped as
        // 16 half-em steps.
        assert!(hero.contains(r#"data-w="16""#), "{hero}");
        assert!(hero.contains("many"), "{hero}");
        assert!(!hero_name("zombieWALRUS").into_string().contains("many"));
    }

    #[test]
    fn every_width_the_server_stamps_has_a_rule() {
        // Anything under 16 fits at full size and needs no rule; `fit_bucket`
        // caps at 60. Every step between must be in the stylesheet, or that
        // name or URL silently falls back to the default width and overflows.
        const APP_CSS: &str = include_str!("../static/app.css");
        for w in 16..=60 {
            assert!(
                APP_CSS.contains(&format!("[data-w=\"{w}\"]")),
                "no rule for {w}"
            );
        }
        assert_eq!(fit_bucket(10_000), 60);
    }

    /// An `expires_at` string `secs` from now, in SQLite's stored form.
    fn in_secs(secs: i64) -> String {
        let t = now_unix() + secs;
        // Inverse of parse_sqlite_utc, via days-from-civil run backwards.
        let (days, rem) = (t.div_euclid(86400), t.rem_euclid(86400));
        let z = days + 719468;
        let era = z.div_euclid(146097);
        let doe = z.rem_euclid(146097);
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = yoe + era * 400 + i64::from(m <= 2);
        format!(
            "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}",
            rem / 3600,
            (rem % 3600) / 60,
            rem % 60
        )
    }

    #[test]
    fn days_round_to_the_nearest_while_hours_and_minutes_still_floor() {
        // The case that prompted this: a seven-day link must not read "6 days"
        // from the moment it is created. It says 7 for the first half-day.
        assert_eq!(humanize_expires_in(&in_secs(7 * 86400 - 60)), "7 days");
        assert_eq!(
            humanize_expires_in(&in_secs(6 * 86400 + 13 * 3600)),
            "7 days"
        );
        assert_eq!(
            humanize_expires_in(&in_secs(6 * 86400 + 11 * 3600)),
            "6 days"
        );
        // Unchanged below a day: flooring, so the figure never overstates what
        // is left as expiry approaches.
        assert_eq!(
            humanize_expires_in(&in_secs(23 * 3600 + 40 * 60)),
            "23 hours"
        );
        assert_eq!(humanize_expires_in(&in_secs(59 * 60 + 45)), "59 min");
        assert_eq!(humanize_expires_in(&in_secs(2 * 3600)), "2 hours");
        assert_eq!(humanize_expires_in(&in_secs(3600)), "1 hour");
        assert_eq!(humanize_expires_in(&in_secs(600)), "10 min");
        assert_eq!(humanize_expires_in(&in_secs(30)), "less than a minute");
        assert_eq!(humanize_expires_in(&in_secs(-500)), "less than a minute");
    }

    #[test]
    fn link_titles_name_the_link_and_gate_the_destination() {
        assert_eq!(
            link_title("Redirect", "line", Some("example.com")),
            "YuioLink Redirect: line → example.com"
        );
        // Four words means secret or one-time: the destination stays off the tab.
        assert_eq!(
            link_title("Redirect", "actSPILTvistaCOUNTY", Some("example.com")),
            "YuioLink Redirect: actSPILTvistaCOUNTY"
        );
        assert_eq!(link_title("Text", "line", None), "YuioLink Text: line");
    }

    /// The card for a stored string, with no page around it.
    fn card(stored: &str) -> String {
        let uri = urlview::parse_uri(stored);
        card_body(&uri, stored).into_string()
    }

    #[test]
    fn the_web_tier_is_one_voice_with_the_hero_as_editor() {
        let c = card("https://blog.example.com/articles/2026/post?ref=newsletter");
        // The hero carries the parts model (design note 30, round 3): it is
        // the editor now, and the removable part is wrapped for the script.
        assert!(
            c.contains(r#"<code class="pv-url" id="destination" data-card=""#),
            "{c}"
        );
        assert!(c.contains(r#"<span class="reg">example.com</span>"#));
        assert!(c.contains(r#"<span class="hp" data-slice=""#), "{c}");
        // The fold is gone entirely.
        assert!(!c.contains("pv-parts"), "{c}");
        assert!(!c.contains("Show URL Details"), "{c}");
        assert!(c.contains("Continue to example.com"));
        // The URL line already is the stored string, so nothing is restated
        // and no Stored Form is offered.
        assert!(!c.contains("Exactly as Stored"), "{c}");
        assert!(!c.contains("pv-stored"), "{c}");
    }

    #[test]
    fn a_bare_path_never_folds_and_http_says_so_without_opening_it() {
        let c = card("http://example.com/pay");
        assert!(c.contains(r#"<span class="sch insecure">http</span>"#));
        assert!(c.contains("Not Encrypted"));
        // The fold would only restate one row nobody can act on.
        assert!(!c.contains("pv-parts"), "{c}");
    }

    #[test]
    fn a_warning_about_the_string_keeps_the_chips_and_the_stored_form() {
        let c = card("https://alice@example.com:8443/reset?next=https%3A%2F%2Fother.example%2F");
        assert!(c.contains("Username in the Address"));
        assert!(c.contains("Carries Another Address"));
        // Userinfo and port are on the line -- an old renderer had no branch
        // for either and dropped both.
        assert!(c.contains(r#"<span class="usr">alice@</span>"#));
        assert!(c.contains(r#"<span class="port">8443</span>"#));
        // Bare means real: the carried address reads decoded inside its
        // capsule, domain bold, its own delimiters dim.
        assert!(c.contains(r#"<span class="qv cv">"#), "{c}");
        assert!(
            c.contains(r#"<span class="dl">://</span><span class="reg">other.example</span>"#),
            "{c}"
        );
        // Decoding changed the value, so the record waits behind the Stored
        // Form disclosure, with the drift line beside it.
        let record = c.find("Exactly as Stored").expect("record missing");
        assert!(
            record > c.find(r#"<details class="pv-stored">"#).unwrap(),
            "{c}"
        );
        assert!(record < c.find("</details>").unwrap(), "{c}");
        assert!(c.contains("Selecting text copies the readable form"), "{c}");
    }

    #[test]
    fn the_record_waits_behind_the_stored_form_disclosure() {
        let c = card("https://example.com/files/r%C3%A9sum%C3%A9.pdf?q=hello%20world");
        // Harmless decodes: the record lives behind the small Stored Form
        // link rather than doubling the page.
        assert!(c.contains(r#"<details class="pv-stored">"#), "{c}");
        assert!(
            c.contains(r#"<summary class="pv-stored-lid">Stored Form</summary>"#),
            "{c}"
        );
        let record = c.find("Exactly as Stored").expect("record missing");
        assert!(record > c.find("<details").unwrap(), "{c}");
        assert!(record < c.find("</details>").unwrap(), "{c}");
    }

    #[test]
    fn a_decoded_host_grows_the_record_and_a_bare_one_still_gets_it() {
        // The hero reads the stored punycode as Unicode, so the record appears.
        let c = card("https://xn--mnchen-3ya.de/kontakt");
        assert!(c.contains("münchen.de"), "{c}");
        assert!(c.contains("Exactly as Stored"), "{c}");
        // No rows at all means no fold to live in: the record falls back to
        // the open card rather than going missing.
        let bare = card("https://EXAMPLE.com");
        assert!(!bare.contains("pv-parts"), "{bare}");
        assert!(bare.contains("Exactly as Stored"), "{bare}");
    }

    #[test]
    fn a_marked_character_in_the_path_keeps_its_dress() {
        // A %20 in the path used to be flattened to a bare space in the hero
        // and the slice row; the dotted receipt must survive the `/` split.
        let c = card("https://example.com/my%20file/x");
        assert!(c.contains(r#"<span class="dsp" data-tell="u0020""#), "{c}");
    }

    /// A run of tag characters says what it spells; a long one stops short.
    #[test]
    fn a_tag_run_says_what_it_spells() {
        let tags = |s: &str| -> Vec<char> {
            s.chars()
                .filter_map(|c| char::from_u32(c as u32 + 0xe0000))
                .collect()
        };
        assert_eq!(run_label(&tags("hi")), "tags spelling \"hi\"");
        assert_eq!(run_label(&tags("h")), "tag h");
        let long = run_label(&tags(&"a".repeat(41)));
        assert_eq!(long, format!("tags spelling \"{}…\"", "a".repeat(40)));
        // A cancel tag is no letter: the run counts its kinds instead.
        let mut run = tags("hi");
        run.push('\u{e007f}');
        assert_eq!(run_label(&run), "3 hidden characters of 3 kinds");
        let marked = marked_text(
            "x\u{e0068}\u{e0069}",
            Reading::of("", false),
            false,
            Words::Wrapped,
        )
        .html
        .into_string();
        assert!(
            marked.contains(r#"data-label="tags spelling &quot;hi&quot;""#),
            "{marked}"
        );
    }

    /// A mark with a character drawn after it in the same grapheme marks the
    /// whole grapheme, so its shaping holds: a span around the joiner alone
    /// drew the family as three people and the conjunct as a half letter.
    #[test]
    fn a_mark_inside_a_grapheme_marks_the_whole_grapheme() {
        let text = |s: &str, address: bool| {
            marked_text(s, Reading::of(s, address), false, Words::Wrapped)
                .html
                .into_string()
        };
        // Devanagari KA, VIRAMA, ZWJ, SSA: one grapheme (a conjunct). In a
        // text the joiner is spelling, so the cluster is quiet; in an
        // address it is red.
        assert_eq!(
            text("\u{915}\u{94d}\u{200d}\u{937}!", false),
            "<span class=\"hid cluster word\" data-label=\"zero-width joiner\" \
             data-tell=\"w200d\" data-inner=\"w200d\">\u{915}\u{94d}\u{200d}\u{937}</span>!"
        );
        assert_eq!(
            text("\u{915}\u{94d}\u{200d}\u{937}!", true),
            "<span class=\"hid cluster\" data-label=\"zero-width joiner\" \
             data-tell=\"u200d\" data-inner=\"u200d\">\u{915}\u{94d}\u{200d}\u{937}</span>!"
        );
        // The family's joiners are part of the picture in text, marked in an
        // address: one run of two, labeled once.
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        assert_eq!(text(family, false), family);
        let marked = text(&format!("a{family}\u{200b}"), true);
        assert_eq!(
            marked,
            format!(
                "a<span class=\"hid cluster\" data-label=\"2 × zero-width joiner\" \
                 data-tell=\"u200d\" data-inner=\"u200d u200d\">{family}</span>\
                 <span class=\"hid\" data-label=\"zero-width space\" data-tell=\"u200b\">\u{200b}</span>"
            )
        );
        // A mark ending its grapheme stays a mark of its own, and so does a
        // carriage return before a line feed.
        assert!(!text("a\u{200d}", false).contains("cluster"));
        assert!(!text("a\r\nb\nc", false).contains("cluster"));
        assert!(text("a\r\nb\nc", false).contains("&#13;"));
    }

    /// A joiner where spelling puts it is marked in the quiet word tier: a
    /// run of its own, its own entry (gray, saying so), never counted for the
    /// step and never taken out by Remove. The same joiner elsewhere is red.
    #[test]
    fn spelling_joiners_are_the_quiet_word_tier() {
        let persian = "می\u{200c}خواهم";
        let r = Reading::of(persian, false);
        let marked = marked_text(persian, r, false, Words::Wrapped)
            .html
            .into_string();
        assert!(
            marked.contains(
                r#"<span class="hid word" data-label="zero-width non-joiner" data-tell="w200c">"#
            ),
            "{marked}"
        );
        assert_eq!(hidden_counts(persian, false), (0, 0));
        assert_eq!(without_hidden(persian, false), persian);
        // In an address it is red, counted and removed.
        assert_eq!(hidden_counts(persian, true), (1, 0));
        assert_eq!(without_hidden(persian, true), "میخواهم");
        // Next to a red mark, each keeps its own run and entry.
        let both = "می\u{200c}\u{200b}خواهم sig\u{200c}ned";
        let r = Reading::of(both, false);
        let marked = marked_text(both, r, false, Words::Wrapped)
            .html
            .into_string();
        assert!(marked.contains(r#"data-tell="w200c""#), "{marked}");
        assert!(
            marked
                .contains(r#"<span class="hid" data-label="zero-width space" data-tell="u200b">"#),
            "{marked}"
        );
        assert!(marked.contains(r#"data-tell="u200c""#), "{marked}");
        assert_eq!(hidden_counts(both, false), (2, 0));
        let ids: Vec<(String, CastKind)> = text_cast(both, r)
            .into_iter()
            .map(|e| (e.id, e.kind))
            .collect();
        assert_eq!(
            ids,
            [
                ("w200c".to_string(), CastKind::Spelling),
                ("u200b".to_string(), CastKind::Snippet),
                ("u200c".to_string(), CastKind::Snippet),
            ]
        );
        let entry = cast_entry(
            &text_cast(persian, Reading::of(persian, false))[0],
            EntryDress::default(),
        )
        .into_string();
        assert!(entry.contains(r#"class="entry soft word""#), "{entry}");
        assert!(entry.contains("Persian, Hindi"), "{entry}");
    }

    /// A page leaves the joiners spelling puts in words as plain text, since
    /// an element inside a word changes how it is drawn, and lists where
    /// they sit for text.js, in a script's string offsets. Red marks stay.
    #[test]
    fn a_text_page_offers_ways_to_draw_its_hidden_characters() {
        // Two that hide things and a no-break space: the space is gray, in
        // the fact, the label and the entry, and counted apart.
        let page = text_body("pass\u{200b}\u{200b}word 10\u{a0}km").into_string();
        assert!(page.contains(r#"data-cast="u200b">"#), "{page}");
        assert!(
            page.contains(r#"<span class="chip name soft" data-cast="u00a0">"#),
            "{page}"
        );
        assert!(
            page.contains(r#"class="hid soft" data-label="no-break space""#),
            "{page}"
        );
        assert!(
            page.contains(r#"class="entry soft" data-name="u00a0""#),
            "{page}"
        );
        // The controls text.js wires, above the box, with the server's
        // counts and count-aware tooltips.
        let head = page.find(r#"<div class="text-head" id="text-head">"#);
        assert!(head.is_some() && head < page.find("<pre"), "{page}");
        assert!(page.contains("2 Hidden Characters"), "{page}");
        assert!(page.contains("1 Special Character<"), "{page}");
        assert!(
            page.contains(r#"title="Take the 2 hidden characters out of the text">· Remove"#),
            "{page}"
        );
        assert!(
            page.contains(r#"title="Take the special character out of the text">· Remove"#),
            "{page}"
        );
        assert!(page.contains(r#"aria-label="Draw marks as""#), "{page}");
        // Nothing to draw another way: no head.
        let plain = text_body("plain text").into_string();
        assert!(!plain.contains("text-head"), "{plain}");
        // Only spelling joiners: a line to show them, never one to remove
        // them, and no Labels | Ticks, since they never wear a label.
        let persian = text_body("می\u{200c}خواهم").into_string();
        assert!(persian.contains("1 Joiner in a Word"), "{persian}");
        assert!(persian.contains("· Show"), "{persian}");
        assert!(!persian.contains("· Remove"), "{persian}");
        assert!(!persian.contains("Draw marks as"), "{persian}");
        // Without the script nothing can act on them.
        const APP_CSS: &str = include_str!("../static/app.css");
        assert!(APP_CSS.contains("html:not(.js) .text-head .verb,"));
    }

    #[test]
    fn a_page_lists_spelling_joiners_beside_the_text() {
        let listed = |s: &str| marked_text(s, Reading::of(s, false), false, Words::Listed);
        // Persian ZWNJ after two letters; an astral character and a NUL
        // before it shift the offsets (two units, and none: its mark is empty).
        let persian = "\u{1f600}\0می\u{200c}خواهم";
        let m = listed(persian);
        let html = m.html.into_string();
        assert!(!html.contains("word"), "{html}");
        assert!(html.contains("می\u{200c}خواهم"), "{html}");
        assert!(html.contains(r#"data-cp="0""#), "{html}");
        assert_eq!(m.words, [(4, 5, "w200c".to_string())]);
        // A conjunct marked whole spans its grapheme; a red joiner beside
        // the word keeps its span.
        let m = listed("\u{915}\u{94d}\u{200d}\u{937} a\u{200b}");
        assert_eq!(m.words, [(0, 4, "w200d".to_string())]);
        assert_eq!(m.words_attr().as_deref(), Some(r#"[[0,4,"w200d"]]"#));
        let html = m.html.into_string();
        assert!(
            html.starts_with("\u{915}\u{94d}\u{200d}\u{937} a<span"),
            "{html}"
        );
        assert!(html.contains(r#"data-tell="u200b""#), "{html}");
        assert_eq!(listed("plain").words_attr(), None);
    }

    /// A pre drops one line feed right after its start tag (HTML's parsing
    /// rule), so the snippet leads with one: a text that starts with a line
    /// feed keeps it, on the page and in what Copy takes.
    #[test]
    fn a_snippet_keeps_its_leading_line_feed() {
        let page = text_body("\nfirst").into_string();
        assert!(page.contains(">\n\nfirst</pre>"), "{page}");
    }

    /// The cast (design note 29): every marked character gets one entry in the
    /// fold. The markup is one page for everyone — the stylesheet keyed on
    /// `html.js` hides the entries behind a click when the script is present
    /// and shows the full list when it is not.
    #[test]
    fn every_assigned_hidden_character_has_a_name() {
        let dress = char_dress;
        assert_eq!(dress('\0'), ("NUL".into(), "null".into()));
        assert_eq!(dress('\u{0007}'), ("BEL".into(), "alert".into()));
        assert_eq!(
            dress('\u{009b}'),
            ("CSI".into(), "control sequence introducer".into())
        );
        assert_eq!(dress('\u{2062}'), ("2062".into(), "invisible times".into()));
        assert_eq!(dress('\u{e0061}'), ("E0061".into(), "tag a".into()));
        assert_eq!(dress('\u{e0020}'), ("E0020".into(), "tag space".into()));
        // Unassigned code points inside the hidden ranges say so.
        for c in ['\u{2065}', '\u{e0000}', '\u{e0002}'] {
            assert_eq!(dress(c).1, "unassigned code point", "{:04X}", c as u32);
        }
        let unnamed: Vec<String> = (0..=0x10ffff_u32)
            .filter_map(char::from_u32)
            .filter(|&c| urlview::is_invisible(c) && char_dress(c).1 == UNASSIGNED)
            .map(|c| format!("{:04X}", c as u32))
            .collect();
        // The rest: one unassigned format slot and the tag block's gaps.
        let gaps: Vec<String> = [0x2065, 0xe0000]
            .into_iter()
            .chain(0xe0002..=0xe001f_u32)
            .map(|c| format!("{c:04X}"))
            .collect();
        assert_eq!(unnamed, gaps);
    }

    #[test]
    fn the_cast_names_every_marked_character() {
        let c = card("https://example.com/my%20file?user=admin%E2%80%8B&q=a%26b");
        assert!(c.contains(r#"<div class="pv-cast">"#), "{c}");
        // The hidden character's entry warns.
        assert!(
            c.contains(r#"<div class="entry warn" data-name="u200b""#),
            "{c}"
        );
        // Bare means real: the & simply decodes inside its capsule, so it
        // needs no entry at all any more — only what stayed closed is cast.
        assert!(!c.contains(r#"data-name="u0026""#), "{c}");
        assert!(
            c.contains(r#"<span class="qv cv">a<span class="dl">&amp;</span>b</span>"#),
            "{c}"
        );
        // The raw tile holds the ACTUAL character — empty on purpose — and
        // the prose says so, so the blank never reads as a rendering bug.
        assert!(
            c.contains("<span class=\"tile raw\">\u{200b}</span>"),
            "{c}"
        );
        assert!(c.contains("The empty box is the character."), "{c}");
        // Names, codepoints, provenance, place.
        assert!(
            c.contains(r#"stored as <code>%20</code>, in <span class="pl-path">the path</span>"#),
            "{c}"
        );
        assert!(c.contains("zero-width space"), "{c}");
        assert!(c.contains("U+200B"), "{c}");
        // Every mark points at its entry.
        assert!(c.contains(r#"data-tell="u200b""#), "{c}");
        // And the stylesheet carries both halves of the reveal: the no-JS
        // page shows the full list instead. Entries hide by visibility in
        // one stacked grid cell, so the cast stands as tall as its tallest
        // answer and swapping never shifts the card.
        const APP_CSS: &str = include_str!("../static/app.css");
        assert!(APP_CSS
            .contains("html.js .pv-cast:not(.whole) .entry {\n    grid-row: 2;\n    grid-column: 1;\n    visibility: hidden;\n"));
        // Each at its own height, or a short entry centers its text below
        // its squares.
        assert!(APP_CSS.contains("    align-self: start;\n}"));
        assert!(
            APP_CSS.contains(
                "html:not(.js) .pv-cast .entry + .entry,\n.pv-cast.whole .entry + .entry {"
            )
        );
        assert!(APP_CSS.contains("html:not(.js) .pv-index {\n    display: none;\n}"));
    }

    /// The web cast sits on the open card under the hero (design note 30,
    /// round 3), so it stays entirely quiet until a marked character is
    /// clicked: no solo pre-show, no index row. A non-web card keeps both —
    /// its cast still lives in a section of its own.
    #[test]
    fn the_web_cast_stays_quiet_until_asked() {
        let c = card("https://example.com/my%20file?q=1");
        assert!(c.contains(r#"<div class="entry" data-name="u0020""#), "{c}");
        assert!(!c.contains("entry solo"), "{c}");
        assert!(!c.contains("pv-index"), "{c}");
        let m = card("mailto:a@b.example?subject=Order%204192");
        assert!(
            m.contains(r#"<div class="entry solo" data-name="u0020""#),
            "{m}"
        );
        const APP_CSS: &str = include_str!("../static/app.css");
        assert!(APP_CSS
            .contains("html.js .pv-cast .entry.shown,\nhtml.js .pv-cast .entry.solo {\n    visibility: visible;\n}"));
    }

    #[test]
    fn the_cast_collapses_repeats_to_one_entry_with_a_count() {
        let c = card("https://example.com/a%20b%20c%20d");
        assert_eq!(c.matches(r#"data-name="u0020""#).count(), 1, "{c}");
        assert!(
            c.contains(r#"3 times, in <span class="pl-path">the path</span>"#),
            "{c}"
        );
    }

    /// Iterative deploys at one version used to strand the year-long
    /// `immutable` cache on stale CSS (found live 2026-08-24); the asset URL
    /// now carries a fingerprint of the embedded assets beside the version.
    #[test]
    fn asset_urls_carry_a_content_fingerprint() {
        let url = asset_url("/static/app.css");
        assert!(
            url.starts_with(&format!("/static/app.css?v={VERSION}-")),
            "{url}"
        );
        let stamp = url.rsplit('-').next().unwrap();
        assert_eq!(stamp.len(), 16, "{url}");
        assert!(stamp.chars().all(|c| c.is_ascii_hexdigit()), "{url}");
    }

    #[test]
    fn a_card_with_no_marked_characters_has_no_cast() {
        let c = card("https://example.com/plain?q=1");
        assert!(!c.contains("pv-cast"), "{c}");
    }

    /// The hazard notes fold behind their chips: the chip carries the note's
    /// name, the note waits in the deck, and the no-JS stylesheet shows the
    /// deck in full. The wording avoids "this page", which read as the
    /// YuioLink page rather than the destination (the user, 2026-08-24).
    #[test]
    fn hazard_notes_fold_behind_their_chips() {
        let c = card("https://alice@example.com/x?next=https%3A%2F%2Fother.example%2F");
        assert!(
            c.contains(r#"<span class="pv-fact warn" data-note="user">"#),
            "{c}"
        );
        assert!(
            c.contains(r#"<span class="pv-fact warn" data-note="carries">"#),
            "{c}"
        );
        assert!(c.contains(r#"<div class="pv-notes">"#), "{c}");
        assert!(
            c.contains(r#"<span class="pv-note" data-note-for="user">"#),
            "{c}"
        );
        assert!(
            c.contains("The destination is <code>example.com</code>."),
            "{c}"
        );
        assert!(!c.contains("this page is on"), "{c}");
        const APP_CSS: &str = include_str!("../static/app.css");
        assert!(APP_CSS.contains("html.js .pv-notes:not(:has(.pv-note.shown)) .pv-note {"));
        // A chip with nothing more to say is not a control.
        let plain = card("http://example.com/pay");
        assert!(!plain.contains("data-note"), "{plain}");
    }

    /// A hidden character in a parameter KEY marks red, chips, and answers in
    /// the cast, the same as one in a value. Found 2026-08-24: keys rendered
    /// verbatim with none of the invisible machinery, so a stored
    /// `?%E2%80%8Bref=1` showed a plain unmarked key. Keys are still never
    /// decoded — the escape stays on screen — the invisible just goes red.
    #[test]
    fn a_hidden_character_in_a_key_is_marked_and_cast() {
        let c = card("https://example.com/x?%E2%80%8Bref=1");
        // The key's escape wears the red mark, wired to the cast.
        assert!(
            c.contains(r#"<span class="qk"><span class="bad" data-tell="u200b""#),
            "{c}"
        );
        // The chip fires, and carries its entry for the click-to-step wiring.
        assert!(
            c.contains(r#"<span class="pv-fact warn" data-cast="u200b">"#),
            "{c}"
        );
        // The entry names the key as its place — the hidden character red,
        // the rest of the key in the key's own violet, matching the hero.
        assert!(
            c.contains(r#"in <code class="k"><span class="bad" data-tell="u200b""#),
            "{c}"
        );
        assert!(c.contains(r#">%E2%80%8B</span>ref</code>"#), "{c}");
        const APP_CSS_K: &str = include_str!("../static/app.css");
        // `.entry` is load-bearing: it outranks the warn override, so a red
        // entry's key place stays violet.
        assert!(APP_CSS_K.contains(".pv-cast .entry .what code.k {"));
        assert!(APP_CSS_K.contains(".pv-cast .what .bad {"));
        // The rest of the key stays verbatim beside the mark.
        assert!(c.contains(r#"</span>ref</span>"#), "{c}");

        // Padding steps through its chip the same way.
        let padded = card("https://example.com/x?q=a%20%20%20b");
        assert!(
            padded.contains(r#"<span class="pv-fact warn" data-cast="pad">"#),
            "{padded}"
        );

        // A card with nothing hidden tags no chip with a cast.
        let plain = card("https://example.com/x?ref=1");
        assert!(!plain.contains("data-cast"), "{plain}");
    }

    /// Promise 3 of the untrusted-text skill: one reserved style means
    /// hidden. On the URL card that is the snippet's reverse red, worn by a
    /// hidden character's escape and by nothing else. Found 2026-10-20: the
    /// mark was plain bold red, the same as the username in
    /// `https://bank.example@evil.example/`, so the two read alike.
    #[test]
    fn only_a_hidden_character_wears_the_reverse_red() {
        const CSS: &str = include_str!("../static/app.css");
        let body = |selector: &str| -> &str {
            let at = CSS.find(selector).unwrap_or_else(|| panic!("{selector}"));
            let rest = &CSS[at..];
            &rest[..rest.find('}').unwrap()]
        };
        let bad = body(".pv-url .bad,\n.pv-slice .txt .bad,\n.pv-cast .what .bad {");
        assert!(bad.contains("background: var(--danger);"), "{bad}");
        assert!(bad.contains("color: var(--on-danger);"), "{bad}");
        for other in [
            ".pv-url .usr {",
            ".pv-slice.usr .txt {",
            ".pv-url .sch.insecure {",
        ] {
            assert!(!body(other).contains("background"), "{other} wears a fill");
        }

        // A padding run is plain spaces, not a hidden character.
        let padded = card("https://example.com/x?q=a%20%20%20b");
        assert!(
            padded.contains(r#"<span class="pad" data-tell="pad""#),
            "{padded}"
        );
        assert!(!padded.contains(r#"class="bad pad""#), "{padded}");
    }

    /// The cast's place words wear the ink of the region they point at,
    /// matching the hero — the same treatment the key place already had.
    #[test]
    fn cast_place_words_wear_their_role_ink() {
        // One place per card: a character seen in two places collapses to one
        // entry saying "in 2 places", with no place word at all.
        let c = card("https://example.com/my%20file");
        assert!(
            c.contains(r#"<span class="pl-path">the path</span>"#),
            "{c}"
        );
        let f = card("https://example.com/x#a%20b");
        assert!(
            f.contains(r#"<span class="pl-frag">the fragment</span>"#),
            "{f}"
        );
        const APP_CSS: &str = include_str!("../static/app.css");
        for rule in [
            ".pv-cast .what .pl-path { color: var(--c-path); }",
            ".pv-cast .what .pl-frag { color: var(--c-frag); }",
            ".pv-cast .what .pl-query { color: var(--c-key); }",
            ".pv-cast .what .pl-user { color: var(--danger); }",
        ] {
            assert!(APP_CSS.contains(rule), "missing rule: {rule}");
        }
    }

    #[test]
    fn a_carried_address_reads_bare_inside_its_capsule() {
        let c = card(
            "https://example.com/media?url=https%3A%2F%2Fimg.example%2Fa.jpg%3Fw%3D1080%26s%3Dabc",
        );
        assert!(c.contains("Carries Another Address"), "{c}");
        // Bare means real: the value decodes in place, the capsule is its
        // boundary, and no second line restates it.
        assert!(c.contains(r#"<span class="qv cv">"#), "{c}");
        assert!(c.contains(r#"<span class="reg">img.example</span>"#), "{c}");
        assert!(c.contains(r#"1080<span class="dl">&amp;</span>s"#), "{c}");
        assert!(!c.contains("Reads as"), "{c}");
        // A value with no structure inside earns no capsule.
        let plain = card("https://example.com/r?q=share");
        assert!(!plain.contains(" cv"), "{plain}");
    }

    /// The cast answers under the hero: it renders between the headline and
    /// the button, where a clicked character's entry appears (round 3).
    #[test]
    fn the_cast_sits_under_the_hero() {
        let c = card("https://example.com/my%20file?q=1");
        let hero = c.find(r#"id="destination""#).expect("a hero");
        let cast = c.find(r#"<div class="pv-cast">"#).expect("a cast");
        let button = c.find("Continue to").expect("a button");
        assert!(hero < cast && cast < button, "{c}");
        // And the slice table is gone from the web card entirely.
        assert!(!c.contains("pv-slices"), "{c}");
    }

    /// A card whose only decoding is receipted %20 spaces skips the record:
    /// the dotted receipt and its cast entry already name the stored form,
    /// so "Exactly as Stored" would restate the hero (the user's call,
    /// 2026-08-20). Anything decoded beyond that still earns it.
    #[test]
    fn a_spaces_only_card_keeps_the_receipt_and_skips_the_record() {
        let c = card("https://example.com/my%20file");
        assert!(c.contains("pv-cast"), "{c}");
        assert!(!c.contains("Exactly as Stored"), "{c}");
        let decoded = card("https://example.com/caf%C3%A9%20menu");
        assert!(decoded.contains("Exactly as Stored"), "{decoded}");
    }

    /// Design note 29's other half: the hero prefers to break at the URL's
    /// joints, so a wrapped line ends on a character that visibly cannot end
    /// a URL — and the stylesheet centers a one-line URL while left-aligning
    /// a wrapped one, with the layout engine as the wrap detector.
    #[test]
    fn the_hero_wraps_at_the_structure_and_falls_ragged_left() {
        let c = card("https://example.com/a/b?x=1&y=2");
        assert!(c.contains(r#"<span class="pn">/</span><wbr>"#), "{c}");
        assert!(c.contains(r#"<span class="pn">?</span><wbr>"#), "{c}");
        assert!(c.contains(r#"<span class="pn">&amp;</span><wbr>"#), "{c}");
        assert!(c.contains(r#"<span class="pn">=</span><wbr>"#), "{c}");
        const APP_CSS: &str = include_str!("../static/app.css");
        for rule in [
            "width: fit-content",
            "overflow-wrap: anywhere",
            "text-indent: -1.5ch",
        ] {
            assert!(APP_CSS.contains(rule), "app.css lost `{rule}`");
        }
    }

    #[test]
    fn an_undecodable_escape_stays_on_screen_as_stored() {
        let c = card("https://example.com/x?q=a%FFb");
        // Not valid UTF-8: no replacement mark, the escape itself stays.
        assert!(!c.contains('\u{fffd}'), "{c}");
        assert!(c.contains("%FF"), "{c}");
        // And since nothing was decoded, there is nothing to prove.
        assert!(!c.contains("Exactly as Stored"), "{c}");
    }

    #[test]
    fn a_one_run_host_shows_its_stored_characters() {
        // The one-run promise is character-identity with storage, so the host
        // never takes the decoded reading (no lowercasing, no punycode).
        let c = card("ftp://EXAMPLE.org/pub");
        assert!(c.contains(r#"<span class="reg">EXAMPLE.org</span>"#), "{c}");
        assert!(!c.contains("Exactly as Stored"), "{c}");
    }

    #[test]
    fn a_one_run_headline_is_the_stored_string_and_needs_no_record() {
        for stored in [
            "spotify:track:6rqhFgbbKwnb9MLmUQDhG6",
            "matrix:r/keebs:example.org",
            "ircs://libera.chat/yuiolink",
            "ftp://files.example.org/pub/notes.txt",
        ] {
            let c = card(stored);
            assert!(c.contains(r#"<code class="pv-line""#), "{stored}: {c}");
            assert!(!c.contains("Exactly as Stored"), "{stored}: {c}");
            assert!(c.contains("What opens it, if anything"), "{stored}");
        }
    }

    #[test]
    fn a_formatted_headline_always_carries_the_record_underneath() {
        for stored in [
            "mailto:a@b.example?subject=Hi",
            "tel:+47-820-12-345;ext=4021",
            "sms:+4799123456?body=JOIN",
            "magnet:?xt=urn:btih:abc&dn=x.iso",
            "xmpp:lobby@rooms.example.org?join",
        ] {
            assert!(card(stored).contains("Exactly as Stored"), "{stored}");
        }
    }

    #[test]
    fn the_button_describes_the_scheme_and_never_predicts_the_outcome() {
        assert!(card("mailto:a@b.example").contains("Write to a@b.example"));
        assert!(card("mailto:?subject=Hi").contains("Draft a Message"));
        assert!(card("mailto:a@b.example,c@d.example").contains("Write to 2 addresses"));
        assert!(card("tel:+4782012345").contains("Call +47 820 12 345"));
        // "Message", not "Text" -- Text is one of this site's link kinds.
        assert!(card("sms:+4799123456").contains("Message +47 99 12 34 56"));
        assert!(card("sms:+4799123456,+4791123456").contains("Message 2 numbers"));
        assert!(card("spotify:album:x").contains("An album in Spotify's catalog"));
        assert!(card("matrix:u/ada:example.org").contains("A user on Matrix"));
        assert!(card("xmpp:a@b.example").contains("An XMPP chat address"));
        assert!(card("xmpp:a@b.example?join").contains("A chat room on XMPP"));
        assert!(card("magnet:?xt=urn:btih:abc").contains("A file identified by its hash"));
        // The hedge appears once, on every handoff card, and never on the web
        // tier -- a website opening is not a guess about the device.
        assert_eq!(
            card("magnet:?xt=urn:btih:abc")
                .matches("if anything")
                .count(),
            1
        );
        assert!(!card("https://example.com/").contains("if anything"));
    }

    #[test]
    fn phone_facts_ride_their_own_number_once_there_is_more_than_one() {
        // One number: the chips pool in a centered row.
        let one = card("sms:+4782012345");
        assert!(one.contains(r#"<div class="pv-facts">"#), "{one}");
        assert!(one.contains("Premium Rate"));
        // Two numbers: the stack, and a Premium Rate warning that points at ITS
        // number instead of at the card.
        let two = card("sms:+46701234567,+4782012345");
        assert!(two.contains(r#"<div class="pv-stack2">"#), "{two}");
        assert!(!two.contains(r#"<div class="pv-facts">"#), "{two}");
        assert!(two.contains("Sweden") && two.contains("Norway"));
        assert!(two.contains("Premium Rate"));
    }

    #[test]
    fn the_page_without_a_script_has_no_dead_controls() {
        // preview.js injects the checkboxes, the Copy pills, and the split's
        // second segment. None of them may be in the served markup: a control
        // that does nothing is worse than no control, and un-hiding one after
        // load is how this site earned its layout-shift history.
        for stored in [
            "https://alice@example.com/reset?next=x",
            "mailto:a@b.example,c@d.example?subject=Hi",
            "magnet:?xt=urn:btih:abc&dn=x.iso",
        ] {
            let c = card(stored);
            assert!(!c.contains("<input"), "{stored}: {c}");
            assert!(!c.contains("copybtn"), "{stored}: {c}");
            assert!(!c.contains("pv-split"), "{stored}: {c}");
            assert!(!c.contains("After Your Edits"), "{stored}: {c}");
            // The action is a full-width link either way.
            assert!(c.contains("btn-block"), "{stored}: {c}");
        }
    }

    /// The script, as text, so the two ends of the parts model can be checked
    /// against each other without a browser.
    const PREVIEW_JS: &str = include_str!("../static/preview.js");

    /// Every `receiver.field` access in `source`, for the receivers named.
    ///
    /// A deliberately small scanner: identifier runs, and whatever identifier
    /// follows the dot. It only has to be right about this one file.
    fn member_accesses(source: &str, receivers: &[&str]) -> std::collections::BTreeSet<String> {
        let is_ident = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$';
        let chars: Vec<char> = source.chars().collect();
        let mut out = std::collections::BTreeSet::new();
        let mut i = 0;
        while i < chars.len() {
            if !is_ident(chars[i]) {
                i += 1;
                continue;
            }
            let start = i;
            while i < chars.len() && is_ident(chars[i]) {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            if chars.get(i) != Some(&'.') || !receivers.contains(&word.as_str()) {
                continue;
            }
            let field_start = i + 1;
            let mut j = field_start;
            while j < chars.len() && is_ident(chars[j]) {
                j += 1;
            }
            if j > field_start {
                out.insert(chars[field_start..j].iter().collect());
            }
        }
        out
    }

    /// The parts model is a contract between two files that cannot see each
    /// other, and this is the test that would have caught it being half-edited.
    ///
    /// It has been broken exactly that way once: a rename shipped on the server
    /// side (`h` -> `p`, `prefixHtml` -> `prefixRuns`) while `preview.js` still
    /// read the old names, so `build()` returned a field nothing consumed and
    /// the "After your edits" line never appeared on any card.
    #[test]
    fn the_script_reads_only_fields_the_server_emits() {
        // Rich enough to carry every kind of part in one model.
        let model: serde_json::Value = serde_json::from_str(&card_model(&urlview::parse_uri(
            "https://alice@example.com:8443/a;s=1?next=x&q=y#f",
        )))
        .expect("the model is JSON");

        let mut emitted: std::collections::BTreeSet<String> = model
            .as_object()
            .unwrap()
            .keys()
            .map(String::from)
            .collect();
        for part in model["parts"].as_array().unwrap() {
            emitted.extend(part.as_object().unwrap().keys().map(String::from));
        }
        // Added by readModel once the JSON is parsed.
        emitted.insert("byIndex".to_string());

        // Ordinary JavaScript, not fields of ours.
        const BUILTIN: &[&str] = &["forEach", "filter", "map", "slice", "push", "length"];

        for field in member_accesses(PREVIEW_JS, &["model", "part", "p"]) {
            assert!(
                emitted.contains(&field) || BUILTIN.contains(&field.as_str()),
                "preview.js reads `{field}`, which the server does not emit. \
                 Emitted: {emitted:?}"
            );
        }
    }

    /// The script's code with its comments removed, so a rule about what the
    /// code may contain is not confused by prose describing that same rule.
    /// (Good enough for this one file: it has no `//` inside a string literal.)
    fn code_only(source: &str) -> String {
        let mut out = String::with_capacity(source.len());
        let mut rest = source;
        loop {
            let block = rest.find("/*");
            let line = rest.find("//");
            match (block, line) {
                (Some(b), l) if l.is_none_or(|l| b < l) => {
                    out.push_str(&rest[..b]);
                    rest = rest[b..].find("*/").map_or("", |e| &rest[b + e + 2..]);
                }
                (_, Some(l)) => {
                    out.push_str(&rest[..l]);
                    rest = rest[l..].find('\n').map_or("", |e| &rest[l + e..]);
                }
                _ => {
                    out.push_str(rest);
                    return out;
                }
            }
        }
    }

    /// The other half of the same rule, from the script's side.
    ///
    /// The CSP carries `require-trusted-types-for 'script'` and we create no policy, so
    /// an innerHTML assignment throws. The half-edited build() gave itself away
    /// here too: it was still concatenating `'<span class="dl">'`.
    #[test]
    fn the_script_never_assembles_markup() {
        let code = code_only(PREVIEW_JS);
        for forbidden in ["innerHTML", "outerHTML", "insertAdjacentHTML", "<span"] {
            assert!(
                !code.contains(forbidden),
                "preview.js contains `{forbidden}`; Trusted Types forbids it, so it \
                 would throw on the first edit"
            );
        }
    }

    /// `withdrawn` is a three-file agreement — app.js sets it, app.js reads it
    /// back, and app.css draws it — which is the shape of mistake that already
    /// cost this project once (see the parts-model tests above). A rename in one
    /// file silently un-strikes a dead link, which is the one thing the class
    /// exists to prevent.
    #[test]
    fn the_withdrawn_marker_is_set_read_and_drawn() {
        const APP_JS: &str = include_str!("../static/app.js");
        const APP_CSS: &str = include_str!("../static/app.css");
        assert!(
            APP_JS.contains(r#"classList.add("withdrawn", "expired")"#),
            "app.js no longer marks a withdrawn link"
        );
        assert!(
            APP_JS.contains(r#"panel.classList.contains("withdrawn")"#),
            "the countdown no longer reads the marker, so the next tick will \
             un-strike a link the server has stopped serving"
        );
        assert!(
            APP_CSS.contains(".result.withdrawn .result-word"),
            "app.css no longer strikes a withdrawn link"
        );
    }

    #[test]
    fn no_markup_crosses_into_the_parts_model() {
        // The site's CSP carries `require-trusted-types-for 'script'` and the
        // site creates no policy, so preview.js cannot assign innerHTML at all. The
        // model therefore ships (class, text) runs; a stray tag in here would
        // be a string the script could only render as literal text -- or, if
        // someone "fixed" that with innerHTML, a page that throws in Chrome.
        let model = card_model(&urlview::parse_uri(
            "https://alice@example.com/a?q=%3Cscript%3E&r=1#f",
        ));
        assert!(!model.contains('<'), "{model}");
        assert!(!model.contains("span"), "{model}");
    }

    #[test]
    fn a_slice_value_is_one_wrappable_unit_in_its_own_dress() {
        // The value is its own inline block, so a long one drops to its own
        // line whole instead of orphaning its tail after the key.
        let magnet = card(
            "magnet:?xt=urn:btih:c12fe3a94b81d7e05f2c6a9048bb3e1d7f4a2c60&tr=udp%3A%2F%2Ftracker.example.org%3A6969",
        );
        assert!(
            magnet.contains(r#"<span class="val">urn:btih:c12fe"#),
            "{magnet}"
        );
        // A tracker reads as the address it is: dim punctuation, bold domain,
        // and no wash -- that is spent once per page, on the headline.
        assert!(
            magnet.contains(
                r#"udp<span class="dl">://</span>tracker.<span class="reg">example.org</span>"#
            ),
            "{magnet}"
        );
        // ...and no chip: a tracker is what a magnet is made of.
        assert!(!magnet.contains("Carries Another Address"), "{magnet}");

        // A cc address wears the dress its recipients wear.
        let mail = card("mailto:sales@example.com?cc=archive@records.example");
        assert!(
            mail.contains(r#"<span class="lp">archive</span><span class="dl">@</span><span class="reg">records.example</span>"#),
            "{mail}"
        );
    }

    /// The register the URL wears, settled 2026-08-15 after the user saw two
    /// candidates side by side.
    ///
    /// It is the raw line's look, applied everywhere: flat full-color text in
    /// which the BOLD KEYS carry the structure, with dimming spent only on
    /// characters that are genuinely inert. A brief experiment demoted the
    /// tails' VALUES to secondary to lift the path above them; that is reverted,
    /// because bold keys do the same job without draining the line.
    ///
    /// Color lives in app.css; what this pins is that each token gets the class
    /// that carries it, and that the classes stay separable.
    #[test]
    fn every_token_on_the_url_line_gets_its_own_class() {
        let c = card("https://www.threads.com/@milestogo13/post/Db3LGarHIem?xmt=AQG0&slof=1");
        // The domain keeps bold AND full color AND the wash AND the size -- the
        // only token wearing all four, which is what keeps its rank unambiguous.
        assert!(c.contains(r#"<span class="reg">threads.com</span>"#), "{c}");
        for segment in ["@milestogo13", "post", "Db3LGarHIem"] {
            assert!(
                c.contains(&format!(r#"<span class="ps">{segment}</span>"#)),
                "{segment} should be a path segment: {c}"
            );
        }
        // Keys are the signposts; values sit beside them at full strength.
        assert!(c.contains(r#"<span class="qk">xmt</span>"#), "{c}");
        assert!(c.contains(r#"<span class="qk">slof</span>"#), "{c}");
        assert!(c.contains(r#"<span class="qv">AQG0</span>"#), "{c}");

        let mixed = card("https://example.com/a;sid=1/b?q=x#f");
        assert!(mixed.contains(r#"<span class="ps">a</span>"#), "{mixed}");
        assert!(mixed.contains(r#"<span class="qk">sid</span>"#), "{mixed}");
        assert!(mixed.contains(r#"<span class="qv">1</span>"#), "{mixed}");
        // A keyless fragment is a value, not a key — and wears the fragment's
        // own teal (C1).
        assert!(
            mixed.contains(r#"<span class="seg fg">f</span>"#),
            "{mixed}"
        );
        // An `=`-shaped fragment unrolls first, so the OAuth case's keys ARE keys.
        let oauth = card("https://example.com/cb#access_token=abc&expires_in=3600");
        assert!(
            oauth.contains(r#"<span class="qk">access_token</span>"#),
            "{oauth}"
        );
        assert!(
            card("ftp://files.example.org/pub/notes.txt")
                .contains(r#"<span class="ps">pub</span>"#)
        );
    }

    /// The register itself, which lives in the stylesheet. Pinned because "less
    /// dimming, not more" is a decision a later tidy-up could quietly undo one
    /// declaration at a time.
    #[test]
    fn the_url_register_keeps_its_colors() {
        const APP_CSS: &str = include_str!("../static/app.css");
        assert!(
            APP_CSS.contains(".pv-url .qv {\n    color: var(--text);\n}"),
            "query values must read at full strength"
        );
        assert!(
            APP_CSS.contains(".pv-url .seg {\n    color: var(--text);\n}"),
            "a keyless fragment is a value too"
        );
        assert!(
            APP_CSS.contains(".pv-url .qk {\n    color: var(--c-key);\n    font-weight: 700;\n}"),
            "keys are the signposts: their own hue (C1), bold"
        );
        // Every role hue is defined once per theme. The host never uses
        // --accent raw: 4.02:1 on white is an AA fail, so it has its own
        // darker blue, and the subdomain a steel of the same hue.
        assert!(APP_CSS.contains(".pv-url .reg {\n    color: var(--c-host);"));
        assert!(APP_CSS.contains(".pv-url .sub {\n    color: var(--c-sub);\n}"));
        for var in [
            "--c-port:",
            "--c-host:",
            "--c-sub:",
            "--c-path:",
            "--c-key:",
            "--c-frag:",
        ] {
            assert_eq!(
                APP_CSS.matches(var).count(),
                2,
                "{var} needs a value in each theme"
            );
        }
        assert!(APP_CSS.contains("color: var(--c-port);"));
        // Still dim: the two things that really are inert.
        assert!(APP_CSS.contains(".pv-url .sch {\n    color: var(--text-tertiary);\n}"));
        assert!(APP_CSS.contains(".pv-url .pe {\n    color: var(--text-tertiary);\n}"));
        // A carried address inside a value: its punctuation recedes, and its
        // domain keeps bold but never the wash, the blue, or the size -- those
        // are spent once per page, on the headline's host.
        assert!(APP_CSS.contains(".pv-url .dl {\n    color: var(--text-tertiary);\n}"));
        assert!(APP_CSS.contains(
            ".pv-url .qv .reg,\n.pv-url .seg .reg {\n    color: var(--text);\n    font-size: 1em;\n    padding: 0;\n    background: none;\n}"
        ));
        // The receipt rides the glyphs' own baseline as decoration, not a
        // border: line-height cannot push it away, and Safari draws it on a
        // lone space (verified on-device 2026-08-20, design note 28).
        let dsp = APP_CSS
            .split(".dsp {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("app.css styles .dsp");
        assert!(
            dsp.contains("text-decoration: underline dotted var(--text-tertiary) 1px;")
                && dsp.contains("text-underline-offset: 2px;"),
            "the dotted receipt must be text-decoration, not border-bottom"
        );
        // pre, or the receipt dies at the wrap: the line breaker prefers a
        // collapsible space and removes it at the line end -- the hero would
        // render the URL missing a character. Same for a padding run, which
        // normal collapsing squeezes to a single space (under-displaying the
        // hazard). .pad scoped apart from .bad: escape runs must stay
        // wrappable.
        assert!(
            dsp.contains("white-space: pre;"),
            "the marked space must not collapse or host the line break"
        );
        assert!(
            APP_CSS.contains(".pad {\n    white-space: pre;\n}"),
            "a padding run must render every one of its spaces"
        );
    }

    /// An explicit port is unusual and it decides which server actually answers,
    /// so it is the one token that gets a color of its own rather than another
    /// shade of gray. It must reach every surface, and it must not drag along
    /// the keyless fragment it used to share `.seg` with.
    #[test]
    fn the_port_is_marked_on_every_surface() {
        let c = card("https://alice@example.com:8443/reset?next=x");
        assert!(c.contains(r#"<span class="port">8443</span>"#), "{c}");
        // The runs preview.js rebuilds the edited line from carry it too.
        let model = card_model(&urlview::parse_uri("https://example.com:8443/x"));
        assert!(model.contains(r#"["port","8443"]"#), "{model}");
        // A one-run headline gets it as well.
        assert!(
            card("ftp://files.example.org:2121/pub").contains(r#"<span class="port">2121</span>"#)
        );
        // The fragment did not come along for the ride.
        assert!(
            card("https://example.com:8443/x#step-2")
                .contains(r#"<span class="seg fg">step-2</span>"#)
        );
    }

    /// The shared classes must not drag a cannot-be-a-base scheme anywhere. A
    /// magnet has no authority, so nothing to rank a path against; its
    /// parameters are the destination, not noise beside one, and they read at
    /// full strength with their keys bold like everything else.
    #[test]
    fn a_cannot_be_a_base_scheme_keeps_the_dress_it_had() {
        let c = card("magnet:?xt=urn:btih:abc&dn=x.iso");
        assert!(
            c.contains(r#"<span class="val">urn:btih:abc</span>"#),
            "{c}"
        );
        assert!(c.contains(r#"<span class="k">xt</span>"#), "{c}");
        assert!(!c.contains(r#"class="ps""#), "{c}");
        assert!(!c.contains(r#"class="port""#), "{c}");
        assert!(card("mailto:a@b.example?subject=Hi").contains(r#"<span class="val">Hi</span>"#));
    }

    #[test]
    fn the_region_chip_stands_bare_beside_a_pill() {
        let c = card("tel:+4782012345");
        assert!(c.contains(r#"<span class="pv-fact region">"#), "{c}");
        // The type chip keeps the pill, and a warning is still a warning.
        assert!(c.contains("Premium Rate"));
    }

    #[test]
    fn a_note_appears_only_where_the_standard_opens_a_gap() {
        assert!(card("magnet:?xt=urn:btih:abc&dn=x.iso").contains("Only <code>xt</code>"));
        assert!(card("mailto:a@b.example?body=hi").contains("goes out as you"));
        assert!(card("sms:+4799123456?body=hi").contains("goes out from your number"));
        assert!(card("tel:+4782012345;ext=4021").contains("dialed after the call connects"));
        // Nothing to explain, nothing said.
        assert!(!card("tel:+4782012345").contains("pv-note"));
        assert!(!card("https://example.com/a").contains("pv-note"));
    }

    fn snippet(text: &str) -> String {
        text_body(text).into_string()
    }

    #[test]
    fn a_snippet_marks_hidden_characters_and_keeps_them_in_the_text() {
        let s = snippet("pay\u{200b}pal\u{202e}txt");
        assert!(
            s.contains("pay<span class=\"hid\" data-label=\"zero-width space\" data-tell=\"u200b\">\u{200b}</span>pal"),
            "{s}"
        );
        assert!(
            s.contains(
                "data-label=\"right-to-left override\" data-tell=\"u202e\">\u{202e}</span>txt"
            ),
            "{s}"
        );
        assert!(s.contains("Hidden Characters"), "{s}");
        // Markup in the text is still text.
        assert!(snippet("<b>\u{200b}").contains("&lt;b&gt;<span"));
    }

    #[test]
    fn a_snippet_shows_tabs_and_line_feeds_as_themselves() {
        let s = snippet("fn main() {\n\tgo();\n}\n");
        assert!(!s.contains("class=\"hid\""), "{s}");
        assert!(!s.contains("pv-facts"), "{s}");
        assert!(s.contains("{\n\tgo();"), "{s}");
    }

    #[test]
    fn uniform_crlf_is_one_fact_and_every_other_cr_is_marked() {
        // Every line feed has its carriage return: stated once, nothing marked,
        // and the carriage returns still travel (as references, since the HTML
        // parser would turn a raw one into a line feed).
        let s = snippet("one\r\ntwo\r\n");
        assert!(s.contains("CRLF Line Endings"), "{s}");
        assert!(!s.contains("class=\"hid\""), "{s}");
        assert!(s.contains("one&#13;\ntwo&#13;\n"), "{s}");

        // A mix: no convention, so each carriage return is marked where it is.
        let s = snippet("one\r\ntwo\nthree");
        assert!(!s.contains("CRLF Line Endings"), "{s}");
        assert!(
            s.contains(
                "one<span class=\"hid\" data-label=\"carriage return\" data-tell=\"u000d\">&#13;</span>\ntwo"
            ),
            "{s}"
        );
        assert!(s.contains("1 Hidden Character<"), "{s}");

        // A lone carriage return is marked even beside a uniform convention.
        let s = snippet("a\rb\r\nc\r\n");
        assert!(s.contains("CRLF Line Endings"), "{s}");
        assert!(
            s.contains(
                "a<span class=\"hid\" data-label=\"carriage return\" data-tell=\"u000d\">&#13;</span>b&#13;\n"
            ),
            "{s}"
        );
    }

    #[test]
    fn a_snippet_cast_names_each_marked_character_once() {
        let s = snippet("a\u{200b}b\u{200b}c\u{202e}d");
        // The chip steps through the entries, in order of first appearance.
        assert!(s.contains(r#"data-cast="u200b u202e""#), "{s}");
        let cast = &s[s
            .find(r#"<div class="pv-cast text-cast">"#)
            .expect("a cast")..];
        assert!(cast.contains(r#"data-name="u200b""#), "{s}");
        assert!(cast.contains("zero-width space"), "{s}");
        assert!(cast.contains("It appears twice."), "{s}");
        assert!(cast.contains("It draws nothing"), "{s}");
        assert!(cast.contains("right-to-left override"), "{s}");
        assert!(cast.contains("It changes the direction"), "{s}");
        // Without the script the full list sits under the text (text.js
        // moves it into the head).
        assert!(
            s.find("text-wrap").unwrap() < s.find("pv-cast").unwrap(),
            "{s}"
        );
        // No marks, no cast.
        assert!(!snippet("plain\ttext\n").contains("pv-cast"));
    }

    #[test]
    fn a_registered_variation_sequence_is_a_variant_form_not_a_mark() {
        let s = snippet("\u{845b}\u{e0100}\u{98fe} \u{2764}\u{fe0f} a\u{fe0f}");
        // Drawn as the forms they pick: no mark on either registered selector,
        // and each pair wrapped whole so a click opens its entry.
        assert!(
            s.contains(concat!(
                r#"<span class="var" data-tell="v845b-e0100" title="variation selector-17 U+E0100">"#,
                "\u{845b}\u{e0100}</span>\u{98fe} ",
                r#"<span class="var" data-tell="v2764-fe0f" title="variation selector-16 U+FE0F">"#,
                "\u{2764}\u{fe0f}</span> a<span class=\"hid\"",
            )),
            "{s}"
        );
        assert!(
            s.contains(r#"data-cast="v845b-e0100 v2764-fe0f">Variant Forms"#),
            "{s}"
        );
        // The selector after a letter is registered for nothing: still hidden.
        assert!(s.contains(r#"data-cast="ufe0f""#), "{s}");
        assert!(s.contains("variation selector-17"), "{s}");
        assert!(s.contains("picks a registered glyph of"), "{s}");
        assert!(s.contains("Adobe-Japan1"), "{s}");
        assert!(s.contains("picks the emoji style of"), "{s}");
    }

    #[test]
    fn a_url_with_a_registered_sequence_lists_it_as_a_variant_form() {
        let c = card("https://example.com/%E2%9D%A4%EF%B8%8F");
        assert!(c.contains("Variant Forms"), "{c}");
        assert!(
            c.contains(
                r#"<span class="var" data-tell="v2764-fe0f" title="variation selector-16 U+FE0F">"#
            ),
            "{c}"
        );
        assert!(c.contains(r#"data-name="v2764-fe0f""#), "{c}");
        assert!(!c.contains("Hidden Characters"), "{c}");
        assert!(c.contains("picks the emoji style of"), "{c}");
    }

    #[test]
    fn a_nul_travels_as_its_code_point() {
        let s = snippet("a\0b");
        assert!(
            s.contains("a<span class=\"hid\" data-label=\"null\" data-tell=\"u0000\" data-cp=\"0\"></span>b"),
            "{s}"
        );
        assert!(!s.contains('\0'), "{s}");
    }

    #[test]
    fn a_run_of_marks_wears_one_label() {
        let s = snippet("a\u{200b}\u{200b}\u{200b}b\u{200b}\u{202e}c");
        assert!(
            s.contains(concat!(
                "a<span class=\"hid\" data-label=\"3 × zero-width space\" data-tell=\"u200b\">\u{200b}</span>",
                "<span class=\"hid rest\" data-tell=\"u200b\">\u{200b}</span>",
                "<span class=\"hid rest\" data-tell=\"u200b\">\u{200b}</span>b",
            )),
            "{s}"
        );
        assert!(
            s.contains(r#"data-label="2 hidden characters of 2 kinds" data-tell="u200b""#),
            "{s}"
        );
        // A row groups its runs itself, after it leaves out a tier.
        let (tree, _) = text_display("a\u{200b}\u{200b}b", false).expect("marked");
        assert!(!tree.to_string().contains("rest"), "{tree}");
    }

    #[test]
    fn an_entry_writes_its_character_three_ways() {
        let s = snippet("a\u{200b}b");
        assert!(
            s.contains(concat!(
                r#"<span class="forms">"#,
                r#"<span class="form"><code>U+200B</code><small><span class="now">in Unicode</span></small></span>"#,
                r#"<span class="form"><code class="bad">\u{200B}</code><small><span class="now">in code</span></small></span>"#,
                r#"<span class="form"><code>%E2%80%8B</code><small><span class="now">in a URL</span></small></span>"#,
                "</span>",
            )),
            "{s}"
        );
        // An address stores the percent form.
        let e = &text_cast("a\u{200b}b", Reading::of("a\u{200b}b", false))[0];
        let url = EntryDress {
            url: true,
            ..EntryDress::default()
        };
        let html = cast_entry(e, url).into_string();
        assert!(
            html.contains(r#"<code class="bad">%E2%80%8B</code>"#),
            "{html}"
        );
        assert!(html.contains(r#"<code>\u{200B}</code>"#), "{html}");
    }

    #[test]
    fn a_hidden_character_in_a_domain_is_dropped_or_refused() {
        // The form says one of two things about a hidden character in a
        // domain: it is dropped, or the address is not one and the link is
        // Text. A third outcome (a different domain) would make it wrong.
        for c in (0..=0x10ffff_u32).filter_map(char::from_u32) {
            if !urlview::is_invisible(c) || host_drops(c) {
                continue;
            }
            let addr = format!("https://exa{c}mple.com/login");
            assert!(
                yuiolink_core::validate_redirect(&addr, yuiolink_core::DEFAULT_ALLOWED_SCHEMES)
                    .is_err(),
                "U+{:04X} parses to another domain",
                c as u32
            );
        }
        assert!(host_drops('\u{200b}'));
        assert!(!host_drops('\u{200d}'));
    }

    #[test]
    fn the_form_gets_the_character_table() {
        let t: serde_json::Value = serde_json::from_str(char_table()).expect("JSON");
        assert_eq!(t["hidden"][0], serde_json::json!([0, 31]));
        assert!(
            t["soft"]
                .as_array()
                .is_some_and(|a| a.contains(&serde_json::json!([0xa0, 0xa0])))
        );
        assert_eq!(
            t["names"]["8203"],
            serde_json::json!(["ZWSP", "zero-width space"])
        );
        // Variation selectors are named by app.js's formula, not the table.
        assert!(t["names"].get("65039").is_none());
        // One list serves both selectors: the emoji file registers each base
        // in both styles.
        assert_eq!(
            variation::emoji_bases('\u{fe0e}'),
            variation::emoji_bases('\u{fe0f}')
        );
        assert!(
            t["emojiBases"]
                .as_array()
                .is_some_and(|a| a.contains(&serde_json::json!(0x2764)))
        );
        let page = index_page(604_800, None).into_string();
        assert!(
            page.contains(r#"<meta name="yuiolink-chars""#),
            "no table in the page"
        );
    }
}
