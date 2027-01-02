mod access;
mod again;
mod anyone;
mod card;
mod config;
mod db;
mod details;
mod emoji;
mod error;
mod files;
mod heif;
mod holds;
mod invites;
mod joining;
mod jxl;
mod legal;
mod licenses;
mod notes;
mod paint;
mod phone;
mod qr;
mod ratelimit;
mod security;
#[cfg(test)]
mod terms_check;
mod token;
mod uploads;
mod urlview;
mod variation;
mod views;
mod web;

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::net::TcpListener;
use tower_http::trace::TraceLayer;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use web::AppState;

const USAGE: &str = "\
usage: yuiolink-server             serve; settings come from YUIOLINK_* variables
       yuiolink-server invite ...  let someone share files; see invite --help
       yuiolink-server --license   print the license texts of everything it includes
       yuiolink-server --version   print the version
       yuiolink-server --help      print this
";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Settings come from YUIOLINK_* variables (see config.rs); the command line
    // has a few options and `invite`, so anything else on it is refused rather
    // than ignored.
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => {}
        [flag] if flag == "--license" || flag == "--licenses" => {
            // A reader that stops early (`| head`) is not an error.
            return match std::io::stdout().write_all(licenses::text().as_bytes()) {
                Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => Err(e.into()),
                _ => Ok(()),
            };
        }
        [flag] if flag == "--help" || flag == "-h" => {
            print!("{USAGE}");
            return Ok(());
        }
        [flag] if flag == "--version" || flag == "-V" => {
            println!("yuiolink-server {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        [verb, rest @ ..] if verb == "invite" => {
            // A word that is not UTF-8 is no option and no label either.
            let words: Vec<String> = rest
                .iter()
                .map(|w| w.to_string_lossy().into_owned())
                .collect();
            return match invites::parse(&words) {
                Ok(invites::Command::Help) => {
                    print!("{}", invites::USAGE);
                    Ok(())
                }
                Ok(command) => {
                    let config = config::Config::from_env()?;
                    if let Err(why) = invites::run(command, &config).await {
                        eprintln!("{} {why:#}", paint::Paint::stderr().refused("\u{2717}"));
                        std::process::exit(1);
                    }
                    Ok(())
                }
                Err(why) => {
                    let mark = paint::Paint::stderr().refused("\u{2717}");
                    eprint!("{mark} {why}\n\n{}", invites::USAGE);
                    std::process::exit(2);
                }
            };
        }
        _ => {
            eprint!("{USAGE}");
            std::process::exit(2);
        }
    }

    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "yuiolink_server=info,tower_http=info".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();

    let config = config::Config::from_env()?;
    tracing::info!(
        bind = %config.bind,
        base_url = %config.base_url,
        db = %config.db_path,
        max_ttl_secs = config.max_ttl_secs,
        reap_interval_secs = config.reap_interval_secs,
        files = %config.files_dir.display(),
        trusted_networks = config.networks.trusted.len(),
        "starting YuioLink server"
    );

    let pool = db::connect(&config.db_path).await?;

    // Live name count per word-tier. The create path reads it to give a public
    // link the shortest name still available; the reaper refreshes it each sweep.
    // Seed it once before serving so the first creates see real occupancy.
    let occupancy: Arc<[AtomicU64; 4]> = Arc::new(std::array::from_fn(|_| AtomicU64::new(0)));
    if let Ok(counts) = db::live_counts_by_words(&pool).await {
        for (slot, n) in occupancy.iter().zip(counts) {
            slot.store(n, Ordering::Relaxed);
        }
    }

    let files = files::Store::open(
        &config.files_dir,
        config.max_file_bytes,
        files::Room::Percent {
            percent: config.files_percent,
            spare: config.files_spare_bytes,
        },
    )
    .map_err(|e| anyhow::anyhow!("cannot use {}: {e}", config.files_dir.display()))?
    .for_anyone(config.anyone_mb_days);

    let again = again::Keys::default();
    let state = AppState {
        pool: pool.clone(),
        base_url: Arc::from(config.base_url.as_str()),
        max_ttl_secs: config.max_ttl_secs,
        secret: config.secret.clone(),
        occupancy: occupancy.clone(),
        limiter: Arc::new(ratelimit::RateLimiter::new()),
        networks: Arc::new(config.networks.clone()),
        files: files.clone(),
        again: again.clone(),
    };

    spawn_reaper(pool, files, config.reap_interval_secs, occupancy, again);

    let app = web::router(state).layer(TraceLayer::new_for_http());

    let listener = TcpListener::bind(&config.bind).await?;
    tracing::info!(addr = %config.bind, "listening");
    // With the peer's address, which `access` decides by.
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await?;
    Ok(())
}

/// Periodically delete files whose links are over and expired rows, recycling their names back into the
/// namespace, then refresh the per-tier occupancy the create path reads. A failed
/// sweep is logged and retried on the next tick.
fn spawn_reaper(
    pool: sqlx::SqlitePool,
    files: files::Store,
    interval_secs: u64,
    occupancy: Arc<[AtomicU64; 4]>,
    again: again::Keys,
) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(interval_secs));
        loop {
            ticker.tick().await;
            again.sweep(web::now_unix());
            // Files first: an expired row waits until its file is gone.
            match files::sweep(&pool, &files).await {
                Ok(n) if n > 0 => tracing::info!(deleted = n, "deleted files"),
                Ok(_) => {}
                Err(e) => tracing::error!(error = %e, "file sweep failed"),
            }
            if let Err(e) = db::reap_invites(&pool).await {
                tracing::error!(error = %e, "invite sweep failed");
            }
            match db::reap_expired(&pool).await {
                Ok(n) if n > 0 => tracing::info!(reaped = n, "recycled expired links"),
                Ok(_) => {}
                Err(e) => tracing::error!(error = %e, "reaper sweep failed"),
            }
            match db::live_counts_by_words(&pool).await {
                Ok(counts) => {
                    for (slot, n) in occupancy.iter().zip(counts) {
                        slot.store(n, Ordering::Relaxed);
                    }
                }
                Err(e) => tracing::error!(error = %e, "occupancy refresh failed"),
            }
        }
    });
}
