//! SQLite access via a shared pool (created once, not per-request like the
//! original Go handlers).

use std::time::Duration;

use sha2::{Digest, Sha256};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions};

use yuiolink_core::{generate_name, words_for};

#[derive(sqlx::FromRow)]
pub struct LinkDetail {
    pub name: String,
    pub kind: String,
    pub content: String,
    /// For a file, the image type it is shown as (see [`crate::files::Shown`]).
    /// Text sets it too, but renders only as plain text.
    pub content_type: Option<String>,
    pub uses: i64,
    pub created_at: String,
    pub expires_at: String,
    pub max_uses: Option<i64>,
    pub file_name: Option<String>,
    pub file_size: Option<i64>,
    pub file_width: Option<i64>,
    pub file_height: Option<i64>,
    /// The type of an image that was cleaned; `None` for a file kept as sent.
    pub clean_type: Option<String>,
    /// The type of the cleaned copy beside an image kept as it was sent.
    pub copy_type: Option<String>,
    /// When a revealed one-time file goes; set as its use is spent.
    pub file_until: Option<String>,
    pub file_caption: Option<String>,
    pub file_location: Option<String>,
    /// See [`crate::holds::Holds`].
    pub file_holds: Option<String>,
    /// See [`crate::files::Fidelity`].
    pub file_state: Option<String>,
    pub file_sha256: Option<String>,
    /// The type of the picture its page shows for it, beside it.
    pub view_type: Option<String>,
    /// Shared by someone neither invited nor trusted.
    pub from_anyone: bool,
    /// The words it is filed under, one to a line.
    pub file_keywords: Option<String>,
    /// Whether some of what its camera wrote was let come along.
    pub file_chosen: bool,
    /// The bytes announced for a file that is still on its way.
    pub arriving_size: Option<i64>,
}

// The SQL fragments below are macros, not consts, so `concat!` can build each
// query as one `&'static str`: sqlx accepts a static string as SQL, and every
// query here stays fixed text with its values bound, never formatted in.

/// Columns selected for a [`LinkDetail`], in struct order.
macro_rules! link_columns {
    () => {
        "name, kind, content, content_type, uses, created_at, expires_at, max_uses, \
         file_name, file_size, file_width, file_height, clean_type, copy_type, file_until, \
         file_caption, file_location, file_holds, file_state, file_sha256, \
         view_type, file_keywords, file_chosen, arriving_size, from_anyone"
    };
}

/// A link still resolvable: not past `expires_at`, not over `max_uses`, and not
/// withdrawn by its creator.
macro_rules! live_predicate {
    () => {
        "expires_at > datetime('now') AND (max_uses IS NULL OR uses < max_uses) AND withdrawn = 0"
    };
}

/// Fields needed to create a link; the name and `expires_at` are derived here.
pub struct NewLink<'a> {
    pub kind: &'a str,
    pub content: &'a str,
    pub content_type: Option<&'a str>,
    pub ttl_seconds: i64,
    pub max_uses: Option<i64>,
    /// Request a secret (long, unguessable) name even for an unlimited link. A
    /// limited link is always given the long name regardless of this flag.
    pub secret: bool,
    /// Secret that proves its holder created this link: it authorizes
    /// withdrawing it, and reading a limited link without spending its use.
    /// Only its hash is stored. `None` means no one holds it, so neither can
    /// happen.
    pub creator_token: Option<&'a str>,
    /// For `kind = "file"`, what the row says about it; `content` is its id.
    pub file: Option<NewFile<'a>>,
    /// For a file link made before its file is here. `content` is then blank.
    pub awaits: Option<Awaited<'a>>,
}

/// See [`NewLink::awaits`].
pub struct Awaited<'a> {
    /// How many bytes were announced.
    pub size: u64,
    /// What it is called, where its page may say so before it is here.
    pub name: Option<&'a str>,
    pub invite_id: Option<i64>,
    pub from_anyone: bool,
}

/// See [`NewLink::file`].
pub struct NewFile<'a> {
    pub name: &'a str,
    pub size: u64,
    pub pixels: Option<(u32, u32)>,
    /// Its type, if it is an image that was cleaned.
    pub clean_type: Option<&'a str>,
    /// The type and size of its cleaned copy, if it has one.
    pub copy: Option<(&'a str, u64)>,
    /// The same of the picture its page shows for it.
    pub view: Option<(&'a str, u64)>,
    pub caption: Option<&'a str>,
    pub location: Option<String>,
    pub keywords: Option<&'a str>,
    pub chosen: bool,
    pub holds: Option<&'a str>,
    pub state: &'a str,
    pub sha256: &'a str,
    /// The invite it was shared with, if any.
    pub invite_id: Option<i64>,
    /// Shared by someone neither invited nor trusted.
    pub from_anyone: bool,
}

/// Live name counts per word-tier: `[0]` = live 1-word names, `[1]` = 2-word, and
/// so on up to four words. Feeds the public allocation policy
/// ([`yuiolink_core::words_for`]); refreshed by the reaper.
pub type Occupancy = [u64; 4];

/// An empty namespace (every tier free) — public links get the shortest name.
/// Handy at first startup and in tests.
pub const EMPTY_OCCUPANCY: Occupancy = [0; 4];

/// The result of creating a link: its generated name, computed expiry, and the
/// word count of the name actually issued (after any collision growth).
pub struct InsertedLink {
    pub name: String,
    pub expires_at: String,
    pub words: usize,
}

pub async fn connect(db_path: &str) -> anyhow::Result<SqlitePool> {
    let options = SqliteConnectOptions::new()
        .filename(db_path)
        .create_if_missing(true)
        // WAL + a busy timeout keep the reaper's DELETEs from colliding with
        // concurrent reads/writes under the connection pool.
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(5));
    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    Ok(pool)
}

/// The stored form of a creator token: its SHA-256. The token is 256 random
/// bits, so a bare hash is enough (see migrations/0007_creator_token_hash.sql).
fn token_hash(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

/// Read a link without consuming it — for the interstitial preview and the REST
/// API. Expired, withdrawn, or use-exhausted links read as `None`. Lookup is
/// case-insensitive (the `name` column is `COLLATE NOCASE`).
pub async fn get_link_live(
    pool: &SqlitePool,
    name: &str,
) -> Result<Option<LinkDetail>, sqlx::Error> {
    let sql = concat!(
        "SELECT ",
        link_columns!(),
        " FROM links WHERE name = ? AND ",
        live_predicate!()
    );
    sqlx::query_as::<_, LinkDetail>(sql)
        .bind(name)
        .fetch_optional(pool)
        .await
}

/// Read a still-reserved row regardless of whether it is live: it must only be
/// unexpired. This is the tombstone reader — it returns links that are
/// use-exhausted or creator-withdrawn (so the resolver can answer 410 Gone),
/// while expired/recycled/unknown names read as `None` (the resolver's 404).
pub async fn get_link_any(
    pool: &SqlitePool,
    name: &str,
) -> Result<Option<LinkDetail>, sqlx::Error> {
    let sql = concat!(
        "SELECT ",
        link_columns!(),
        " FROM links WHERE name = ? AND expires_at > datetime('now')"
    );
    sqlx::query_as::<_, LinkDetail>(sql)
        .bind(name)
        .fetch_optional(pool)
        .await
}

/// Read a one-time link's content and blank it out in the same transaction, so
/// it is read exactly once: the first call (right after `POST /:name/reveal`)
/// returns the real content; a refresh, back-button, or second visit within the
/// reveal token's window finds `content = ''` and reads as `None`, at which
/// point the caller falls back to the ordinary tombstone (410 Gone). Scoped to
/// unexpired rows only — an already-redacted, expired row still reads `None`.
///
/// Never a file: its `content` is the id its bytes are found by, and blanking it
/// here would leave them on disk with nothing to delete them by.
pub async fn reveal_and_redact(
    pool: &SqlitePool,
    name: &str,
) -> Result<Option<LinkDetail>, sqlx::Error> {
    // It reads before it writes, and SQLite refuses at once to let such a
    // transaction start writing while another one is. By then the use is spent,
    // so it asks to write from the start, which waits its turn.
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let sql = concat!(
        "SELECT ",
        link_columns!(),
        " FROM links WHERE name = ? AND expires_at > datetime('now') AND content != '' \
         AND kind != 'file'"
    );
    let row: Option<LinkDetail> = sqlx::query_as(sql)
        .bind(name)
        .fetch_optional(&mut *tx)
        .await?;
    if row.is_some() {
        sqlx::query("UPDATE links SET content = '' WHERE name = ?")
            .bind(name)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(row)
}

/// Atomically spend a use and return the link, but only while it is still live.
/// One UPDATE … RETURNING does the not-expired / uses-left check and the
/// increment together, so a burn-after-read link cannot be resolved twice even
/// under concurrent requests. Returns `None` when expired or exhausted.
pub async fn consume_link(
    pool: &SqlitePool,
    name: &str,
) -> Result<Option<LinkDetail>, sqlx::Error> {
    let sql = concat!(
        // A one-time file is fetched after its page, so it stays a while for the
        // browser that spent the use (`token::TTL_SECS`), and then goes.
        "UPDATE links SET uses = uses + 1, \
         file_until = CASE WHEN kind = 'file' AND max_uses IS NOT NULL \
             THEN datetime('now', '+' || ? || ' seconds') END WHERE name = ? AND \
         arriving_size IS NULL AND ",
        live_predicate!(),
        " RETURNING ",
        link_columns!()
    );
    let row = sqlx::query_as::<_, LinkDetail>(sql)
        .bind(crate::token::TTL_SECS)
        .bind(name)
        .fetch_optional(pool)
        .await?;
    // Counted here rather than in the handlers because this is the single place a
    // use is actually spent — both the redirect and the one-time reveal come
    // through it, and a preview or a card fetch never does.
    if row.is_some() {
        bump(pool, Stat::Opened).await;
    }
    Ok(row)
}

/// Insert a link under a freshly generated name. The starting word count comes
/// from the link's type and the current per-tier `occupancy`: secret/single-use
/// links always get four words; a public link gets the shortest tier still under
/// its TTL band's occupancy ceiling (see [`yuiolink_core::words_for`]). It then
/// grows by one after every `COLLISION_GROW_AT` unique-name collisions, so a tier
/// that filled since the last occupancy refresh still resolves quickly.
pub async fn insert_link(
    pool: &SqlitePool,
    link: NewLink<'_>,
    occupancy: &Occupancy,
) -> Result<InsertedLink, sqlx::Error> {
    /// Grow the name by a word after this many collisions in a row.
    const COLLISION_GROW_AT: u32 = 8;

    let mut words = words_for(link.max_uses, link.secret, link.ttl_seconds, occupancy);
    let mut collisions: u32 = 0;

    loop {
        let name = generate_name(words);
        let result: Result<String, sqlx::Error> = sqlx::query_scalar(
            "INSERT INTO links (name, kind, content, content_type, expires_at, max_uses, creator_token_hash, words, \
                 file_name, file_size, file_width, file_height, invite_id, clean_type, copy_type, copy_size, \
                 file_caption, file_location, file_holds, file_state, file_sha256, view_type, view_size, \
                 file_keywords, file_chosen, from_anyone, arriving_size, arriving_until) \
             VALUES (?, ?, ?, ?, datetime('now', '+' || ? || ' seconds'), ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, datetime('now', '+' || ? || ' minutes')) \
             RETURNING expires_at",
        )
        .bind(&name)
        .bind(link.kind)
        .bind(link.content)
        .bind(link.content_type)
        .bind(link.ttl_seconds)
        .bind(link.max_uses)
        .bind(link.creator_token.map(token_hash))
        .bind(words as i64)
        .bind(link.file.as_ref().map(|f| f.name).or(link.awaits.as_ref().and_then(|a| a.name)))
        .bind(link.file.as_ref().map(|f| f.size as i64))
        .bind(link.file.as_ref().and_then(|f| f.pixels).map(|(w, _)| w))
        .bind(link.file.as_ref().and_then(|f| f.pixels).map(|(_, h)| h))
        .bind(link.file.as_ref().and_then(|f| f.invite_id).or(link.awaits.as_ref().and_then(|a| a.invite_id)))
        .bind(link.file.as_ref().and_then(|f| f.clean_type))
        .bind(link.file.as_ref().and_then(|f| f.copy).map(|(t, _)| t))
        .bind(link.file.as_ref().and_then(|f| f.copy).map(|(_, n)| n as i64))
        .bind(link.file.as_ref().and_then(|f| f.caption))
        .bind(link.file.as_ref().and_then(|f| f.location.as_deref()))
        .bind(link.file.as_ref().and_then(|f| f.holds))
        .bind(link.file.as_ref().map(|f| f.state))
        .bind(link.file.as_ref().map(|f| f.sha256))
        .bind(link.file.as_ref().and_then(|f| f.view).map(|(t, _)| t))
        .bind(link.file.as_ref().and_then(|f| f.view).map(|(_, n)| n as i64))
        .bind(link.file.as_ref().and_then(|f| f.keywords))
        .bind(link.file.as_ref().is_some_and(|f| f.chosen))
        .bind(link.file.as_ref().is_some_and(|f| f.from_anyone) || link.awaits.as_ref().is_some_and(|a| a.from_anyone))
        .bind(link.awaits.as_ref().map(|a| a.size as i64))
        .bind(link.awaits.as_ref().map(|_| WAIT_MINUTES))
        .fetch_one(pool)
        .await;

        match result {
            Ok(expires_at) => {
                bump(
                    pool,
                    if link.max_uses == Some(1) {
                        Stat::CreatedOnce
                    } else if link.secret {
                        Stat::CreatedSecret
                    } else {
                        Stat::CreatedPublic
                    },
                )
                .await;
                bump(
                    pool,
                    match link.kind {
                        "text" => Stat::CreatedText,
                        "file" => Stat::CreatedFile,
                        _ => Stat::CreatedRedirect,
                    },
                )
                .await;
                return Ok(InsertedLink {
                    name,
                    expires_at,
                    words,
                });
            }
            Err(sqlx::Error::Database(db)) if db.is_unique_violation() => {
                collisions += 1;
                if collisions.is_multiple_of(COLLISION_GROW_AT) {
                    words += 1;
                }
            }
            Err(e) => return Err(e),
        }
    }
}

/// Count live names grouped by word-tier, for the occupancy-driven public policy.
/// Names longer than four words (which only the collision valve ever produces) are
/// folded away — the policy never starts above four. Run periodically by the reaper.
pub async fn live_counts_by_words(pool: &SqlitePool) -> Result<Occupancy, sqlx::Error> {
    let sql = concat!(
        "SELECT words, COUNT(*) FROM links WHERE ",
        live_predicate!(),
        " GROUP BY words"
    );
    let rows: Vec<(i64, i64)> = sqlx::query_as(sql).fetch_all(pool).await?;
    let mut occ = EMPTY_OCCUPANCY;
    for (words, n) in rows {
        if (1..=occ.len() as i64).contains(&words) {
            occ[words as usize - 1] = n.max(0) as u64;
        }
    }
    Ok(occ)
}

/// Withdraw a link by name, but only when `token` is its creator token. This
/// does NOT delete the row: it sets `withdrawn = 1`, which stops the link
/// resolving (it serves 410 Gone) while keeping the name reserved as a
/// tombstone until expiry — so a withdrawn name can never be re-registered and
/// silently repurposed within its stated life. Returns whether a row matched.
///
/// What the link held goes at once. A file's `content` is the id its bytes are found
/// by, so that stays for `files::sweep`, which deletes them and then it.
///
/// A NULL stored hash never matches (`NULL = ?` is never true), so a tokenless
/// link cannot be withdrawn — fail closed. `name` matches case-insensitively
/// (the column is NOCASE); the hash compares byte for byte. The comparison
/// need not be constant-time: at most it leaks the stored hash, and a hash
/// does not help find a token that produces it.
pub async fn delete_link(pool: &SqlitePool, name: &str, token: &str) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE links SET withdrawn = 1, content = CASE kind WHEN 'file' THEN content ELSE '' END \
             WHERE name = ? AND creator_token_hash = ?",
    )
    .bind(name)
    .bind(token_hash(token))
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Whether `token` is the creator token of the link named `name`. Reads
/// nothing else and spends nothing; the same NULL and comparison notes as
/// [`delete_link`] apply.
pub async fn is_creator(pool: &SqlitePool, name: &str, token: &str) -> Result<bool, sqlx::Error> {
    let found: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM links WHERE name = ? AND creator_token_hash = ?")
            .bind(name)
            .bind(token_hash(token))
            .fetch_optional(pool)
            .await?;
    Ok(found.is_some())
}

/// Delete every expired row, freeing those names for reuse. Returns the count.
///
/// A file link's row waits until its file is deleted (`files::sweep`, which runs
/// first), so a file that could not be deleted is never forgotten.
pub async fn reap_expired(pool: &SqlitePool) -> Result<u64, sqlx::Error> {
    let result = sqlx::query(
        "DELETE FROM links WHERE expires_at <= datetime('now') \
         AND NOT (kind = 'file' AND content != '')",
    )
    .execute(pool)
    .await?;
    let reaped = result.rows_affected();
    if reaped > 0 {
        bump_by(pool, Stat::Expired, reaped as i64).await;
    }
    Ok(reaped)
}

// --------------------------------------------------------------------------
// Files (the bytes are `files.rs`'s; these are what the rows say of them)
// --------------------------------------------------------------------------

/// Read a one-time file link whose use is spent, while its file is still there
/// for the browser that spent it. The caller has checked that browser's token.
pub async fn get_revealed_file(
    pool: &SqlitePool,
    name: &str,
) -> Result<Option<LinkDetail>, sqlx::Error> {
    let sql = concat!(
        "SELECT ",
        link_columns!(),
        " FROM links WHERE name = ? AND kind = 'file' AND content != '' AND withdrawn = 0 \
         AND expires_at > datetime('now') AND file_until > datetime('now')"
    );
    sqlx::query_as::<_, LinkDetail>(sql)
        .bind(name)
        .fetch_optional(pool)
        .await
}

/// The ids of files whose links are over: expired, withdrawn, or revealed and
/// past their time.
pub async fn files_over(pool: &SqlitePool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT content FROM links WHERE kind = 'file' AND content != '' \
         AND (withdrawn = 1 OR expires_at <= datetime('now') OR file_until <= datetime('now'))",
    )
    .fetch_all(pool)
    .await
}

/// The file is deleted: the row forgets its id, its name, its caption, its place,
/// its keywords and its checksum. What is left is the
/// tombstone.
pub async fn forget_file(pool: &SqlitePool, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE links SET content = '', file_name = NULL, file_caption = NULL, \
         file_location = NULL, file_sha256 = NULL, file_keywords = NULL WHERE kind = 'file' AND content = ?",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// The ids of every file a link still holds.
pub async fn files_known(
    pool: &SqlitePool,
) -> Result<std::collections::HashSet<String>, sqlx::Error> {
    let ids: Vec<String> =
        sqlx::query_scalar("SELECT content FROM links WHERE kind = 'file' AND content != ''")
            .fetch_all(pool)
            .await?;
    Ok(ids.into_iter().collect())
}

/// The bytes one link holds: of its file, or announced for it.
macro_rules! bytes_held {
    () => {
        "(CASE WHEN content != '' THEN \
             file_size + COALESCE(copy_size, 0) + COALESCE(view_size, 0) \
          WHEN withdrawn = 0 THEN COALESCE(arriving_size, 0) ELSE 0 END)"
    };
}

/// The bytes links hold.
pub struct Held {
    /// Of files kept now, and of what is beside them.
    pub kept: u64,
    /// Announced for files that are still on their way.
    pub announced: u64,
    /// Both, for files from anyone.
    pub from_anyone: u64,
}

impl Held {
    pub fn all(&self) -> u64 {
        self.kept + self.announced
    }
}

pub async fn files_held(pool: &SqlitePool) -> Result<Held, sqlx::Error> {
    let (kept, announced, from_anyone): (i64, i64, i64) = sqlx::query_as(concat!(
        "SELECT COALESCE(SUM(CASE WHEN content != '' THEN \
             file_size + COALESCE(copy_size, 0) + COALESCE(view_size, 0) END), 0), \
             COALESCE(SUM(CASE WHEN withdrawn = 0 THEN arriving_size END), 0), \
             COALESCE(SUM(CASE WHEN from_anyone THEN ",
        bytes_held!(),
        " END), 0) FROM links WHERE kind = 'file'"
    ))
    .fetch_one(pool)
    .await?;
    Ok(Held {
        kept: kept.max(0) as u64,
        announced: announced.max(0) as u64,
        from_anyone: from_anyone.max(0) as u64,
    })
}

/// The bytes of files from anyone that the links `names` hold.
pub async fn files_held_by(pool: &SqlitePool, names: &[String]) -> Result<u64, sqlx::Error> {
    let mut all = 0;
    for name in names {
        let held: Option<i64> = sqlx::query_scalar(concat!(
            "SELECT ",
            bytes_held!(),
            " FROM links WHERE name = ? AND kind = 'file' AND from_anyone"
        ))
        .bind(name)
        .fetch_optional(pool)
        .await?;
        all += held.unwrap_or(0).max(0) as u64;
    }
    Ok(all)
}

/// How long a link waits for a file that is not coming, in minutes. Long enough to
/// try again after the connection broke.
pub const WAIT_MINUTES: i64 = 3;

/// The bytes announced for the link `name`, when it still waits for its file and
/// `token` is its creator's.
pub async fn awaited(
    pool: &SqlitePool,
    name: &str,
    token: &str,
) -> Result<Option<(String, u64)>, sqlx::Error> {
    let found: Option<(String, i64)> = sqlx::query_as(concat!(
        "SELECT name, arriving_size FROM links WHERE name = ? AND creator_token_hash = ? \
         AND arriving_until IS NOT NULL AND ",
        live_predicate!()
    ))
    .bind(name)
    .bind(token_hash(token))
    .fetch_optional(pool)
    .await?;
    Ok(found.map(|(name, size)| (name, size.max(0) as u64)))
}

/// Links whose wait is over, whether or not their file is still coming.
pub async fn overdue(pool: &SqlitePool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT name FROM links WHERE arriving_until <= datetime('now') AND withdrawn = 0",
    )
    .fetch_all(pool)
    .await
}

/// Puts off the end of a link's wait.
pub async fn wait_on(pool: &SqlitePool, name: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE links SET arriving_until = datetime('now', '+' || ? || ' minutes') \
         WHERE name = ? AND arriving_until IS NOT NULL",
    )
    .bind(WAIT_MINUTES)
    .bind(name)
    .execute(pool)
    .await?;
    Ok(())
}

/// Withdraws every link whose wait is over, and forgets what those and the ones
/// their creator took back said of the file. Returns their names.
pub async fn give_up(pool: &SqlitePool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "UPDATE links SET withdrawn = 1, file_name = NULL, arriving_until = NULL, \
             arriving_size = NULL \
         WHERE arriving_until IS NOT NULL AND (withdrawn = 1 \
             OR arriving_until <= datetime('now') OR expires_at <= datetime('now')) \
         RETURNING name",
    )
    .fetch_all(pool)
    .await
}

/// Gives a link the file it waited for, whose id is `id`. `false` when it no longer
/// waits: taken back, given up on, or expired.
pub async fn arrived(
    pool: &SqlitePool,
    name: &str,
    id: &str,
    shown: Option<&str>,
    f: &NewFile<'_>,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query(
        "UPDATE links SET content = ?, content_type = ?, file_name = ?, file_size = ?, \
             file_width = ?, file_height = ?, clean_type = ?, copy_type = ?, copy_size = ?, \
             file_caption = ?, file_location = ?, file_holds = ?, file_state = ?, \
             file_sha256 = ?, view_type = ?, view_size = ?, file_keywords = ?, file_chosen = ?, \
             arriving_until = NULL, arriving_size = NULL \
         WHERE name = ? AND arriving_until IS NOT NULL AND withdrawn = 0 \
             AND expires_at > datetime('now')",
    )
    .bind(id)
    .bind(shown)
    .bind(f.name)
    .bind(f.size as i64)
    .bind(f.pixels.map(|(w, _)| w))
    .bind(f.pixels.map(|(_, h)| h))
    .bind(f.clean_type)
    .bind(f.copy.map(|(t, _)| t))
    .bind(f.copy.map(|(_, n)| n as i64))
    .bind(f.caption)
    .bind(f.location.as_deref())
    .bind(f.holds)
    .bind(f.state)
    .bind(f.sha256)
    .bind(f.view.map(|(t, _)| t))
    .bind(f.view.map(|(_, n)| n as i64))
    .bind(f.keywords)
    .bind(f.chosen)
    .bind(name)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

// --------------------------------------------------------------------------
// Invites and passes (see `invites.rs`)
// --------------------------------------------------------------------------

/// An invite as the operator's list shows it.
#[derive(sqlx::FromRow)]
pub struct Invite {
    pub id: i64,
    pub label: String,
    pub accept_by: String,
    pub access_seconds: i64,
    pub devices: i64,
    pub accepted: i64,
    /// Whether it can still be accepted.
    pub open: bool,
    /// Browsers that hold a pass from it now, and when the last of those ends.
    pub passes: i64,
    pub passes_until: Option<String>,
    /// Its files kept now.
    pub files: i64,
}

macro_rules! invite_open {
    () => {
        "accepted < devices AND accept_by > datetime('now')"
    };
}

pub async fn insert_invite(
    pool: &SqlitePool,
    label: &str,
    token: &str,
    open_seconds: i64,
    access_seconds: i64,
    devices: i64,
) -> Result<(i64, String), sqlx::Error> {
    sqlx::query_as(
        "INSERT INTO invites (label, token_hash, accept_by, access_seconds, devices) \
         VALUES (?, ?, datetime('now', '+' || ? || ' seconds'), ?, ?) RETURNING id, accept_by",
    )
    .bind(label)
    .bind(token_hash(token))
    .bind(open_seconds)
    .bind(access_seconds)
    .bind(devices)
    .fetch_one(pool)
    .await
}

/// What an invite that can still be accepted gives, in seconds of access. Reading
/// it accepts nothing.
pub async fn open_invite(pool: &SqlitePool, token: &str) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar(concat!(
        "SELECT access_seconds FROM invites WHERE token_hash = ? AND ",
        invite_open!()
    ))
    .bind(token_hash(token))
    .fetch_optional(pool)
    .await
}

/// Accept an invite for one browser, storing its new pass. The count moves in the
/// same statement that checks it, so two browsers cannot take the last place.
/// Returns how long the pass lasts, in seconds, or `None` when the invite is over.
pub async fn accept_invite(
    pool: &SqlitePool,
    token: &str,
    pass: &str,
) -> Result<Option<i64>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let invite: Option<(i64, i64)> = sqlx::query_as(concat!(
        "UPDATE invites SET accepted = accepted + 1 WHERE token_hash = ? AND ",
        invite_open!(),
        " RETURNING id, access_seconds"
    ))
    .bind(token_hash(token))
    .fetch_optional(&mut *tx)
    .await?;
    let Some((id, seconds)) = invite else {
        return Ok(None);
    };
    sqlx::query(
        "INSERT INTO passes (invite_id, token_hash, expires_at) \
         VALUES (?, ?, datetime('now', '+' || ? || ' seconds'))",
    )
    .bind(id)
    .bind(token_hash(pass))
    .bind(seconds)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(seconds))
}

/// The invite a pass came from and when the pass ends, while it lasts.
pub async fn pass(pool: &SqlitePool, token: &str) -> Result<Option<(i64, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT invite_id, expires_at FROM passes \
         WHERE token_hash = ? AND expires_at > datetime('now')",
    )
    .bind(token_hash(token))
    .fetch_optional(pool)
    .await
}

/// Give up a pass.
pub async fn delete_pass(pool: &SqlitePool, token: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM passes WHERE token_hash = ?")
        .bind(token_hash(token))
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn list_invites(pool: &SqlitePool) -> Result<Vec<Invite>, sqlx::Error> {
    sqlx::query_as(concat!(
        "SELECT id, label, accept_by, access_seconds, devices, accepted, ",
        invite_open!(),
        " AS open, \
         (SELECT COUNT(*) FROM passes p WHERE p.invite_id = invites.id \
              AND p.expires_at > datetime('now')) AS passes, \
         (SELECT MAX(expires_at) FROM passes p WHERE p.invite_id = invites.id) AS passes_until, \
         (SELECT COUNT(*) FROM links l WHERE l.kind = 'file' AND l.content != '' \
              AND l.withdrawn = 0 AND l.invite_id = invites.id) AS files \
         FROM invites ORDER BY id"
    ))
    .fetch_all(pool)
    .await
}

/// End an invite and every pass it gave. With `files`, the files shared with it
/// are withdrawn too; the server deletes them on its next sweep. Returns the
/// invite's label and how many files were withdrawn, or `None` for no such
/// invite.
pub async fn revoke_invite(
    pool: &SqlitePool,
    id: i64,
    files: bool,
) -> Result<Option<(String, u64)>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    // Its passes go with it (ON DELETE CASCADE).
    let label: Option<String> =
        sqlx::query_scalar("DELETE FROM invites WHERE id = ? RETURNING label")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(label) = label else {
        return Ok(None);
    };
    let mut withdrawn = 0;
    if files {
        withdrawn = sqlx::query(
            "UPDATE links SET withdrawn = 1 WHERE kind = 'file' AND withdrawn = 0 AND invite_id = ?",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    }
    tx.commit().await?;
    Ok(Some((label, withdrawn)))
}

/// Forget passes that ended, and invites nobody can accept, nobody holds a pass
/// from, and no file remains of.
pub async fn reap_invites(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM passes WHERE expires_at <= datetime('now')")
        .execute(pool)
        .await?;
    sqlx::query(concat!(
        "DELETE FROM invites WHERE NOT (",
        invite_open!(),
        ") AND NOT EXISTS (SELECT 1 FROM passes p WHERE p.invite_id = invites.id) \
         AND NOT EXISTS (SELECT 1 FROM links l WHERE l.invite_id = invites.id)"
    ))
    .execute(pool)
    .await?;
    Ok(())
}

// --------------------------------------------------------------------------
// Anonymous counters (see migrations/0005_stats.sql)
// --------------------------------------------------------------------------

/// A counted event. Every variant is a plain tally on a UTC day — there is no
/// per-event row, and nothing here can be traced to a person or a link. Adding a
/// variant is cheap; adding anything that identifies a visitor is not on the
/// table, since the site's "no tracking" claim has to stay literally true.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Stat {
    CreatedPublic,
    CreatedSecret,
    CreatedOnce,
    CreatedRedirect,
    CreatedText,
    CreatedFile,
    /// A link actually resolved (a use spent), not a preview or a card fetch.
    Opened,
    /// An interstitial was rendered for a live link (`GET /:name`). This is
    /// where the old per-link `hits` counting went: it answers "how much is the
    /// preview page seen" without a per-link column, so there is no dedup
    /// question to answer and nothing about one link to leak.
    Previewed,
    /// A one-time link's use was spent to look at it (`POST /:name/reveal`).
    /// Counted next to `Previewed` so the pair reads as a funnel; `Opened`
    /// still counts the same event as the use it spent.
    Revealed,
    /// Reaped by the sweeper after its lifetime ran out.
    Expired,
}

impl Stat {
    /// The stored `metric` key. Stable — these strings are the table's contents.
    pub fn key(self) -> &'static str {
        match self {
            Stat::CreatedPublic => "created_public",
            Stat::CreatedSecret => "created_secret",
            Stat::CreatedOnce => "created_once",
            Stat::CreatedRedirect => "created_redirect",
            Stat::CreatedText => "created_text",
            Stat::CreatedFile => "created_file",
            Stat::Opened => "opened",
            Stat::Previewed => "previewed",
            Stat::Revealed => "revealed",
            Stat::Expired => "expired",
        }
    }
}

/// Add `n` to today's tally for `stat`.
///
/// Deliberately infallible from the caller's side: a counter is never worth
/// failing a request over, so a broken write is logged and dropped. The tally
/// undercounts; the link is still created or resolved.
pub async fn bump_by(pool: &SqlitePool, stat: Stat, n: i64) {
    let result = sqlx::query(
        "INSERT INTO stats (day, metric, count) VALUES (date('now'), ?, ?) \
         ON CONFLICT(day, metric) DO UPDATE SET count = count + excluded.count",
    )
    .bind(stat.key())
    .bind(n)
    .execute(pool)
    .await;
    if let Err(e) = result {
        tracing::warn!(metric = stat.key(), error = %e, "stats counter not recorded");
    }
}

/// Add one to today's tally for `stat`.
pub async fn bump(pool: &SqlitePool, stat: Stat) {
    bump_by(pool, stat, 1).await;
}

/// Every metric's all-time total, as `(metric, count)`.
pub async fn stat_totals(pool: &SqlitePool) -> Result<Vec<(String, i64)>, sqlx::Error> {
    sqlx::query_as("SELECT metric, SUM(count) FROM stats GROUP BY metric")
        .fetch_all(pool)
        .await
}

/// The last `days` UTC days of tallies (today included), as `(day, metric,
/// count)`, oldest first.
pub async fn stat_recent(
    pool: &SqlitePool,
    days: i64,
) -> Result<Vec<(String, String, i64)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT day, metric, count FROM stats \
         WHERE day >= date('now', '-' || ? || ' days') \
         ORDER BY day ASC",
    )
    .bind(days - 1)
    .fetch_all(pool)
    .await
}

/// How many links are resolvable right now. A live count, not a tally — it falls
/// as links expire, which is rather the point of the site.
pub async fn live_count(pool: &SqlitePool) -> Result<i64, sqlx::Error> {
    let sql = concat!("SELECT COUNT(*) FROM links WHERE ", live_predicate!());
    sqlx::query_scalar(sql).fetch_one(pool).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    /// A fresh, isolated on-disk database (in-memory would give each pooled
    /// connection its own empty DB).
    async fn test_pool() -> SqlitePool {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("yuiolink-db-{}-{n}.db", std::process::id()));
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
        connect(path.to_str().unwrap())
            .await
            .expect("connect test db")
    }

    fn redirect(content: &str, max_uses: Option<i64>) -> NewLink<'_> {
        NewLink {
            kind: "redirect",
            content,
            content_type: None,
            ttl_seconds: 3600,
            max_uses,
            secret: false,
            creator_token: Some("tok"),
            file: None,
            awaits: None,
        }
    }

    /// Force a link's expiry into the past, simulating the clock running out.
    async fn expire_now(pool: &SqlitePool, name: &str) {
        sqlx::query("UPDATE links SET expires_at = datetime('now', '-1 hour') WHERE name = ?")
            .bind(name)
            .execute(pool)
            .await
            .unwrap();
    }

    /// A visitor whose use is spent must get the content, however busy the
    /// database is just then.
    #[tokio::test]
    async fn a_reveal_waits_for_another_writer() {
        let pool = test_pool().await;
        let l = insert_link(
            &pool,
            redirect("https://a.example", Some(1)),
            &EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();
        let mut other = pool.begin().await.unwrap();
        sqlx::query("UPDATE links SET uses = 1 WHERE name = ?")
            .bind(&l.name)
            .execute(&mut *other)
            .await
            .unwrap();
        let hold = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            other.commit().await.unwrap();
        };
        let (revealed, ()) = tokio::join!(reveal_and_redact(&pool, &l.name), hold);
        assert_eq!(revealed.unwrap().unwrap().content, "https://a.example");
    }

    #[tokio::test]
    async fn preview_reads_without_consuming() {
        let pool = test_pool().await;
        let l = insert_link(
            &pool,
            redirect("https://example.com", None),
            &EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();
        // Reading twice must not move the use counter.
        assert!(get_link_live(&pool, &l.name).await.unwrap().is_some());
        let d = get_link_live(&pool, &l.name).await.unwrap().unwrap();
        assert_eq!(d.uses, 0);
    }

    #[tokio::test]
    async fn one_time_consume_then_tombstone() {
        let pool = test_pool().await;
        let l = insert_link(
            &pool,
            redirect("https://example.com", Some(1)),
            &EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();

        // First consume succeeds and spends the use.
        let d = consume_link(&pool, &l.name).await.unwrap().unwrap();
        assert_eq!(d.uses, 1);

        // Now exhausted: not live, but still a reserved tombstone (410, not 404).
        assert!(get_link_live(&pool, &l.name).await.unwrap().is_none());
        assert!(get_link_any(&pool, &l.name).await.unwrap().is_some());
        // A second consume cannot resolve it.
        assert!(consume_link(&pool, &l.name).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn withdraw_tombstones_keeps_name_reserved() {
        let pool = test_pool().await;
        let l = insert_link(
            &pool,
            redirect("https://example.com", None),
            &EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();

        // Wrong token does nothing (fail closed).
        assert!(!delete_link(&pool, &l.name, "nope").await.unwrap());
        assert!(get_link_live(&pool, &l.name).await.unwrap().is_some());

        // Correct token withdraws: stops resolving but keeps the row (tombstone).
        assert!(delete_link(&pool, &l.name, "tok").await.unwrap());
        // What it held goes with it, and only its name stays.
        let left = get_link_any(&pool, &l.name).await.unwrap().unwrap();
        assert_eq!(left.content, "");
        assert!(get_link_live(&pool, &l.name).await.unwrap().is_none());
        assert!(get_link_any(&pool, &l.name).await.unwrap().is_some());
        // A withdrawn link cannot be consumed.
        assert!(consume_link(&pool, &l.name).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn expired_is_gone_to_both_readers_and_reaps() {
        let pool = test_pool().await;
        let l = insert_link(
            &pool,
            redirect("https://example.com", None),
            &EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();
        expire_now(&pool, &l.name).await;

        // Expired reads as missing everywhere (the 404, not the 410, case).
        assert!(get_link_live(&pool, &l.name).await.unwrap().is_none());
        assert!(get_link_any(&pool, &l.name).await.unwrap().is_none());

        // The reaper frees the name (the only path that recycles it).
        assert_eq!(reap_expired(&pool).await.unwrap(), 1);
        assert_eq!(reap_expired(&pool).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn secret_unlimited_link_gets_a_long_name() {
        let pool = test_pool().await;
        // A public unlimited link is one lowercase word (no case boundary).
        let public = insert_link(
            &pool,
            redirect("https://example.com/a", None),
            &EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();
        assert!(
            !public.name.chars().any(|c| c.is_ascii_uppercase()),
            "{}",
            public.name
        );
        // A secret unlimited link is four words, so alternating-case adds uppercase.
        let mut nl = redirect("https://example.com/b", None);
        nl.secret = true;
        let secret = insert_link(&pool, nl, &EMPTY_OCCUPANCY).await.unwrap();
        assert!(
            secret.name.chars().any(|c| c.is_ascii_uppercase()),
            "{}",
            secret.name
        );
    }

    #[tokio::test]
    async fn public_name_lengthens_when_the_short_tier_is_crowded() {
        let pool = test_pool().await;
        // Pretend the 1-word tier is ~50% full. A 7-day public link (40% ceiling)
        // must yield to two words; the recorded `words` reflects the real name.
        let cap1 = yuiolink_core::WORD_COUNT as u64;
        let crowded: Occupancy = [cap1 / 2, 0, 0, 0];
        let mut nl = redirect("https://example.com", None);
        nl.ttl_seconds = 604800; // 7 days
        let l = insert_link(&pool, nl, &crowded).await.unwrap();
        assert_eq!(l.words, 2, "name was {}", l.name);
        assert!(l.name.chars().any(|c| c.is_ascii_uppercase()), "{}", l.name);
    }

    #[tokio::test]
    async fn creator_token_is_stored_only_as_its_hash() {
        let pool = test_pool().await;
        let l = insert_link(
            &pool,
            redirect("https://example.com", None),
            &EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();
        let hash: Vec<u8> =
            sqlx::query_scalar("SELECT creator_token_hash FROM links WHERE name = ?")
                .bind(&l.name)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(hash, token_hash("tok"));
        assert!(is_creator(&pool, &l.name, "tok").await.unwrap());
        assert!(!is_creator(&pool, &l.name, "wrong").await.unwrap());
    }
}
