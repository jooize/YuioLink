//! Showing a one-time link's contents again after a reload, for a while.
//!
//! The use is spent and the contents deleted from the database when they are first
//! shown, as ever. To a browser that can keep one (`again.js`), the page also carries
//! a copy locked with a key made for it, which its tab keeps. The server keeps the
//! key alone, in memory. A reload sends the locked copy back, and gets the page again
//! for as long as the key is there.
//!
//! So neither side has the contents by itself: the database has nothing, and what
//! a browser leaves behind on its disk cannot be read once the key is gone. That is
//! when its time is up, on Delete Now, when the link's maker withdraws it, and when
//! the server restarts.
//!
//! The copy names its key by a random id in front of it, so no cookie is needed: the
//! browser has nothing of this but what its tab keeps, which goes with the tab. It
//! is padded, so that it does not say how long the text was either.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use yuiolink_core::crypto::{LinkKey, open, seal_str};
use yuiolink_core::generate_token;

/// How long a reload works, in seconds. The terms name it (`legal.rs`).
pub const SECS: i64 = 10 * 60;

/// The least a copy is padded to, in bytes. A longer one goes to the next doubling.
const LEAST: usize = 1024;

/// Whether a `POST /:name/reveal` asked for it. A browser without script does not:
/// it could not keep the copy.
pub fn asked(body: &[u8]) -> bool {
    url::form_urlencoded::parse(body).any(|(k, v)| k == "again" && v == "1")
}

struct Held {
    name: String,
    key: LinkKey,
    until: i64,
}

/// What a copy opened to.
#[derive(Debug, PartialEq)]
pub struct Opened {
    pub kind: String,
    pub content: String,
    pub until: i64,
}

/// The keys, by the id in front of the copy each one opens.
#[derive(Clone, Default)]
pub struct Keys(Arc<Mutex<HashMap<String, Held>>>);

impl Keys {
    fn all(&self) -> MutexGuard<'_, HashMap<String, Held>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Locks what the link `name` held, and its kind, with a new key that is kept
    /// until `until` (Unix seconds). Returns the copy: `<the key's id>.<the rest>`.
    pub fn lock(&self, name: &str, until: i64, kind: &str, content: &str) -> Option<String> {
        let id = generate_token();
        let key = LinkKey::generate();
        let mut plain = format!("{kind}\n{}\n{content}", content.len());
        let size = plain.len().next_power_of_two().max(LEAST);
        plain.extend(std::iter::repeat_n(' ', size - plain.len()));
        let sealed = seal_str(&key, &plain).ok()?;
        let name = name.to_owned();
        self.all().insert(id.clone(), Held { name, key, until });
        Some(format!("{id}.{sealed}"))
    }

    /// What `copy` holds, if it is of the link `name` and its key is still here.
    pub fn unlock(&self, name: &str, copy: &str, now: i64) -> Option<Opened> {
        let (id, sealed) = copy.split_once('.')?;
        let all = self.all();
        let held = all.get(id)?;
        if held.until <= now || !held.name.eq_ignore_ascii_case(name) {
            return None;
        }
        let plain = String::from_utf8(open(&held.key, sealed).ok()?).ok()?;
        let (kind, rest) = plain.split_once('\n')?;
        let (size, rest) = rest.split_once('\n')?;
        Some(Opened {
            kind: kind.to_owned(),
            content: rest.get(..size.parse().ok()?)?.to_owned(),
            until: held.until,
        })
    }

    /// Forgets the key of `copy`. Whoever has the copy may end it.
    pub fn forget(&self, copy: &str) {
        if let Some((id, _)) = copy.split_once('.') {
            self.all().remove(id);
        }
    }

    /// Its link was withdrawn.
    pub fn forget_link(&self, name: &str) {
        self.all().retain(|_, h| !h.name.eq_ignore_ascii_case(name));
    }

    /// Forgets the ones whose time is up.
    pub fn sweep(&self, now: i64) {
        self.all().retain(|_, h| h.until > now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_has_to_be_asked_for() {
        assert!(asked(b"again=1"));
        for other in [&b""[..], b"again=", b"again=0", b"again=3600", b"x=1"] {
            assert!(!asked(other));
        }
    }

    #[test]
    fn a_copy_opens_for_its_own_link_until_its_time_is_up() {
        let keys = Keys::default();
        let copy = keys
            .lock("braveOTTER", 1_000, "text", "two\nlines  ")
            .unwrap();
        let opened = keys.unlock("braveotter", &copy, 999).unwrap();
        assert_eq!((&*opened.kind, &*opened.content), ("text", "two\nlines  "));
        assert_eq!(opened.until, 1_000);
        assert_eq!(keys.unlock("braveotter", &copy, 1_000), None);
        assert_eq!(keys.unlock("calmHERON", &copy, 0), None);
    }

    #[test]
    fn a_copy_says_nothing_and_opens_only_with_its_key() {
        let keys = Keys::default();
        let copy = keys.lock("a", 1_000, "text", "blue pot").unwrap();
        let other = keys.lock("a", 1_000, "text", "x").unwrap();
        assert!(!copy.contains("blue"));
        let (id, sealed) = copy.split_once('.').unwrap();
        let other_id = other.split_once('.').unwrap().0;
        for wrong in [
            &format!("{other_id}.{sealed}"),
            &format!("{id}.yl1.AA.AA"),
            sealed,
            "",
        ] {
            assert_eq!(keys.unlock("a", wrong, 0), None);
        }
    }

    #[test]
    fn a_copy_does_not_say_how_long_the_text_was() {
        let keys = Keys::default();
        let size = |n: usize| {
            keys.lock("a", 1, "text", &"\u{e5}".repeat(n))
                .unwrap()
                .len()
        };
        assert_eq!(size(0), size(500));
        assert_eq!(size(600), size(1_000));
        assert!(size(500) < size(600));
    }

    #[test]
    fn a_forgotten_key_is_gone() {
        let keys = Keys::default();
        let [a, b, c] = [("a", 10), ("b", 20), ("c", 20)]
            .map(|(name, until)| keys.lock(name, until, "text", "x").unwrap());
        keys.sweep(10);
        assert!(keys.unlock("a", &a, 0).is_none());
        keys.forget(&b);
        assert!(keys.unlock("b", &b, 0).is_none());
        assert!(keys.unlock("c", &c, 0).is_some());
        keys.forget_link("C");
        assert!(keys.unlock("c", &c, 0).is_none());
    }
}
