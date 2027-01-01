//! Showing a one-time link's contents again after a reload, for a while.
//!
//! The use is spent and the contents deleted from the database when they are first
//! shown, as ever. If whoever revealed them asked for it, the page also carries a
//! copy locked with a key made for it, which its tab keeps (`again.js`). The server
//! keeps the key alone, in memory. A reload sends the locked copy back, and gets
//! the page again for as long as the key is there.
//!
//! So neither side has the contents by itself: the database has nothing, and what
//! a browser leaves behind on its disk cannot be read once the key is gone. That is
//! when its time is up, on Delete Now, when the link's maker withdraws it, and when
//! the server restarts.
//!
//! The browser is known by a cookie with a random id, the key's. It is no
//! [`crate::token`]: that one is signed and names the link, and this has to be
//! something that can be forgotten.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use yuiolink_core::crypto::{LinkKey, open, seal_str};
use yuiolink_core::generate_token;

/// How long a reload can be asked to work, in seconds: what the form offers.
pub const TIMES: [i64; 2] = [10 * 60, 60 * 60];

/// The time a `POST /:name/reveal` asked for. Anything else is none, also nothing,
/// which is what a browser without script sends.
pub fn asked(body: &[u8]) -> Option<i64> {
    let (_, secs) = url::form_urlencoded::parse(body).find(|(k, _)| k == "again")?;
    secs.parse().ok().filter(|s| TIMES.contains(s))
}

struct Held {
    name: String,
    key: LinkKey,
    until: i64,
}

/// The keys, by the id in the cookie.
#[derive(Clone, Default)]
pub struct Keys(Arc<Mutex<HashMap<String, Held>>>);

impl Keys {
    fn all(&self) -> MutexGuard<'_, HashMap<String, Held>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new key for what the link `name` holds, until `until` (Unix seconds).
    /// Returns its id.
    pub fn make(&self, name: &str, until: i64) -> String {
        let id = generate_token();
        let held = Held {
            name: name.to_owned(),
            key: LinkKey::generate(),
            until,
        };
        self.all().insert(id.clone(), held);
        id
    }

    /// Until when the key `id` opens what the link `name` held, if it still does.
    pub fn until(&self, id: &str, name: &str, now: i64) -> Option<i64> {
        self.all()
            .get(id)
            .filter(|h| h.until > now && h.name.eq_ignore_ascii_case(name))
            .map(|h| h.until)
    }

    /// Locks the contents, with what kind of link they are of.
    pub fn lock(&self, id: &str, kind: &str, content: &str) -> Option<String> {
        seal_str(&self.all().get(id)?.key, &format!("{kind}\n{content}")).ok()
    }

    /// The kind and the contents of a copy locked with the key `id`.
    pub fn unlock(&self, id: &str, locked: &str) -> Option<(String, String)> {
        let plain = open(&self.all().get(id)?.key, locked).ok()?;
        let plain = String::from_utf8(plain).ok()?;
        let (kind, content) = plain.split_once('\n')?;
        Some((kind.to_owned(), content.to_owned()))
    }

    pub fn forget(&self, id: &str) {
        self.all().remove(id);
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
    fn only_the_times_on_offer_can_be_asked_for() {
        assert_eq!(asked(b"again=600"), Some(600));
        assert_eq!(asked(b"again=3600"), Some(3600));
        for other in [
            &b""[..],
            b"again=",
            b"again=0",
            b"again=pin",
            b"again=999999",
            b"x=600",
        ] {
            assert_eq!(asked(other), None);
        }
    }

    #[test]
    fn a_key_opens_its_own_link_until_its_time_is_up() {
        let keys = Keys::default();
        let id = keys.make("braveOTTER", 1_000);
        assert_eq!(keys.until(&id, "braveotter", 999), Some(1_000));
        assert_eq!(keys.until(&id, "braveotter", 1_000), None);
        assert_eq!(keys.until(&id, "calmHERON", 0), None);
        assert_eq!(keys.until("another", "braveOTTER", 0), None);
    }

    #[test]
    fn a_locked_copy_says_nothing_and_opens_only_with_its_key() {
        let keys = Keys::default();
        let (id, other) = (keys.make("a", 1_000), keys.make("b", 1_000));
        let locked = keys.lock(&id, "text", "two\nlines").unwrap();
        assert!(!locked.contains("two"));
        let opened = Some(("text".to_owned(), "two\nlines".to_owned()));
        assert_eq!(keys.unlock(&id, &locked), opened);
        assert_eq!(keys.unlock(&other, &locked), None);
        assert_eq!(keys.unlock(&id, "nonsense"), None);
    }

    #[test]
    fn a_forgotten_key_is_gone() {
        let keys = Keys::default();
        let (a, b, c) = (keys.make("a", 10), keys.make("b", 20), keys.make("c", 20));
        keys.sweep(10);
        assert!(keys.until(&a, "a", 0).is_none());
        keys.forget(&b);
        assert!(keys.until(&b, "b", 0).is_none());
        keys.forget_link("C");
        assert!(keys.until(&c, "c", 0).is_none());
    }
}
