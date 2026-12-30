//! Runtime configuration, sourced from the environment with sane defaults.

use std::env;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::access::{Networks, parse_networks};

use rand::RngCore;

/// Smallest accepted link lifetime (1 minute).
pub const MIN_TTL_SECS: i64 = 60;
/// Lifetime used when a request omits one (1 day).
pub const DEFAULT_TTL_SECS: i64 = 24 * 60 * 60;
/// Default ceiling on link lifetime (7 days); overridable via the environment.
pub const DEFAULT_MAX_TTL_SECS: i64 = 7 * 24 * 60 * 60;
/// Default interval between reaper sweeps (seconds).
pub const DEFAULT_REAP_SECS: u64 = 60;
/// Default largest file, in megabytes: a phone's photos and short clips.
pub const DEFAULT_MAX_FILE_MB: u64 = 25;
/// Default room for all files together, in megabytes.
pub const DEFAULT_FILES_TOTAL_MB: u64 = 1000;
/// Whose `X-Forwarded-For` is believed: a proxy on this machine.
pub const DEFAULT_TRUSTED_PROXIES: &str = "127.0.0.0/8 ::1";

#[derive(Clone, Debug)]
pub struct Config {
    /// Address to bind, e.g. `127.0.0.1:8080`.
    pub bind: String,
    /// Public base URL used to build returned links; always ends with `/`.
    pub base_url: String,
    /// SQLite database file path.
    pub db_path: String,
    /// Maximum link lifetime in seconds (requests above this are rejected).
    pub max_ttl_secs: i64,
    /// How often the reaper deletes expired rows, in seconds.
    pub reap_interval_secs: u64,
    /// Secret keying the HMAC reveal tokens (see `token`). Sourced from
    /// `YUIOLINK_SECRET`; when unset, a fresh random secret is generated per
    /// process — acceptable because the only effect of rotation is invalidating
    /// outstanding (10-minute) reveal tokens.
    pub secret: Arc<[u8]>,
    /// Where shared files are kept (`YUIOLINK_FILES`): `yuiolink-files` beside
    /// the database unless set.
    pub files_dir: PathBuf,
    /// Largest file, and room for all of them, in bytes
    /// (`YUIOLINK_MAX_FILE_MB`, `YUIOLINK_FILES_TOTAL_MB`).
    pub max_file_bytes: u64,
    pub files_total_bytes: u64,
    /// Who may share files without an invite, and which proxies say who is
    /// asking (`YUIOLINK_UPLOAD_IPS`, `YUIOLINK_TRUSTED_PROXIES`).
    pub networks: Networks,
}

/// The networks in variable `name`, or in `default` when it is not set. A list
/// with a mistake stops the server from starting: guessing at who is trusted is
/// worse than a server that says what is wrong with its settings.
fn networks(name: &str, default: &str) -> anyhow::Result<Vec<ipnet::IpNet>> {
    let list = env::var(name).unwrap_or_else(|_| default.to_owned());
    parse_networks(&list).map_err(|e| anyhow::anyhow!("{name}: {e}"))
}

/// A size in whole megabytes from variable `name`, as bytes.
fn megabytes(name: &str, default: u64) -> anyhow::Result<u64> {
    let mb = match env::var(name) {
        Ok(v) => v
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|n| (1..=1_000_000).contains(n))
            .ok_or_else(|| anyhow::anyhow!("{name}: `{v}` is not a number of megabytes"))?,
        Err(_) => default,
    };
    Ok(mb * 1_000_000)
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let bind = env::var("YUIOLINK_BIND").unwrap_or_else(|_| "127.0.0.1:8080".to_string());

        let mut base_url =
            env::var("YUIOLINK_BASE_URL").unwrap_or_else(|_| format!("http://{bind}/"));
        if !base_url.ends_with('/') {
            base_url.push('/');
        }

        let db_path = env::var("YUIOLINK_DB").unwrap_or_else(|_| "yuiolink.db".to_string());

        let max_ttl_secs = env::var("YUIOLINK_MAX_TTL_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|&v| v >= MIN_TTL_SECS)
            .unwrap_or(DEFAULT_MAX_TTL_SECS);

        let reap_interval_secs = env::var("YUIOLINK_REAP_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|&v| v > 0)
            .unwrap_or(DEFAULT_REAP_SECS);

        let secret: Arc<[u8]> = match env::var("YUIOLINK_SECRET") {
            Ok(s) if !s.is_empty() => Arc::from(s.into_bytes()),
            _ => {
                let mut bytes = [0u8; 32];
                rand::rngs::OsRng.fill_bytes(&mut bytes);
                Arc::from(bytes.as_slice())
            }
        };

        let files_dir = match env::var_os("YUIOLINK_FILES") {
            Some(dir) if !dir.is_empty() => PathBuf::from(dir),
            _ => Path::new(&db_path).with_file_name("yuiolink-files"),
        };

        Ok(Self {
            files_dir,
            max_file_bytes: megabytes("YUIOLINK_MAX_FILE_MB", DEFAULT_MAX_FILE_MB)?,
            files_total_bytes: megabytes("YUIOLINK_FILES_TOTAL_MB", DEFAULT_FILES_TOTAL_MB)?,
            networks: Networks {
                trusted: networks("YUIOLINK_UPLOAD_IPS", "")?,
                proxies: networks("YUIOLINK_TRUSTED_PROXIES", DEFAULT_TRUSTED_PROXIES)?,
            },
            bind,
            base_url,
            db_path,
            max_ttl_secs,
            reap_interval_secs,
            secret,
        })
    }
}
