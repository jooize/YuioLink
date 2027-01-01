//! Route handlers, shared state, and embedded static assets.
//!
//! Three surfaces share one creation path ([`create_link`]):
//! - No-JS browser form: `POST /` -> a server-rendered result page.
//! - Terminal convenience: `POST /create` -> the short URL as text/JSON.
//! - Canonical REST API under `/api/v0`: versioned JSON, `201 + Location`,
//!   same-origin (no open CORS).
//!
//! Resolution is the always-preview model: `GET /:name` renders an interstitial
//! (or, for unlimited text, the text) and spends no use; consuming is a separate
//! POST that 303-redirects (Post/Redirect/Get), so unfurl crawlers cannot burn a
//! link.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use axum::extract::{Form, FromRequest, Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

use yuiolink_core::{
    ContentType, DEFAULT_ALLOWED_SCHEMES, Kind, detect_kind, has_scheme, validate_redirect,
};

use crate::access::{MayUpload, Networks, Uploader};
use crate::config::{DEFAULT_TTL_SECS, MIN_TTL_SECS};
use crate::db::{self, LinkDetail, NewLink};
use crate::ratelimit::RateLimiter;
use crate::uploads::{self, FileInfo};
use crate::views::{self, Interstitial, RevealedTarget, RevealedView, Target};
use crate::{again, card, error::AppError, files, invites, token, urlview};

/// Cap on stored content (~64 KB) — enough for a long URL or a Text snippet,
/// small enough to keep a single ephemeral row cheap.
const MAX_CONTENT_BYTES: usize = 64 * 1024;

#[derive(Clone)]
pub struct AppState {
    pub pool: SqlitePool,
    pub base_url: Arc<str>,
    pub max_ttl_secs: i64,
    /// Secret keying the HMAC reveal tokens (see [`crate::token`]).
    pub secret: Arc<[u8]>,
    /// Live name count per word-tier (1..=4 words), refreshed by the reaper. The
    /// create path reads it to choose the shortest available public name.
    pub occupancy: Arc<[AtomicU64; 4]>,
    /// Create-path rate limiter (per client IP). Creation only — resolution is
    /// never limited (see [`crate::ratelimit`]).
    pub limiter: Arc<RateLimiter>,
    /// The networks that may share files, and the proxies that say who is asking
    /// (see [`crate::access`]).
    pub networks: Arc<Networks>,
    /// Where shared files are kept (see [`crate::files`]).
    pub files: files::Store,
    /// The keys of one-time links that a reload shows again (see [`crate::again`]).
    pub again: again::Keys,
}

/// The message every over-limit create surface answers 429 with.
pub const RATE_LIMIT_MSG: &str = "You are creating links too quickly. Wait a moment and try again.";

/// Key a client for rate limiting. Behind the reverse proxy every TCP peer is
/// localhost, so the client is the *last* `X-Forwarded-For` entry — the one our
/// own proxy appended (earlier entries are attacker-controllable). No header
/// (tests, direct local hits) falls back to one shared bucket — fail closed.
pub fn client_key(headers: &HeaderMap) -> String {
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit(',').next())
        .map(|ip| ip.trim().to_string())
        .unwrap_or_default()
}

/// A point-in-time copy of the per-tier occupancy for one create.
pub fn occupancy_snapshot(occ: &[AtomicU64; 4]) -> db::Occupancy {
    std::array::from_fn(|i| occ[i].load(Ordering::Relaxed))
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Build the application router (without the trace layer, which `main` adds). The
/// always-preview model: `GET /:name` previews (no use spent); the POST endpoints
/// consume and 303 (Post/Redirect/Get).
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index).post(form_create))
        .route("/healthz", get(healthz))
        .route("/static/app.css", get(app_css))
        .route("/static/app.js", get(app_js))
        .route("/static/text.js", get(text_js))
        .route("/static/preview.js", get(preview_js))
        .route("/static/photo.js", get(photo_js))
        .route("/static/arriving.js", get(arriving_js))
        .route("/static/again.js", get(again_js))
        .route("/static/variations.json", get(variations_json))
        .route("/static/joining.json", get(joining_json))
        .route("/static/details.json", get(details_json))
        .route("/wordlist.txt", get(wordlist_txt))
        .route("/robots.txt", get(robots_txt))
        // Any bare segment added here shadows `/{name}` and must also go in
        // `yuiolink_core::RESERVED_NAMES`, or a link issued under that word is
        // unreachable for its whole life (a GET lands on this route, not the link).
        .route("/help", get(help))
        .route("/demo", get(demo))
        .route("/demo/text", get(demo_text))
        .route("/demo/redirect", get(demo_redirect))
        .route("/colophon", get(colophon))
        .route("/legal", get(legal))
        .route("/license", get(license))
        .route("/license.txt", get(license_txt))
        .route("/legal/{version}", get(legal_version))
        .route("/stats", get(stats))
        .route("/invite", get(invites::status))
        .route("/invite/leave", post(invites::leave))
        .route("/invite/{token}", get(invites::show).post(invites::accept))
        .nest("/api/v0", api_routes())
        .route("/create", post(create_plain))
        .route("/{name}", get(resolve))
        // No `/{name}/go`: following an unlimited redirect is a plain `<a href>`
        // on the preview page. It was a POST that 303'd, which CSP
        // `form-action 'self'` blocks at the redirect hop in Chrome and Safari.
        .route("/{name}/reveal", post(reveal))
        .route("/{name}/again", post(show_again))
        .route("/{name}/forget", post(forget))
        .route("/{name}/progress", get(uploads::progress))
        .route("/{name}/{address}", get(uploads::serve))
        .route("/{name}/card.png", get(card_image))
        .route("/{name}/qr.svg", get(qr_image))
        .fallback(not_found_fallback)
        // Inside the router, not around it: every response the site can produce —
        // pages, assets, API JSON, errors — leaves through here with the same
        // headers, and the tests below exercise the real thing.
        .layer(axum::middleware::from_fn(crate::security::headers))
        .with_state(state)
}

/// The REST API. Same-origin only (no CORS): the page's own JS calls it, and the
/// "host your own browser frontend against yuio.link" rationale for open CORS was
/// dropped along with client-side encryption.
fn api_routes() -> Router<AppState> {
    Router::new()
        .route("/links", post(api_create_link))
        .route("/links/{name}", get(api_get_link).delete(api_delete_link))
        .route("/files", post(uploads::api_create_file))
        .route("/files/{name}", put(uploads::api_put_file))
        .route("/uploads", post(uploads::api_announce))
        .route("/openapi.yaml", get(openapi_yaml))
}

async fn not_found_fallback() -> AppError {
    AppError::NotFound
}

/// `GET /healthz` — deploy/update health probe. Touches the database so a failed
/// migration or unreadable file reads as unhealthy, not merely "process is up".
async fn healthz(State(state): State<AppState>) -> Response {
    match sqlx::query_scalar::<_, i64>("SELECT 1")
        .fetch_one(&state.pool)
        .await
    {
        Ok(_) => (StatusCode::OK, "ok\n").into_response(),
        Err(e) => AppError::internal(e).into_response(),
    }
}

// --------------------------------------------------------------------------
// Shared creation logic
// --------------------------------------------------------------------------

/// One thing wrong with one field of a create request. `field` names the JSON
/// field of the canonical API (`content`, `kind`, `ttl_seconds`, `max_uses`);
/// the other surfaces just show the messages. Borrowed for the fields the server
/// knows by name, owned for the ones a caller invents.
#[derive(Serialize)]
pub struct FieldError {
    pub field: Cow<'static, str>,
    pub message: String,
}

impl FieldError {
    /// A field the API does not know. The message names it too: the `error`
    /// summary is these joined, and "not a field" twice over says nothing.
    pub fn unknown(name: String) -> Self {
        Self {
            message: format!("`{name}` is not a field of the create API."),
            field: Cow::Owned(name),
        }
    }
}

/// Join the messages of a batch of field errors into one human line/paragraph.
fn join_messages(errors: &[FieldError], sep: &str) -> String {
    errors
        .iter()
        .map(|e| e.message.as_str())
        .collect::<Vec<_>>()
        .join(sep)
}

/// Why a create attempt failed: client mistakes (400, all of them at once) or
/// our fault (500).
pub enum CreateError {
    BadRequest(Vec<FieldError>),
    Internal,
}

/// Validate the inputs and insert a link, shared by every creation surface.
///
/// Validation does not fail fast: every field is checked and all the errors come
/// back together, so a caller fixes one round-trip, not one mistake per round-trip.
/// `ttl_seconds` and `max_uses` arrive as `Result`s so a surface's own parse
/// failure ("2x" is not a duration) joins the same batch as the field checks.
///
/// `kind_choice` is the caller's explicit kind (`redirect`/`text`), or `auto`/
/// `None` to detect it. Trimming follows the rule "trim only a bare URL" — text
/// is stored verbatim (newlines and all); only a redirect target is trimmed and
/// normalized.
async fn create_link(
    state: &AppState,
    kind_choice: Option<&str>,
    raw_content: &str,
    ttl_seconds: Result<i64, String>,
    max_uses: Result<Option<i64>, String>,
    secret: bool,
    creator_token: Option<&str>,
) -> Result<Created, CreateError> {
    let checked = check_link(state, kind_choice, raw_content, ttl_seconds, max_uses)?;
    store_link(state, checked, secret, creator_token).await
}

/// A create request that passed every check, ready to store.
struct Checked {
    kind: Kind,
    content: String,
    content_type: Option<&'static str>,
    ttl_seconds: i64,
    max_uses: Option<i64>,
}

/// The checks half of [`create_link`], for a surface that has a question
/// to ask between checking and storing (the no-JS form's hidden-character
/// step).
/// The kind a create asked for: the one named, else what the content looks
/// like (an unknown name too, which [`check_link`] reports).
fn chosen_kind(kind_choice: Option<&str>, content: &str) -> Kind {
    match kind_choice {
        Some("redirect") => Kind::Redirect,
        Some("text") => Kind::Text,
        _ => detect_kind(content),
    }
}

fn check_link(
    state: &AppState,
    kind_choice: Option<&str>,
    raw_content: &str,
    ttl_seconds: Result<i64, String>,
    max_uses: Result<Option<i64>, String>,
) -> Result<Checked, CreateError> {
    let mut errors: Vec<FieldError> = Vec::new();
    let mut fail = |field: &'static str, message: String| {
        errors.push(FieldError {
            field: Cow::Borrowed(field),
            message,
        });
    };

    // An unknown kind is its own error; detection still classifies the content so
    // the remaining checks run against something sensible.
    if !matches!(kind_choice, None | Some("" | "auto" | "redirect" | "text")) {
        fail("kind", "That is not a link type we recognize.".into());
    }
    let kind = chosen_kind(kind_choice, raw_content);

    // Content: empty, else (for redirects) trimmed + normalized + scheme-checked —
    // text is kept exactly as typed (newlines and all) — then the size cap. For a
    // redirect the canonical (ASCII / IDNA-encoded) form is stored so it is a
    // valid `Location` header value when the link resolves.
    let mut validated: Option<(String, Option<&str>)> = None;
    if raw_content.trim().is_empty() {
        fail(
            "content",
            "Enter a link to redirect, or some text to share.".into(),
        );
    } else {
        match kind {
            Kind::Redirect => {
                let normalized = normalize_target(raw_content.trim());
                match validate_redirect(&normalized, DEFAULT_ALLOWED_SCHEMES) {
                    Ok(canonical) => validated = Some((canonical, None)),
                    Err(e) => fail("content", e.to_string()),
                }
            }
            Kind::Text => {
                validated = Some((
                    raw_content.to_string(),
                    Some(ContentType::PlainText.as_str()),
                ));
            }
        }
    }
    if validated
        .as_ref()
        .is_some_and(|(c, _)| c.len() > MAX_CONTENT_BYTES)
    {
        validated = None;
        fail(
            "content",
            "That is too large to share (the limit is 64 KB).".into(),
        );
    }

    check_terms(state, &ttl_seconds, &max_uses, &mut errors);

    if !errors.is_empty() {
        return Err(CreateError::BadRequest(errors));
    }
    // No errors, so every piece validated: safe to unwrap the collected parts.
    let (content, content_type) = validated.expect("validated content");
    Ok(Checked {
        kind,
        content,
        content_type,
        ttl_seconds: ttl_seconds.expect("validated ttl"),
        max_uses: max_uses.expect("validated max_uses"),
    })
}

/// The checks every kind of link shares: how long it lasts and how often it opens.
pub fn check_terms(
    state: &AppState,
    ttl_seconds: &Result<i64, String>,
    max_uses: &Result<Option<i64>, String>,
    errors: &mut Vec<FieldError>,
) {
    let mut fail = |field: &'static str, message: String| {
        errors.push(FieldError {
            field: Cow::Borrowed(field),
            message,
        });
    };
    if let Err(msg) = ttl_seconds
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|&t| check_ttl(t, state.max_ttl_secs))
    {
        fail("ttl_seconds", msg);
    }

    // A link is either unlimited (no limit) or single-use. Storage keeps a general
    // remaining-uses counter, but creation only ever sets one view, so reject any
    // other count rather than silently coercing it (which would surprise a caller
    // who asked for, say, five and got a link that dies after one).
    match max_uses {
        Ok(Some(n)) if *n != 1 => fail(
            "max_uses",
            "A link is either unlimited or single-use: set the view limit to 1, or leave it off."
                .into(),
        ),
        Ok(_) => {}
        Err(msg) => fail("max_uses", msg.clone()),
    }
}

/// The storing half of [`create_link`].
async fn store_link(
    state: &AppState,
    checked: Checked,
    secret: bool,
    creator_token: Option<&str>,
) -> Result<Created, CreateError> {
    let Checked {
        kind,
        content,
        content_type,
        ttl_seconds,
        max_uses,
    } = checked;
    let occupancy = occupancy_snapshot(&state.occupancy);
    db::insert_link(
        &state.pool,
        NewLink {
            kind: kind.as_str(),
            content: &content,
            content_type,
            ttl_seconds,
            max_uses,
            secret,
            creator_token,
            file: None,
            awaits: None,
        },
        &occupancy,
    )
    .await
    .map(|link| Created {
        link,
        kind,
        content,
    })
    .map_err(|e| {
        tracing::error!(error = %e, "failed to insert link");
        CreateError::Internal
    })
}

/// What a history row draws for a link just stored: the display tree and, for
/// Text with hidden characters, the cast entries its marks open. Text with
/// nothing to mark gets neither, and its row draws the text plainly.
fn display_of(created: &Created) -> RowDisplay {
    row_display(created.kind, &created.content, false)
}

/// A link's contents as a history row draws them. `whole` keeps all of a
/// Text link, for a row opened to its full contents; otherwise it is cut to
/// the row's opening.
fn row_display(kind: Kind, content: &str, whole: bool) -> RowDisplay {
    match kind {
        Kind::Redirect => RowDisplay {
            display: Some(views::url_display(content)),
            cast: None,
        },
        Kind::Text => views::text_display(content, whole)
            .map(|(display, cast)| RowDisplay {
                display: Some(display),
                cast: Some(cast),
            })
            .unwrap_or_default(),
    }
}

/// See [`row_display`].
#[derive(Default)]
struct RowDisplay {
    display: Option<serde_json::Value>,
    cast: Option<serde_json::Value>,
}

/// A link just stored, with what was stored: the kind it got and the content
/// as kept (a redirect's canonical form), for the parts of a response that
/// describe it.
struct Created {
    link: db::InsertedLink,
    kind: Kind,
    content: String,
}

// --------------------------------------------------------------------------
// Pages
// --------------------------------------------------------------------------

pub async fn index(State(state): State<AppState>, MayUpload(who): MayUpload) -> Response {
    // The file control is on the page only for someone who may use it.
    let share = match &who {
        Some(who) => match state.files.most(&state.pool, who).await {
            Ok(most) => Some(views::MayShare {
                most,
                amount: match who {
                    Uploader::Anyone { .. } => state.files.anyone().map(|a| a.amount()),
                    _ => None,
                },
            }),
            Err(e) => {
                tracing::error!(error = ?e, "could not tell the room for files");
                None
            }
        },
        None => None,
    };
    let page = Html(views::index_page(state.max_ttl_secs, share.as_ref()).into_string());
    if share.is_some() {
        ([crate::security::OWN_FORMS], page).into_response()
    } else {
        page.into_response()
    }
}

/// `POST /` — the no-JavaScript create path. A plain HTML form submits here and
/// gets a server-rendered result page. (With JS, `app.js` instead intercepts the
/// submit and uses the JSON API for an in-place result.) Always unencrypted: the
/// browser cannot seal without JS.
pub async fn form_create(
    State(state): State<AppState>,
    MayUpload(who): MayUpload,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    // The form is multipart on a page that has the file control, whether or not
    // a file was chosen, and plain otherwise. Both name the same fields.
    let (form, file) = if uploads::is_multipart(&headers) {
        let sent = match uploads::read(&state, who.as_ref(), req).await {
            Ok(sent) => sent,
            Err(e) => {
                let (status, message) = e.say();
                let page = views::error_page(status.as_u16(), &message);
                return (status, Html(page.into_string())).into_response();
            }
        };
        let fields = serde_json::to_value(sent.fields).unwrap_or_default();
        match serde_json::from_value::<FormCreate>(fields) {
            Ok(form) => (form, sent.file),
            Err(_) => {
                let page = views::error_page(400, "That form could not be read.");
                return (StatusCode::BAD_REQUEST, Html(page.into_string())).into_response();
            }
        }
    } else {
        match Form::<FormCreate>::from_request(req, &state).await {
            Ok(Form(form)) => (form, None),
            Err(e) => return e.into_response(),
        }
    };

    // Expiry: a filled exact field (number + unit) beats the slider stop; the
    // slider posts an index into TTL_STOPS. Legacy preset values still parse. A
    // parse failure is carried as an Err so it reports alongside the other
    // fields' errors rather than pre-empting them.
    let has_custom = form
        .ttl_custom
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let ttl_seconds = if has_custom || form.ttl_seconds.as_deref() == Some("custom") {
        parse_custom_ttl(form.ttl_custom.as_deref(), form.ttl_unit.as_deref())
            .map_err(str::to_string)
    } else {
        Ok(match form.ttl_seconds.as_deref() {
            Some(s) => s.parse::<i64>().unwrap_or(DEFAULT_TTL_SECS),
            None => DEFAULT_TTL_SECS,
        })
    };

    // One control picks the link's type: public (short, guessable, reusable),
    // secret (long unguessable, reusable), or once (long unguessable, single-use).
    let (max_uses, secret) = match form.link_type.as_deref() {
        Some("once") => (Some(1), false),
        Some("secret") => (None, true),
        _ => (None, false), // public (default)
    };

    if let Some(file) = file {
        let info = FileInfo::of_received(&file);
        return match uploads::store(
            &state,
            who.as_ref(),
            file,
            ttl_seconds,
            Ok(max_uses),
            secret,
            None,
        )
        .await
        {
            Ok(link) => {
                let info = info.at(&link.name, max_uses);
                Html(
                    views::result_page(
                        &views::CreatedLink {
                            url: &format!("{}{}", state.base_url, link.name),
                            content: &info.name,
                            display: None,
                            cast: None,
                            kind_label: views::file_kind(info.image.is_some()),
                            file: Some(&info),
                            expires_at: &link.expires_at,
                            max_uses,
                            secret,
                            words: link.words,
                        },
                        None,
                    )
                    .into_string(),
                )
                .into_response()
            }
            Err(CreateError::BadRequest(errors)) => form_error(&errors),
            Err(CreateError::Internal) => {
                AppError::internal("file link not stored").into_response()
            }
        };
    }

    // No kind field: the server detects it (a URL is a redirect, else text).
    // No-JS form: no token issued (nowhere to keep it), so these links are not
    // API-deletable — fail closed.
    // Captured before the Result is moved into create_link, so the "as Text"
    // offer can reuse the expiry the user actually chose.
    let redo_ttl = ttl_seconds.as_ref().copied().unwrap_or(DEFAULT_TTL_SECS);

    // A browser submits every line break in a textarea as CRLF, whatever the
    // person typed: the form encoding's own convention, not their text (a
    // textarea's value never holds a carriage return). Undoing it here gives
    // back exactly what was typed. Only this path does it: the JSON API and
    // `curl` carry the sender's bytes, carriage returns included.
    let content = form.content.replace("\r\n", "\n");

    // Hidden characters that hide things (zero-width, direction, tag and
    // control characters) get a second step before anything is created: a
    // no-JS link has no creator token, so it cannot be deleted once made, and
    // nothing marked them while the person typed. The step posts back here
    // with `hidden_chars`: `remove` takes them out first, `keep` creates the
    // text as written. Anything else is no answer, and asks again.
    let hidden_choice = form.hidden_chars.as_deref();
    let content = if hidden_choice == Some("remove") {
        // Read as the step read it: an address marks an emoji's joiners too.
        let address = chosen_kind(form.kind.as_deref(), &content) == Kind::Redirect;
        views::without_hidden(&content, address)
    } else {
        content
    };

    let created = match check_link(
        &state,
        form.kind.as_deref(),
        &content,
        ttl_seconds,
        Ok(max_uses),
    ) {
        Ok(checked) => {
            let (hidden, soft) = views::hidden_counts(&content, checked.kind == Kind::Redirect);
            if hidden > 0 && !matches!(hidden_choice, Some("keep" | "remove")) {
                return Html(
                    views::hidden_step_page(&views::HiddenStep {
                        content: &content,
                        address: checked.kind == Kind::Redirect,
                        hidden,
                        soft,
                        kind: form.kind.as_deref(),
                        ttl_seconds: checked.ttl_seconds,
                        link_type: form.link_type.as_deref().unwrap_or("public"),
                    })
                    .into_string(),
                )
                .into_response();
            }
            // Spent only on a create: a step asks, it stores nothing.
            if !state.limiter.allow(&client_key(&headers)) {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    Html(views::error_page(429, RATE_LIMIT_MSG).into_string()),
                )
                    .into_response();
            }
            store_link(&state, checked, secret, None).await
        }
        Err(e) => Err(e),
    };
    match created {
        Ok(created) => {
            let row = display_of(&created);
            let inserted = &created.link;
            let url = format!("{}{}", state.base_url, inserted.name);
            let kind_label = match created.kind {
                Kind::Text => "Text",
                Kind::Redirect => "Redirect",
            };
            // The Text offer only makes sense after a Redirect: a link stored as
            // Text has no other kind to become, and neither does plain prose.
            let redo = (kind_label == "Redirect").then(|| views::ResultRedo {
                content: &content,
                ttl_seconds: redo_ttl,
                link_type: form.link_type.as_deref().unwrap_or("public"),
            });
            Html(
                views::result_page(
                    &views::CreatedLink {
                        url: &url,
                        content: &content,
                        display: row.display,
                        cast: row.cast,
                        kind_label,
                        file: None,
                        expires_at: &inserted.expires_at,
                        max_uses,
                        secret,
                        words: inserted.words,
                    },
                    redo.as_ref(),
                )
                .into_string(),
            )
            .into_response()
        }
        Err(CreateError::BadRequest(errors)) => form_error(&errors),
        Err(CreateError::Internal) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Html(views::error_page(500, "Something went wrong.").into_string()),
        )
            .into_response(),
    }
}

/// Parse the no-JS "Custom" expiry (a number plus a minutes/hours/days unit) into
/// seconds. The accepted range is enforced afterward by [`check_ttl`].
fn parse_custom_ttl(value: Option<&str>, unit: Option<&str>) -> Result<i64, &'static str> {
    let n: i64 = value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Enter a custom expiry.")?
        .parse()
        .map_err(|_| "Enter the expiry as a whole number.")?;
    let mult = match unit {
        Some("h") => 3600,
        Some("d") => 86400,
        _ => 60, // minutes (default)
    };
    Ok(n.saturating_mul(mult))
}

/// The no-JS form's 400 page: every collected error, one line each.
fn form_error(errors: &[FieldError]) -> Response {
    let messages: Vec<&str> = errors.iter().map(|e| e.message.as_str()).collect();
    (
        StatusCode::BAD_REQUEST,
        Html(views::error_page_list(400, &messages).into_string()),
    )
        .into_response()
}

/// `GET /:name` — the mandatory preview. Spends **no** use. A live redirect (or
/// limited Text) renders the interstitial; unlimited Text renders immediately
/// (and counts a hit); a spent/withdrawn link is 410 Gone; an
/// expired/recycled/unknown name is 404.
///
/// A trailing `+` is accepted and ignored (the bit.ly "show me the preview"
/// convention): since every link already previews, `/:name+` just behaves like
/// `/:name`, so anyone reaching for `+` out of habit still lands here. Names are
/// alphanumeric words, so a `+` is never part of one.
pub async fn resolve(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Response {
    let name = name.strip_suffix('+').map(str::to_string).unwrap_or(name);
    // A visitor carrying a valid reveal capability (the `yl_reveal` cookie set when
    // they POSTed /:name/reveal) sees the revealed view right here at the clean
    // `/:name` URL. That view redacts the content from the server on this first
    // render, so a second visit within the token's window reads as 410 Gone.
    if holds_reveal(&state, &headers, &name) {
        return revealed_view(&state, &headers, &name).await;
    }
    let live = match db::get_link_live(&state.pool, &name).await {
        Ok(v) => v,
        Err(e) => return AppError::internal(e).into_response(),
    };
    let Some(d) = live else {
        return again_or_gone(&state, &headers, &name).await;
    };

    // Its file is still coming. Before anything else: there is nothing to open or
    // to reveal yet.
    if let Some(progress) = arriving(&state, &d) {
        return Html(
            views::arriving_page(&views::ArrivingView {
                base_host: views::host_from_base(&state.base_url),
                name: &d.name,
                short_url: &format!("{}{}", state.base_url, d.name),
                expires_at: &d.expires_at,
                one_time: d.max_uses.is_some(),
                file_name: d.file_name.as_deref(),
                progress,
            })
            .into_string(),
        )
        .into_response();
    }

    match (d.kind.as_str(), d.max_uses.is_some()) {
        // Unlimited Text has no external destination to vet — open it straight
        // away. Nothing is spent: `uses` only gates a one-time link, and there
        // is no per-link view counter to bump. The aggregate tally still records
        // that a link resolved.
        ("text", false) => {
            db::bump(&state.pool, db::Stat::Opened).await;
            let base_host = views::host_from_base(&state.base_url);
            Html(views::text_view_page(base_host, &d.name, &d.content).into_string())
                .into_response()
        }
        // Whoever shared it was trusted to, and nothing is opened by looking.
        ("file", false) => match FileInfo::of_link(&d) {
            Some(file) => {
                db::bump(&state.pool, db::Stat::Opened).await;
                Html(
                    views::file_page(&views::FileView {
                        base_host: views::host_from_base(&state.base_url),
                        name: &d.name,
                        short_url: &format!("{}{}", state.base_url, d.name),
                        expires_at: &d.expires_at,
                        gone_at: None,
                        file: &file,
                    })
                    .into_string(),
                )
                .into_response()
            }
            None => AppError::NotFound.into_response(),
        },
        // Redirects always preview; limited Text shows only that it exists.
        ("redirect", _) | ("text" | "file", true) => interstitial_response(&state, &d).await,
        _ => AppError::NotFound.into_response(),
    }
}

/// How far the file of a link has come, while it is still on its way.
fn arriving(state: &AppState, d: &LinkDetail) -> Option<files::Progress> {
    let size = u64::try_from(d.arriving_size?).unwrap_or_default();
    Some(state.files.progress(&d.name, size))
}

/// Render the interstitial for a live link without consuming it. The render is
/// tallied anonymously (`Stat::Previewed`) — day-granular and per-metric, which
/// is where the retired per-link counter's job now lives.
async fn interstitial_response(state: &AppState, d: &LinkDetail) -> Response {
    let base_host = views::host_from_base(&state.base_url);
    let short_url = format!("{}{}", state.base_url, d.name);
    let markup = if d.kind == "redirect" {
        let uri = urlview::parse_uri(&d.content);
        views::interstitial_page(Interstitial {
            base_host,
            name: &d.name,
            short_url: &short_url,
            expires_at: &d.expires_at,
            max_uses: d.max_uses,
            target: Target::Redirect {
                uri: &uri,
                href: &d.content,
            },
        })
    } else {
        views::interstitial_page(Interstitial {
            base_host,
            name: &d.name,
            short_url: &short_url,
            expires_at: &d.expires_at,
            max_uses: d.max_uses,
            target: if d.kind == "file" {
                Target::File
            } else {
                Target::TextSnippet
            },
        })
    };
    db::bump(&state.pool, db::Stat::Previewed).await;
    Html(markup.into_string()).into_response()
}

/// A name that is not live: a still-reserved tombstone (used-up or withdrawn) is
/// 410 Gone; an expired/recycled/unknown name is 404 Not Found.
async fn tombstone_or_missing(state: &AppState, name: &str) -> Response {
    match db::get_link_any(&state.pool, name).await {
        Ok(Some(d)) => (
            StatusCode::GONE,
            Html(views::gone_page(Some(&d.expires_at)).into_string()),
        )
            .into_response(),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Html(views::not_found_page().into_string()),
        )
            .into_response(),
        Err(e) => AppError::internal(e).into_response(),
    }
}

/// `POST /:name/reveal` — consume a **limited** link (redirect or Text), then 303
/// to its token-gated revealed view. The use is spent here; the destination or
/// content itself is deleted from the server when the revealed GET actually
/// renders it, so refresh/back after that first render reads as 410 Gone.
///
/// The form can ask for a reload to work for a while (`again=600`, see
/// [`crate::again`]). Then this also makes the key and gives the browser its id.
pub async fn reveal(
    State(state): State<AppState>,
    Path(name): Path<String>,
    body: Bytes,
) -> Response {
    match db::get_link_live(&state.pool, &name).await {
        // Its page says that there is nothing to reveal yet, and spends nothing.
        Ok(Some(d)) if d.arriving_size.is_some() => {
            return Redirect::to(&format!("/{}", d.name)).into_response();
        }
        Ok(Some(d)) if d.max_uses.is_some() => {}
        Ok(Some(_)) => return AppError::NotFound.into_response(),
        Ok(None) => return tombstone_or_missing(&state, &name).await,
        Err(e) => return AppError::internal(e).into_response(),
    }
    match db::consume_link(&state.pool, &name).await {
        Ok(Some(d)) => {
            db::bump(&state.pool, db::Stat::Revealed).await;
            let t = token::mint(&state.secret, &d.name, now_unix() + token::TTL_SECS);
            // Carry the reveal capability in a short-lived, path-scoped cookie rather
            // than the URL, so the revealed page has a clean address and the token
            // never lands in browser history, referrers, or server logs.
            let cookie = format!(
                "yl_reveal={t}; Path=/{}; Max-Age={}; HttpOnly; SameSite=Lax{}",
                d.name,
                token::TTL_SECS,
                cookie_secure(&state),
            );
            let mut resp = Redirect::to(&format!("/{}", d.name)).into_response();
            resp.headers_mut().append(
                header::SET_COOKIE,
                axum::http::HeaderValue::from_str(&cookie).expect("reveal cookie is ASCII"),
            );
            // A file has its own ten minutes. And no link outlives its expiry.
            let secs = again::asked(&body)
                .filter(|_| d.kind != "file")
                .map(|secs| secs.min(views::seconds_until(&d.expires_at)))
                .filter(|secs| *secs > 0);
            if let Some(secs) = secs {
                let id = state.again.make(&d.name, now_unix() + secs);
                set_again_cookie(&state, &mut resp, &d.name, &id, secs);
            }
            resp
        }
        Ok(None) => tombstone_or_missing(&state, &name).await,
        Err(e) => AppError::internal(e).into_response(),
    }
}

/// Whether this browser spent the use of the one-time link `name`, and lately
/// enough (see [`token`]).
pub fn holds_reveal(state: &AppState, headers: &HeaderMap, name: &str) -> bool {
    reveal_cookie(headers)
        .and_then(|t| token::verify(&state.secret, &t, now_unix()))
        .is_some_and(|n| n.eq_ignore_ascii_case(name))
}

/// Pull the `yl_reveal` capability token out of the request `Cookie` header.
fn reveal_cookie(headers: &HeaderMap) -> Option<String> {
    cookie(headers, "yl_reveal")
}

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    raw.split(';')
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.trim().to_string())
}

/// The id of the key this browser was given for what `name` held, and until when
/// it opens that.
fn holds_key(state: &AppState, headers: &HeaderMap, name: &str) -> Option<(String, i64)> {
    let id = cookie(headers, "yl_again")?;
    let until = state.again.until(&id, name, now_unix())?;
    Some((id, until))
}

/// Gives the browser the id of a key for `secs`; none and zero take it back.
fn set_again_cookie(state: &AppState, resp: &mut Response, name: &str, id: &str, secs: i64) {
    let cookie = format!(
        "yl_again={id}; Path=/{name}; Max-Age={secs}; HttpOnly; SameSite=Lax{}",
        cookie_secure(state)
    );
    resp.headers_mut().append(
        header::SET_COOKIE,
        axum::http::HeaderValue::from_str(&cookie).expect("the cookie is ASCII"),
    );
}

/// What a link that is over shows. To the browser that opened it and asked for a
/// reload to work, that is a page that holds nothing, and asks its tab for the
/// locked copy.
async fn again_or_gone(state: &AppState, headers: &HeaderMap, name: &str) -> Response {
    let Some((_, until)) = holds_key(state, headers, name) else {
        return tombstone_or_missing(state, name).await;
    };
    let d = match db::get_link_any(&state.pool, name).await {
        Ok(Some(d)) => d,
        Ok(None) => return tombstone_or_missing(state, name).await,
        Err(e) => return AppError::internal(e).into_response(),
    };
    let base_host = views::host_from_base(&state.base_url);
    Html(views::again_page(base_host, &d.name, &d.kind, until).into_string()).into_response()
}

/// `POST /:name/again` — the page of a revealed one-time link once more, for the
/// browser that revealed it. It sends the copy its tab kept (`locked`), which only
/// the key here opens.
pub async fn show_again(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let opened = holds_key(&state, &headers, &name).and_then(|(id, until)| {
        let (_, locked) = url::form_urlencoded::parse(&body).find(|(k, _)| k == "locked")?;
        Some((state.again.unlock(&id, &locked)?, until))
    });
    let Some(((kind, content), until)) = opened else {
        return tombstone_or_missing(&state, &name).await;
    };
    let again = views::Again {
        until,
        locked: None,
    };
    match revealed_markup(&state, &name, &kind, &content, Some(again)) {
        Some(page) => Html(page.into_string()).into_response(),
        None => AppError::NotFound.into_response(),
    }
}

/// `POST /:name/forget` — Delete Now: the key goes, and with it what the browser's
/// copy says.
pub async fn forget(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Response {
    let mut resp = StatusCode::NO_CONTENT.into_response();
    if let Some((id, _)) = holds_key(&state, &headers, &name) {
        state.again.forget(&id);
        set_again_cookie(&state, &mut resp, &name, "", 0);
    }
    resp
}

/// The page of a revealed one-time link. `None` for a kind that has none.
fn revealed_markup(
    state: &AppState,
    name: &str,
    kind: &str,
    content: &str,
    again: Option<views::Again>,
) -> Option<maud::Markup> {
    let uri;
    let target = match kind {
        "redirect" => {
            uri = urlview::parse_uri(content);
            RevealedTarget::Redirect {
                uri: &uri,
                href: content,
            }
        }
        "text" => RevealedTarget::Text(content),
        _ => return None,
    };
    Some(views::revealed_page(RevealedView {
        base_host: views::host_from_base(&state.base_url),
        name,
        target,
        again,
    }))
}

/// Render the revealed view for `name`, deleting its content from the server as
/// part of this same read. The caller (`resolve`) has already verified the
/// `yl_reveal` capability; this is the one render that actually shows the
/// destination or content, so a repeat visit (refresh, back-button, or a second
/// tab with the same cookie) finds it already redacted and reads as 410 Gone.
async fn revealed_view(state: &AppState, headers: &HeaderMap, name: &str) -> Response {
    // A file is fetched after its page, so it cannot go with this render as text
    // does. Its page and its bytes stay for this browser until the reveal token
    // ends, and then the file is deleted.
    match db::get_revealed_file(&state.pool, name).await {
        Ok(Some(d)) => {
            let Some(file) = FileInfo::of_link(&d) else {
                return AppError::NotFound.into_response();
            };
            let page = views::file_page(&views::FileView {
                base_host: views::host_from_base(&state.base_url),
                name: &d.name,
                short_url: &format!("{}{}", state.base_url, d.name),
                expires_at: &d.expires_at,
                gone_at: d.file_until.as_deref(),
                file: &file,
            });
            return Html(page.into_string()).into_response();
        }
        Ok(None) => {}
        Err(e) => return AppError::internal(e).into_response(),
    }
    let d = match db::reveal_and_redact(&state.pool, name).await {
        Ok(Some(d)) => d,
        Ok(None) => return again_or_gone(state, headers, name).await,
        Err(e) => return AppError::internal(e).into_response(),
    };
    let again = holds_key(state, headers, &d.name).and_then(|(id, until)| {
        let locked = state.again.lock(&id, &d.kind, &d.content)?;
        Some(views::Again {
            until,
            locked: Some(locked),
        })
    });
    let Some(markup) = revealed_markup(state, &d.name, &d.kind, &d.content, again) else {
        return AppError::NotFound.into_response();
    };
    let mut resp = Html(markup.into_string()).into_response();
    // The cookie existed to survive exactly one redirect hop — the 303 from
    // `POST /:name/reveal` to this GET — and that hop is now behind us. Expiring
    // it on the same response that redacts the row makes its lifetime one
    // request, so a stale capability cannot sit in the jar for ten minutes
    // pointing at content the server has already deleted.
    resp.headers_mut().append(
        header::SET_COOKIE,
        axum::http::HeaderValue::from_str(&format!(
            "yl_reveal=; Path=/{}; Max-Age=0; HttpOnly; SameSite=Lax{}",
            d.name,
            cookie_secure(state)
        ))
        .expect("cleared reveal cookie is ASCII"),
    );
    resp
}

/// `; Secure` only when the site is actually served over HTTPS, so local http
/// development still keeps its cookie. A cleared cookie has to match the
/// attributes of the one it replaces or the browser keeps the original.
fn cookie_secure(state: &AppState) -> &'static str {
    if state.base_url.starts_with("https") {
        "; Secure"
    } else {
        ""
    }
}

/// `GET /:name/card.png` — the og:image share card for a live redirect. Spends
/// no use (crawlers fetch it).
///
/// An ordinary card shows the destination domain. A **one-time** card shows no
/// destination at all: the preview page is blind until the use is spent, and an
/// unfurl that named the domain would hand it to every chat server the link
/// passed through, for free — which is exactly the disclosure the blind card
/// exists to prevent.
pub async fn card_image(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    let d = match db::get_link_live(&state.pool, &name).await {
        Ok(Some(d)) if d.kind == "redirect" => d,
        // No card for non-redirects, or for spent/withdrawn/expired/unknown names.
        Ok(_) => return AppError::NotFound.into_response(),
        Err(e) => return AppError::internal(e).into_response(),
    };

    let text = card_content(&d);

    // Rasterizing is synchronous CPU work; keep it off the async workers so a
    // burst of crawler card fetches cannot stall every other request.
    let png = tokio::task::spawn_blocking(move || {
        card::render_png(&card::Card {
            kicker: text.kicker,
            hero: &text.hero,
            blind: text.blind,
            foot: &text.foot,
        })
    })
    .await
    .ok()
    .flatten();

    match png {
        Some(png) => (
            [
                (header::CONTENT_TYPE, "image/png"),
                // Immutable for the link's life; safe for crawlers to cache.
                (header::CACHE_CONTROL, "public, max-age=3600"),
                // The card exists to be shown by other sites, so it opts out of
                // the same-origin resource policy the rest of the site takes.
                (
                    header::HeaderName::from_static("cross-origin-resource-policy"),
                    "cross-origin",
                ),
            ],
            png,
        )
            .into_response(),
        None => AppError::internal("card render failed").into_response(),
    }
}

/// `GET /:name/qr.svg` -- the QR code shown beside a created link. A pure
/// function of the URL: no lookup, so it says nothing about whether the link
/// exists (see `qr.rs`). Anything that is not shaped like a link name is a 404.
pub async fn qr_image(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    if !crate::qr::is_plausible_name(&name) {
        return AppError::NotFound.into_response();
    }
    match crate::qr::svg(&format!("{}{}", state.base_url, name)) {
        Some(svg) => (
            [
                (header::CONTENT_TYPE, "image/svg+xml"),
                (header::CACHE_CONTROL, "public, max-age=3600"),
            ],
            svg,
        )
            .into_response(),
        None => AppError::NotFound.into_response(),
    }
}

/// The words a link's share card states.
///
/// Split out from [`card_image`] so the one disclosure decision it makes --
/// whether the destination is named at all -- can be checked without
/// rasterizing anything.
struct CardText {
    kicker: &'static str,
    hero: String,
    blind: bool,
    foot: String,
}

fn card_content(d: &LinkDetail) -> CardText {
    let blind = d.max_uses.is_some();
    // Date and clock, no "may change after" tail: the expiry is the fact worth
    // the space, and an hour-long link needs the minute to mean anything.
    let date = views::format_card_date(&d.expires_at);
    CardText {
        kicker: if blind {
            "One-time link"
        } else {
            "Ephemeral redirect"
        },
        hero: if blind {
            views::BLIND_HERO.to_string()
        } else {
            urlview::parse_uri(&d.content).card_domain()
        },
        blind,
        foot: match views::format_card_time(&d.expires_at) {
            Some(time) => format!("expires {date} · {time}"),
            None => format!("expires {date}"),
        },
    }
}

// --------------------------------------------------------------------------
// Terminal-friendly creation (convenience surface)
// --------------------------------------------------------------------------

/// `curl yuio.link/create -d url=<url>` -> just the short URL as plain text
/// (or JSON when the client sends `Accept: application/json`).
///
/// POST, not GET: creating a link changes state, so it must not be a safe
/// method (RFC 9110). Unencrypted (a shell cannot do client-side crypto — that
/// is the CLI's job). Optional trailing `ttl=`/`uses=` params tune the lifetime
/// and burn-after-read count; the rest of the body is the content, whose kind is
/// auto-detected (so `--data-binary @file` becomes a Text link, verbatim).
pub async fn create_plain(
    State(state): State<AppState>,
    MayUpload(who): MayUpload,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    if uploads::is_multipart(&headers) {
        return create_plain_file(&state, who, req).await;
    }
    let body = match String::from_request(req, &state).await {
        Ok(body) => body,
        Err(e) => return e.into_response(),
    };
    if !state.limiter.allow(&client_key(&headers)) {
        return (StatusCode::TOO_MANY_REQUESTS, format!("{RATE_LIMIT_MSG}\n")).into_response();
    }

    let parsed = parse_plain_body(&body);

    if parsed.content.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            "usage: curl -d url=<url> [-d ttl=1d] [-d uses=1] https://yuio.link/create\n",
        )
            .into_response();
    }

    let (ttl_seconds, max_uses) = plain_terms(parsed.ttl.as_deref(), parsed.uses.as_deref());

    // Auto-detect kind (None).
    let created = match create_link(
        &state,
        None,
        &parsed.content,
        ttl_seconds,
        max_uses,
        false,
        None,
    )
    .await
    {
        Ok(created) => created,
        Err(CreateError::BadRequest(errors)) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("{}\n", join_messages(&errors, "\n")),
            )
                .into_response();
        }
        Err(CreateError::Internal) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, "internal error\n").into_response();
        }
    };

    let row = display_of(&created);
    plain_answer(&state, &headers, created.link, row, None)
}

/// The `ttl` and `uses` of a terminal create. A parse failure becomes an Err that
/// reports together with the field checks: a bad ttl AND a bad url come back as
/// two lines of one 400, not two round-trips.
fn plain_terms(
    ttl: Option<&str>,
    uses: Option<&str>,
) -> (Result<i64, String>, Result<Option<i64>, String>) {
    let ttl_seconds = match ttl {
        Some(s) => parse_duration(s).ok_or_else(|| {
            "That expiry is not valid. Try a value like 10m, 2h, or 3d.".to_string()
        }),
        None => Ok(DEFAULT_TTL_SECS),
    };
    let max_uses = match uses {
        Some(s) => s
            .trim()
            .parse::<i64>()
            .map(Some)
            .map_err(|_| "The view limit must be a whole number above zero.".to_string()),
        None => Ok(None),
    };
    (ttl_seconds, max_uses)
}

/// `curl -F file=@photo.jpg [-F ttl=1d] [-F uses=1] https://yuio.link/create`,
/// from a network that may share files.
async fn create_plain_file(state: &AppState, who: Option<Uploader>, req: Request) -> Response {
    let headers = req.headers().clone();
    let refuse =
        |status: StatusCode, message: &str| (status, format!("{message}\n")).into_response();
    let sent = match uploads::read(state, who.as_ref(), req).await {
        Ok(sent) => sent,
        Err(e) => {
            let (status, message) = e.say();
            return refuse(status, &message);
        }
    };
    let Some(file) = sent.file else {
        return refuse(
            StatusCode::BAD_REQUEST,
            "usage: curl -F file=@photo.jpg [-F ttl=1d] [-F uses=1] [-F name=Trip] [-F caption=...] [-F location=59.3293,18.0686] [-F original=true] https://yuio.link/create",
        );
    };
    if let Some(name) = sent
        .fields
        .keys()
        .find(|k| !matches!(k.as_str(), "ttl" | "uses"))
    {
        return refuse(
            StatusCode::BAD_REQUEST,
            &format!(
                "There is no field `{name}` beside `file`, `ttl`, `uses`, `name`, `random_name`, `caption`, `location`, `keywords`, `keep`, `original` and `view`."
            ),
        );
    }
    let field = |k: &str| sent.fields.get(k).map(String::as_str);
    let (ttl_seconds, max_uses) = plain_terms(field("ttl"), field("uses"));
    let info = FileInfo::of_received(&file);
    let uses = max_uses.as_ref().copied().unwrap_or_default();
    match uploads::store(
        state,
        who.as_ref(),
        file,
        ttl_seconds,
        max_uses,
        false,
        None,
    )
    .await
    {
        Ok(link) => {
            let info = info.at(&link.name, uses);
            plain_answer(state, &headers, link, RowDisplay::default(), Some(info))
        }
        Err(CreateError::BadRequest(errors)) => {
            refuse(StatusCode::BAD_REQUEST, &join_messages(&errors, "\n"))
        }
        Err(CreateError::Internal) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "internal error"),
    }
}

/// A terminal create's answer: the short URL, or JSON when asked for.
fn plain_answer(
    state: &AppState,
    headers: &HeaderMap,
    inserted: db::InsertedLink,
    row: RowDisplay,
    file: Option<FileInfo>,
) -> Response {
    let url = format!("{}{}", state.base_url, inserted.name);
    let wants_json = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|a| a.contains("application/json"));

    if wants_json {
        Json(CreateResponse {
            name: inserted.name,
            url,
            expires_at: inserted.expires_at,
            words: inserted.words,
            creator_token: None,
            display: row.display,
            cast: row.cast,
            file,
            terms: crate::legal::receipt(),
        })
        .into_response()
    } else {
        (
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            format!("{url}\n"),
        )
            .into_response()
    }
}

struct PlainBody<'a> {
    content: Cow<'a, str>,
    ttl: Option<Cow<'a, str>>,
    uses: Option<Cow<'a, str>>,
}

/// Pull optional trailing `&ttl=…` / `&uses=…` params off a `curl -d` body, then
/// strip a leading `url=`/`text=`/`content=` field name and percent-decode what
/// is left.
///
/// Only *trailing* option pairs are consumed, so an unencoded redirect URL keeps
/// its own `?a=1&b=2` query string as long as `ttl`/`uses` come last (as `-d`
/// appends them). That leniency cannot be perfect — an unencoded URL whose own
/// last parameter is called `ttl` would be read as the option — which is why
/// the endpoint decodes: `curl --data-urlencode url=…` removes the ambiguity at
/// the source, and its `%26` never reaches this scan.
///
/// **Decoding only applies to a value that arrived as a named field.** A body
/// with no field name is `curl --data-binary @file`, which is raw bytes for a
/// Text link, and a log file full of `%` is not a form. The content is not
/// trimmed here either — text is kept verbatim; the redirect path trims later.
fn parse_plain_body(body: &str) -> PlainBody<'_> {
    let mut rest = body;
    let mut ttl = None;
    let mut uses = None;

    loop {
        let trimmed = rest.trim_end();
        let Some(amp) = trimmed.rfind('&') else { break };
        let last = &trimmed[amp + 1..];
        if let Some(v) = last.strip_prefix("ttl=") {
            ttl = Some(percent_decode(v.trim()));
        } else if let Some(v) = last.strip_prefix("uses=") {
            uses = Some(percent_decode(v.trim()));
        } else {
            break;
        }
        rest = &trimmed[..amp];
    }

    let content = match rest
        .strip_prefix("url=")
        .or_else(|| rest.strip_prefix("text="))
        .or_else(|| rest.strip_prefix("content="))
    {
        Some(field) => percent_decode(field),
        None => Cow::Borrowed(rest),
    };

    PlainBody { content, ttl, uses }
}

/// Percent-decode one form field value.
///
/// `%XX` only — a `+` is left alone. Strict `application/x-www-form-urlencoded`
/// reads `+` as a space, but this endpoint exists for `curl -d url=<url>`, where
/// a `+` in a query string is usually a real character somebody typed, and
/// curl's own `--data-urlencode` writes a space as `%20` and a plus as `%2B`.
/// Decoding `+` here would corrupt the common case to serve one that does not
/// arise.
///
/// A value that is not valid UTF-8 once decoded was not a form field after all,
/// so it is handed back untouched rather than mangled.
fn percent_decode(value: &str) -> Cow<'_, str> {
    if !value.contains('%') {
        return Cow::Borrowed(value);
    }
    let hex = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).map_or(Cow::Borrowed(value), Cow::Owned)
}

/// Parse a short duration like `60`, `10m`, `2h`, or `3d` into seconds.
pub fn parse_duration(s: &str) -> Option<i64> {
    let s = s.trim();
    let (num, mult) = match s.chars().last()? {
        's' => (&s[..s.len() - 1], 1),
        'm' => (&s[..s.len() - 1], 60),
        'h' => (&s[..s.len() - 1], 3600),
        'd' => (&s[..s.len() - 1], 86400),
        c if c.is_ascii_digit() => (s, 1),
        _ => return None,
    };
    num.trim()
        .parse::<i64>()
        .ok()
        .filter(|&n| n >= 0)
        // checked_mul: an absurd count must read as invalid, not wrap around
        // into some accidental in-range TTL.
        .and_then(|n| n.checked_mul(mult))
}

/// Reject a TTL outside `[MIN_TTL_SECS, max_ttl]`, phrased for humans in days/hours.
fn check_ttl(ttl_seconds: i64, max_ttl: i64) -> Result<(), String> {
    if ttl_seconds < MIN_TTL_SECS {
        Err(format!(
            "Links must last at least {}.",
            views::humanize_duration(MIN_TTL_SECS)
        ))
    } else if ttl_seconds > max_ttl {
        Err(format!(
            "Links can last at most {}.",
            views::humanize_duration(max_ttl)
        ))
    } else {
        Ok(())
    }
}

fn normalize_target(s: &str) -> String {
    if has_scheme(s) {
        s.to_string()
    } else {
        format!("https://{s}")
    }
}

// --------------------------------------------------------------------------
// Form / REST request + response types
// --------------------------------------------------------------------------

/// The no-JS HTML form (`application/x-www-form-urlencoded`). The kind is detected
/// server-side, so there is no `kind` field.
#[derive(Deserialize)]
pub struct FormCreate {
    #[serde(default)]
    pub content: String,
    /// Legacy expiry preset (`600`/`3600`/`604800`) or the sentinel `custom`.
    #[serde(default)]
    pub ttl_seconds: Option<String>,
    /// Custom-expiry amount (with [`Self::ttl_unit`]), used when `ttl_seconds` is `custom`.
    #[serde(default)]
    pub ttl_custom: Option<String>,
    /// Custom-expiry unit: `m`, `h`, or `d`.
    #[serde(default)]
    pub ttl_unit: Option<String>,
    /// Link type: `public` (default), `secret`, or `once`.
    #[serde(default)]
    pub link_type: Option<String>,
    /// Force the kind instead of letting the server detect it. Only the result
    /// page's "Share as a Text Link Instead" sends it; absent or `auto`
    /// means detection, which is what the form itself always does.
    #[serde(default)]
    pub kind: Option<String>,
    /// The answer to the hidden-character step: `keep` or `remove`. Only that
    /// step and the result page's redo form send it.
    #[serde(default)]
    pub hidden_chars: Option<String>,
}

#[derive(Deserialize)]
pub struct CreateRequest {
    pub kind: String,
    pub content: String,
    /// Lifetime in seconds; omitted -> [`DEFAULT_TTL_SECS`].
    #[serde(default)]
    pub ttl_seconds: Option<i64>,
    /// `1` makes the link single-use (burn after one view); omitted/null is
    /// unlimited within the TTL. Any other value is rejected — a link is either
    /// unlimited or single-use.
    #[serde(default)]
    pub max_uses: Option<i64>,
    /// Request a secret (long, unguessable) name for an unlimited link. Ignored
    /// for single-use links, which always get the long name.
    #[serde(default)]
    pub secret: bool,
    /// Everything the API does not know, collected rather than ignored.
    ///
    /// Ignoring an unknown field is silent by nature, and silence is dangerous
    /// on exactly this endpoint: a caller who asks for an unguessable name with
    /// a field we drop — the old `private`, a typo like `secrit`, a hopeful
    /// `expires_at` — is handed a short, guessable link and told nothing. So
    /// every unrecognized field is named back in a `400`, which generalizes the
    /// one-off tombstone that used to guard `private` alone.
    #[serde(flatten)]
    pub unknown: BTreeMap<String, serde_json::Value>,
}
// Note: `content_type` is intentionally absent — minimal Text renders plaintext
// only. Rich Text (a later step, on a sandboxed origin) will reintroduce it with
// real handling.

#[derive(Serialize)]
pub struct CreateResponse {
    pub name: String,
    pub url: String,
    pub expires_at: String,
    /// Word count of the issued name. The page shows a note when a public link got
    /// more than one word because the short tiers are crowded.
    pub words: usize,
    /// Secret that proves the caller created this link, sent as
    /// `Authorization: Bearer <token>`: it authorizes withdrawing the link, and
    /// reading a limited link back without spending its use. Returned only
    /// here; the server keeps only its hash. Absent when the link was made
    /// without a token (the `/create` convenience path).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub creator_token: Option<String>,
    /// The contents as the local-history row draws them, as a tree it
    /// paints: a redirect's destination in the preview's dress
    /// (`views::url_display`), or the opening of a Text link with its hidden
    /// characters marked (`views::text_display`). Absent for Text with
    /// nothing to mark.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display: Option<serde_json::Value>,
    /// For Text with hidden characters, one entry per character naming it,
    /// which a mark in the row opens. Absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cast: Option<serde_json::Value>,
    /// For a file, what it was kept as. Absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<FileInfo>,
    /// The terms in effect when this link was created — version id and the
    /// SHA-256 fingerprint of their canonical text (see `/legal`). Kept by the
    /// client, this is the creator's receipt of what they accepted; the terms
    /// hash chain alone proves nothing to a fresh visitor, so these stored
    /// copies are the witnesses.
    pub terms: crate::legal::TermsReceipt,
}

#[derive(Serialize)]
pub struct ApiLink {
    pub name: String,
    pub kind: String,
    pub url: String,
    /// The destination, for redirect links. Absent for limited (single-use)
    /// links, whose payload is only disclosed by spending the use, unless the
    /// request carries the link's creator token.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// The body for Text links. Reading it here does not count against
    /// `max_uses` — which is exactly why it is absent for limited links, unless
    /// the request carries the link's creator token.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// The file, for file links, on the same terms. Its bytes are at
    /// `file.path`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<FileInfo>,
    /// For a file link whose file is still on its way: how far it has come.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arriving: Option<files::Progress>,
    /// Uses spent. Only ever 0 or 1: it exists to gate a one-time link, not to
    /// count views -- no per-link view counter exists anywhere in YuioLink.
    pub uses: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_uses: Option<i64>,
    pub created_at: String,
    pub expires_at: String,
    /// The contents as a history row draws them, sent only when asked
    /// (`?display=true`) and only with the contents themselves. For Text,
    /// all of it, not the row's opening. See [`CreateResponse::display`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display: Option<serde_json::Value>,
    /// See [`CreateResponse::cast`]; sent with `display`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cast: Option<serde_json::Value>,
}

/// The read API's query: whether to add the row's display tree.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadQuery {
    #[serde(default)]
    display: bool,
}

pub enum ApiError {
    NotFound,
    BadRequest(Vec<FieldError>),
    TooManyRequests,
    Internal,
}

impl From<CreateError> for ApiError {
    fn from(e: CreateError) -> Self {
        match e {
            CreateError::BadRequest(errors) => ApiError::BadRequest(errors),
            CreateError::Internal => ApiError::Internal,
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            // A 400 reports every collected problem: `error` stays the one-string
            // summary older clients read; `errors` carries the per-field breakdown.
            ApiError::BadRequest(errors) => {
                let body = serde_json::json!({
                    "error": join_messages(&errors, " "),
                    "errors": errors,
                });
                return (StatusCode::BAD_REQUEST, Json(body)).into_response();
            }
            ApiError::NotFound => (StatusCode::NOT_FOUND, "not found"),
            ApiError::TooManyRequests => (StatusCode::TOO_MANY_REQUESTS, RATE_LIMIT_MSG),
            ApiError::Internal => (StatusCode::INTERNAL_SERVER_ERROR, "internal error"),
        };
        (status, Json(serde_json::json!({ "error": message }))).into_response()
    }
}

/// `GET /help` — the usage page. Static apart from the host it prints in the
/// `curl` examples, which comes from the configured base URL so a copied command
/// targets the instance the reader is actually on.
pub async fn help(State(state): State<AppState>) -> Response {
    Html(views::help_page(&state.base_url).into_string()).into_response()
}

/// `GET /demo` — every way YuioLink shows hidden characters, on sample text:
/// live copies of the create form's field. Fully static.
pub async fn demo() -> Response {
    Html(views::demo_page().into_string()).into_response()
}

/// `GET /demo/text` — a text link's page on sample text. Touches no database.
pub async fn demo_text(State(state): State<AppState>) -> Response {
    let base_host = views::host_from_base(&state.base_url);
    Html(views::demo_text_page(base_host).into_string()).into_response()
}

/// `GET /demo/redirect` — a redirect's preview page on a sample address.
/// Touches no database.
pub async fn demo_redirect(State(state): State<AppState>) -> Response {
    let base_host = views::host_from_base(&state.base_url);
    Html(views::demo_redirect_page(base_host).into_string()).into_response()
}

/// `GET /colophon` — the license and the third-party attributions. Fully static:
/// nothing on it depends on the instance, unlike `/help` and its `curl` examples.
pub async fn colophon() -> Response {
    Html(views::colophon_page().into_string()).into_response()
}

/// `GET /legal` — who provides the service, what it stores, and the terms it is
/// offered under. Fully static, like the colophon; the contact addresses are
/// placeholders until publishable ones exist.
pub async fn legal(State(state): State<AppState>) -> Response {
    Html(crate::legal::legal_page(&state.base_url).into_string()).into_response()
}

/// `GET /legal/{version}` — one version of the terms, current or archived,
/// plus `<id>.txt` for a version's canonical plain text (the bytes the hash
/// chain fingerprints; `curl | sha256sum` verifies it). The archive ships in
/// the binary (see `legal::VERSIONS`), so past terms stay readable without
/// depending on anything outside this server.
pub async fn legal_version(State(state): State<AppState>, Path(version): Path<String>) -> Response {
    if let Some(id) = version.strip_suffix(".txt") {
        return match crate::legal::canonical_txt(id) {
            Some(txt) => {
                ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], txt).into_response()
            }
            None => AppError::NotFound.into_response(),
        };
    }
    match crate::legal::legal_version_page(&state.base_url, &version) {
        Some(page) => Html(page.into_string()).into_response(),
        None => AppError::NotFound.into_response(),
    }
}

/// `GET /license` — the license texts built into the binary (see
/// `licenses`), one heading each, with a contents list.
pub async fn license() -> Response {
    Html(crate::licenses::page().into_string()).into_response()
}

/// `GET /license.txt` — the same texts as one plain file. Shown in the
/// browser; saved, it is named for whose licenses they are.
pub async fn license_txt() -> Response {
    (
        [
            (
                header::CONTENT_TYPE,
                "text/plain; charset=utf-8".to_string(),
            ),
            (
                header::CONTENT_DISPOSITION,
                format!("inline; filename=\"{}\"", crate::licenses::FILE_NAME),
            ),
        ],
        crate::licenses::text(),
    )
        .into_response()
}

/// `GET /stats` — the public, aggregate-only counters. Reads three cheap queries
/// and renders them; a failure on any one degrades to zeroes rather than a 500,
/// since a broken counter is never worth an error page.
pub async fn stats(State(state): State<AppState>) -> Response {
    let live = db::live_count(&state.pool).await.unwrap_or(0);
    let totals = db::stat_totals(&state.pool).await.unwrap_or_default();
    let recent = db::stat_recent(&state.pool, 7).await.unwrap_or_default();

    // Fold the (day, metric, count) rows into one row per day: created (any type)
    // and opened. Days with no activity simply do not appear.
    let mut days: Vec<(String, i64, i64)> = Vec::new();
    for (day, metric, count) in recent {
        let row = match days.iter_mut().find(|(d, _, _)| *d == day) {
            Some(row) => row,
            None => {
                days.push((day, 0, 0));
                days.last_mut().expect("just pushed")
            }
        };
        match metric.as_str() {
            "created_public" | "created_secret" | "created_once" => row.1 += count,
            "opened" => row.2 += count,
            _ => {}
        }
    }

    Html(
        views::stats_page(&views::StatsView {
            live,
            totals: &totals,
            days: &days,
        })
        .into_string(),
    )
    .into_response()
}

/// `POST /api/v0/links` — create a link. Returns `201 Created` with a
/// `Location` header pointing at the new resource. This is the surface JS uses
/// for an in-place result (and the one a third-party client targets).
pub async fn api_create_link(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateRequest>,
) -> Result<impl IntoResponse, ApiError> {
    if !state.limiter.allow(&client_key(&headers)) {
        return Err(ApiError::TooManyRequests);
    }

    // Named one per field, in the same batch shape as every other validation
    // error, so a caller fixes all of them in one round-trip.
    if !req.unknown.is_empty() {
        return Err(ApiError::BadRequest(
            req.unknown.into_keys().map(FieldError::unknown).collect(),
        ));
    }

    let ttl_seconds = req.ttl_seconds.unwrap_or(DEFAULT_TTL_SECS);
    let creator_token = yuiolink_core::generate_token();
    let created = create_link(
        &state,
        Some(req.kind.as_str()),
        &req.content,
        Ok(ttl_seconds),
        Ok(req.max_uses),
        req.secret,
        Some(&creator_token),
    )
    .await?;

    let row = display_of(&created);
    let inserted = created.link;
    let url = format!("{}{}", state.base_url, inserted.name);
    let location = format!("{}api/v0/links/{}", state.base_url, inserted.name);
    Ok((
        StatusCode::CREATED,
        [(header::LOCATION, location)],
        Json(CreateResponse {
            name: inserted.name,
            url,
            expires_at: inserted.expires_at,
            words: inserted.words,
            creator_token: Some(creator_token),
            display: row.display,
            cast: row.cast,
            file: None,
            terms: crate::legal::receipt(),
        }),
    ))
}

/// Pull a bearer token out of the `Authorization` header, if present.
pub fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

/// `DELETE /api/v0/links/:name` — withdraw a link, authorized by the per-link
/// secret from creation sent as `Authorization: Bearer <token>`. Returns
/// `204 No Content` on success. Withdrawing does not free the name: it tombstones
/// the row (it then resolves as 410 Gone) and the name stays reserved until
/// expiry, so it cannot be silently repurposed. A missing/wrong token or unknown
/// name both return `404` so the endpoint reveals nothing about which links exist.
pub async fn api_delete_link(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let token = bearer_token(&headers).ok_or(ApiError::NotFound)?;
    let deleted = db::delete_link(&state.pool, &name, token)
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "failed to delete link");
            ApiError::Internal
        })?;
    if deleted {
        // Its file goes now, not at the next sweep. A failure is only logged: the
        // link is withdrawn either way, and the sweep tries again.
        if let Err(e) = files::sweep(&state.pool, &state.files).await {
            tracing::error!(error = %e, "file sweep failed");
        }
        // And whoever opened it cannot open it again.
        state.again.forget_link(&name);
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

/// `GET /api/v0/links/:name` — read a link (the REST "expand"). Safe and
/// idempotent: it does NOT count a hit or consume `max_uses`. Because of that, a
/// **limited** (single-use) link answers with metadata only — returning its
/// destination or body here would let anyone who learns the name read a one-time
/// link repeatedly without spending the use, silently defeating the
/// burn-after-read tamper evidence the reveal flow exists to provide. Consuming
/// stays exclusive to `POST /:name/reveal`.
///
/// The one exception is the link's creator, proven by the creator token as
/// `Authorization: Bearer <token>`: they already know what the link holds, so
/// reading it back tells nobody anything new, and the use stays unspent. A
/// wrong token is not an error; the answer is the one without it.
pub async fn api_get_link(
    State(state): State<AppState>,
    Path(name): Path<String>,
    query: Result<Query<ReadQuery>, axum::extract::rejection::QueryRejection>,
    headers: HeaderMap,
) -> Result<Json<ApiLink>, ApiError> {
    let Ok(Query(query)) = query else {
        return Err(ApiError::BadRequest(vec![FieldError {
            field: Cow::Borrowed("display"),
            message: "The only query is `display`, set to `true` or `false`.".to_owned(),
        }]));
    };
    let internal = |e: sqlx::Error| {
        tracing::error!(error = %e, "failed to read link");
        ApiError::Internal
    };
    let d = db::get_link_live(&state.pool, &name)
        .await
        .map_err(internal)?
        .ok_or(ApiError::NotFound)?;

    let disclosed = match (d.max_uses.is_some(), bearer_token(&headers)) {
        (false, _) => true,
        (true, Some(token)) => db::is_creator(&state.pool, &d.name, token)
            .await
            .map_err(internal)?,
        (true, None) => false,
    };
    let (target, content) = match (d.kind.as_str(), disclosed) {
        (_, false) => (None, None),
        ("redirect", true) => (Some(d.content.clone()), None),
        ("text", true) => (None, Some(d.content.clone())),
        _ => (None, None),
    };
    // Only beside the contents: the tree is the contents, drawn.
    let kind = match d.kind.as_str() {
        "redirect" => Some(Kind::Redirect),
        "text" => Some(Kind::Text),
        _ => None,
    };
    let file = disclosed
        .then(|| FileInfo::of_link(&d))
        .flatten()
        .map(|f| f.without_paths_if(d.max_uses.is_some()));
    let row = match kind {
        Some(kind) if query.display && disclosed => row_display(kind, &d.content, true),
        _ => RowDisplay::default(),
    };

    Ok(Json(ApiLink {
        arriving: arriving(&state, &d),
        url: format!("{}{}", state.base_url, d.name),
        name: d.name,
        kind: d.kind,
        target,
        content,
        file,
        uses: d.uses,
        max_uses: d.max_uses,
        created_at: d.created_at,
        expires_at: d.expires_at,
        display: row.display,
        cast: row.cast,
    }))
}

// --------------------------------------------------------------------------
// Static assets (embedded in the binary so the package is self-contained)
// --------------------------------------------------------------------------

macro_rules! static_asset {
    ($name:ident, $file:literal, $mime:literal) => {
        pub async fn $name() -> impl IntoResponse {
            (
                [
                    (header::CONTENT_TYPE, $mime),
                    // A year, and immutable. Safe only because every reference
                    // to these files carries `?v=<version>-<fingerprint>` (see
                    // `asset_url` in views): any rebuild with changed bytes
                    // changes the query, which is a different cache key, so a
                    // client never has to be told to re-check. Without that
                    // stamping this would strand a stale asset in caches for a
                    // year.
                    (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
                ],
                include_str!(concat!("../static/", $file)),
            )
        }
    };
}

static_asset!(app_css, "app.css", "text/css; charset=utf-8");
static_asset!(app_js, "app.js", "text/javascript; charset=utf-8");
static_asset!(text_js, "text.js", "text/javascript; charset=utf-8");
static_asset!(preview_js, "preview.js", "text/javascript; charset=utf-8");
static_asset!(again_js, "again.js", "text/javascript; charset=utf-8");
static_asset!(arriving_js, "arriving.js", "text/javascript; charset=utf-8");
// Built by tools/photo-reader; app.js loads it with the first photo chosen.
static_asset!(photo_js, "photo.js", "text/javascript; charset=utf-8");

/// `GET /static/variations.json`: the registered variation sequences outside
/// the emoji list (`variation::client_table`), which app.js fetches only when
/// the create form holds a selector. Cached like the files above: the page
/// links it through `asset_url`, whose fingerprint covers these bytes too.
pub async fn variations_json() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        crate::variation::client_table(),
    )
}

/// `GET /static/joining.json`: the Unicode ranges behind the joiners that are
/// ordinary spelling (`joining::client_table`), which app.js fetches only when
/// the create form holds a joiner. Cached like variations.json, under the same
/// fingerprint.
pub async fn joining_json() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        crate::joining::client_table(),
    )
}

/// `GET /static/details.json`: the hidden details of a photo that can come along
/// (`details::client_table`), which app.js fetches with the first photo chosen.
/// Cached like the two above.
pub async fn details_json() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        crate::details::client_table(),
    )
}

/// `GET /api/v0/openapi.yaml` — the API description, embedded from
/// `server/openapi.yaml` (inside the crate, so the container build context has
/// it) so the served spec always matches the built binary.
pub async fn openapi_yaml() -> impl IntoResponse {
    (
        [
            // RFC 9512 media type for YAML.
            (header::CONTENT_TYPE, "application/yaml"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        include_str!("../openapi.yaml"),
    )
}

/// `GET /robots.txt` — allow crawling the landing page, static assets, and the
/// wordlist, but bar every link page: a crawled public link would end up in a
/// search index, defeating "nothing indexes the name" for everyone. The link
/// pages also carry a noindex meta as a belt-and-braces for crawlers that got
/// a URL from elsewhere.
pub async fn robots_txt() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        "User-agent: *\nAllow: /$\nAllow: /static/\nAllow: /wordlist.txt\nDisallow: /\n",
    )
}

/// `GET /wordlist.txt` — the curated wordlist behind every link name, one word
/// per line. The create page's Public note links here so "anyone can run the
/// whole list" is verifiable, not just asserted.
pub async fn wordlist_txt() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        yuiolink_core::words().join("\n") + "\n",
    )
}

#[cfg(test)]
pub mod tests {
    use super::*;

    #[test]
    fn parse_plain_body_extracts_trailing_options() {
        let p = parse_plain_body("url=https://example.com&ttl=15m");
        assert_eq!(p.content, "https://example.com");
        assert_eq!(p.ttl.as_deref(), Some("15m"));
        assert!(p.uses.is_none());

        let p = parse_plain_body("url=https://example.com&ttl=1d&uses=1");
        assert_eq!(p.content, "https://example.com");
        assert_eq!(p.ttl.as_deref(), Some("1d"));
        assert_eq!(p.uses.as_deref(), Some("1"));
    }

    #[test]
    fn parse_plain_body_keeps_url_query_string() {
        // The URL's own &-query survives; only trailing ttl/uses are peeled.
        let p = parse_plain_body("url=https://x.com/?a=1&b=2&ttl=2h");
        assert_eq!(p.content, "https://x.com/?a=1&b=2");
        assert_eq!(p.ttl.as_deref(), Some("2h"));
    }

    /// `curl --data-urlencode url=<url>` is the correct way to send a URL that
    /// contains `&`, `=`, or a space, and the endpoint has to be able to read
    /// what it produces. Before this, the encoded value never looked like a URL
    /// at all, so it was stored as a double-encoded Text link.
    #[test]
    fn a_form_encoded_field_is_decoded_once() {
        for original in [
            "https://example.com/?a=1&b=2",
            "https://example.com/a%20b",
            "https://example.com/r?next=https%3A%2F%2Fother.example%2F",
            "mailto:a@b.example?subject=Hi&body=x",
        ] {
            // What `--data-urlencode` puts on the wire: encoded exactly once.
            let body = format!("url={}&ttl=1d", urlencode(original));
            let p = parse_plain_body(&body);
            assert_eq!(p.content, original, "round trip of {original}");
            assert_eq!(p.ttl.as_deref(), Some("1d"));
        }
    }

    #[test]
    fn a_plus_is_left_alone_and_a_bodiless_body_is_untouched() {
        // A `+` in an unencoded URL is a character somebody typed; curl's own
        // --data-urlencode writes a space as %20 and a plus as %2B, so nothing
        // is gained by reading `+` as a space and a real query is lost.
        let p = parse_plain_body("url=https://example.com/?q=a+b");
        assert_eq!(p.content, "https://example.com/?q=a+b");

        // `--data-binary @file` has no field name: raw bytes for a Text link,
        // and a log full of `%` is not a form.
        let p = parse_plain_body("50%20 done\nnext: 90%");
        assert_eq!(p.content, "50%20 done\nnext: 90%");
    }

    #[test]
    fn parse_plain_body_keeps_text_verbatim() {
        // A file dump keeps its internal newlines; only the trailing ttl is peeled.
        let p = parse_plain_body("just some\nnotes from a file\n&ttl=1d");
        assert_eq!(p.content, "just some\nnotes from a file\n");
        assert_eq!(p.ttl.as_deref(), Some("1d"));
    }

    #[test]
    fn parse_duration_units() {
        assert_eq!(parse_duration("60"), Some(60));
        assert_eq!(parse_duration("15m"), Some(900));
        assert_eq!(parse_duration("2h"), Some(7200));
        assert_eq!(parse_duration("3d"), Some(259200));
        assert_eq!(parse_duration("nope"), None);
        assert_eq!(parse_duration(""), None);
        // Overflow must read as invalid, not wrap into an accidental TTL.
        assert_eq!(parse_duration("99999999999999999d"), None);
        assert_eq!(parse_duration("-1h"), None);
    }

    #[test]
    fn parse_custom_ttl_bounds_and_units() {
        assert_eq!(parse_custom_ttl(Some("5"), Some("m")), Ok(300));
        assert_eq!(parse_custom_ttl(Some("2"), Some("h")), Ok(7200));
        assert_eq!(parse_custom_ttl(Some("3"), Some("d")), Ok(259200));
        assert!(parse_custom_ttl(None, Some("m")).is_err());
        assert!(parse_custom_ttl(Some("x"), Some("m")).is_err());
        // Saturates instead of overflowing; check_ttl rejects it afterwards.
        assert_eq!(
            parse_custom_ttl(Some(&i64::MAX.to_string()), Some("d")),
            Ok(i64::MAX)
        );
    }

    // ----------------------------------------------------------------------
    // HTTP-level flow tests (the always-preview model end to end)
    // ----------------------------------------------------------------------

    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use std::sync::atomic::{AtomicU32, Ordering};
    use tower::ServiceExt;

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    pub async fn test_state() -> AppState {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("yuiolink-web-{}-{n}.db", std::process::id()));
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
        AppState {
            pool: db::connect(path.to_str().unwrap()).await.unwrap(),
            base_url: Arc::from("http://yuio.test/"),
            max_ttl_secs: 604800,
            secret: Arc::from(b"test-secret".as_slice()),
            occupancy: Arc::new(std::array::from_fn(|_| {
                std::sync::atomic::AtomicU64::new(0)
            })),
            limiter: Arc::new(RateLimiter::new()),
            networks: Arc::new(Networks {
                trusted: crate::access::parse_networks("192.0.2.0/24").unwrap(),
                proxies: crate::access::parse_networks("127.0.0.1").unwrap(),
            }),
            again: again::Keys::default(),
            files: files::tests::test_store(200_000, 500_000),
        }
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

    async fn send(state: &AppState, req: Request<Body>) -> (StatusCode, HeaderMap, String) {
        let resp = router(state.clone()).oneshot(req).await.unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (status, headers, String::from_utf8(bytes.to_vec()).unwrap())
    }

    pub fn get(uri: &str) -> Request<Body> {
        Request::builder().uri(uri).body(Body::empty()).unwrap()
    }

    fn post(uri: &str) -> Request<Body> {
        Request::builder()
            .method("POST")
            .uri(uri)
            .body(Body::empty())
            .unwrap()
    }

    async fn uses(state: &AppState, name: &str) -> i64 {
        db::get_link_any(&state.pool, name)
            .await
            .unwrap()
            .unwrap()
            .uses
    }

    #[tokio::test]
    async fn unlimited_redirect_previews_and_links_out_directly() {
        let st = test_state().await;
        let l = db::insert_link(
            &st.pool,
            redirect("https://example.com/x", None),
            &db::EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();

        // GET previews: 200 interstitial, full URL, and Continue is a real
        // anchor carrying the destination — not a form. The form was what CSP
        // `form-action 'self'` blocked at the redirect hop.
        let (s, _, body) = send(&st, get(&format!("/{}", l.name))).await;
        assert_eq!(s, StatusCode::OK);
        assert!(
            body.contains("Continue to example.com"),
            "interstitial body: {body}"
        );
        assert!(
            body.contains(r#"href="https://example.com/x""#),
            "Continue must be an <a href>: {body}"
        );
        // The name is a random word, so match the whole route: a bare "/go"
        // would also fire on a link named "gong".
        assert!(
            !body.contains(&format!("/{}/go", l.name)),
            "the consume POST is gone: {body}"
        );
        assert_eq!(uses(&st, &l.name).await, 0);

        // And nothing takes the post it used to be.
        let (s, _, _) = send(&st, post(&format!("/{}/go", l.name))).await;
        assert_eq!(s, StatusCode::METHOD_NOT_ALLOWED);
    }

    /// The form's post, with what it asks of a reload.
    fn reveal_for(name: &str, again: &str) -> Request<Body> {
        Request::builder()
            .method("POST")
            .uri(format!("/{name}/reveal"))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(format!("again={again}")))
            .unwrap()
    }

    /// The same browser asking for `path`, with every cookie it was given.
    fn with_cookies(method: &str, path: &str, cookies: &str, body: String) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(path)
            .header("cookie", cookies)
            .body(Body::from(body))
            .unwrap()
    }

    fn cookies_of(h: &HeaderMap) -> String {
        let all = h.get_all("set-cookie").iter();
        let all = all.map(|c| c.to_str().unwrap().split(';').next().unwrap());
        all.collect::<Vec<_>>().join("; ")
    }

    /// The locked copy a revealed page carries.
    fn locked_in(page: &str) -> Option<String> {
        let (_, rest) = page.split_once("data-locked=\"")?;
        Some(rest.split('"').next()?.to_owned())
    }

    async fn once_text(st: &AppState, content: &str) -> String {
        let link = NewLink {
            kind: "text",
            content,
            ..redirect("", Some(1))
        };
        let made = db::insert_link(&st.pool, link, &db::EMPTY_OCCUPANCY).await;
        made.unwrap().name
    }

    #[tokio::test]
    async fn a_reload_shows_a_one_time_text_again_while_asked_to() {
        let st = test_state().await;
        let name = once_text(&st, "under the blue pot").await;
        let path = format!("/{name}");
        let (_, h, _) = send(&st, reveal_for(&name, "600")).await;
        let cookies = cookies_of(&h);
        assert!(cookies.contains("yl_again="), "{cookies}");

        // The first look deletes it from the database, as ever, and carries the copy.
        let (_, _, page) = send(&st, with_cookies("GET", &path, &cookies, String::new())).await;
        assert!(page.contains("under the blue pot"));
        let locked = locked_in(&page).expect("the page carries a locked copy");
        let left = db::get_link_any(&st.pool, &name).await.unwrap().unwrap();
        assert_eq!(left.content, "");

        // A reload gets a page with nothing in it, which sends the copy back.
        let (s, _, page) = send(&st, with_cookies("GET", &path, &cookies, String::new())).await;
        assert_eq!(s, StatusCode::OK);
        assert!(page.contains("again-here") && !page.contains("blue pot"));
        let again = format!("{path}/again");
        let ask = |cookies: &str, body: String| with_cookies("POST", &again, cookies, body);
        let body = format!("locked={locked}");
        let (s, _, page) = send(&st, ask(&cookies, body.clone())).await;
        assert_eq!(s, StatusCode::OK);
        assert!(page.contains("under the blue pot") && locked_in(&page).is_none());

        // The copy alone opens nothing, and neither does the key alone.
        let (s, _, page) = send(&st, ask("yl_again=guessed", body.clone())).await;
        assert_eq!(s, StatusCode::GONE);
        assert!(!page.contains("blue pot"));
        let (s, _, _) = send(&st, ask(&cookies, "locked=yl1.AAAA.AAAA".into())).await;
        assert_eq!(s, StatusCode::GONE);
        // Nor does any other browser see more than that it is gone.
        let (s, _, _) = send(&st, get(&path)).await;
        assert_eq!(s, StatusCode::GONE);

        // Delete Now.
        let forget = with_cookies("POST", &format!("{path}/forget"), &cookies, String::new());
        let (s, h, _) = send(&st, forget).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        assert!(cookies_of(&h).starts_with("yl_again="));
        let (s, _, _) = send(&st, ask(&cookies, body)).await;
        assert_eq!(s, StatusCode::GONE);
        let (s, _, _) = send(&st, with_cookies("GET", &path, &cookies, String::new())).await;
        assert_eq!(s, StatusCode::GONE);
    }

    #[tokio::test]
    async fn a_reload_shows_nothing_unless_asked_to() {
        let st = test_state().await;
        for asked in ["off", "pin", "", "999999"] {
            let name = once_text(&st, "under the blue pot").await;
            let (_, h, _) = send(&st, reveal_for(&name, asked)).await;
            let cookies = cookies_of(&h);
            assert!(!cookies.contains("yl_again="), "{asked}: {cookies}");
            let look = || with_cookies("GET", &format!("/{name}"), &cookies, String::new());
            let (_, _, page) = send(&st, look()).await;
            assert!(page.contains("blue pot") && locked_in(&page).is_none());
            assert!(page.contains("bring it back"));
            assert_eq!(send(&st, look()).await.0, StatusCode::GONE);
        }
    }

    #[tokio::test]
    async fn a_reload_works_no_longer_than_the_link_would_have() {
        let st = test_state().await;
        let link = NewLink {
            ttl_seconds: 120,
            ..redirect("https://example.com/", Some(1))
        };
        let made = db::insert_link(&st.pool, link, &db::EMPTY_OCCUPANCY).await;
        let name = made.unwrap().name;
        let (_, h, _) = send(&st, reveal_for(&name, "3600")).await;
        let id = cookie(
            &HeaderMap::from_iter([(header::COOKIE, cookies_of(&h).parse().unwrap())]),
            "yl_again",
        );
        let until = st.again.until(&id.unwrap(), &name, now_unix()).unwrap();
        assert!(until <= now_unix() + 121, "{until}");
    }

    #[tokio::test]
    async fn withdrawing_a_link_ends_its_reloads() {
        let st = test_state().await;
        let link = NewLink {
            creator_token: Some("mine"),
            ..redirect("https://example.com/", Some(1))
        };
        let made = db::insert_link(&st.pool, link, &db::EMPTY_OCCUPANCY).await;
        let name = made.unwrap().name;
        let (_, h, _) = send(&st, reveal_for(&name, "600")).await;
        let cookies = cookies_of(&h);
        send(
            &st,
            with_cookies("GET", &format!("/{name}"), &cookies, String::new()),
        )
        .await;
        let withdraw = Request::builder()
            .method("DELETE")
            .uri(format!("/api/v0/links/{name}"))
            .header("authorization", "Bearer mine")
            .body(Body::empty())
            .unwrap();
        assert_eq!(send(&st, withdraw).await.0, StatusCode::NO_CONTENT);
        let look = with_cookies("GET", &format!("/{name}"), &cookies, String::new());
        assert_eq!(send(&st, look).await.0, StatusCode::GONE);
    }

    #[tokio::test]
    async fn one_time_reveal_flow_then_gone() {
        let st = test_state().await;
        let l = db::insert_link(
            &st.pool,
            redirect("https://secret.example.com/zzz-gated-path", Some(1)),
            &db::EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();

        // GET previews blind: a Reveal button and nothing else. Not the path,
        // and not the domain either — disclosing the domain would let a holder
        // learn where the link points without burning the use, and the burn is
        // the whole tamper-evidence.
        let (s, _, body) = send(&st, get(&format!("/{}", l.name))).await;
        assert_eq!(s, StatusCode::OK);
        assert!(body.contains("Reveal Destination"));
        assert!(body.contains("The destination is shown when revealed."));
        assert!(
            !body.contains("zzz-gated-path"),
            "path must be gated: {body}"
        );
        assert!(
            !body.contains("secret.example.com"),
            "the domain must be gated too: {body}"
        );
        assert_eq!(uses(&st, &l.name).await, 0);

        // POST /reveal consumes once and 303s to the clean /:name URL, with the
        // capability token in a Set-Cookie header (not the URL).
        let (s, h, _) = send(&st, post(&format!("/{}/reveal", l.name))).await;
        assert_eq!(s, StatusCode::SEE_OTHER);
        let loc = h.get("location").unwrap().to_str().unwrap().to_string();
        assert_eq!(loc, format!("/{}", l.name));
        let set_cookie = h.get("set-cookie").unwrap().to_str().unwrap();
        assert!(set_cookie.starts_with("yl_reveal="));
        let cookie = set_cookie.split(';').next().unwrap().to_string();
        assert_eq!(uses(&st, &l.name).await, 1);

        // The revealed GET (carrying the cookie) shows the full URL and, in doing
        // so, deletes it from the server: it does NOT count a second hit, but a
        // repeat visit with the same cookie now finds the content already gone.
        let revealed_get = |c: &str| {
            Request::builder()
                .uri(loc.as_str())
                .header("cookie", c)
                .body(Body::empty())
                .unwrap()
        };
        let (s, h, body) = send(&st, revealed_get(&cookie)).await;
        assert_eq!(s, StatusCode::OK);
        assert!(body.contains("zzz-gated-path"), "revealed body: {body}");
        assert_eq!(uses(&st, &l.name).await, 1);
        // The cookie's whole job was surviving one redirect hop, so the render
        // that spends it also expires it: lifetime = one request.
        let cleared = h.get("set-cookie").unwrap().to_str().unwrap();
        assert!(cleared.starts_with("yl_reveal=;"), "{cleared}");
        assert!(cleared.contains("Max-Age=0"), "{cleared}");

        let (s, _, body) = send(&st, revealed_get(&cookie)).await;
        assert_eq!(s, StatusCode::GONE, "second render with the same cookie");
        assert!(!body.contains("zzz-gated-path"));
        assert_eq!(uses(&st, &l.name).await, 1);

        // Without the cookie the link is spent: 410 Gone, content not shown.
        let (s, _, body) = send(&st, get(&format!("/{}", l.name))).await;
        assert_eq!(s, StatusCode::GONE);
        assert!(body.contains("410"));
        assert!(!body.contains("zzz-gated-path"));
    }

    /// The no-JS form undoes the browser's CRLF line breaks; the JSON API keeps
    /// the sender's bytes, carriage returns included.
    #[tokio::test]
    async fn only_the_form_turns_crlf_back_into_lf() {
        let st = test_state().await;
        let (s, _, body) = send(
            &st,
            post_body(
                "/",
                "content=one%0D%0Atwo%0D%0A&kind=text&ttl_custom=1&ttl_unit=h",
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "body: {body}");
        let at = body
            .find("http://yuio.test/")
            .expect("result names the link")
            + 17;
        let name: String = body[at..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        let d = db::get_link_live(&st.pool, &name).await.unwrap().unwrap();
        assert_eq!(d.content, "one\ntwo\n");

        let req = Request::builder()
            .method("POST")
            .uri("/api/v0/links")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"kind":"text","content":"one\r\ntwo\r\n"}"#))
            .unwrap();
        let (s, _, out) = send(&st, req).await;
        assert_eq!(s, StatusCode::CREATED, "{out}");
        let name = serde_json::from_str::<serde_json::Value>(&out).unwrap()["name"]
            .as_str()
            .unwrap()
            .to_string();
        let d = db::get_link_live(&st.pool, &name).await.unwrap().unwrap();
        assert_eq!(d.content, "one\r\ntwo\r\n");
    }

    /// The name of the link a no-JS result page announces.
    fn created_name(body: &str) -> String {
        let at = body
            .find("http://yuio.test/")
            .expect("result names the link")
            + 17;
        body[at..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect()
    }

    /// Hidden characters that hide things stop the no-JS form at a second
    /// step: nothing is stored, and the step carries the person's choices.
    #[tokio::test]
    async fn the_form_asks_before_storing_hidden_characters() {
        let st = test_state().await;
        for answer in ["", "&hidden_chars=maybe"] {
            let (s, _, body) = send(
                &st,
                post_body(
                    "/",
                    &format!("content=sig%E2%80%8Bned%C2%A0now&ttl_custom=1&ttl_unit=h&link_type=once{answer}"),
                ),
            )
            .await;
            assert_eq!(s, StatusCode::OK, "body: {body}");
            assert!(body.contains("Remove and Create"), "{body}");
            assert!(body.contains("This text holds 1 hidden character."));
            assert!(body.contains("It also holds 1 special character"));
            assert!(!body.contains("http://yuio.test/"), "a link was made");
            assert!(body.contains(r#"name="ttl_seconds" value="3600""#));
            assert!(body.contains(r#"name="link_type" value="once""#));
            assert!(body.contains(r#"value="remove""#) && body.contains(r#"value="keep""#));
            // Every entry shows, script or not, and the soft kinds are gray.
            assert!(body.contains(r#"<div class="pv-cast whole">"#));
            assert!(body.contains(r#"<div class="entry soft" data-name="u00a0""#));
            assert!(body.contains(r#"<span class="hid soft" data-label="no-break space""#));
        }
    }

    /// The soft kinds alone, the joiners inside an emoji, and the joiners
    /// spelling puts in words (Persian "mi-khaham", a Hindi conjunct) are
    /// created in one step, as before.
    #[tokio::test]
    async fn the_form_creates_soft_kinds_and_emoji_in_one_step() {
        let st = test_state().await;
        for content in [
            "a%C2%A0b%C2%ADc",
            "%F0%9F%91%A8%E2%80%8D%F0%9F%91%A9",
            "%D9%85%DB%8C%E2%80%8C%D8%AE%D9%88%D8%A7%D9%87%D9%85",
            "%E0%A4%95%E0%A5%8D%E2%80%8D%E0%A4%B7",
        ] {
            let (s, _, body) = send(
                &st,
                post_body("/", &format!("content={content}&ttl_custom=1&ttl_unit=h")),
            )
            .await;
            assert_eq!(s, StatusCode::OK, "body: {body}");
            created_name(&body);
        }
    }

    /// In an address an emoji's joiners are marked, as its preview card marks
    /// them, so the step asks, and Remove takes them out.
    #[tokio::test]
    async fn an_address_asks_about_an_emojis_joiners() {
        let st = test_state().await;
        let text =
            "content=https://example.com/%F0%9F%91%A8%E2%80%8D%F0%9F%91%A9&ttl_custom=1&ttl_unit=h";
        let (s, _, body) = send(&st, post_body("/", text)).await;
        assert_eq!(s, StatusCode::OK, "body: {body}");
        assert!(
            body.contains("This address holds 1 hidden character."),
            "{body}"
        );
        let (s, _, body) = send(&st, post_body("/", &format!("{text}&hidden_chars=remove"))).await;
        assert_eq!(s, StatusCode::OK, "body: {body}");
        let d = db::get_link_live(&st.pool, &created_name(&body))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d.content, "https://example.com/%F0%9F%91%A8%F0%9F%91%A9");
    }

    /// Remove takes out what the step counted and keeps the soft kinds; Keep
    /// stores the text as written.
    #[tokio::test]
    async fn the_steps_answers_remove_or_keep() {
        let st = test_state().await;
        let text = "content=a%E2%80%8Bb%C2%A0c%E2%80%A8d&ttl_custom=1&ttl_unit=h";
        for (answer, stored) in [
            ("remove", "ab\u{a0}c\nd"),
            ("keep", "a\u{200b}b\u{a0}c\u{2028}d"),
        ] {
            let (s, _, body) = send(
                &st,
                post_body("/", &format!("{text}&hidden_chars={answer}")),
            )
            .await;
            assert_eq!(s, StatusCode::OK, "body: {body}");
            let d = db::get_link_live(&st.pool, &created_name(&body))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(d.content, stored, "{answer}");
        }
    }

    /// A joiner in a domain makes the address Text; the step calls it an
    /// address only once it is one, and Remove makes it a redirect again.
    #[tokio::test]
    async fn removing_a_joiner_from_a_domain_makes_a_redirect() {
        let st = test_state().await;
        let url = "content=https%3A%2F%2Fexa%E2%80%8Dmple.com%2Flogin&ttl_custom=1&ttl_unit=h";
        let (_, _, body) = send(&st, post_body("/", url)).await;
        assert!(
            body.contains("This text holds 1 hidden character."),
            "{body}"
        );
        let (_, _, body) = send(&st, post_body("/", &format!("{url}&hidden_chars=remove"))).await;
        let d = db::get_link_live(&st.pool, &created_name(&body))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (d.kind.as_str(), d.content.as_str()),
            ("redirect", "https://example.com/login")
        );

        let path = "content=https%3A%2F%2Fexample.com%2Flo%E2%80%8Dgin&ttl_custom=1&ttl_unit=h";
        let (_, _, body) = send(&st, post_body("/", path)).await;
        assert!(
            body.contains("This address holds 1 hidden character."),
            "{body}"
        );
    }

    fn post_body(uri: &str, body: &str) -> Request<Body> {
        Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    /// Percent-encode a value the way `curl --data-urlencode` does: everything
    /// outside the unreserved set, a space as `%20`, a plus as `%2B`.
    fn urlencode(value: &str) -> String {
        value
            .bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    (b as char).to_string()
                }
                other => format!("%{other:02X}"),
            })
            .collect()
    }

    /// The endpoint advertises `curl -d url=<url>`, so a URL that survives the
    /// documented way of sending it has to come back out byte for byte -- and
    /// as a redirect, not as a Text link holding a double-encoded string.
    #[tokio::test]
    async fn create_stores_a_form_encoded_url_exactly() {
        let st = test_state().await;
        for original in [
            "https://example.com/?a=1&b=2",
            "https://example.com/a%20b",
            "https://example.com/r?next=https%3A%2F%2Fother.example%2F&q=hello%20world",
        ] {
            let body = format!("url={}&ttl=1d", urlencode(original));
            let (s, _, out) = send(&st, post_body("/create", &body)).await;
            assert_eq!(s, StatusCode::OK, "{original}: {out}");
            let name = out.trim().rsplit('/').next().unwrap().to_string();

            let d = db::get_link_live(&st.pool, &name)
                .await
                .unwrap()
                .expect("the link exists");
            assert_eq!(d.kind, "redirect", "{original} became {}", d.kind);
            assert_eq!(d.content, original, "stored form of {original}");
        }
    }

    /// The unencoded shorthand the help page prints still works, including a
    /// URL that carries its own `&`-query, and a piped file is still raw bytes.
    #[tokio::test]
    async fn create_still_takes_an_unencoded_url_and_a_piped_file() {
        let st = test_state().await;
        let (s, _, out) = send(
            &st,
            post_body("/create", "url=https://example.com/?a=1&b=2&ttl=2h"),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let name = out.trim().rsplit('/').next().unwrap().to_string();
        let d = db::get_link_live(&st.pool, &name).await.unwrap().unwrap();
        assert_eq!(d.content, "https://example.com/?a=1&b=2");

        // No field name: raw bytes for a Text link, `%` and all.
        let (s, _, out) = send(&st, post_body("/create", "90%20 of the way\n&uses=1")).await;
        assert_eq!(s, StatusCode::OK);
        let name = out.trim().rsplit('/').next().unwrap().to_string();
        let d = db::get_link_live(&st.pool, &name).await.unwrap().unwrap();
        assert_eq!(d.kind, "text");
        assert_eq!(d.content, "90%20 of the way\n");
        assert_eq!(d.max_uses, Some(1));
    }

    /// Write a row straight into the table, past every validator. The create
    /// surfaces reject an off-allowlist scheme, so this is the only way to
    /// reach the state the render-time check exists for: a string that got into
    /// storage some other way (an older binary, a hand-edited database, a
    /// future allowlist that shrinks).
    async fn insert_raw(
        st: &AppState,
        name: &str,
        kind: &str,
        content: &str,
        max_uses: Option<i64>,
    ) {
        sqlx::query(
            "INSERT INTO links (name, kind, content, expires_at, max_uses, words) \
             VALUES (?, ?, ?, datetime('now', '+1 hour'), ?, 1)",
        )
        .bind(name)
        .bind(kind)
        .bind(content)
        .bind(max_uses)
        .execute(&st.pool)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn off_allowlist_schemes_are_printed_but_never_linked() {
        let st = test_state().await;
        for (name, stored) in [
            ("refuseone", "javascript:alert(document.cookie)"),
            ("refusetwo", "data:text/html,<script>alert(1)</script>"),
        ] {
            insert_raw(&st, name, "redirect", stored, None).await;
            let (s, _, body) = send(&st, get(&format!("/{name}"))).await;
            assert_eq!(s, StatusCode::OK);
            assert!(body.contains("An Instruction, Not an Address"), "{body}");
            // The string is shown, but never as something the browser could act on.
            assert!(!body.contains("href=\"javascript:"), "{body}");
            assert!(!body.contains("href=\"data:"), "{body}");
            assert!(!body.contains("Continue to"), "{body}");
        }
    }

    #[tokio::test]
    async fn the_revealed_page_refuses_off_allowlist_schemes_too() {
        let st = test_state().await;
        // The gap this closes: `revealed_page` used to emit href=(content) with
        // no check of its own, so a string the interstitial refused was still
        // handed to the browser as a live link one POST later.
        insert_raw(
            &st,
            "refusethree",
            "redirect",
            "javascript:alert(1)",
            Some(1),
        )
        .await;
        let (s, h, _) = send(&st, post("/refusethree/reveal")).await;
        assert_eq!(s, StatusCode::SEE_OTHER);
        let cookie = h
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let req = Request::builder()
            .uri("/refusethree")
            .header("cookie", cookie)
            .body(Body::empty())
            .unwrap();
        let (s, _, body) = send(&st, req).await;
        assert_eq!(s, StatusCode::OK);
        assert!(body.contains("An Instruction, Not an Address"), "{body}");
        assert!(!body.contains("href=\"javascript:"), "{body}");
    }

    /// An unfurl runs on every chat server a link passes through, and it costs
    /// nothing. If the og tags or the card named the destination, a one-time
    /// link's domain would be handed to all of them for free -- and the
    /// recipient's 410 would no longer mean "someone opened it", because
    /// nobody had to.
    #[tokio::test]
    async fn a_one_time_link_tells_an_unfurler_nothing() {
        let st = test_state().await;
        let l = db::insert_link(
            &st.pool,
            redirect("https://zzz-gated-domain.example/deep/path", Some(1)),
            &db::EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();

        let (s, _, body) = send(&st, get(&format!("/{}", l.name))).await;
        assert_eq!(s, StatusCode::OK);
        // Not in the og tags, the twitter tags, the title, or the page.
        assert!(!body.contains("zzz-gated-domain"), "{body}");
        assert!(!body.contains("deep/path"), "{body}");
        assert!(body.contains("One-time link on YuioLink"), "{body}");
        assert!(body.contains(views::BLIND_LINE), "{body}");
        // The card is still offered -- it just has nothing to disclose.
        assert!(body.contains("card.png"));

        // The image carries no destination either. It is rasterized text, so
        // the check is on the words that go into it.
        let resp = router(st.clone())
            .oneshot(get(&format!("/{}/card.png", l.name)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let row = db::get_link_live(&st.pool, &l.name).await.unwrap().unwrap();
        let text = card_content(&row);
        assert!(text.blind);
        assert!(!text.hero.contains("zzz-gated-domain"));
        assert_eq!(text.hero, views::BLIND_HERO);

        // An unlimited link still names its destination, which is the whole
        // point of a trustworthy unfurl.
        let open = db::insert_link(
            &st.pool,
            redirect("https://shown-domain.example/x", None),
            &db::EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();
        let (_, _, body) = send(&st, get(&format!("/{}", open.name))).await;
        assert!(body.contains("Redirect to shown-domain.example"), "{body}");
    }

    #[tokio::test]
    async fn forged_reveal_cookie_does_not_reveal() {
        let st = test_state().await;
        let l = db::insert_link(
            &st.pool,
            redirect("https://example.com/zzz-gated", Some(1)),
            &db::EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();
        // A forged cookie fails the HMAC check, so /:name falls through to the
        // normal preview: 200, domain-only, the gated path NOT shown, no consume.
        let forged = Request::builder()
            .uri(format!("/{}", l.name))
            .header("cookie", "yl_reveal=forged.sig")
            .body(Body::empty())
            .unwrap();
        let (s, _, body) = send(&st, forged).await;
        assert_eq!(s, StatusCode::OK);
        assert!(
            !body.contains("zzz-gated"),
            "forged cookie must not reveal: {body}"
        );
        assert_eq!(uses(&st, &l.name).await, 0);
    }

    #[tokio::test]
    async fn unlimited_text_opens_immediately_and_spends_nothing() {
        let st = test_state().await;
        let l = db::insert_link(
            &st.pool,
            NewLink {
                kind: "text",
                content: "hello plaintext",
                content_type: Some("text/plain"),
                ttl_seconds: 3600,
                max_uses: None,
                secret: false,
                creator_token: None,
                file: None,
                awaits: None,
            },
            &db::EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();
        let (s, _, body) = send(&st, get(&format!("/{}", l.name))).await;
        assert_eq!(s, StatusCode::OK);
        assert!(body.contains("hello plaintext"));
        // `uses` gates a one-time link and nothing else, so rendering an
        // unlimited Text link leaves it at zero however often it is read.
        assert_eq!(uses(&st, &l.name).await, 0);
        send(&st, get(&format!("/{}", l.name))).await;
        assert_eq!(uses(&st, &l.name).await, 0);
    }

    #[tokio::test]
    async fn trailing_plus_and_any_case_resolve_to_canonical_preview() {
        let st = test_state().await;
        let l = db::insert_link(
            &st.pool,
            redirect("https://example.com/x", None),
            &db::EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();

        // A trailing "+" is accepted and behaves like the bare name (no use spent).
        let (s, _, body) = send(&st, get(&format!("/{}+", l.name))).await;
        assert_eq!(s, StatusCode::OK);
        assert!(body.contains("Continue to example.com"));
        assert_eq!(uses(&st, &l.name).await, 0);

        // Typing a different case resolves (NOCASE) and the preview shows the
        // canonical stored name, not what was typed.
        let typed = l.name.to_uppercase();
        assert_ne!(typed, l.name);
        let (s, _, body) = send(&st, get(&format!("/{typed}"))).await;
        assert_eq!(s, StatusCode::OK);
        // The heading renders the name one span per shoutkey word, so compare the
        // text rather than the markup.
        let inner = body
            .split_once(r#"<span class="pv-name">"#)
            .and_then(|(_, rest)| rest.split_once("</span></h1>"))
            .map(|(inner, _)| inner)
            .expect("the preview heading carries the link name");
        let shown: String = inner
            .split('<')
            .filter_map(|chunk| chunk.split_once('>'))
            .map(|(_, text)| text)
            .collect();
        assert_eq!(shown, l.name);
    }

    #[tokio::test]
    async fn unknown_name_is_404() {
        let st = test_state().await;
        let (s, _, body) = send(&st, get("/doesnotexist")).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        assert!(body.contains("404"));
    }

    /// Unknown fields are parsed as loose JSON from anyone. serde_json before
    /// 1.0.157 let its own raw-value marker, nested in strings, slip past the
    /// depth limit and exhaust the stack (RUSTSEC-2026-0650), which ends the
    /// whole process. A regression shows as this test run aborting.
    #[tokio::test]
    async fn api_survives_json_nested_past_the_depth_limit() {
        let mut nested = "1".to_string();
        for _ in 0..400 {
            let text = format!("{}{nested}{}", "[".repeat(120), "]".repeat(120))
                .replace('\\', "\\u005c")
                .replace('"', "\\u0022");
            nested = format!(r#"{{"$serde_json::private::RawValue":"{text}"}}"#);
        }
        let st = test_state().await;
        let req = Request::builder()
            .method("POST")
            .uri("/api/v0/links")
            .header("content-type", "application/json")
            .body(Body::from(format!(
                r#"{{"kind":"text","content":"hi","x":{nested}}}"#
            )))
            .unwrap();
        let (s, _, _) = send(&st, req).await;
        assert!(s.is_client_error(), "{s}");
    }

    #[tokio::test]
    async fn api_rejects_multi_use_but_allows_single_use() {
        let st = test_state().await;
        let create = |max: i64| {
            Request::builder()
                .method("POST")
                .uri("/api/v0/links")
                .header("content-type", "application/json")
                .body(Body::from(format!(
                    r#"{{"kind":"redirect","content":"https://example.com","max_uses":{max}}}"#
                )))
                .unwrap()
        };
        // N > 1 is refused with 400 — no silent coercion to single-use.
        let (s, _, _) = send(&st, create(5)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        // Single-use is accepted.
        let (s, _, _) = send(&st, create(1)).await;
        assert_eq!(s, StatusCode::CREATED);
    }

    #[tokio::test]
    async fn no_js_says_why_an_address_became_text() {
        let st = test_state().await;
        let post = |content: &str| {
            Request::builder()
                .method("POST")
                .uri("/")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!(
                    "content={content}&ttl_custom=1&ttl_unit=h"
                )))
                .unwrap()
        };
        // An address a redirect will not take is a text link, not a refusal,
        // and the result page says why.
        let (s, _, body) = send(&st, post("gopher%3A%2F%2Fexample.com")).await;
        assert_eq!(s, StatusCode::OK, "body: {body}");
        assert!(body.contains("data-kind=\"Text\""), "body: {body}");
        assert!(
            body.contains("redirect to gopher: addresses"),
            "body: {body}"
        );
        // Prose with a colon is plain Text, with nothing to explain.
        let (s, _, body) = send(&st, post("Shopping%3A+oat+milk")).await;
        assert_eq!(s, StatusCode::OK, "body: {body}");
        assert!(body.contains("data-kind=\"Text\""), "body: {body}");
        assert!(!body.contains("so this became a text link"), "body: {body}");
    }

    #[tokio::test]
    async fn no_js_can_store_a_url_as_text_from_the_result_page() {
        let st = test_state().await;
        // A plain form post detects a Redirect and offers the Text alternative.
        let form = |extra: &str| {
            Request::builder()
                .method("POST")
                .uri("/")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!(
                    "content=https%3A%2F%2Fexample.com%2Fpath&ttl_custom=1&ttl_unit=h{extra}"
                )))
                .unwrap()
        };
        let (s, _, body) = send(&st, form("")).await;
        assert_eq!(s, StatusCode::OK);
        assert!(
            body.contains("Share as a Text Link Instead"),
            "redirect result should offer the Text alternative"
        );
        assert!(body.contains(r#"name="kind" value="text""#));

        // Following that offer stores the same URL as Text — the override the
        // Option key provides on desktop, reachable with no JavaScript at all.
        let (s, _, body) = send(&st, form("&kind=text")).await;
        assert_eq!(s, StatusCode::OK);
        assert!(body.contains("Text"), "should report a Text link: {body}");
        // Not offered again: a Text link has no other kind to become.
        assert!(!body.contains("Share as a Text Link Instead"));
    }

    /// Every bare segment routed at the root shadows `/{name}`, so it must also be
    /// in `RESERVED_NAMES` — otherwise a link issued under that word is a 405 for
    /// its whole life, which is how `/stats` shipped once already.
    ///
    /// The list is read out of this file's own source rather than restated here,
    /// so adding a route cannot silently skip the check: a new `.route("/x")`
    /// fails this test until `x` is reserved. Only the `router()` body counts —
    /// `api_routes()` is nested under `/api/v0` and shadows nothing.
    #[test]
    fn every_root_route_is_a_reserved_name() {
        let src = include_str!("web.rs");
        let router_body = src
            .split_once("fn api_routes(")
            .map(|(before, _)| before)
            .expect("api_routes marks the end of the root router");

        let mut checked = 0;
        for (marker, _) in [(".route(\"", 0), (".nest(\"", 0)] {
            for chunk in router_body.split(marker).skip(1) {
                let path = chunk.split('"').next().expect("a closing quote");
                // The root itself, and the `/{name}` family, shadow nothing.
                let Some(segment) = path.trim_start_matches('/').split('/').next() else {
                    continue;
                };
                if segment.is_empty() || segment.starts_with('{') {
                    continue;
                }
                // `/robots.txt` cannot collide, but `/robots` is what a reader
                // would try, and both are reserved — compare on the stem.
                let stem = segment.split('.').next().expect("a non-empty segment");
                assert!(
                    yuiolink_core::link::is_reserved_name(stem),
                    "route /{segment} shadows /{{name}}: add \"{stem}\" to RESERVED_NAMES"
                );
                checked += 1;
            }
        }
        // Guard the guard: a parse that silently matched nothing would pass.
        assert!(
            checked >= 8,
            "expected to find the root routes, saw {checked}"
        );
    }

    #[tokio::test]
    async fn colophon_credits_the_bundled_work() {
        let st = test_state().await;
        let (s, _, body) = send(&st, get("/colophon")).await;
        assert_eq!(s, StatusCode::OK);
        // CC-BY asks for the author, and the fonts carry their own terms — both
        // have to survive an edit to this page.
        for credit in [
            "Electronic Frontier Foundation",
            "CC-BY-3.0-US",
            "DejaVu",
            "Noto",
            "Unicode License v3",
            "href=\"/license\"",
        ] {
            assert!(
                body.contains(credit),
                "colophon should credit {credit}: {body}"
            );
        }
        // The Legal page's link is the only route to this page, and the front
        // page's footer leads to the Legal page.
        let (s, _, legal) = send(&st, get("/legal")).await;
        assert_eq!(s, StatusCode::OK);
        assert!(legal.contains("href=\"/colophon\""), "{legal}");
        let (s, _, home) = send(&st, get("/")).await;
        assert_eq!(s, StatusCode::OK);
        assert!(home.contains("href=\"/legal\""), "{home}");
    }

    #[tokio::test]
    async fn legal_links_the_license_page() {
        let st = test_state().await;
        let (s, _, legal) = send(&st, get("/legal")).await;
        assert_eq!(s, StatusCode::OK);
        assert!(legal.contains("href=\"/license\""), "{legal}");

        let (s, _, page) = send(&st, get("/license")).await;
        assert_eq!(s, StatusCode::OK);
        assert!(page.contains("href=\"#crates\""), "contents list");
        assert!(page.contains("id=\"crates\""), "crates heading");
        assert!(page.contains("SIL OPEN FONT LICENSE"), "texts in full");

        let (s, h, body) = send(&st, get("/license.txt")).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(h[header::CONTENT_TYPE], "text/plain; charset=utf-8");
        assert_eq!(
            h[header::CONTENT_DISPOSITION],
            "inline; filename=\"yuiolink-server-licenses.txt\""
        );
        assert_eq!(body, crate::licenses::text());
    }

    #[tokio::test]
    async fn legal_page_states_the_terms_and_is_linked_from_home() {
        let st = test_state().await;
        let (s, _, body) = send(&st, get("/legal")).await;
        assert_eq!(s, StatusCode::OK);
        // The load-bearing claims: the lifetime ceiling, that nothing is promised, and
        // the placeholder contacts that must be replaced before they are real.
        for claim in ["seven days", "it comes as it is", "to be published"] {
            assert!(body.contains(claim), "legal should state {claim:?}: {body}");
        }
        let (s, _, home) = send(&st, get("/")).await;
        assert_eq!(s, StatusCode::OK);
        assert!(home.contains("href=\"/legal\""), "{home}");

        // The archive is self-hosted: the current version answers at its own
        // permanent address too, and an id that never was is a plain 404.
        let (id, _) = *crate::legal::VERSIONS.last().unwrap();
        assert!(body.contains(&format!("href=\"/legal/{id}\"")), "{body}");
        let (s, _, dated) = send(&st, get(&format!("/legal/{id}"))).await;
        assert_eq!(s, StatusCode::OK);
        assert!(
            dated.contains("current, in effect since this moment"),
            "{dated}"
        );
        let (s, _, _) = send(&st, get("/legal/1999-01-01T000000Z")).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn legal_chain_serves_canonical_text_and_stamps_receipts() {
        let st = test_state().await;
        let head = crate::legal::head();

        // /legal/<id>.txt is byte-for-byte what the fingerprint hashes, so
        // `curl | sha256sum` is the whole verification; the HTML page shows
        // the fingerprint and the command.
        let (s, h, txt) = send(&st, get(&format!("/legal/{}.txt", head.id))).await;
        assert_eq!(s, StatusCode::OK);
        assert!(
            h[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with("text/plain"),
            "{h:?}"
        );
        assert_eq!(txt, head.txt);
        let (_, _, page) = send(&st, get("/legal")).await;
        assert!(page.contains(&head.hash), "{page}");
        assert!(page.contains("sha256sum"), "{page}");
        let (s, _, _) = send(&st, get("/legal/1999-01-01T000000Z.txt")).await;
        assert_eq!(s, StatusCode::NOT_FOUND);

        // Every creation response carries the head as the creator's receipt —
        // the chain's witnesses live in clients, not on this server.
        let req = Request::builder()
            .method("POST")
            .uri("/api/v0/links")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"kind":"redirect","content":"https://example.com"}"#,
            ))
            .unwrap();
        let (s, _, body) = send(&st, req).await;
        assert_eq!(s, StatusCode::CREATED);
        assert!(
            body.contains(&format!(
                "\"terms\":{{\"version\":\"{}\",\"sha256\":\"{}\"}}",
                head.id, head.hash
            )),
            "{body}"
        );

        // The no-JS path gets the same receipt stamped on the result panel,
        // where app.js copies it into the local history if it ever runs.
        let (_, _, home) = send(&st, get("/")).await;
        assert!(
            home.contains(&format!("data-terms-version=\"{}\"", head.id)),
            "{home}"
        );
        assert!(
            home.contains(&format!("data-terms-sha256=\"{}\"", head.hash)),
            "{home}"
        );
    }

    #[tokio::test]
    async fn help_page_covers_the_types_and_prints_this_host_in_the_examples() {
        let st = test_state().await;
        let (s, _, body) = send(&st, get("/help")).await;
        assert_eq!(s, StatusCode::OK);
        for label in ["Public", "Secret", "One-Time"] {
            assert!(body.contains(label), "help should name {label}: {body}");
        }
        // The curl line must target the configured instance, not a hardcoded host.
        assert!(body.contains(&format!("{}create", st.base_url)), "{body}");
    }

    /// /demo carries a field per sample, its text as JSON (a control
    /// character escaped, never raw), the tables app.js marks by, and links
    /// to the two sample link pages.
    #[tokio::test]
    async fn demo_page_holds_every_sample_and_links_its_pages() {
        let st = test_state().await;
        let (s, _, body) = send(&st, get("/demo")).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(
            body.matches("<textarea class=\"form-control demo-field\"")
                .count(),
            views::DEMO_SAMPLES.len()
        );
        assert!(
            body.contains(r#"data-sample="&quot;bell\u0007 hi"#),
            "{body}"
        );
        assert!(body.contains(r#"<meta name="yuiolink-chars""#), "{body}");
        assert!(body.contains(r#"href="/demo/text""#), "{body}");
        assert!(body.contains(r#"href="/demo/redirect""#), "{body}");
        assert!(!body.contains("/static/text.js"), "{body}");
    }

    /// The sample link pages are the real ones: a text link's page with its
    /// cast and Copy button, and a redirect's card marking its address.
    #[tokio::test]
    async fn demo_link_pages_render_the_real_pages() {
        let st = test_state().await;
        let (s, _, text) = send(&st, get("/demo/text")).await;
        assert_eq!(s, StatusCode::OK);
        assert!(
            text.contains(r#"<pre class="text-body" id="text-body" data-words="[["#),
            "{text}"
        );
        assert!(text.contains(r#"id="copy-text""#), "{text}");
        assert!(text.contains("/static/text.js"), "{text}");
        let (s, _, card) = send(&st, get("/demo/redirect")).await;
        assert_eq!(s, StatusCode::OK);
        assert!(
            yuiolink_core::validate_redirect(views::DEMO_ADDRESS, DEFAULT_ALLOWED_SCHEMES).is_ok()
        );
        assert!(card.contains("example.com"), "{card}");
        // The path's ZWSP and the fragment's joiners are marked.
        assert!(card.contains(r#"data-tell="u200b""#), "{card}");
        assert!(card.contains(r#"data-tell="u200d""#), "{card}");
        assert!(card.contains("/static/preview.js"), "{card}");
        for page in [&text, &card] {
            assert!(page.contains("A sample page. Nothing is stored"), "{page}");
        }
    }

    #[tokio::test]
    async fn stats_counts_creates_and_opens_but_no_identities() {
        let st = test_state().await;
        let l = db::insert_link(
            &st.pool,
            redirect("https://example.com/counted", None),
            &db::EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();
        // A preview must not count as an open. Following an unlimited redirect
        // is now a plain anchor, so the server never learns it happened at all
        // — the preview tally is what stands in its place.
        let (s, _, _) = send(&st, get(&format!("/{}", l.name))).await;
        assert_eq!(s, StatusCode::OK);

        let (s, body) = {
            let (s, _, b) = send(&st, get("/stats")).await;
            (s, b)
        };
        assert_eq!(s, StatusCode::OK);
        assert!(body.contains("links created"), "page should render: {body}");
        assert!(body.contains("Previews shown"), "{body}");
        assert!(body.contains("Statistics"));

        // Spending the use is what the counter is for, and only a reveal does.
        let once = db::insert_link(
            &st.pool,
            redirect("https://example.com/once", Some(1)),
            &db::EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();
        let (s, _, _) = send(&st, get(&format!("/{}", once.name))).await;
        assert_eq!(s, StatusCode::OK);
        let (s, _, _) = send(&st, post(&format!("/{}/reveal", once.name))).await;
        assert_eq!(s, StatusCode::SEE_OTHER);

        let totals = db::stat_totals(&st.pool).await.unwrap();
        let get_total = |k: &str| {
            totals
                .iter()
                .find(|(m, _)| m == k)
                .map(|(_, n)| *n)
                .unwrap_or(0)
        };
        assert_eq!(get_total("created_public"), 1);
        assert_eq!(get_total("created_once"), 1);
        assert_eq!(get_total("created_redirect"), 2);
        assert_eq!(get_total("opened"), 1, "preview must not have counted");
        // The preview render has its own metric — the only place a preview is
        // ever counted, since no per-link counter exists.
        assert_eq!(get_total("previewed"), 2);
        assert_eq!(get_total("revealed"), 1);

        // The table holds counts and nothing else — no column could carry a name,
        // a destination, or a visitor.
        let cols: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('stats')")
            .fetch_all(&st.pool)
            .await
            .unwrap();
        assert_eq!(cols, vec!["day", "metric", "count"]);
    }

    #[tokio::test]
    async fn api_names_every_unknown_field_instead_of_ignoring_it() {
        let st = test_state().await;
        // `private` is the old name for `secret`, `secrit` is a typo: both would
        // otherwise be dropped and the caller handed a short, guessable name
        // while believing they had asked for an unguessable one.
        let req = Request::builder()
            .method("POST")
            .uri("/api/v0/links")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"kind":"redirect","content":"https://example.com","private":true,"secrit":true}"#,
            ))
            .unwrap();
        let (s, _, body) = send(&st, req).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(body.contains("private"), "should name the field: {body}");
        assert!(body.contains("secrit"), "and all of them at once: {body}");

        // The fields it does know still work.
        let req = Request::builder()
            .method("POST")
            .uri("/api/v0/links")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"kind":"redirect","content":"https://example.com","secret":true}"#,
            ))
            .unwrap();
        let (s, _, _) = send(&st, req).await;
        assert_eq!(s, StatusCode::CREATED);
    }

    #[tokio::test]
    async fn titles_name_the_link_and_hide_secret_destinations() {
        let st = test_state().await;
        // Public: one word, nothing secret, so the tab may name the destination.
        let pubw = db::insert_link(
            &st.pool,
            redirect("https://example.com/deep/path", None),
            &db::EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();
        let (s, _, body) = send(&st, get(&format!("/{}", pubw.name))).await;
        assert_eq!(s, StatusCode::OK);
        assert!(
            body.contains(&format!(
                "<title>YuioLink Redirect: {} → example.com</title>",
                pubw.name
            )),
            "{body}"
        );

        // One-time: four words, so the destination stays off the tab and out of
        // browser history.
        let once = db::insert_link(
            &st.pool,
            redirect("https://example.com/deep/path", Some(1)),
            &db::EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();
        let (s, _, body) = send(&st, get(&format!("/{}", once.name))).await;
        assert_eq!(s, StatusCode::OK);
        assert!(
            body.contains(&format!("<title>YuioLink Redirect: {}</title>", once.name)),
            "{body}"
        );
    }

    #[tokio::test]
    async fn api_read_of_limited_link_omits_payload_and_spends_nothing() {
        let st = test_state().await;
        let l = db::insert_link(
            &st.pool,
            redirect("https://secret.example.com/zzz-gated-path", Some(1)),
            &db::EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();

        // The REST read must not disclose a one-time link's destination: doing so
        // would let anyone who knows the name read it repeatedly without spending
        // the use, defeating the burn-after-read tamper evidence.
        let (s, _, body) = send(&st, get(&format!("/api/v0/links/{}", l.name))).await;
        assert_eq!(s, StatusCode::OK);
        assert!(
            !body.contains("zzz-gated-path"),
            "payload must be gated: {body}"
        );
        assert!(
            body.contains(r#""max_uses":1"#),
            "metadata still served: {body}"
        );
        assert_eq!(uses(&st, &l.name).await, 0);

        // An unlimited link still returns its target (the REST "expand").
        let u = db::insert_link(
            &st.pool,
            redirect("https://example.com/open", None),
            &db::EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();
        let (s, _, body) = send(&st, get(&format!("/api/v0/links/{}", u.name))).await;
        assert_eq!(s, StatusCode::OK);
        assert!(body.contains("https://example.com/open"));
    }

    #[tokio::test]
    async fn text_with_hidden_characters_comes_back_with_its_row_tree() {
        let st = test_state().await;
        let create = |content: &str| {
            Request::builder()
                .method("POST")
                .uri("/api/v0/links")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "kind": "text", "content": content }).to_string(),
                ))
                .unwrap()
        };
        let (s, _, body) = send(&st, create("plain words")).await;
        assert_eq!(s, StatusCode::CREATED);
        assert!(
            !body.contains("\"display\"") && !body.contains("\"cast\""),
            "{body}"
        );

        let (s, _, body) = send(&st, create("pay\u{200b}pal")).await;
        assert_eq!(s, StatusCode::CREATED);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["display"][1][1]["tell"], "u200b", "{body}");
        assert_eq!(v["cast"][0][1]["name"], "u200b", "{body}");

        // The read sends the tree only when asked, and then for all of it.
        let name = v["name"].as_str().unwrap();
        let (_, _, body) = send(&st, get(&format!("/api/v0/links/{name}"))).await;
        assert!(!body.contains("\"display\""), "{body}");
        let (s, _, body) = send(&st, get(&format!("/api/v0/links/{name}?display=true"))).await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["display"][1][1]["tell"], "u200b", "{body}");
        let (s, _, body) = send(&st, get(&format!("/api/v0/links/{name}?display=yes"))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.contains("\"field\":\"display\""), "{body}");

        // A limited link withholds its contents, and so its tree.
        let l = db::insert_link(
            &st.pool,
            NewLink {
                kind: "text",
                content: "one\u{200b}time",
                content_type: None,
                ttl_seconds: 3600,
                max_uses: Some(1),
                secret: false,
                creator_token: Some("tok"),
                file: None,
                awaits: None,
            },
            &db::EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();
        let (_, _, body) = send(&st, get(&format!("/api/v0/links/{}?display=true", l.name))).await;
        assert!(!body.contains("\"display\""), "{body}");
        assert_eq!(uses(&st, &l.name).await, 0);
    }

    #[tokio::test]
    async fn api_read_of_limited_link_discloses_payload_to_its_creator_only() {
        let st = test_state().await;
        let l = db::insert_link(
            &st.pool,
            redirect("https://secret.example.com/zzz-gated-path", Some(1)),
            &db::EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();
        let read = |token: &str| {
            Request::builder()
                .uri(format!("/api/v0/links/{}", l.name))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap()
        };

        // A wrong token is no error, just the answer without one.
        let (s, _, body) = send(&st, read("wrong")).await;
        assert_eq!(s, StatusCode::OK);
        assert!(!body.contains("zzz-gated-path"), "{body}");

        // The creator reads it back, as often as they like, spending nothing.
        for _ in 0..2 {
            let (s, _, body) = send(&st, read("tok")).await;
            assert_eq!(s, StatusCode::OK);
            assert!(body.contains("zzz-gated-path"), "{body}");
        }
        assert_eq!(uses(&st, &l.name).await, 0);
    }

    #[tokio::test]
    async fn api_reports_every_validation_error_at_once() {
        let st = test_state().await;
        // Three things wrong in one request: an unknown kind, an over-long TTL,
        // and a multi-use limit. All three must come back together.
        let req = Request::builder()
            .method("POST")
            .uri("/api/v0/links")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"kind":"carrier-pigeon","content":"https://example.com","ttl_seconds":99999999,"max_uses":5}"#,
            ))
            .unwrap();
        let (s, _, body) = send(&st, req).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        // The summary string survives for older clients…
        assert!(v["error"].is_string());
        // …and the breakdown names each offending field.
        let fields: Vec<&str> = v["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["field"].as_str().unwrap())
            .collect();
        assert_eq!(fields, ["kind", "ttl_seconds", "max_uses"], "body: {body}");
    }

    #[tokio::test]
    async fn api_rejects_oversized_content() {
        let st = test_state().await;
        let big = "x".repeat(MAX_CONTENT_BYTES + 1);
        let req = Request::builder()
            .method("POST")
            .uri("/api/v0/links")
            .header("content-type", "application/json")
            .body(Body::from(format!(
                r#"{{"kind":"text","content":"{big}"}}"#
            )))
            .unwrap();
        let (s, _, _) = send(&st, req).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn create_is_rate_limited_per_client() {
        let st = test_state().await;
        let create = |ip: &str| {
            Request::builder()
                .method("POST")
                .uri("/api/v0/links")
                .header("content-type", "application/json")
                .header("x-forwarded-for", ip)
                .body(Body::from(
                    r#"{"kind":"redirect","content":"https://example.com"}"#.to_string(),
                ))
                .unwrap()
        };
        // The burst passes, the next create is a fast 429.
        for _ in 0..10 {
            let (s, _, _) = send(&st, create("203.0.113.7")).await;
            assert_eq!(s, StatusCode::CREATED);
        }
        let (s, _, body) = send(&st, create("203.0.113.7")).await;
        assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
        assert!(body.contains("too quickly"), "{body}");
        // A different client is unaffected; resolution is never limited.
        let (s, _, _) = send(&st, create("198.51.100.9")).await;
        assert_eq!(s, StatusCode::CREATED);
    }

    #[tokio::test]
    async fn withdraw_via_api_then_gone() {
        let st = test_state().await;
        let l = db::insert_link(
            &st.pool,
            redirect("https://example.com", None),
            &db::EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();

        // A wrong (or missing) token reads as 404 — the endpoint reveals nothing.
        let bad = Request::builder()
            .method("DELETE")
            .uri(format!("/api/v0/links/{}", l.name))
            .header("authorization", "Bearer wrong")
            .body(Body::empty())
            .unwrap();
        let (s, _, _) = send(&st, bad).await;
        assert_eq!(s, StatusCode::NOT_FOUND);

        let req = Request::builder()
            .method("DELETE")
            .uri(format!("/api/v0/links/{}", l.name))
            .header("authorization", "Bearer tok")
            .body(Body::empty())
            .unwrap();
        let (s, _, _) = send(&st, req).await;
        assert_eq!(s, StatusCode::NO_CONTENT);

        let (s, _, body) = send(&st, get(&format!("/{}", l.name))).await;
        assert_eq!(s, StatusCode::GONE);
        assert!(body.contains("withdrawn"));
    }

    #[tokio::test]
    async fn a_card_names_an_idn_in_its_own_letters() {
        // Stored as punycode, as the create path canonicalizes it.
        let st = test_state().await;
        let l = db::insert_link(
            &st.pool,
            redirect("https://xn--fsqu00a.xn--fiqs8s/", None),
            &db::EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();
        let row = db::get_link_live(&st.pool, &l.name).await.unwrap().unwrap();
        assert_eq!(card_content(&row).hero, "例子.中国");
        let resp = router(st.clone())
            .oneshot(get(&format!("/{}/card.png", l.name)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn card_png_renders_and_spends_no_use() {
        let st = test_state().await;
        let l = db::insert_link(
            &st.pool,
            redirect("https://example.com/blog", None),
            &db::EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();

        // A crawler hitting the interstitial and the card never spends a use.
        send(&st, get(&format!("/{}", l.name))).await;
        let resp = router(st.clone())
            .oneshot(get(&format!("/{}/card.png", l.name)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers().get("content-type").unwrap(), "image/png");
        let png = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&png[1..4], b"PNG");
        assert_eq!(uses(&st, &l.name).await, 0);

        // Text links have no card.
        let t = db::insert_link(
            &st.pool,
            NewLink {
                kind: "text",
                content: "hi",
                content_type: Some("text/plain"),
                ttl_seconds: 3600,
                max_uses: None,
                secret: false,
                creator_token: None,
                file: None,
                awaits: None,
            },
            &db::EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();
        let (s, _, _) = send(&st, get(&format!("/{}/card.png", t.name))).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }

    /// The policy is only worth having if the page it guards actually matches it:
    /// script is allowed by nonce alone, so every `<script>` the page ships has to
    /// carry the one this response minted, and no two responses may share it.
    #[tokio::test]
    async fn every_script_carries_this_response_nonce() {
        let st = test_state().await;
        let (s, headers, body) = send(&st, get("/")).await;
        assert_eq!(s, StatusCode::OK);

        let csp = headers
            .get("content-security-policy")
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        let nonce = csp
            .split_once("'nonce-")
            .and_then(|(_, rest)| rest.split_once('\''))
            .expect("the policy carries a script nonce")
            .0;
        assert_eq!(body.matches("<script").count(), 2); // the pre-paint marker + app.js
        assert_eq!(body.matches(&format!("nonce=\"{nonce}\"")).count(), 2);

        // A nonce that repeated across responses would be a nonce an attacker can
        // read off one page and reuse on the next.
        let (_, again, _) = send(&st, get("/")).await;
        assert_ne!(again.get("content-security-policy").unwrap(), csp.as_str());

        // ...and a stored page is a repeated nonce by another route: one visitor's
        // would be served to everyone who followed.
        assert_eq!(headers.get("cache-control").unwrap(), "no-store");
        let (_, asset, _) = send(&st, get("/static/app.js")).await;
        assert!(
            asset
                .get("cache-control")
                .unwrap()
                .to_str()
                .unwrap()
                .contains("immutable"),
            "only the pages go uncached — the versioned assets keep their year"
        );
    }

    /// The landing page says where the variation table is, and the table is
    /// there: JSON, cached for its year under the same fingerprint.
    #[tokio::test]
    async fn the_landing_page_links_the_variation_table() {
        let st = test_state().await;
        let (_, _, page) = send(&st, get("/")).await;
        assert!(
            page.contains("&quot;variants&quot;:&quot;/static/variations.json?v="),
            "the yuiolink-chars meta names the table"
        );
        let (status, headers, body) = send(&st, get("/static/variations.json")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers.get("content-type").unwrap(), "application/json");
        assert!(
            headers
                .get("cache-control")
                .unwrap()
                .to_str()
                .unwrap()
                .contains("immutable")
        );
        let table: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(table.get("65024").is_some(), "VS1 has bases: {table:.80}");
    }

    /// The same for the joining table: named in the meta, served as JSON.
    #[tokio::test]
    async fn the_landing_page_links_the_joining_table() {
        let st = test_state().await;
        let (_, _, page) = send(&st, get("/")).await;
        assert!(
            page.contains("&quot;joining&quot;:&quot;/static/joining.json?v="),
            "the yuiolink-chars meta names the table"
        );
        let (status, headers, body) = send(&st, get("/static/joining.json")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers.get("content-type").unwrap(), "application/json");
        let table: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(table["virama"].as_array().is_some_and(|v| !v.is_empty()));
    }

    #[tokio::test]
    async fn the_details_a_photo_can_keep_are_served() {
        let st = test_state().await;
        let (status, headers, body) = send(&st, get("/static/details.json")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers.get("content-type").unwrap(), "application/json");
        let names: Vec<String> = serde_json::from_str(&body).unwrap();
        for name in ["Make", "GPSAltitude", "iptc:City"] {
            assert!(names.iter().any(|n| n == name), "{name}");
        }
    }

    /// Every response leaves through the same middleware, including the ones no
    /// handler renders (errors) and the ones that are not pages at all.
    #[tokio::test]
    async fn security_headers_are_on_every_response() {
        let st = test_state().await;
        for uri in ["/", "/static/app.js", "/api/v0/links/nope", "/nope"] {
            let (_, h, _) = send(&st, get(uri)).await;
            assert_eq!(h.get("x-frame-options").unwrap(), "DENY", "{uri}");
            assert_eq!(h.get("x-content-type-options").unwrap(), "nosniff", "{uri}");
            assert_eq!(h.get("referrer-policy").unwrap(), "no-referrer", "{uri}");
            assert_eq!(
                h.get("cross-origin-opener-policy").unwrap(),
                "same-origin",
                "{uri}"
            );
            assert_eq!(
                h.get("cross-origin-resource-policy").unwrap(),
                "same-origin",
                "{uri}"
            );
        }

        // The one exception: the share card is meant to be shown by other sites.
        let l = db::insert_link(
            &st.pool,
            redirect("https://example.com/blog", None),
            &db::EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();
        let card = router(st.clone())
            .oneshot(get(&format!("/{}/card.png", l.name)))
            .await
            .unwrap();
        assert_eq!(
            card.headers().get("cross-origin-resource-policy").unwrap(),
            "cross-origin"
        );
    }

    #[tokio::test]
    async fn idn_lookalike_shows_warning_and_punycode() {
        let st = test_state().await;
        // аpple.com with a Cyrillic 'а' — a homograph attack.
        let host = idna::domain_to_ascii("аpple.com").unwrap();
        let l = db::insert_link(
            &st.pool,
            redirect(&format!("https://{host}/login"), None),
            &db::EMPTY_OCCUPANCY,
        )
        .await
        .unwrap();
        let (s, _, body) = send(&st, get(&format!("/{}", l.name))).await;
        assert_eq!(s, StatusCode::OK);
        assert!(body.contains("Lookalike domain"));
        assert!(body.contains(&host), "punycode must be shown: {body}");
        assert!(body.contains("Continue Anyway"));
    }
}
