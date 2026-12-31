//! Who may share files: a network the operator trusts, or a browser that
//! accepted an invite.
//!
//! Redirects and text are open to everyone; files are not. With no trusted
//! network and no invites, nobody can share one, which is how a new server
//! starts.
//!
//! **A trusted network** (`YUIOLINK_UPLOAD_IPS`) is matched against the address
//! the request came from. Everyone behind that address is trusted alike: a whole
//! office, everyone on a VPN's exit, or on a mobile network that shares
//! addresses, many strangers.
//!
//! The address is the connection's own, or, when the connection is from a
//! trusted proxy (`YUIOLINK_TRUSTED_PROXIES`, this machine by default), the last
//! one in `X-Forwarded-For`, which that proxy wrote. From anyone else the header
//! is a claim, and is ignored.
//!
//! **Anyone**, when `YUIOLINK_ANYONE_MB_DAYS` is set, within limits of its own. See
//! `anyone.rs`.
//!
//! **An invite** (`yuiolink-server invite create`) is a link that gives one
//! browser a pass, kept in a cookie. See `invites.rs`.

use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;
use axum::http::{HeaderMap, header};
use ipnet::IpNet;

use crate::web::AppState;
use crate::{anyone, db, invites};

/// The configured networks.
#[derive(Clone, Debug, Default)]
pub struct Networks {
    pub trusted: Vec<IpNet>,
    pub proxies: Vec<IpNet>,
}

impl Networks {
    /// The address `parts` came from, seen through a trusted proxy. `None` when
    /// it cannot be told, which trusts nobody.
    fn client(&self, parts: &Parts) -> Option<IpAddr> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()?
            .ip()
            .to_canonical();
        if !contains(&self.proxies, peer) {
            return Some(peer);
        }
        // The last line's last entry: the one our proxy added. A proxy that
        // names no address leaves nothing to trust, and its own would trust
        // everyone behind it.
        let forwarded = parts
            .headers
            .get_all("x-forwarded-for")
            .iter()
            .next_back()?;
        let last = forwarded.to_str().ok()?.rsplit(',').next()?;
        Some(last.trim().parse::<IpAddr>().ok()?.to_canonical())
    }
}

fn contains(nets: &[IpNet], ip: IpAddr) -> bool {
    nets.iter().any(|n| n.contains(&ip))
}

/// Reads a list of networks: addresses or CIDR blocks between commas or spaces.
/// One that does not parse is an error, never skipped: a list that is not what
/// the operator meant must not be acted on.
pub fn parse_networks(list: &str) -> Result<Vec<IpNet>, String> {
    list.split([',', ' ', '\t', '\n'])
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.parse::<IpNet>()
                .or_else(|_| s.parse::<IpAddr>().map(IpNet::from))
                .map_err(|_| format!("`{s}` is not an IP address or a network like 192.0.2.0/24"))
        })
        .collect()
}

/// Why someone may share files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Uploader {
    /// The request came from a trusted network.
    Network,
    /// The browser holds a pass from an invite.
    Invited {
        invite_id: i64,
        /// When the pass ends.
        until: String,
    },
    /// Neither, where files are open to anyone (`anyone.rs`).
    Anyone {
        /// Tells one sender from another; never stored.
        sender: String,
    },
}

impl Uploader {
    pub fn invite_id(&self) -> Option<i64> {
        match self {
            Uploader::Network | Uploader::Anyone { .. } => None,
            Uploader::Invited { invite_id, .. } => Some(*invite_id),
        }
    }
}

/// Whoever sent this request, if they may share files. `None` too when it cannot
/// be checked.
///
/// A pass is looked at first, so a file shared with one is always counted to its
/// invite, trusted network or not.
#[derive(Clone, Debug)]
pub struct MayUpload(pub Option<Uploader>);

impl FromRequestParts<AppState> for MayUpload {
    type Rejection = Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        if let Some(token) = invites::pass_cookie(&parts.headers, state) {
            match db::pass(&state.pool, token).await {
                Ok(Some((invite_id, until))) => {
                    return Ok(Self(Some(Uploader::Invited { invite_id, until })));
                }
                Ok(None) => {}
                Err(e) => tracing::error!(error = %e, "could not check a pass"),
            }
        }
        let trusted = state
            .networks
            .client(parts)
            .is_some_and(|ip| contains(&state.networks.trusted, ip));
        if trusted {
            return Ok(Self(Some(Uploader::Network)));
        }
        // An address that cannot be told is nobody, as above.
        let open = state.files.anyone().and(state.networks.client(parts));
        Ok(Self(open.map(|ip| Uploader::Anyone {
            sender: anyone::sender(ip),
        })))
    }
}

/// Whether a request that changes something came from another site's page.
///
/// A trusted network has no cookie for `SameSite` to hold back: any page that
/// someone on it opens could post a file here in their name. Browsers say where
/// a request comes from in `Sec-Fetch-Site`; ones too old for that send
/// `Origin`. A program such as curl sends neither, and is no page.
pub fn from_another_site(headers: &HeaderMap, base_url: &str) -> bool {
    if let Some(site) = headers.get("sec-fetch-site") {
        return !matches!(site.as_bytes(), b"same-origin" | b"none");
    }
    match headers.get(header::ORIGIN) {
        None => false,
        Some(origin) => origin.as_bytes() != base_url.trim_end_matches('/').as_bytes(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;

    fn networks() -> Networks {
        Networks {
            trusted: parse_networks("192.0.2.7, 2001:db8:1::/64").unwrap(),
            proxies: parse_networks("127.0.0.0/8 ::1").unwrap(),
        }
    }

    fn client(peer: &str, forwarded: &[&str]) -> Option<String> {
        let mut req = Request::builder();
        for f in forwarded {
            req = req.header("x-forwarded-for", *f);
        }
        let (mut parts, ()) = req.body(()).unwrap().into_parts();
        parts
            .extensions
            .insert(ConnectInfo(SocketAddr::new(peer.parse().unwrap(), 4000)));
        networks().client(&parts).map(|ip| ip.to_string())
    }

    #[test]
    fn only_the_proxy_may_name_the_client() {
        // Through the proxy: the entry it added, never what the client claimed.
        assert_eq!(
            client("127.0.0.1", &["192.0.2.7, 203.0.113.9"]).unwrap(),
            "203.0.113.9"
        );
        assert_eq!(
            client("127.0.0.1", &["192.0.2.7", "203.0.113.9"]).unwrap(),
            "203.0.113.9"
        );
        // Straight to the server: the header is only a claim.
        assert_eq!(
            client("203.0.113.9", &["192.0.2.7"]).unwrap(),
            "203.0.113.9"
        );
        // A proxy that names nobody, or nonsense.
        assert_eq!(client("127.0.0.1", &[]), None);
        assert_eq!(client("::1", &["unknown"]), None);
    }

    #[test]
    fn an_address_is_matched_in_its_plain_form() {
        // IPv4 as a dual-stack socket reports it.
        assert_eq!(client("::ffff:203.0.113.9", &[]).unwrap(), "203.0.113.9");
        assert_eq!(
            client("::ffff:127.0.0.1", &["192.0.2.7"]).unwrap(),
            "192.0.2.7"
        );
        let n = networks();
        for (ip, trusted) in [
            ("192.0.2.7", true),
            ("192.0.2.8", false),
            ("2001:db8:1::abcd", true),
            ("2001:db8:2::abcd", false),
        ] {
            assert_eq!(contains(&n.trusted, ip.parse().unwrap()), trusted, "{ip}");
        }
    }

    #[test]
    fn no_address_trusts_nobody() {
        let (parts, ()) = Request::builder()
            .header("x-forwarded-for", "192.0.2.7")
            .body(())
            .unwrap()
            .into_parts();
        assert_eq!(networks().client(&parts), None);
    }

    #[test]
    fn a_list_with_a_mistake_is_refused_whole() {
        assert_eq!(parse_networks(" ").unwrap(), []);
        assert!(
            parse_networks("192.0.2.7, 192.0.2")
                .unwrap_err()
                .contains("`192.0.2`")
        );
        assert!(parse_networks("192.0.2.0/40").is_err());
    }

    #[test]
    fn a_page_elsewhere_is_told_from_our_own() {
        let from = |pairs: &[(&'static str, &str)]| {
            let mut h = HeaderMap::new();
            for (k, v) in pairs {
                h.insert(*k, v.parse().unwrap());
            }
            from_another_site(&h, "https://yuio.link/")
        };
        assert!(!from(&[]));
        assert!(!from(&[
            ("sec-fetch-site", "same-origin"),
            ("origin", "null")
        ]));
        assert!(from(&[
            ("sec-fetch-site", "cross-site"),
            ("origin", "https://yuio.link")
        ]));
        assert!(from(&[("sec-fetch-site", "same-site")]));
        assert!(!from(&[("origin", "https://yuio.link")]));
        assert!(from(&[("origin", "https://evil.example")]));
        assert!(from(&[("origin", "null")]));
    }
}
