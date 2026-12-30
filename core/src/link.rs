//! Link-name generation, redirect-target validation, and redirect-vs-text
//! detection.

use rand::RngCore;
use rand::rngs::OsRng;
use url::Url;

use crate::words::{WORD_COUNT, word_len_bounds, word_set, words};

/// Smallest public-name length: a single wieldy word. A public link guards
/// nothing — no view to burn, no secrecy promised — so while the 1-word namespace
/// is uncrowded it gets just one word, lengthening only as the short tiers fill
/// (see [`public_words_for`]).
pub const PUBLIC_WORDS: usize = 1;

/// Words in a limited (single-use) name. The whole value of a limited link is its
/// one un-spent view, which an enumerator could burn by guessing the name, so the
/// name must stand on its own as a secret: four words over the ~3500-word list is
/// ~47 bits, unguessable enough to protect that view for the full 7-day maximum
/// without a separate capability token.
pub const LIMITED_WORDS: usize = 4;

/// What a link carries. Both kinds share one namespace and one storage table;
/// the kind only changes how the stored `content` is resolved and rendered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `content` is a redirect target (a URL, or sealed ciphertext).
    Redirect,
    /// `content` is a body of text (plain, or sealed ciphertext).
    Text,
}

impl Kind {
    /// Stable lowercase identifier used on the wire and in storage.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Redirect => "redirect",
            Kind::Text => "text",
        }
    }
}

/// Largest word count the public-link policy will *start* a name at; past this,
/// the insert-time grow-on-collision valve takes over. Reaching here means every
/// tier up to four words is over its occupancy ceiling — which needs ~21 billion
/// live three-word links, so in practice public names top out at three.
pub const MAX_PUBLIC_WORDS: usize = LIMITED_WORDS;

/// TTL bands (seconds) for the public allocation ladder. A shorter-lived link
/// frees its name again fast, so it gets priority on the scarce short tiers; a
/// longer-lived link yields to a longer name sooner. See `docs/NAMESPACES.md`.
const SHORT_TTL_SECS: i64 = 60 * 60; // <= 1 hour
const MEDIUM_TTL_SECS: i64 = 2 * 24 * 60 * 60; // <= 2 days

/// Occupancy ceiling (percent of a tier's capacity) at or above which a public
/// link of the given TTL escalates to the next, longer tier. Short TTLs tolerate a
/// fuller tier (higher ceiling) because they recycle their names quickly.
fn occupancy_ceiling_pct(ttl_seconds: i64) -> u128 {
    if ttl_seconds <= SHORT_TTL_SECS {
        90
    } else if ttl_seconds <= MEDIUM_TTL_SECS {
        60
    } else {
        40
    }
}

/// Capacity of the `words`-word tier: `WORD_COUNT.pow(words)`. In `u128` so the
/// four-word tier (~1.5e14) and the `* 100` occupancy comparison never overflow.
pub fn tier_capacity(words: usize) -> u128 {
    (0..words).fold(1u128, |acc, _| acc * WORD_COUNT as u128)
}

/// Starting word count for a **public** link, from its TTL and the current live
/// name count per tier (`live_per_tier[k - 1]` = live `k`-word names). Returns the
/// shortest tier whose occupancy is under this TTL band's ceiling, so short names
/// stay available and short-lived links get first claim on them. Escalates up to
/// [`MAX_PUBLIC_WORDS`]; the insert-time collision valve covers the rest.
pub fn public_words_for(ttl_seconds: i64, live_per_tier: &[u64]) -> usize {
    let ceiling = occupancy_ceiling_pct(ttl_seconds);
    for words in PUBLIC_WORDS..MAX_PUBLIC_WORDS {
        let live = u128::from(live_per_tier.get(words - 1).copied().unwrap_or(0));
        // live / capacity < ceiling / 100  <=>  live * 100 < capacity * ceiling
        if live * 100 < tier_capacity(words) * ceiling {
            return words;
        }
    }
    MAX_PUBLIC_WORDS
}

/// Number of words a fresh name needs.
///
/// A name must be unguessable ([`LIMITED_WORDS`]) when the link is **secret** or
/// **single-use** — a guesser could otherwise discover it or burn its one view, so
/// the name itself has to be the secret. An ordinary **public** link guards
/// nothing, so its length is chosen purely for *availability*: the shortest tier
/// not over-subscribed for the link's TTL ([`public_words_for`]).
pub fn words_for(
    max_uses: Option<i64>,
    secret: bool,
    ttl_seconds: i64,
    live_per_tier: &[u64],
) -> usize {
    if secret || max_uses.is_some() {
        LIMITED_WORDS
    } else {
        public_words_for(ttl_seconds, live_per_tier)
    }
}

/// Render words in YuioLink's alternating-case display form: the first word
/// lowercase, the next UPPERCASE, and so on (`braveOTTER`). The casing is a
/// readability aid only — lookups and uniqueness are case-insensitive.
fn alternating_case(parts: &[&str]) -> String {
    let mut out = String::new();
    for (i, word) in parts.iter().enumerate() {
        if i % 2 == 0 {
            out.push_str(&word.to_lowercase());
        } else {
            out.push_str(&word.to_uppercase());
        }
    }
    out
}

/// Pick a uniformly random index in `[0, count)` from the OS CSPRNG, using
/// rejection sampling to avoid modulo bias. Bounded by the caller's actual list
/// length (not the `WORD_COUNT` const), so the two can never drift apart into an
/// out-of-bounds index.
fn pick_index(count: usize) -> usize {
    debug_assert!(count > 0 && count <= u16::MAX as usize + 1);
    let count = count as u32;
    // Reject the tail of the u16 range so every index is equally likely.
    let max_unbiased = (u16::MAX as u32 + 1) / count * count;
    let mut buf = [0u8; 2];
    loop {
        OsRng.fill_bytes(&mut buf);
        let v = u16::from_le_bytes(buf) as u32;
        if v < max_unbiased {
            return (v % count) as usize;
        }
    }
}

/// Path segments the server routes itself, which therefore must never be issued
/// as a link name. A route wins over `/{name}`, so a link called `create` answers
/// 405 to a GET and is unreachable for its whole life — the holder has no way to
/// know why.
///
/// Casing does not protect a route: lookups are case-insensitive, so a two-word
/// draw spelling `wordLIST` is the `/wordlist.txt` segment's neighbor `wordlist`.
/// [`generate_name`] therefore tests the whole assembled name, not just the
/// one-word tier. Only short routes are reachable that way — every word is at
/// least three letters, so nothing under six characters can come from two words
/// and no route at all can come from four — which is why reserving a word costs
/// nothing on the four-word tier the privacy claim rests on.
///
/// **Adding a bare path segment to the router means adding it here.** Segments
/// containing a dot (`wordlist.txt`) or a slash (`static/app.css`) cannot collide
/// and need no entry, but listing them is harmless.
pub const RESERVED_NAMES: &[&str] = &[
    "api", "colophon", "create", "demo", "healthz", "help", "invite", "legal", "license",
    "openapi", "robots", "static", "stats", "wordlist",
];

/// True if `name` is a routed path segment rather than an available link name.
/// Case-insensitive, because name lookups are.
pub fn is_reserved_name(name: &str) -> bool {
    RESERVED_NAMES
        .iter()
        .any(|r| r.eq_ignore_ascii_case(name.trim()))
}

/// How many ways `name` can be spelled as a sequence of list words, counting up
/// to `stop_at` and no further. Case-insensitive, because lookups are: the
/// alternating case is decoration, and `carPET` is the same name as `carpet`.
///
/// Word boundaries are not recoverable from a lowercased name — twelve list
/// words are themselves two list words joined (`carpet` = `car` + `pet`,
/// `sunset` = `sun` + `set`), and words can also re-split across a boundary
/// (`cart`+`one` and `car`+`tone` both spell `cartone`). So a name can have more
/// than one spelling, and a four-word name can occasionally be spelled in three
/// or even two — which would put a name issued for its 47 bits inside a space an
/// attacker can enumerate in 24. [`generate_name`] uses this to refuse to issue
/// such a name at all.
pub fn spelling_count(name: &str, stop_at: usize) -> usize {
    let list = word_set();
    let lower = name.to_ascii_lowercase();
    let (min_len, max_len) = word_len_bounds();

    // ways[i] = spellings of lower[..i]; ways[0] = 1 (the empty prefix).
    let mut ways = vec![0usize; lower.len() + 1];
    ways[0] = 1;
    for end in min_len..=lower.len() {
        let first = end.saturating_sub(max_len);
        for start in first..=end.saturating_sub(min_len) {
            if ways[start] > 0 && list.contains(&lower[start..end]) {
                ways[end] = (ways[end] + ways[start]).min(stop_at);
            }
        }
        if ways[end] >= stop_at && end == lower.len() {
            break;
        }
    }
    ways[lower.len()]
}

/// True if `name` spells exactly one sequence of list words — the invariant every
/// issued name holds (see [`generate_name`]).
pub fn is_uniquely_spelled(name: &str) -> bool {
    spelling_count(name, 2) == 1
}

/// Generate a random link name from `words` EFF-short words in alternating-case
/// display form. The words come from the OS CSPRNG, so names are unguessable.
///
/// Two draws are re-rolled:
///
/// - a routed segment (see [`RESERVED_NAMES`]), which would be unreachable;
/// - a name with more than one spelling (see [`spelling_count`]), which is what
///   keeps word count and guessing cost in step. Without it, roughly one
///   four-word name in 315,000 could also be spelled in three words, and 144 of
///   them in two — reachable by walking an 11.9-million-name space rather than
///   the 143-trillion one their secrecy is sold on. With it, no issued name is
///   reachable from a cheaper tier, and the tier a name was drawn from is the
///   only way to spell it.
///
/// Rejection sampling stays uniform over what it accepts, so this costs entropy
/// only in what it removes: about 0.05% of four-word names, or 0.0007 bits — the
/// 47-bit claim has ~0.02 bits of margin, and the guard test in `words.rs`
/// covers it.
pub fn generate_name(words_count: usize) -> String {
    let list = words();
    loop {
        let picked: Vec<&str> = (0..words_count.max(1))
            .map(|_| list[pick_index(list.len())])
            .collect();
        let name = alternating_case(&picked);
        if !is_reserved_name(&name) && is_uniquely_spelled(&name) {
            return name;
        }
    }
}

/// True if `s` already starts with an explicit `scheme:` (RFC 3986 scheme
/// characters, with no `/` before the colon so a path colon does not count).
pub fn has_scheme(s: &str) -> bool {
    match s.find(':') {
        Some(i) if i > 0 => {
            let scheme = &s[..i];
            scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
        }
        _ => false,
    }
}

/// True if `s` reads as a URL with a scheme. A URL holds no whitespace (a
/// space in an address is written `%20`, as browsers copy it), so anything with
/// a space is Text: "Shopping: oat milk", or "https://example.com is great".
/// Then either `//` follows the scheme, or the scheme is one a redirect may use;
/// "Password:hunter2" is Text. This says only that `s` tries to be an address;
/// `detect_kind` also asks whether a redirect would take it.
fn looks_like_url(s: &str) -> bool {
    let Some((scheme, rest)) = s.split_once(':').filter(|_| has_scheme(s)) else {
        return false;
    };
    !s.chars().any(char::is_whitespace)
        && (rest.starts_with("//")
            || DEFAULT_ALLOWED_SCHEMES
                .iter()
                .any(|known| known.eq_ignore_ascii_case(scheme)))
}

/// Why input that tries to be an address cannot be a redirect, if it cannot:
/// `detect_kind` reads such input as Text, and the result says why. `None` for
/// input a redirect takes, and for input that never tried to be an address.
pub fn address_refusal(s: &str) -> Option<UriError> {
    let t = s.trim();
    if !looks_like_url(t) {
        return None;
    }
    validate_redirect(t, DEFAULT_ALLOWED_SCHEMES).err()
}

/// True if `s` is a single token that looks like a bare domain (`example.com`,
/// `sub.example.co.uk/path`) — no whitespace, a dotted host, an alphabetic TLD.
fn looks_like_domain(s: &str) -> bool {
    if s.chars().any(char::is_whitespace) {
        return false;
    }
    // The host is everything before the first path/query/fragment, minus a port.
    let host = s.split(['/', '?', '#']).next().unwrap_or(s);
    let host = host.split(':').next().unwrap_or(host);
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    // Unicode-aware so internationalized domains (e.g. `åäö.se`, `münchen.de`)
    // are recognized, not just ASCII ones. The browser / `url` crate handle the
    // IDNA punycode conversion when the link is opened. A TLD is letters, or
    // its punycode form (`xn--p1ai` for `рф`).
    let tld_ok = labels.last().is_some_and(|tld| {
        (tld.chars().count() >= 2 && tld.chars().all(char::is_alphabetic))
            || (tld.len() > 4 && tld.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("xn--")))
    });
    let labels_ok = labels
        .iter()
        .all(|l| !l.is_empty() && l.chars().all(|c| c.is_alphanumeric() || c == '-'));
    tld_ok && labels_ok && labels_fit_dns(host)
}

/// DNS caps a label at 63 bytes (RFC 1035), counted in the ASCII form the name
/// is looked up by, so a Unicode label is measured as its punycode. Also false
/// for a host IDNA refuses (an `xn--` label that does not decode).
fn labels_fit_dns(host: &str) -> bool {
    match url::Host::parse(host) {
        Ok(url::Host::Domain(ascii)) => ascii.split('.').all(|l| l.len() <= 63),
        _ => false,
    }
}

/// Best-effort guess of whether input is a [`Kind::Redirect`] or [`Kind::Text`].
///
/// Multi-line input is Text; a single line that has a scheme or looks like a
/// bare domain is a Redirect; anything else is Text. The UI always offers a
/// manual toggle, so this only needs to be right for the common case. Detection
/// never decides encryption — only redirect-vs-text.
pub fn detect_kind(s: &str) -> Kind {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Kind::Text;
    }
    // A newline that survives trimming means real multi-line content -> Text.
    // (Trailing blank lines after a single URL are trimmed away, so they stay a
    // Redirect.)
    if trimmed.contains('\n') {
        return Kind::Text;
    }
    // Only an address a redirect will take: one that tries to be an address
    // but cannot be one (an unknown `//` scheme, a broken URL) is Text, and the
    // form says so before it is sent.
    if (looks_like_url(trimmed) && validate_redirect(trimmed, DEFAULT_ALLOWED_SCHEMES).is_ok())
        || looks_like_domain(trimmed)
    {
        Kind::Redirect
    } else {
        Kind::Text
    }
}

/// Default allowlist of URL schemes permitted for unencrypted redirects.
///
/// Notably excludes `javascript:`, `data:`, and `vbscript:` — storing those and
/// later reflecting them would be an XSS vector.
pub const DEFAULT_ALLOWED_SCHEMES: &[&str] = &[
    "http", "https", "mailto", "tel", "sms", "ftp", "ftps", "magnet", "spotify", "xmpp", "irc",
    "ircs", "matrix",
];

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum UriError {
    #[error("not a valid URL")]
    Invalid,
    #[error("scheme '{0}' is not allowed")]
    SchemeNotAllowed(String),
}

/// Validate a redirect target and return its canonical serialization: it must
/// parse as a URL whose scheme is on the allowlist. The returned string is the
/// `url` crate's normalized form — crucially ASCII (an internationalized host is
/// IDNA/punycode-encoded), so it is safe to put in a `Location` header. Applied
/// to *unencrypted* redirects only — encrypted targets are opaque to the server
/// and only ever decrypted client-side by the key holder.
pub fn validate_redirect(uri: &str, allowed_schemes: &[&str]) -> Result<String, UriError> {
    let parsed = Url::parse(uri).map_err(|_| UriError::Invalid)?;
    let scheme = parsed.scheme();
    if allowed_schemes
        .iter()
        .any(|s| s.eq_ignore_ascii_case(scheme))
    {
        Ok(parsed.into())
    } else {
        Err(UriError::SchemeNotAllowed(scheme.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn one_word_name_is_a_lowercase_list_member() {
        let list = words();
        for _ in 0..200 {
            let name = generate_name(1);
            assert!(list.contains(&name.as_str()), "{name:?} not in word list");
        }
    }

    #[test]
    fn alternating_case_lowercases_then_uppercases() {
        assert_eq!(alternating_case(&["brave", "otter"]), "braveOTTER");
        assert_eq!(alternating_case(&["one", "two", "three"]), "oneTWOthree");
        assert_eq!(alternating_case(&["solo"]), "solo");
    }

    #[test]
    fn two_word_name_has_both_cases() {
        for _ in 0..50 {
            let name = generate_name(2);
            assert!(name.chars().any(|c| c.is_ascii_lowercase()));
            assert!(name.chars().any(|c| c.is_ascii_uppercase()));
        }
    }

    #[test]
    fn names_are_distinct() {
        // Two-word names: 3456^2 ≈ 11.9M, so 1000 draws collide vanishingly rarely.
        let set: HashSet<String> = (0..1000).map(|_| generate_name(2)).collect();
        assert!(set.len() > 990);
    }

    #[test]
    fn lookup_is_case_insensitive_by_design() {
        // Display casing is cosmetic; the server compares names with NOCASE.
        assert!("braveOTTER".eq_ignore_ascii_case("BRAVEotter"));
        assert!("braveOTTER".eq_ignore_ascii_case("braveotter"));
    }

    #[test]
    fn words_for_forces_four_for_secret_and_single_use() {
        let empty = [0u64; 4];
        let ttl = 3600;
        // Public + uncrowded namespace -> one wieldy word.
        assert_eq!(words_for(None, false, ttl, &empty), PUBLIC_WORDS);
        // Secret reusable, or single-use, must stand on its own as a secret.
        assert_eq!(words_for(None, true, ttl, &empty), LIMITED_WORDS);
        assert_eq!(words_for(Some(1), false, ttl, &empty), LIMITED_WORDS);
        assert_eq!(words_for(Some(5), true, ttl, &empty), LIMITED_WORDS);
    }

    #[test]
    fn public_words_grow_with_occupancy_and_ttl() {
        let cap1 = tier_capacity(1) as u64; // the 1-word namespace size
        let empty = [0u64; 4];

        // Uncrowded: every TTL band gets a single word.
        assert_eq!(public_words_for(600, &empty), 1);
        assert_eq!(public_words_for(604800, &empty), 1);

        // 1-word tier ~50% full: a 7-day link (40% ceiling) yields to two words,
        // but a <=1h link (90% ceiling) keeps its single word.
        let half = [cap1 / 2, 0, 0, 0];
        assert_eq!(public_words_for(604800, &half), 2);
        assert_eq!(public_words_for(600, &half), 1);

        // ~95% full: even a short-lived link steps up to two words.
        let nearly = [cap1 * 95 / 100, 0, 0, 0];
        assert_eq!(public_words_for(600, &nearly), 2);

        // Absurd: tiers 1-3 all jammed -> a public link reaches four words.
        let jammed = [u64::MAX, u64::MAX, u64::MAX, 0];
        assert_eq!(public_words_for(604800, &jammed), MAX_PUBLIC_WORDS);
    }

    #[test]
    fn spelling_count_finds_the_alternate_spellings() {
        // One word that is also two ("carpet" = "car" + "pet"): two spellings.
        assert_eq!(spelling_count("carpet", 4), 2);
        assert_eq!(spelling_count("carPET", 4), 2, "casing must not matter");
        // A word that is only itself.
        assert_eq!(spelling_count("abacus", 4), 1);
        // Not spellable at all (not a name this list can produce).
        assert_eq!(spelling_count("zzzz", 4), 0);
        // The count stops where it is told to, so callers can ask a cheap question.
        assert_eq!(spelling_count("carpet", 2), 2);
        assert!(!is_uniquely_spelled("carpet"));
        assert!(is_uniquely_spelled("abacus"));
    }

    #[test]
    fn issued_names_have_exactly_one_spelling() {
        // The invariant that keeps a four-word name out of the two- and
        // three-word spaces an attacker can afford to enumerate.
        for words in 1..=4 {
            for _ in 0..500 {
                let name = generate_name(words);
                assert!(
                    is_uniquely_spelled(&name),
                    "issued {words}-word name {name} has {} spellings",
                    spelling_count(&name, 8)
                );
                // And the spelling it has is the tier it was drawn from.
                assert_eq!(name_word_count(&name), words, "{name}");
            }
        }
    }

    /// Words in a name, counted off its alternating case (mirrors the view layer).
    fn name_word_count(name: &str) -> usize {
        let b = name.as_bytes();
        1 + (1..b.len())
            .filter(|&i| {
                let (p, c) = (b[i - 1], b[i]);
                (p.is_ascii_lowercase() && c.is_ascii_uppercase())
                    || (p.is_ascii_uppercase() && c.is_ascii_lowercase())
            })
            .count()
    }

    #[test]
    fn a_reserved_name_can_be_spelled_by_two_words() {
        // `word` + `list` spells the `wordlist` route, so the reservation check
        // has to run on the assembled name. If a curation pass ever drops one of
        // these words this test stops proving anything, hence the pool assert.
        let list = words();
        assert!(list.contains(&"word") && list.contains(&"list"));
        assert!(is_reserved_name(&alternating_case(&["word", "list"])));
    }

    #[test]
    fn reserved_names_are_never_issued() {
        // Only the one-word tier can collide, and only if the word is in the list
        // at all — assert the guard covers every reserved word that is.
        let list = words();
        for r in RESERVED_NAMES {
            assert!(is_reserved_name(r), "{r} should be reserved");
            assert!(
                is_reserved_name(&r.to_uppercase()),
                "{r} should be reserved case-insensitively"
            );
            if list.contains(r) {
                // In the pool, so generation must be able to draw it and reject it.
                for _ in 0..5_000 {
                    assert_ne!(generate_name(1).to_ascii_lowercase(), **r);
                }
            }
        }
    }

    #[test]
    fn detect_kind_classifies_common_input() {
        assert_eq!(detect_kind("https://example.com/watch?v=x"), Kind::Redirect);
        assert_eq!(detect_kind("mailto:a@b.com"), Kind::Redirect);
        assert_eq!(detect_kind("example.com"), Kind::Redirect); // bare domain
        assert_eq!(detect_kind("sub.example.co.uk/path"), Kind::Redirect);
        assert_eq!(detect_kind("åäö.se"), Kind::Redirect); // IDN bare domain
        assert_eq!(detect_kind("münchen.de/weg"), Kind::Redirect); // IDN + path
        assert_eq!(detect_kind("пример.рф"), Kind::Redirect); // Unicode TLD
        assert_eq!(detect_kind("пример.xn--p1ai"), Kind::Redirect); // punycode TLD
        assert_eq!(detect_kind("example.XN--P1AI/x"), Kind::Redirect);
        assert_eq!(detect_kind("example.xn--"), Kind::Text); // nothing encoded
        assert_eq!(detect_kind("example.xn--zz"), Kind::Text); // not valid punycode
        let tld63 = format!("example.{}", "a".repeat(63));
        let tld64 = format!("example.{}", "a".repeat(64));
        assert_eq!(detect_kind(&tld63), Kind::Redirect); // DNS label limit
        assert_eq!(detect_kind(&tld64), Kind::Text);
        // Measured as punycode: 60 Cyrillic letters are 60 chars but more than 63 bytes.
        assert_eq!(detect_kind(&format!("{}.ru", "п".repeat(60))), Kind::Text);
        assert_eq!(detect_kind("hello"), Kind::Text); // single word
        assert_eq!(detect_kind("just some prose here"), Kind::Text); // spaces
        assert_eq!(detect_kind("line one\nline two"), Kind::Text); // multi-line
        assert_eq!(detect_kind(""), Kind::Text);
    }

    #[test]
    fn detect_kind_reads_a_word_and_colon_as_prose() {
        // A label and a colon before prose is a sentence, not a scheme.
        assert_eq!(detect_kind("Shopping: oat milk, two lemons"), Kind::Text);
        assert_eq!(detect_kind("Re: the plan"), Kind::Text);
        assert_eq!(detect_kind("TODO:  call the bank"), Kind::Text);
        // A URL holds no whitespace: a URL and a comment is Text.
        assert_eq!(detect_kind("https://example.com is great"), Kind::Text);
        assert_eq!(detect_kind("https://example.com/my file.pdf"), Kind::Text);
        assert_eq!(
            detect_kind("https://example.com/my%20file.pdf"),
            Kind::Redirect
        );
        // Without `//`, only a scheme a redirect may use makes a URL.
        assert_eq!(detect_kind("Password:hunter2"), Kind::Text);
        assert_eq!(detect_kind("javascript:alert(1)"), Kind::Text);
        assert_eq!(detect_kind("tel:+46701234567"), Kind::Redirect);
        assert_eq!(detect_kind("MAILTO:a@b.com"), Kind::Redirect);
        // An address a redirect would refuse is Text: an unknown scheme, or
        // one that does not parse.
        assert_eq!(detect_kind("gopher://example.com"), Kind::Text);
        assert_eq!(detect_kind("https://exa[mple.com"), Kind::Text);
        assert_eq!(
            address_refusal("gopher://example.com"),
            Some(UriError::SchemeNotAllowed("gopher".into()))
        );
        assert_eq!(address_refusal("https://example.com"), None);
        assert_eq!(address_refusal("Shopping: oat milk"), None);
    }

    #[test]
    fn detect_kind_ignores_trailing_blank_lines() {
        // A single URL with trailing newlines is still a Redirect.
        assert_eq!(detect_kind("https://example.com\n\n\n"), Kind::Redirect);
        assert_eq!(detect_kind("  https://example.com  "), Kind::Redirect);
    }

    #[test]
    fn accepts_allowed_schemes() {
        assert!(validate_redirect("https://example.com", DEFAULT_ALLOWED_SCHEMES).is_ok());
        assert!(validate_redirect("mailto:a@b.com", DEFAULT_ALLOWED_SCHEMES).is_ok());
        assert!(validate_redirect("HTTPS://EXAMPLE.COM", DEFAULT_ALLOWED_SCHEMES).is_ok());
    }

    #[test]
    fn rejects_dangerous_schemes() {
        assert_eq!(
            validate_redirect("javascript:alert(1)", DEFAULT_ALLOWED_SCHEMES),
            Err(UriError::SchemeNotAllowed("javascript".into()))
        );
        assert!(matches!(
            validate_redirect("data:text/html,<script>", DEFAULT_ALLOWED_SCHEMES),
            Err(UriError::SchemeNotAllowed(_))
        ));
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(
            validate_redirect("not a url", DEFAULT_ALLOWED_SCHEMES),
            Err(UriError::Invalid)
        );
    }

    #[test]
    fn idn_redirect_canonicalizes_to_ascii() {
        // An internationalized host must come back ASCII (punycode) so it is a
        // valid Location header value and never panics the redirect handler.
        let canonical = validate_redirect("https://åäö.se", DEFAULT_ALLOWED_SCHEMES).unwrap();
        assert!(canonical.is_ascii(), "must be ASCII: {canonical:?}");
        assert!(
            canonical.contains("xn--"),
            "host should be punycode: {canonical:?}"
        );
    }
}
