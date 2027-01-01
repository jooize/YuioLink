//! Files from anyone, invited or not (`YUIOLINK_ANYONE_MB_DAYS`, off unless set).
//!
//! One rule decides how long such a file may stay: its size times its time is at
//! most a set amount, rounded down to a step of the form's bar. With 375
//! megabyte-days, 50 MB stays up to seven days, 250 MB 36 hours and 500 MB 18 hours.
//!
//! What strangers share together is held to half the room for files, so that the
//! other half is there for the invited, and what one of them shares to half of
//! that ([`crate::files::Store::most`]). Who shared what is only in this memory: a
//! restart forgets it, and nothing on the disk ties a file to an address.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The times the form's bar has, in seconds (`TTL_STOPS` in app.js).
pub const STOPS: [i64; 19] = [
    300, 600, 900, 1800, 2700, 3600, 7200, 10_800, 21_600, 43_200, 64_800, 86_400, 129_600,
    172_800, 259_200, 345_600, 432_000, 518_400, 604_800,
];

/// Senders remembered before the ones with nothing left are cleared out.
const PRUNE_AT: usize = 1000;

/// The names of the links one sender made, and when each is over.
type Links = Vec<(String, Instant)>;

#[derive(Debug)]
pub struct Anyone {
    /// In bytes times seconds.
    amount: u64,
    senders: Mutex<HashMap<String, Links>>,
}

impl Anyone {
    pub fn new(megabyte_days: u64) -> Self {
        Self {
            amount: megabyte_days.saturating_mul(1_000_000 * 86_400),
            senders: Mutex::default(),
        }
    }

    pub fn amount(&self) -> u64 {
        self.amount
    }

    /// The longest a file of `size` bytes may stay, in seconds: a step of the bar,
    /// unless it is too large for even the first.
    pub fn longest(&self, size: u64) -> i64 {
        let whole = i64::try_from(self.amount / size.max(1)).unwrap_or(i64::MAX);
        let mut steps = STOPS.iter().copied();
        steps.rfind(|stop| *stop <= whole).unwrap_or(whole)
    }

    /// Remembers that `sender` made the link `name`.
    pub fn made(&self, sender: &str, name: &str, ttl_seconds: i64) {
        let now = Instant::now();
        let over = now + Duration::from_secs(ttl_seconds.max(0).unsigned_abs());
        let mut senders = self.senders.lock().unwrap_or_else(PoisonError::into_inner);
        if senders.len() >= PRUNE_AT {
            senders.retain(|_, links| links.iter().any(|(_, over)| *over > now));
        }
        let links = senders.entry(sender.to_owned()).or_default();
        links.retain(|(_, over)| *over > now);
        links.push((name.to_owned(), over));
    }

    /// The links `sender` made that are not over. Some may be deleted.
    pub fn links_of(&self, sender: &str) -> Vec<String> {
        let now = Instant::now();
        let senders = self.senders.lock().unwrap_or_else(PoisonError::into_inner);
        let links = senders.get(sender).map_or(&[][..], Vec::as_slice);
        links
            .iter()
            .filter(|(_, over)| *over > now)
            .map(|(name, _)| name.clone())
            .collect()
    }
}

/// What tells one sender from another: an IPv4 address, or the network an IPv6 one
/// is in, since a device there changes its own address as it likes.
pub fn sender(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(ip) => ip.to_string(),
        IpAddr::V6(ip) => {
            let [a, b, c, d, ..] = ip.segments();
            format!("{a:x}:{b:x}:{c:x}:{d:x}::/64")
        }
    }
}

/// A longest time in words, as the bar says it: `36 hours`, `2 days`.
pub fn longest_says(seconds: i64) -> String {
    let (n, unit) = match seconds {
        s if s >= 86_400 && s % 86_400 == 0 => (s / 86_400, "day"),
        s if s >= 3600 => (s / 3600, "hour"),
        s => (s / 60, "minute"),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_decides_the_time() {
        let a = Anyone::new(375);
        for (mb, says) in [
            (0, "7 days"),
            (50, "7 days"),
            (100, "3 days"),
            (250, "36 hours"),
            (375, "1 day"),
            (500, "18 hours"),
            (1000, "6 hours"),
            (4000, "2 hours"),
            (200_000, "2 minutes"),
        ] {
            assert_eq!(longest_says(a.longest(mb * 1_000_000)), says, "{mb} MB");
        }
    }

    #[test]
    fn the_form_has_the_same_steps() {
        let js = include_str!("../static/app.js");
        let (_, after) = js.split_once("const TTL_STOPS = [").unwrap();
        let (list, _) = after.split_once(']').unwrap();
        let steps: Vec<i64> = list.split(',').map(|n| n.trim().parse().unwrap()).collect();
        assert_eq!(steps, STOPS);
    }

    #[test]
    fn a_sender_is_an_address_or_its_network() {
        let of = |s: &str| sender(s.parse().unwrap());
        assert_eq!(of("203.0.113.9"), "203.0.113.9");
        assert_eq!(of("2001:db8:1:2:3::4"), of("2001:db8:1:2:ffff::1"));
        assert_ne!(of("2001:db8:1:2::1"), of("2001:db8:1:3::1"));
    }

    #[test]
    fn links_are_forgotten_when_they_are_over() {
        let a = Anyone::new(1);
        a.made("x", "able", 60);
        a.made("x", "baker", 0);
        assert_eq!(a.links_of("x"), ["able"]);
        assert!(a.links_of("y").is_empty());
    }
}
