//! Sharing a file: reading a `multipart/form-data` request, for the three
//! surfaces that take one, and serving the file back.
//!
//! | Surface | Fields beside `file` | Answers |
//! |---|---|---|
//! | `POST /` | the create form's own | a page |
//! | `POST /create` | `ttl`, `uses` | the link as text |
//! | `POST /api/v0/files` | `ttl_seconds`, `max_uses`, `secret` | JSON |
//! | `PUT /api/v0/files/:name` | none: `POST /api/v0/uploads` took them | JSON |
//!
//! Whether the sender may share files (`access.rs`) is settled before the first
//! byte of the file is read, so nobody else can fill the disk or the connection.
//!
//! Every surface also takes what the sender says of the file (`files::Said`):
//! `name` or `random_name`, `caption`, `location`, and `original`, where `true`
//! keeps an image as the file it was sent as.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::{DefaultBodyLimit, FromRequest, Multipart, Path, Request, State};
use axum::http::{HeaderMap, HeaderName, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};

use crate::access::{MayUpload, Uploader, from_another_site};
use crate::anyone;
use crate::config::DEFAULT_TTL_SECS;
use crate::db;
use crate::details;
use crate::error::AppError;
use crate::files::{
    self, Fidelity, FileError, Image, Location, Naming, NotCleaned, Received, Receiving, Said,
    Underway, Which, disposition, human_size,
};
use crate::holds::{self, Holds, Warning};
use crate::web::{self, AppState, CreateError, CreateResponse, FieldError};

/// All fields but the file, together: a pasted text and some settings. The
/// same as axum allows a body by default.
const FIELDS_MAX: usize = 2 * 1024 * 1024;
/// Room for the boundaries and headers between parts.
const OVERHEAD: usize = 64 * 1024;

/// What a multipart request held.
#[derive(Debug)]
pub struct Sent {
    pub fields: BTreeMap<String, String>,
    pub file: Option<Received>,
}

/// Why it was not taken.
#[derive(Debug)]
pub enum UploadError {
    /// The sender may not share files.
    NotAllowed,
    /// Another site's page sent it.
    AnotherSite,
    TooFast,
    Malformed(&'static str),
    File(FileError),
}

impl From<FileError> for UploadError {
    fn from(e: FileError) -> Self {
        UploadError::File(e)
    }
}

impl UploadError {
    /// The status and the words every surface answers with.
    pub fn say(&self) -> (StatusCode, String) {
        match self {
            UploadError::NotAllowed => (
                StatusCode::FORBIDDEN,
                "Sharing files here takes an invite.".into(),
            ),
            UploadError::AnotherSite => (
                StatusCode::FORBIDDEN,
                "Files can only be shared from YuioLink itself.".into(),
            ),
            UploadError::TooFast => (
                StatusCode::TOO_MANY_REQUESTS,
                web::RATE_LIMIT_MSG.to_owned(),
            ),
            UploadError::Malformed(why) => (StatusCode::BAD_REQUEST, (*why).to_owned()),
            UploadError::File(FileError::TooLarge(max)) => (
                StatusCode::PAYLOAD_TOO_LARGE,
                format!(
                    "That file is too large to share (the limit is {}).",
                    human_size(*max)
                ),
            ),
            UploadError::File(FileError::Full) => (
                StatusCode::INSUFFICIENT_STORAGE,
                "There is no room for more files right now. Try again later.".into(),
            ),
            UploadError::File(FileError::Empty) => {
                (StatusCode::BAD_REQUEST, "That file is empty.".into())
            }
            UploadError::File(FileError::NoView) => (
                StatusCode::BAD_REQUEST,
                "`view` and `redrawn` take a picture that browsers draw, `view` for a HEIC \
                 or JPEG XL picture or with `redrawn`."
                    .into(),
            ),
            // The form knows it by its status (app.js, `NOT_CLEANED`).
            UploadError::File(FileError::NotCleaned(why)) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                match why {
                    NotCleaned::TooLarge => format!(
                        "This image is over {}, too large to remove its hidden details here, so it \
                         was not shared.",
                        human_size(files::IMAGE_MAX)
                    ),
                    NotCleaned::Unreadable => {
                        "The hidden details in this image could not be removed, so it was not shared."
                            .to_owned()
                    }
                } + " To send it with them, share it as the original file.",
            ),
            UploadError::File(FileError::MoreThanSaid) => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "More arrived than was announced for this link.".into(),
            ),
            UploadError::File(FileError::Interrupted) => (
                StatusCode::REQUEST_TIMEOUT,
                "The upload stopped before all of it arrived. Try again.".into(),
            ),
            UploadError::File(FileError::Internal(detail)) => {
                tracing::error!(error = %detail, "could not keep a file");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Something went wrong.".into(),
                )
            }
        }
    }
}

/// Whether the request's body is a multipart form, which a file travels in.
pub fn is_multipart(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"multipart/form-data"))
}

/// Reads a multipart request: every text field, and at most one file, straight
/// to disk, with at most one picture to show for it (`view`), which comes after. A file part with neither a name nor bytes is a form's empty file
/// control, and counts as none.
pub async fn read(
    state: &AppState,
    who: Option<&Uploader>,
    req: Request,
) -> Result<Sent, UploadError> {
    let most = match who {
        Some(who @ Uploader::Anyone { .. }) => state.files.most(&state.pool, who).await?,
        Some(_) => u64::MAX,
        None => 0,
    };
    read_for(state, who.is_some(), most, None, req).await
}

/// The same, for a link that waits for this file when `underway` is given. Whether
/// its sender may, and how often, was settled when the link was made.
async fn read_for(
    state: &AppState,
    allowed: bool,
    most: u64,
    mut underway: Option<Underway>,
    mut req: Request,
) -> Result<Sent, UploadError> {
    let another_site = from_another_site(req.headers(), &state.base_url);
    let client = web::client_key(req.headers());
    let max = usize::try_from(state.files.max_file).unwrap_or(usize::MAX);
    DefaultBodyLimit::max(max.saturating_add(files::IMAGE_MAX as usize + FIELDS_MAX + OVERHEAD))
        .apply(&mut req);
    let mut form = Multipart::from_request(req, state)
        .await
        .map_err(|_| UploadError::Malformed("That form could not be read."))?;

    let mut fields = BTreeMap::new();
    let mut room = FIELDS_MAX;
    let mut arrived: Option<(Receiving, String)> = None;
    let mut viewed = false;
    while let Some(mut part) = Receiving::patiently(form.next_field())
        .await?
        .map_err(broken)?
    {
        let name = part.name().unwrap_or_default().to_owned();
        if name == "view" {
            // The file came first, so its sender was found to be allowed.
            let Some((receiving, _)) = arrived.as_mut().filter(|_| !viewed) else {
                return Err(UploadError::Malformed("Send one `view`, after the file."));
            };
            viewed = true;
            while let Some(chunk) = Receiving::patiently(part.chunk()).await?.map_err(broken)? {
                receiving.write_view(&chunk).await?;
            }
            continue;
        }
        if name != "file" {
            let mut bytes = Vec::new();
            while let Some(chunk) = Receiving::patiently(part.chunk()).await?.map_err(broken)? {
                room = room
                    .checked_sub(chunk.len())
                    .ok_or(UploadError::Malformed("That form is too large."))?;
                bytes.extend_from_slice(&chunk);
            }
            let text = String::from_utf8(bytes).map_err(|_| {
                UploadError::Malformed("That form holds something that is not text.")
            })?;
            if fields.insert(name, text).is_some() {
                return Err(UploadError::Malformed("That form names a field twice."));
            }
            continue;
        }

        let sent_name = part.file_name().unwrap_or_default().to_owned();
        // A chunk may be empty, so an empty file can still have one.
        let first = loop {
            match Receiving::patiently(part.chunk()).await?.map_err(broken)? {
                Some(chunk) if chunk.is_empty() => {}
                other => break other,
            }
        };
        let Some(first) = first else {
            if sent_name.is_empty() {
                continue;
            }
            return Err(FileError::Empty.into());
        };
        if another_site {
            return Err(UploadError::AnotherSite);
        }
        if !allowed {
            return Err(UploadError::NotAllowed);
        }
        if arrived.is_some() {
            return Err(UploadError::Malformed("Share one file at a time."));
        }
        if underway.is_none() && !state.limiter.allow(&client) {
            return Err(UploadError::TooFast);
        }
        let mut receiving = state
            .files
            .receive(&state.pool, underway.take())
            .await?
            .at_most(most);
        receiving.write(&first).await?;
        while let Some(chunk) = Receiving::patiently(part.chunk()).await?.map_err(broken)? {
            receiving.write(&chunk).await?;
        }
        arrived = Some((receiving, sent_name));
    }
    // Only now, since the field may come after the file.
    let original = match fields.remove("original").as_deref() {
        None | Some("false") => false,
        Some("true") => true,
        Some(_) => {
            return Err(UploadError::Malformed(
                "`original` must be `true` or `false`.",
            ));
        }
    };
    let redrawn = match fields.remove("redrawn").as_deref() {
        None | Some("false") => false,
        Some("true") if !original => true,
        Some(_) => {
            return Err(UploadError::Malformed(
                "`redrawn` must be `true` or `false`, and not `true` with `original`.",
            ));
        }
    };
    // A form with an empty field for it leaves the name unsaid.
    let name = fields.remove("name").filter(|n| !n.trim().is_empty());
    let naming = match (fields.remove("random_name").as_deref(), name) {
        (None | Some("false"), None) => Naming::Unsaid,
        (None | Some("false"), Some(name)) => Naming::As(name),
        (Some("true"), None) => Naming::Random,
        (Some("true"), Some(_)) => {
            return Err(UploadError::Malformed(
                "Give `name` or `random_name`, not both.",
            ));
        }
        (Some(_), _) => {
            return Err(UploadError::Malformed(
                "`random_name` must be `true` or `false`.",
            ));
        }
    };
    let caption = fields
        .remove("caption")
        .map_or(Ok(None), |c| files::clean_caption(&c))
        .map_err(|()| UploadError::Malformed("A caption can be up to 500 characters."))?;
    let location = fields
        .remove("location")
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            Location::parse(&l).ok_or(UploadError::Malformed(
                "`location` must be degrees north and east, like `59.3293,18.0686`.",
            ))
        })
        .transpose()?;
    let keywords = fields
        .remove("keywords")
        .map_or(Ok(None), |k| files::clean_keywords(&k))
        .map_err(|()| {
            UploadError::Malformed(
                "Give up to 50 `keywords`, one to a line, of up to 64 characters.",
            )
        })?;
    let keep = details::parse(&fields.remove("keep").unwrap_or_default()).ok_or(
        UploadError::Malformed("`keep` names a detail that cannot come along."),
    )?;
    let said = Said {
        naming,
        original,
        caption,
        location,
        keywords,
        keep,
        redrawn,
    };
    let file = match arrived {
        Some((receiving, name)) => Some(receiving.finish(&name, said).await?),
        None => None,
    };
    Ok(Sent { fields, file })
}

fn broken(e: axum::extract::multipart::MultipartError) -> UploadError {
    if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
        return UploadError::Malformed("That is too large to share.");
    }
    tracing::debug!(error = %e, "multipart request broke off");
    UploadError::File(FileError::Interrupted)
}

/// What the API says about a file, when it is created and when it is read.
#[derive(Serialize)]
pub struct FileInfo {
    pub name: String,
    pub size: u64,
    /// The image type its page shows it as; absent for a file that only
    /// downloads.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Whether place, time and device were `removed` from it, may still be in it
    /// (`kept`), or were not there (`none`). When it is read, only whether they
    /// may be in it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<&'static str>,
    /// Where its bytes are, and its cleaned copy's: addresses that show this file
    /// or nothing, also after the link's name goes to someone else.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clean_path: Option<String>,
    /// The picture its page shows for a photo few browsers draw.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    /// Where it was taken, when the sender chose to say: `59.32930,18.06860`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    /// The words it is filed under, when the sender chose to share them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    /// Whether some of what its camera wrote is still in it, by its sender's
    /// choice.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub chosen: bool,
    /// Only on creation: the names in `keep` that could not be copied, and so were
    /// removed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub not_kept: Vec<String>,
    /// What its page warns of: that it is a `program`, or `misnamed`, holding
    /// something its name does not say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<Warning>,
    /// Whether it is byte for byte what the sender had: `original`, `cleaned` or
    /// `converted`.
    pub state: Fidelity,
    /// The SHA-256 of what is at `path`.
    pub sha256: String,
    /// What it is, for a person: its size, with an image its type and measures. Its page and the
    /// form both say it.
    pub about: String,
    /// `state` in a sentence, for the same two places.
    pub state_says: &'static str,
    /// Its type, for an image that was cleaned, shown or not.
    #[serde(skip)]
    pub cleaned: Option<Image>,
    /// What is in it, where that is known.
    #[serde(skip)]
    pub holds: Option<Holds>,
}

/// The last part of a file's address: with its type for an image that was cleaned,
/// also when that is the copy beside the original, and bare for anything else.
/// Never with its name, which may be the sender's.
fn segment(id: &str, cleaned: Option<Image>) -> String {
    let address = files::address(id);
    match cleaned {
        Some(kind) => format!("{address}.{}", kind.extension()),
        None => address,
    }
}

fn lines(kept: Option<&str>) -> Vec<String> {
    kept.map_or_else(Vec::new, |k| k.lines().map(str::to_owned).collect())
}

impl FileInfo {
    pub fn of_received(f: &Received) -> Self {
        let holds = f.cleaned.map(|_| Holds::Picture).or(f.holds);
        Self {
            name: f.name.clone(),
            size: f.size,
            image: f.shown.map(Image::media_type),
            width: f.pixels.map(|(w, _)| w),
            height: f.pixels.map(|(_, h)| h),
            details: Some(f.details.as_str()),
            path: Some(segment(&f.id, f.cleaned)),
            clean_path: f.copy.map(|(kind, _)| segment(&f.id, Some(kind))),
            view_path: f.view.map(|(kind, _)| segment(&f.id, Some(kind))),
            caption: f.caption.clone(),
            location: f.location.map(|l| l.to_string()),
            keywords: lines(f.keywords.as_deref()),
            chosen: f.chosen,
            not_kept: f.not_kept.clone(),
            warning: holds::warning(&f.name, holds),
            holds,
            state: f.state,
            sha256: f.sha256.clone(),
            about: String::new(),
            state_says: "",
            cleaned: f.cleaned,
        }
        .in_words()
    }

    fn in_words(mut self) -> Self {
        // An image was read whole, so what it is is known. Anything else is only
        // guessed at, and its name already says as much: the guess is spoken of
        // where it matters, when the two disagree (`warning`).
        let is = match self.cleaned {
            Some(image) => format!("{} image \u{b7} ", image.label()),
            None if files::extension(&self.name).is_none() => "No extension \u{b7} ".to_owned(),
            None => String::new(),
        };
        self.about = format!("{is}{}", human_size(self.size));
        if let (Some(w), Some(h)) = (self.width, self.height) {
            self.about.push_str(&format!(" \u{b7} {w} \u{d7} {h}"));
        }
        let holds = self.cleaned.is_some_and(files::takes_details);
        self.state_says = match self.state {
            Fidelity::Original => "Exactly as it was sent.",
            Fidelity::Cleaned if holds && self.chosen => {
                "Not the original: hidden details are removed, except what the sender chose to \
                 share. The image itself is the same."
            }
            Fidelity::Cleaned if holds && self.location.is_some() => {
                "Not the original: hidden details are removed, except where it was taken. \
                 The image itself is the same."
            }
            Fidelity::Cleaned => {
                "Not the original: hidden details are removed. The image itself is the same."
            }
            Fidelity::Converted => {
                "Not the original, which could not be cleaned: converted from it in the browser \
                 it was sent from, which can lose a little quality."
            }
            Fidelity::Redrawn if self.chosen => {
                "Not the original: saved again by the browser it was sent from, which can lose \
                 quality. Hidden details are removed, except what the sender chose to share."
            }
            Fidelity::Redrawn if self.location.is_some() => {
                "Not the original: saved again by the browser it was sent from, which can lose \
                 quality. Hidden details are removed, except where it was taken."
            }
            Fidelity::Redrawn => {
                "Not the original: saved again by the browser it was sent from, which can lose \
                 quality. Hidden details are removed."
            }
        };
        self
    }

    /// Completes what `of_received` says, now that the link has its name. A
    /// one-time link's file has no address for anyone but who reveals it.
    pub fn at(mut self, link: &str, max_uses: Option<i64>) -> Self {
        let whole = |part: String| max_uses.is_none().then(|| format!("/{link}/{part}"));
        self.path = self.path.and_then(whole);
        self.clean_path = self.clean_path.and_then(whole);
        self.view_path = self.view_path.and_then(whole);
        self
    }

    /// Leaves out the addresses, which only work for who reveals a one-time link.
    pub fn without_paths_if(mut self, one_time: bool) -> Self {
        if one_time {
            (self.path, self.clean_path, self.view_path) = (None, None, None);
        }
        self
    }

    /// From a link's row; `None` when it is no file or the file is gone.
    pub fn of_link(d: &db::LinkDetail) -> Option<Self> {
        if d.kind != "file" {
            return None;
        }
        let pixels = |n: Option<i64>| n.and_then(|n| u32::try_from(n).ok());
        let name = d.file_name.clone()?;
        let cleaned = d.clean_type.as_deref().and_then(Image::from_media_type);
        let segment = segment(&d.content, cleaned);
        let beside = |kind: &Option<String>| {
            let kind = kind.as_deref().and_then(Image::from_media_type)?;
            Some(format!(
                "/{}/{}",
                d.name,
                self::segment(&d.content, Some(kind))
            ))
        };
        let holds = cleaned
            .map(|_| Holds::Picture)
            .or_else(|| d.file_holds.as_deref().and_then(Holds::from_stored));
        Some(
            Self {
                caption: d.file_caption.clone(),
                location: d.file_location.clone(),
                keywords: lines(d.file_keywords.as_deref()),
                chosen: d.file_chosen,
                not_kept: Vec::new(),
                warning: holds::warning(&name, holds),
                holds,
                path: Some(format!("/{}/{segment}", d.name)),
                clean_path: beside(&d.copy_type),
                view_path: beside(&d.view_type),
                details: cleaned.is_none().then_some("kept"),
                name,
                size: d.file_size?.max(0) as u64,
                image: d
                    .content_type
                    .as_deref()
                    .and_then(Image::from_media_type)
                    .map(Image::media_type),
                width: pixels(d.file_width),
                height: pixels(d.file_height),
                state: Fidelity::from_stored(d.file_state.as_deref()?)?,
                sha256: d.file_sha256.clone()?,
                about: String::new(),
                state_says: "",
                cleaned,
            }
            .in_words(),
        )
    }
}

/// `POST /api/v0/files` — share a file. The form's `file` part is the file;
/// `ttl_seconds`, `max_uses` and `secret` are what `POST /links` takes. Answers
/// like it too, with what became of the file added.
pub async fn api_create_file(
    State(state): State<AppState>,
    MayUpload(who): MayUpload,
    req: Request,
) -> Response {
    // Said before anything is read, so a program learns it at once.
    if who.is_none() {
        return api_error(&UploadError::NotAllowed);
    }
    if !is_multipart(req.headers()) {
        return api_error(&UploadError::Malformed(
            "Send the file as multipart/form-data, in a part named `file`.",
        ));
    }
    let sent = match read(&state, who.as_ref(), req).await {
        Ok(sent) => sent,
        Err(e) => return api_error(&e),
    };
    let Sent { mut fields, file } = sent;
    let Some(file) = file else {
        return api_error(&UploadError::Malformed("There is no `file` part."));
    };
    let ttl = match fields.remove("ttl_seconds") {
        Some(s) => s
            .parse::<i64>()
            .map_err(|_| "`ttl_seconds` must be a whole number.".to_owned()),
        None => Ok(DEFAULT_TTL_SECS),
    };
    let uses = match fields.remove("max_uses") {
        Some(s) => s
            .parse::<i64>()
            .map(Some)
            .map_err(|_| "`max_uses` must be 1, or left out.".to_owned()),
        None => Ok(None),
    };
    let secret = fields.remove("secret");
    let mut errors: Vec<FieldError> = fields.into_keys().map(FieldError::unknown).collect();
    if !matches!(secret.as_deref(), None | Some("true" | "false")) {
        errors.push(FieldError {
            field: "secret".into(),
            message: "`secret` must be `true` or `false`.".into(),
        });
    }
    if !errors.is_empty() {
        return web::ApiError::BadRequest(errors).into_response();
    }

    let info = FileInfo::of_received(&file);
    let token = yuiolink_core::generate_token();
    let max_uses = uses.as_ref().copied().unwrap_or_default();
    let link = match store(
        &state,
        who.as_ref(),
        file,
        ttl,
        uses,
        secret.as_deref() == Some("true"),
        Some(&token),
    )
    .await
    {
        Ok(link) => link,
        Err(e) => return web::ApiError::from(e).into_response(),
    };
    let info = info.at(&link.name, max_uses);
    created(&state, link, Some(token), Some(info))
}

/// What `POST /api/v0/uploads` takes: a link's settings, and what it waits for.
#[derive(Deserialize)]
pub struct Announced {
    /// The bytes of the file and, with one, of its `view`.
    size: u64,
    /// What the file is called, for the link's page to say before it is here. Only
    /// a public link's page does, so of any other link it is not kept.
    name: Option<String>,
    ttl_seconds: Option<i64>,
    max_uses: Option<i64>,
    #[serde(default)]
    secret: bool,
    #[serde(flatten)]
    unknown: BTreeMap<String, serde_json::Value>,
}

/// `POST /api/v0/uploads` — a link for a file that is still to come. It works at
/// once: its page says how far the file is. `PUT /api/v0/files/:name` then sends it.
pub async fn api_announce(
    State(state): State<AppState>,
    MayUpload(who): MayUpload,
    headers: HeaderMap,
    Json(req): Json<Announced>,
) -> Response {
    let Some(who) = who else {
        return api_error(&UploadError::NotAllowed);
    };
    if from_another_site(&headers, &state.base_url) {
        return api_error(&UploadError::AnotherSite);
    }
    if !req.unknown.is_empty() {
        let unknown = req.unknown.into_keys().map(FieldError::unknown).collect();
        return web::ApiError::BadRequest(unknown).into_response();
    }
    if !state.limiter.allow(&web::client_key(&headers)) {
        return api_error(&UploadError::TooFast);
    }
    let ttl = Ok(req.ttl_seconds.unwrap_or(DEFAULT_TTL_SECS));
    let uses = Ok(req.max_uses);
    let mut errors = Vec::new();
    web::check_terms(&state, &ttl, &uses, &mut errors);
    check_time(&state, &who, req.size, &ttl, &mut errors);
    let (Ok(ttl_seconds), Ok(max_uses), true) = (ttl, uses, errors.is_empty()) else {
        return web::ApiError::BadRequest(errors).into_response();
    };
    let refused = match req.size {
        0 => Some(FileError::Empty),
        n if n > state.files.max_file.saturating_add(files::IMAGE_MAX) => {
            Some(FileError::TooLarge(state.files.max_file))
        }
        n => match state.files.has_room(&state.pool, n).await {
            Ok(true) => state.files.check_share(&state.pool, &who, n).await.err(),
            Ok(false) => Some(FileError::Full),
            Err(e) => Some(e),
        },
    };
    if let Some(e) = refused {
        return api_error(&UploadError::File(e));
    }
    let told = req.name.filter(|_| !req.secret && max_uses.is_none());
    let name = told.as_deref().map(files::clean_name);
    let token = yuiolink_core::generate_token();
    let made = db::insert_link(
        &state.pool,
        db::NewLink {
            kind: "file",
            content: "",
            content_type: None,
            ttl_seconds,
            max_uses,
            secret: req.secret,
            creator_token: Some(&token),
            file: None,
            awaits: Some(db::Awaited {
                size: req.size,
                name: name.as_deref(),
                invite_id: who.invite_id(),
                from_anyone: matches!(who, Uploader::Anyone { .. }),
            }),
        },
        &web::occupancy_snapshot(&state.occupancy),
    )
    .await;
    match made {
        Ok(link) => {
            remember(&state, &who, &link.name, ttl_seconds);
            created(&state, link, Some(token), None)
        }
        Err(e) => {
            tracing::error!(error = %e, "failed to insert a link for a file");
            web::ApiError::Internal.into_response()
        }
    }
}

/// `PUT /api/v0/files/:name` — the file a link waits for, as `POST /api/v0/files`
/// takes one, without the link's settings. Its creator token says who may. If it is
/// cut off, it can be sent again from the start while the link still waits.
pub async fn api_put_file(
    State(state): State<AppState>,
    Path(name): Path<String>,
    req: Request,
) -> Response {
    let Some(token) = web::bearer_token(req.headers()).map(str::to_owned) else {
        return web::ApiError::NotFound.into_response();
    };
    let (name, size) = match db::awaited(&state.pool, &name, &token).await {
        Ok(Some(found)) => found,
        Ok(None) => return web::ApiError::NotFound.into_response(),
        Err(e) => return AppError::internal(e).into_response(),
    };
    if !is_multipart(req.headers()) {
        return api_error(&UploadError::Malformed(
            "Send the file as multipart/form-data, in a part named `file`.",
        ));
    }
    let Some(underway) = state.files.begin(&name, size) else {
        let error = serde_json::json!({ "error": "This file is already on its way." });
        return (StatusCode::CONFLICT, Json(error)).into_response();
    };
    let sent = match read_for(&state, true, u64::MAX, Some(underway), req).await {
        Ok(sent) => sent,
        Err(e) => return api_error(&e),
    };
    let Some(file) = sent.file else {
        return api_error(&UploadError::Malformed("There is no `file` part."));
    };
    if !sent.fields.is_empty() {
        let unknown = sent.fields.into_keys().map(FieldError::unknown).collect();
        return web::ApiError::BadRequest(unknown).into_response();
    }
    let shown = file.shown.map(Image::media_type);
    match db::arrived(&state.pool, &name, &file.id, shown, &row_of(&file, None)).await {
        Ok(true) => {}
        // Taken back or given up on while it was coming. It is deleted as it drops.
        Ok(false) => return web::ApiError::NotFound.into_response(),
        Err(e) => return AppError::internal(e).into_response(),
    }
    let info = FileInfo::of_received(&file);
    file.keep();
    let max_uses = match db::get_link_live(&state.pool, &name).await {
        Ok(Some(d)) => d.max_uses,
        // Gone since. The most careful answer.
        _ => Some(1),
    };
    Json(serde_json::json!({ "file": info.at(&name, max_uses) })).into_response()
}

/// `GET /:name/progress` — how far the file of a link has come, for its page to
/// follow. It says nothing the page does not.
pub async fn progress(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    let answer = match db::get_link_live(&state.pool, &name).await {
        Ok(Some(d)) => match d.arriving_size {
            Some(size) => {
                let size = u64::try_from(size).unwrap_or_default();
                serde_json::json!(state.files.progress(&d.name, size))
            }
            None => serde_json::json!({ "state": "ready" }),
        },
        Ok(None) => return web::ApiError::NotFound.into_response(),
        Err(e) => return AppError::internal(e).into_response(),
    };
    ([(header::CACHE_CONTROL, "no-store")], Json(answer)).into_response()
}

/// The answer to whoever made a link.
fn created(
    state: &AppState,
    link: db::InsertedLink,
    creator_token: Option<String>,
    file: Option<FileInfo>,
) -> Response {
    let location = format!("{}api/v0/links/{}", state.base_url, link.name);
    (
        StatusCode::CREATED,
        [(header::LOCATION, location)],
        Json(CreateResponse {
            url: format!("{}{}", state.base_url, link.name),
            name: link.name,
            expires_at: link.expires_at,
            words: link.words,
            creator_token,
            display: None,
            cast: None,
            file,
            terms: crate::legal::receipt(),
        }),
    )
        .into_response()
}

fn api_error(e: &UploadError) -> Response {
    let (status, message) = e.say();
    (status, Json(serde_json::json!({ "error": message }))).into_response()
}

/// What a link's row says of a file.
fn row_of<'a>(file: &'a Received, who: Option<&Uploader>) -> db::NewFile<'a> {
    db::NewFile {
        name: &file.name,
        size: file.size,
        pixels: file.pixels,
        clean_type: file.cleaned.map(Image::media_type),
        copy: file.copy.map(|(kind, size)| (kind.media_type(), size)),
        view: file.view.map(|(kind, size)| (kind.media_type(), size)),
        caption: file.caption.as_deref(),
        location: file.location.map(|l| l.to_string()),
        keywords: file.keywords.as_deref(),
        chosen: file.chosen,
        holds: file.holds.map(Holds::as_str),
        state: file.state.as_str(),
        sha256: &file.sha256,
        invite_id: who.and_then(Uploader::invite_id),
        from_anyone: matches!(who, Some(Uploader::Anyone { .. })),
    }
}

/// Gives a received file its link. The file is kept only once the link exists;
/// on every other way out it is deleted as it is dropped.
pub async fn store(
    state: &AppState,
    who: Option<&Uploader>,
    file: Received,
    ttl_seconds: Result<i64, String>,
    max_uses: Result<Option<i64>, String>,
    secret: bool,
    creator_token: Option<&str>,
) -> Result<db::InsertedLink, CreateError> {
    let mut errors = Vec::new();
    web::check_terms(state, &ttl_seconds, &max_uses, &mut errors);
    let sent = file.size + file.view.as_ref().map_or(0, |v| v.1);
    if let Some(who) = who {
        check_time(state, who, sent, &ttl_seconds, &mut errors);
        // Again now that it is here: others may have come in beside it.
        if let Err(e) = state.files.check_share(&state.pool, who, sent).await {
            errors.push(FieldError {
                field: "file".into(),
                message: UploadError::File(e).say().1,
            });
        }
    }
    let (Ok(ttl_seconds), Ok(max_uses), true) = (ttl_seconds, max_uses, errors.is_empty()) else {
        return Err(CreateError::BadRequest(errors));
    };
    let link = db::insert_link(
        &state.pool,
        db::NewLink {
            kind: "file",
            content: &file.id,
            content_type: file.shown.map(Image::media_type),
            ttl_seconds,
            max_uses,
            secret,
            creator_token,
            file: Some(row_of(&file, who)),
            awaits: None,
        },
        &web::occupancy_snapshot(&state.occupancy),
    )
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "failed to insert a file link");
        CreateError::Internal
    })?;
    file.keep();
    if let Some(who) = who {
        remember(state, who, &link.name, ttl_seconds);
    }
    Ok(link)
}

/// Whether a file of `size` bytes may stay that long, when anyone may share it.
fn check_time(
    state: &AppState,
    who: &Uploader,
    size: u64,
    ttl_seconds: &Result<i64, String>,
    errors: &mut Vec<FieldError>,
) {
    let (Uploader::Anyone { .. }, Some(anyone), Ok(ttl)) = (who, state.files.anyone(), ttl_seconds)
    else {
        return;
    };
    let longest = anyone.longest(size);
    if *ttl > longest && *ttl <= state.max_ttl_secs {
        errors.push(FieldError {
            field: "ttl_seconds".into(),
            message: format!(
                "A file of {} can stay up to {} without an invite.",
                human_size(size),
                anyone::longest_says(longest)
            ),
        });
    }
}

/// Keeps in mind whose link it is, for their share of the room.
fn remember(state: &AppState, who: &Uploader, name: &str, ttl_seconds: i64) {
    if let (Uploader::Anyone { sender }, Some(anyone)) = (who, state.files.anyone()) {
        anyone.made(sender, name, ttl_seconds);
    }
}

/// `GET /{name}/{address}` — the file itself: an image as what it is, anything
/// else as plain bytes to save. Spends no use. A one-time link's file is only for
/// the browser that spent the use, which holds the reveal cookie, and for as long
/// as that lasts.
///
/// The address is the file's own ([`files::address`]), so unlike the link it never
/// comes to mean another one. That is why other sites may show an image by it.
pub async fn serve(
    State(state): State<AppState>,
    Path((name, asked)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let revealed = web::holds_reveal(&state, &headers, &name);
    let found = if revealed {
        db::get_revealed_file(&state.pool, &name).await
    } else {
        db::get_link_live(&state.pool, &name)
            .await
            // Not yet revealed: that there is a file is all anyone may know, and
            // the link's page says it.
            .map(|d| d.filter(|d| d.kind == "file" && d.max_uses.is_none()))
    };
    let d = match found {
        Ok(Some(d)) => d,
        Ok(None) => return AppError::NotFound.into_response(),
        Err(e) => return AppError::internal(e).into_response(),
    };
    let own_name = d.file_name.as_deref().unwrap_or("file");
    let kind = |stored: &Option<String>| stored.as_deref().and_then(Image::from_media_type);
    let (cleaned, copy, view) = (kind(&d.clean_type), kind(&d.copy_type), kind(&d.view_type));
    let is = |k: Option<Image>| k.is_some() && segment(&d.content, k) == asked;
    // With a picture to show for it, the file itself is one browsers do not draw.
    let (which, save_as, shown) = if asked == segment(&d.content, cleaned) {
        let shown = kind(&d.content_type).filter(|_| view.is_none());
        (Which::File, own_name.to_owned(), shown)
    } else if is(copy) {
        (Which::Copy, asked, None)
    } else if let Some(view) = view.filter(|_| is(view)) {
        // The name of a photo kept as it was is among what a cleaned one loses.
        let name = match cleaned {
            Some(_) => format!("{}.{}", files::stem(own_name), view.extension()),
            None => asked,
        };
        (Which::View, name, Some(view))
    } else {
        return AppError::NotFound.into_response();
    };
    let (body, size) = match state.files.stream(&d.content, which).await {
        Ok(Some(found)) => found,
        // Deleted between the two looks.
        Ok(None) => return AppError::NotFound.into_response(),
        Err(e) => return AppError::internal(e).into_response(),
    };
    let anywhere = shown.is_some() && !revealed && !d.from_anyone;
    (
        [
            (
                header::CONTENT_TYPE,
                shown
                    .map_or("application/octet-stream", Image::media_type)
                    .to_owned(),
            ),
            (header::CONTENT_LENGTH, size.to_string()),
            (
                header::CONTENT_DISPOSITION,
                disposition(&save_as, shown.is_none()),
            ),
            // The link ends, so no copy is left with a cache on the way.
            (header::CACHE_CONTROL, "private, no-store".to_owned()),
            (
                HeaderName::from_static("cross-origin-resource-policy"),
                if anywhere {
                    "cross-origin"
                } else {
                    "same-origin"
                }
                .to_owned(),
            ),
        ],
        body,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::{self, tests as fixtures};
    use crate::web::router;
    use crate::web::tests::{get, test_state};
    use axum::body::Body;
    use axum::extract::ConnectInfo;
    use http_body_util::BodyExt;
    use std::net::SocketAddr;
    use tower::ServiceExt;

    /// On the test state's trusted network, and not.
    const TRUSTED: &str = "192.0.2.7";
    const STRANGER: &str = "203.0.113.9";

    struct Answer {
        status: StatusCode,
        headers: HeaderMap,
        body: Vec<u8>,
    }

    impl Answer {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.body).into_owned()
        }
        fn json(&self) -> serde_json::Value {
            serde_json::from_slice(&self.body).expect("a JSON answer")
        }
        fn header(&self, name: &str) -> &str {
            self.headers.get(name).map_or("", |v| v.to_str().unwrap())
        }
        /// The `name=value` of the cookie it sets.
        fn cookie(&self) -> String {
            self.header("set-cookie").split(';').next().unwrap().into()
        }
    }

    async fn from(state: &AppState, ip: &str, mut req: Request<Body>) -> Answer {
        let peer = SocketAddr::new(ip.parse().unwrap(), 4000);
        req.extensions_mut().insert(ConnectInfo(peer));
        let res = router(state.clone()).oneshot(req).await.unwrap();
        Answer {
            status: res.status(),
            headers: res.headers().clone(),
            body: res.into_body().collect().await.unwrap().to_bytes().into(),
        }
    }

    fn form(uri: &str, fields: &[(&str, &str)], files: &[(&str, &[u8])]) -> Request<Body> {
        let mut body = Vec::new();
        for (name, value) in fields {
            body.extend(
                format!(
                    "--B\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
                )
                .bytes(),
            );
        }
        for (name, bytes) in files {
            let part = if *name == VIEW { "view" } else { "file" };
            body.extend(
                format!(
                    "--B\r\nContent-Disposition: form-data; name=\"{part}\"; filename=\"{name}\"\r\n\
                     Content-Type: text/html\r\n\r\n"
                )
                .bytes(),
            );
            body.extend(*bytes);
            body.extend(b"\r\n");
        }
        body.extend(b"--B--\r\n");
        Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "multipart/form-data; boundary=B")
            .body(Body::from(body))
            .unwrap()
    }

    fn with(mut req: Request<Body>, name: &'static str, value: &str) -> Request<Body> {
        req.headers_mut().insert(name, value.parse().unwrap());
        req
    }

    fn post(uri: &str) -> Request<Body> {
        Request::builder()
            .method("POST")
            .uri(uri)
            .body(Body::empty())
            .unwrap()
    }

    const API: &str = "/api/v0/files";
    /// What app.js calls the picture it sends along.
    const VIEW: &str = "view.jpeg";

    async fn share(state: &AppState, fields: &[(&str, &str)], name: &str, bytes: &[u8]) -> Answer {
        let a = from(state, TRUSTED, form(API, fields, &[(name, bytes)])).await;
        assert_eq!(a.status, StatusCode::CREATED, "{}", a.text());
        a
    }

    #[tokio::test]
    async fn a_photo_is_shared_shown_and_saved() {
        let st = test_state().await;
        let a = share(&st, &[], "IMG 1.jpg", &fixtures::phone_jpeg(6)).await;
        let j = a.json();
        assert_eq!(j["file"]["image"], "image/jpeg");
        assert_eq!(j["file"]["details"], "removed");
        // On its side, so as wide as it was tall.
        assert_eq!(
            (&j["file"]["width"], &j["file"]["height"]),
            (&2.into(), &4.into())
        );
        let name = j["name"].as_str().unwrap();

        // Anyone may open it.
        let page = from(&st, STRANGER, get(&format!("/{name}"))).await;
        assert_eq!(page.status, StatusCode::OK);
        let html = page.text();
        assert!(html.contains("width=\"2\" height=\"4\""));
        // The sender's name for it is nobody's business.
        assert!(!html.contains("IMG 1") && !j.to_string().contains("IMG 1"));

        // By an address made from the file, which other sites may show it by.
        let path = j["file"]["path"].as_str().unwrap();
        assert!(html.contains(&format!("<img src=\"{path}\"")), "{html}");
        assert!(path.starts_with(&format!("/{name}/")) && path.ends_with(".jpeg"));
        let f = from(&st, STRANGER, get(path)).await;
        assert_eq!(f.header("cross-origin-resource-policy"), "cross-origin");
        assert_eq!(f.header("content-type"), "image/jpeg");
        assert!(f.header("content-disposition").starts_with("inline; "));
        assert_eq!(f.header("x-content-type-options"), "nosniff");
        assert_eq!(f.header("content-length"), f.body.len().to_string());
        assert!(
            !f.body.windows(3).any(|w| w == b"GPS"),
            "a place was served"
        );
    }

    #[tokio::test]
    async fn a_caption_and_a_place_are_shared_only_when_given() {
        let st = test_state().await;
        let photo = fixtures::phone_jpeg(6);
        let fields = [
            ("caption", "By the lake <3\r\nin May\u{202E}"),
            ("location", "59.3293, 18.0686"),
        ];
        let j = share(&st, &fields, "a.jpg", &photo).await.json();
        assert_eq!(j["file"]["caption"], "By the lake <3\nin May");
        assert_eq!(j["file"]["location"], "59.32930,18.06860");
        assert_eq!(j["file"]["details"], "removed");
        let name = j["name"].as_str().unwrap().to_owned();
        let html = from(&st, STRANGER, get(&format!("/{name}"))).await.text();
        assert!(html.contains("By the lake &lt;3\nin May</p>"), "{html}");
        assert!(html.contains("59.32930\u{b0} N, 18.06860\u{b0} E</a>"));
        // The picture carries the place, and nothing else the camera wrote.
        let bytes = from(&st, STRANGER, get(j["file"]["path"].as_str().unwrap()))
            .await
            .body;
        assert!(bytes.windows(4).any(|w| w == [0x88, 0x25, 0, 4]));
        assert!(!bytes.windows(3).any(|w| w == b"GPS"));
        // Neither outlives the file.
        sqlx::query("UPDATE links SET withdrawn = 1")
            .execute(&st.pool)
            .await
            .unwrap();
        files::sweep(&st.pool, &st.files).await.unwrap();
        let left: (Option<String>, Option<String>, Option<String>) =
            sqlx::query_as("SELECT file_caption, file_location, file_sha256 FROM links")
                .fetch_one(&st.pool)
                .await
                .unwrap();
        assert_eq!(left, (None, None, None));

        // Unasked, the photo's own place is gone, and the page says neither.
        let j = share(&st, &[("caption", " ")], "a.jpg", &photo)
            .await
            .json();
        assert!(j["file"].get("location").is_none() && j["file"].get("caption").is_none());
        let page = format!("/{}", j["name"].as_str().unwrap());
        let html = from(&st, STRANGER, get(&page)).await.text();
        assert!(!html.contains("Taken at") && !html.contains("file-caption"));

        for (field, value) in [
            ("location", "here"),
            ("location", "91,0"),
            ("caption", &"a".repeat(501)),
        ] {
            let a = from(
                &st,
                TRUSTED,
                form(API, &[(field, value)], &[("a.jpg", &photo)]),
            )
            .await;
            assert_eq!(a.status, StatusCode::BAD_REQUEST, "{field}");
        }
    }

    #[tokio::test]
    async fn a_page_says_whether_it_has_the_original() {
        let st = test_state().await;
        let sum = |bytes: &[u8]| -> String {
            use sha2::{Digest, Sha256};
            Sha256::digest(bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect()
        };
        let photo = fixtures::phone_jpeg(1);
        let plain = fixtures::png(&[]);
        for (fields, name, bytes, state, says) in [
            (
                &[][..],
                "a.jpg",
                photo.as_slice(),
                "cleaned",
                "hidden details are removed. The image",
            ),
            (&[], "a.png", &plain, "original", "Download"),
            (
                &[("original", "true")],
                "a.jpg",
                &photo,
                "original",
                "Not the original",
            ),
            (
                &[],
                "LICENSE",
                b"MIT",
                "original",
                "No extension \u{b7} 3 bytes",
            ),
        ] {
            let j = share(&st, fields, name, bytes).await.json();
            assert_eq!(j["file"]["state"], state, "{name}");
            let page = format!("/{}", j["name"].as_str().unwrap());
            let html = from(&st, STRANGER, get(&page)).await.text();
            assert!(html.contains(says), "{says}: {html}");
            // The checksum is of what is downloaded, which only an original
            // shares with what was sent.
            let got = from(&st, STRANGER, get(j["file"]["path"].as_str().unwrap()))
                .await
                .body;
            assert_eq!(j["file"]["sha256"], sum(&got));
            assert!(html.replace("</span><span>", "").contains(&sum(&got)));
            assert_eq!(got == bytes, state != "cleaned");
        }
    }

    #[tokio::test]
    async fn a_one_time_files_caption_waits_for_its_reveal() {
        let st = test_state().await;
        let fields = [
            ("caption", "A surprise"),
            ("location", "1,2"),
            ("max_uses", "1"),
        ];
        let j = share(&st, &fields, "a.jpg", &fixtures::phone_jpeg(1))
            .await
            .json();
        let name = j["name"].as_str().unwrap();
        for path in [format!("/{name}"), format!("/api/v0/links/{name}")] {
            let said = from(&st, STRANGER, get(&path)).await.text();
            assert!(
                !said.contains("surprise") && !said.contains("1.00000"),
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn a_page_warns_of_programs_and_wrong_names() {
        let st = test_state().await;
        let exe = b"MZ\x90\0\x03\0\0\0\x04\0\0\0\xFF\xFF\0\0".as_slice();
        for (name, bytes, warning, says) in [
            (
                "setup.exe",
                exe,
                Some("program"),
                Some("This appears to be a program."),
            ),
            (
                "invoice.pdf",
                exe,
                Some("misnamed"),
                Some("Its name ends in .pdf, but it appears to be a program."),
            ),
            ("invoice.pdf", b"%PDF-1.7 and so on", None, None),
            ("notes.txt", b"MZ, and other letters", None, None),
        ] {
            let j = share(&st, &[], name, bytes).await.json();
            assert_eq!(j["file"]["warning"].as_str(), warning, "{name}");
            let page = format!("/{}", j["name"].as_str().unwrap());
            let html = from(&st, STRANGER, get(&page)).await.text();
            assert!(html.contains("does not check files for harm"));
            match says {
                Some(says) => assert!(html.contains(says), "{html}"),
                None => assert!(!html.contains("<strong>"), "{name}"),
            }
        }
    }

    #[tokio::test]
    async fn an_original_is_a_file_with_a_cleaned_copy_beside_it() {
        let st = test_state().await;
        let photo = fixtures::phone_jpeg(6);
        let j = share(&st, &[("original", "true")], "Me at home.jpg", &photo)
            .await
            .json();
        assert_eq!(j["file"]["name"], "Me at home.jpg");
        assert_eq!(j["file"]["details"], "kept");
        assert_eq!(j["file"]["state"], "original");
        assert!(j["file"].get("image").is_none());
        let page = from(
            &st,
            STRANGER,
            get(&format!("/{}", j["name"].as_str().unwrap())),
        )
        .await
        .text();
        assert!(page.contains("Me at home.jpg") && !page.contains("<img"));
        assert!(page.contains("Exactly as it was sent.") && page.contains("Download Cleaned Copy"));

        let of = |key: &str| get(j["file"][key].as_str().unwrap());
        let whole = from(&st, STRANGER, of("path")).await;
        assert_eq!(whole.body, photo);
        let clean = from(&st, STRANGER, of("clean_path")).await;
        assert!(!clean.body.windows(3).any(|w| w == b"GPS"));
        for a in [&whole, &clean] {
            assert_eq!(a.header("content-type"), "application/octet-stream");
        }
        assert!(!clean.header("content-disposition").contains("home"));

        // Both count, and both go.
        let kept = db::files_held(&st.pool).await.unwrap().kept;
        assert_eq!(kept, (whole.body.len() + clean.body.len()) as u64);
        sqlx::query("UPDATE links SET expires_at = datetime('now', '-1 second')")
            .execute(&st.pool)
            .await
            .unwrap();
        files::sweep(&st.pool, &st.files).await.unwrap();
        assert!(files::tests::files_in(&st.files).is_empty());

        // Of a file that is no image, or an image with nothing to take, there is
        // none; and any other answer is a mistake.
        for (name, bytes) in [("a.txt", b"hi".to_vec()), ("b.png", fixtures::png(&[]))] {
            let j = share(&st, &[("original", "true")], name, &bytes)
                .await
                .json();
            assert!(j["file"].get("clean_path").is_none(), "{name}");
        }
        let a = from(
            &st,
            TRUSTED,
            form(API, &[("original", "1")], &[("a", b"hi")]),
        )
        .await;
        assert_eq!(a.status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn a_file_can_be_given_a_name_or_a_random_one() {
        let st = test_state().await;
        let photo = fixtures::phone_jpeg(1);
        let a = share(&st, &[("name", "Trip")], "IMG 1.jpg", &photo).await;
        let j = a.json();
        assert_eq!(j["file"]["name"], "Trip.jpeg");
        assert!(!j.to_string().contains("IMG 1"));
        // On its page and when it is saved, but not in its address.
        let page = from(
            &st,
            STRANGER,
            get(&format!("/{}", j["name"].as_str().unwrap())),
        )
        .await
        .text();
        assert!(page.contains(">Trip.jpeg</p>"));
        let path = j["file"]["path"].as_str().unwrap();
        assert!(path.ends_with(".jpeg") && !path.contains("Trip"));
        let f = from(&st, STRANGER, get(path)).await;
        assert!(f.header("content-disposition").contains("Trip.jpeg"));

        // A HEIC under a name is still known to be cleaned.
        let heic = crate::heif::tests::phone_heic(b"heic", b"hvc1", &[]);
        let j = share(&st, &[("name", "Trip")], "IMG 2.HEIC", &heic)
            .await
            .json();
        let (path, link) = (&j["file"]["path"], j["name"].as_str().unwrap());
        assert!(path.as_str().unwrap().ends_with(".heic"));
        let read = from(&st, STRANGER, get(&format!("/api/v0/links/{link}"))).await;
        assert_eq!(&read.json()["file"]["path"], path);
        assert!(read.json()["file"].get("details").is_none());

        // An empty field says nothing; a random name is asked for.
        let j = share(&st, &[("name", " ")], "plan.pdf", b"hi").await.json();
        assert_eq!(j["file"]["name"], "plan.pdf");
        let j = share(&st, &[("random_name", "true")], "plan.pdf", b"hi")
            .await
            .json();
        let path = j["file"]["path"].as_str().unwrap();
        let address = path.rsplit('/').next().unwrap();
        assert_eq!(j["file"]["name"], format!("{address}.pdf"));
        for fields in [
            &[("random_name", "yes")][..],
            &[("random_name", "true"), ("name", "a")],
        ] {
            let a = from(&st, TRUSTED, form(API, fields, &[("a", b"hi")])).await;
            assert_eq!(a.status, StatusCode::BAD_REQUEST);
        }
    }

    #[tokio::test]
    async fn a_heic_is_cleaned_and_saved() {
        let st = test_state().await;
        let heic = crate::heif::tests::phone_heic(b"heic", b"hvc1", &[]);
        let j = share(&st, &[], "IMG 2.HEIC", &heic).await.json();
        assert_eq!(j["file"]["details"], "removed");
        assert!(j["file"].get("image").is_none());
        let path = j["file"]["path"].as_str().unwrap();
        assert!(path.ends_with(".heic"));
        let f = from(&st, STRANGER, get(path)).await;
        assert_eq!(f.header("content-type"), "application/octet-stream");
        assert!(!f.body.windows(3).any(|w| w == b"GPS"));
    }

    #[tokio::test]
    async fn an_image_too_large_to_clean_is_refused_too() {
        let mut st = test_state().await;
        st.files = files::tests::test_store(40_000_000, 90_000_000);
        let mut large = fixtures::phone_jpeg(1);
        large.resize(usize::try_from(files::IMAGE_MAX).unwrap() + 1, 0);
        let refused = from(&st, TRUSTED, form(API, &[], &[("a.jpg", &large)])).await;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(refused.text().contains("over 32 MB"), "{}", refused.text());
        let kept = share(&st, &[("original", "true")], "a.jpg", &large).await;
        assert_eq!(kept.json()["file"]["details"], "kept");
    }

    /// Nobody's hidden details are shared for want of a way to take them out: only
    /// when the sender says so.
    #[tokio::test]
    async fn an_image_that_cannot_be_cleaned_is_refused_unless_its_sender_says_so() {
        let st = test_state().await;
        let cut = &fixtures::phone_jpeg(1)[..60];
        let refused = from(&st, TRUSTED, form(API, &[], &[("cut.jpg", cut)])).await;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(
            refused.text().contains("was not shared"),
            "{}",
            refused.text()
        );
        assert!(files::tests::files_in(&st.files).is_empty());

        let j = share(&st, &[("original", "true")], "cut.jpg", cut)
            .await
            .json();
        assert_eq!(j["file"]["details"], "kept");
        assert_eq!(j["file"]["name"], "cut.jpg");
        assert!(j["file"].get("image").is_none());

        // For a link that waits: nothing of it is shown, and its sender can still say so.
        let ask = announce(serde_json::json!({ "size": cut.len() }));
        let made = from(&st, TRUSTED, ask).await.json();
        let res = from(&st, TRUSTED, put(&made, &[], "cut.jpg", cut)).await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(said(&st, &made).await["state"], "cut_off");
        let original = [("original", "true")];
        let res = from(&st, TRUSTED, put(&made, &original, "cut.jpg", cut)).await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.text());
    }

    #[tokio::test]
    async fn a_picture_saved_again_says_so_and_takes_the_photos_place() {
        let st = test_state().await;
        let (photo, new) = (fixtures::phone_jpeg(6), fixtures::phone_jpeg(1));
        let redrawn = ("redrawn", "true");
        // By itself.
        let j = share(&st, &[redrawn], "file.jpeg", &new).await.json();
        assert_eq!(j["file"]["state"], "redrawn");
        let page = get(&format!("/{}", j["name"].as_str().unwrap()));
        let page = from(&st, STRANGER, page).await.text();
        assert!(page.contains("saved again by the browser"), "{page}");

        // With the photo, for one of its details: only the new one is kept, upright,
        // with that detail and nothing else the photo says.
        let heic = crate::heif::tests::phone_heic(b"heic", b"hvc1", &[]);
        for (name, sent) in [("IMG.jpg", &photo), ("IMG.HEIC", &heic)] {
            let fields = [redrawn, ("keep", "Make"), ("name", "Lake")];
            let req = form(API, &fields, &[(name, sent), (VIEW, &new)]);
            let j = from(&st, TRUSTED, req).await.json();
            let file = &j["file"];
            assert_eq!(file["state"], "redrawn", "{j}");
            assert_eq!(file["name"], "Lake.jpeg");
            assert!(file.get("view_path").is_none());
            let kept = from(&st, STRANGER, get(file["path"].as_str().unwrap())).await;
            assert!(kept.body.starts_with(&[0xff, 0xd8]));
            assert_eq!(file["size"], kept.body.len());
            assert!(!kept.body.windows(3).any(|w| w == b"GPS"));
        }
        assert_eq!(files::tests::files_in(&st.files).len(), 3);

        // Never for a file kept as the original, nor for what is no picture.
        let both = form(API, &[redrawn, ("original", "true")], &[("a.jpg", &photo)]);
        assert_eq!(from(&st, TRUSTED, both).await.status, 400);
        let words = form(API, &[redrawn], &[("a.jpg", b"only words")]);
        assert_eq!(from(&st, TRUSTED, words).await.status, 400);
        assert_eq!(files::tests::files_in(&st.files).len(), 3);
    }

    #[tokio::test]
    async fn a_jpeg_xl_is_cleaned_and_shown_by_the_picture_that_came_with_it() {
        let st = test_state().await;
        let sent: &[u8] = include_bytes!("../../tools/gallery/samples/photo.jxl");
        let view = fixtures::phone_jpeg(1);
        let send = async |fields: &[(&str, &str)], files: &[(&str, &[u8])]| {
            from(&st, TRUSTED, form(API, fields, files)).await
        };
        let both = send(&[("name", "Lake")], &[("a.jxl", sent), (VIEW, &view)]).await;
        let file = &both.json()["file"];
        assert_eq!(
            (&file["name"], &file["image"]),
            (&"Lake.jxl".into(), &"image/jpeg".into())
        );
        assert!(file["view_path"].as_str().unwrap().ends_with(".jpeg"));
        let own = from(&st, STRANGER, get(file["path"].as_str().unwrap())).await;
        assert!(crate::jxl::exif(&own.body).is_none() && own.body.len() < sent.len());

        // Alone it is a download. What is to stay is copied from where it is compressed.
        let alone = send(&[("keep", "Make")], &[("a.jxl", sent)]).await;
        let file = &alone.json()["file"];
        assert!(file.get("image").is_none() && file["path"].as_str().unwrap().ends_with(".jxl"));
        assert_eq!(
            (&file["chosen"], file.get("not_kept")),
            (&true.into(), None)
        );
        let own = from(&st, STRANGER, get(file["path"].as_str().unwrap())).await;
        assert!(crate::jxl::exif(&own.body).is_some() && crate::jxl::xmp(&own.body).is_none());
    }

    #[tokio::test]
    async fn a_heic_is_shown_by_the_picture_that_came_with_it() {
        let st = test_state().await;
        let heic = crate::heif::tests::phone_heic(b"heic", b"hvc1", &[]);
        let photo = fixtures::phone_jpeg(1);
        let send = async |fields: &[(&str, &str)], files: &[(&str, &[u8])]| {
            from(&st, TRUSTED, form(API, fields, files)).await
        };
        let fields = [("name", "Lake"), ("location", "59.3293,18.0686")];
        let j = send(&fields, &[("IMG.HEIC", &heic), (VIEW, &photo)])
            .await
            .json();
        let file = &j["file"];
        assert_eq!(file["name"], "Lake.heic");
        assert_eq!(file["image"], "image/jpeg");
        assert_eq!(file["state"], "cleaned");
        let (own, view) = (
            file["path"].as_str().unwrap(),
            file["view_path"].as_str().unwrap(),
        );
        assert!(own.ends_with(".heic") && view.ends_with(".jpeg"));
        let page = from(
            &st,
            STRANGER,
            get(&format!("/{}", j["name"].as_str().unwrap())),
        )
        .await
        .text();
        for has in [
            format!("<img src=\"{view}\""),
            format!("href=\"{view}\" download=\"Lake.jpeg\""),
            format!("href=\"{own}\" download=\"Lake.heic\""),
            // The place is in both, and on the page.
            "hidden details are removed, except where it was taken. The image".into(),
            "Taken at".into(),
        ] {
            assert!(page.contains(&has), "{has}: {page}");
        }
        let shown = from(&st, STRANGER, get(view)).await;
        assert_eq!(shown.header("content-type"), "image/jpeg");
        assert_eq!(shown.header("cross-origin-resource-policy"), "cross-origin");
        assert!(shown.header("content-disposition").contains("Lake.jpeg"));
        assert!(!shown.body.windows(4).any(|w| w == b"note"));
        let saved = from(&st, STRANGER, get(own)).await;
        assert_eq!(saved.header("content-type"), "application/octet-stream");

        // As the original: kept as it was, a cleaned copy beside it, and its
        // picture on the page.
        let j = send(
            &[("original", "true")],
            &[("IMG.HEIC", &heic), (VIEW, &photo)],
        )
        .await
        .json();
        let file = &j["file"];
        assert!(file.get("image").is_none());
        assert_eq!(file["state"], "original");
        assert!(file["clean_path"].as_str().unwrap().ends_with(".heic"));
        assert!(file["view_path"].as_str().unwrap().ends_with(".jpeg"));
        let own = from(&st, STRANGER, get(file["path"].as_str().unwrap())).await;
        assert_eq!(own.body, heic);

        // One that cannot be cleaned is never kept in its place with its details.
        let odd = crate::heif::tests::phone_heic(b"heic", b"jpeg", &[]);
        for (name, called) in [("Lake", "Lake.jpeg"), ("Lake.HEIC", "Lake.jpeg")] {
            let j = send(&[("name", name)], &[("IMG.HEIC", &odd), (VIEW, &photo)])
                .await
                .json();
            let file = &j["file"];
            assert_eq!(file["state"], "converted", "{file}");
            assert_eq!(file["name"], called);
            assert!(file.get("view_path").is_none() && file.get("not_shown").is_none());
            let kept = from(&st, STRANGER, get(file["path"].as_str().unwrap())).await;
            assert!(kept.body.starts_with(&[0xff, 0xd8]));
        }

        // Nothing else takes one, and it is a picture.
        let png = fixtures::png(&[]);
        let refused: [&[(&str, &[u8])]; 4] = [
            &[("a.png", &png), (VIEW, &photo)],
            &[("IMG.HEIC", &heic), (VIEW, b"<svg/>")],
            &[(VIEW, &photo), ("IMG.HEIC", &heic)],
            &[("IMG.HEIC", &heic), (VIEW, &photo), (VIEW, &photo)],
        ];
        for files in refused {
            assert_eq!(send(&[], files).await.status, StatusCode::BAD_REQUEST);
        }
        // Three files for the first, three for the second, one each for the others;
        // nothing is left of what was refused.
        let mut kept = files::tests::files_in(&st.files);
        kept.retain(|f| !f.contains('.'));
        assert_eq!(kept.len(), 4);
        assert!(
            !files::tests::files_in(&st.files)
                .iter()
                .any(|f| f.ends_with(".part"))
        );
    }

    #[tokio::test]
    async fn chosen_details_come_along_from_the_photo_itself() {
        let st = test_state().await;
        let exif = crate::details::tests::phone_exif();
        let png = fixtures::png(&[(b"eXIf", &exif)]);
        let fields = [
            ("keep", "Make, Model"),
            ("keywords", "lake\nmorning\nlake\n\u{200b}\n"),
        ];
        let j = share(&st, &fields, "a.png", &png).await.json();
        assert_eq!(j["file"]["chosen"], true);
        assert_eq!(
            j["file"]["keywords"],
            serde_json::json!(["lake", "morning"])
        );
        let page = format!("/{}", j["name"].as_str().unwrap());
        let html = from(&st, STRANGER, get(&page)).await.text();
        assert!(html.contains("Keywords: lake, morning"));
        assert!(html.contains("except what the sender chose"));
        let kept = from(&st, STRANGER, get(j["file"]["path"].as_str().unwrap()))
            .await
            .body;
        let has = |what: &[u8]| kept.windows(what.len()).any(|w| w == what);
        assert!(has(b"Apple") && has(b"iPhone 18"));
        assert!(!has(b"secret") && !has(b"The lake") && !has(b"2026"));

        // A HEIC has them, and so does the picture made of it.
        let heic = include_bytes!("../../tools/gallery/samples/photo.heic");
        let files: [(&str, &[u8]); 2] = [("a.heic", heic), (VIEW, &fixtures::phone_jpeg(1))];
        let j = from(&st, TRUSTED, form(API, &[("keep", "Model")], &files))
            .await
            .json();
        assert_eq!(j["file"]["chosen"], true, "{j}");
        for path in ["view_path", "path"] {
            let got = from(&st, STRANGER, get(j["file"][path].as_str().unwrap())).await;
            let has = |what: &[u8]| got.body.windows(what.len()).any(|w| w == what);
            assert!(has(b"iPhone 18 Pro") && !has(b"Apple"), "{path}");
        }

        // Without a word, nothing does; and nothing else can be named.
        let j = share(&st, &[], "a.png", &png).await.json();
        assert!(j["file"].get("chosen").is_none() && j["file"].get("keywords").is_none());
        for no in [("keep", "StripOffsets"), ("keywords", &"x".repeat(65))] {
            let res = from(&st, TRUSTED, form(API, &[no], &[("a.png", &png)])).await;
            assert_eq!(res.status, StatusCode::BAD_REQUEST, "{no:?}");
        }
        // The original has all of it already.
        let j = share(
            &st,
            &[("original", "true"), ("keep", "Make")],
            "a.png",
            &png,
        )
        .await
        .json();
        assert!(j["file"].get("chosen").is_none());
    }

    /// The sample photos have Exif, IPTC and XMP as real programs write them.
    #[tokio::test]
    async fn what_programs_wrote_comes_along_too() {
        let st = test_state().await;
        let jpeg = include_bytes!("../../tools/gallery/samples/photo.jpeg");
        let packet = ["XML:com.adobe.xmp\0\0\0\0\0", crate::notes::tests::PACKET].concat();
        let png = fixtures::png(&[(b"iTXt", packet.as_bytes())]);
        let heic = include_bytes!("../../tools/gallery/samples/photo.heic");
        let has = |b: &[u8], what: &str| b.windows(what.len()).any(|w| w == what.as_bytes());
        let keep = ("keep", "GPSAltitude,iptc:City,xmp:Rating,xmp:Nothing");
        let j = share(&st, &[keep], "a.jpeg", jpeg).await.json();
        assert_eq!(j["file"]["not_kept"], serde_json::json!(["xmp:Nothing"]));
        let path = |j: &serde_json::Value, of: &str| j["file"][of].as_str().unwrap().to_owned();
        let kept = from(&st, STRANGER, get(&path(&j, "path"))).await.body;
        assert!(has(&kept, "Stockholm") && has(&kept, "<xmp:Rating>5</xmp:Rating>"));
        assert!(!has(&kept, "Apple") && !has(&kept, "lake") && !has(&kept, "Anna"));
        // All of it again from what was kept.
        let j = share(&st, &[keep], "a.jpeg", &kept).await.json();
        assert_eq!(j["file"]["not_kept"], serde_json::json!(["xmp:Nothing"]));
        assert_eq!(from(&st, STRANGER, get(&path(&j, "path"))).await.body, kept);

        let keep = ("keep", "xmp:Rating");
        let j = share(&st, &[keep], "a.png", &png).await.json();
        let kept = from(&st, STRANGER, get(&path(&j, "path"))).await.body;
        assert!(has(&kept, "<xmp:Rating>5</xmp:Rating>"), "{j}");
        let j = share(&st, &[keep], "b.png", &kept).await.json();
        assert!(j["file"].get("not_kept").is_none(), "{j}");

        let files: [(&str, &[u8]); 2] = [("a.heic", heic), (VIEW, &fixtures::phone_jpeg(1))];
        let j = from(&st, TRUSTED, form(API, &[keep], &files)).await.json();
        assert!(j["file"].get("not_kept").is_none(), "{j}");
        for one in ["view_path", "path"] {
            let kept = from(&st, STRANGER, get(&path(&j, one))).await.body;
            assert!(has(&kept, "<xmp:Rating>5</xmp:Rating>"), "{one}");
        }
    }

    fn announce(body: serde_json::Value) -> Request<Body> {
        Request::builder()
            .method("POST")
            .uri("/api/v0/uploads")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    /// The second request: `file` for the link that `made` is.
    fn put(
        made: &serde_json::Value,
        fields: &[(&str, &str)],
        name: &str,
        file: &[u8],
    ) -> Request<Body> {
        let uri = format!("/api/v0/files/{}", made["name"].as_str().unwrap());
        let mut req = form(&uri, fields, &[(name, file)]);
        *req.method_mut() = "PUT".parse().unwrap();
        with(
            req,
            "authorization",
            &format!("Bearer {}", made["creator_token"].as_str().unwrap()),
        )
    }

    async fn said(st: &AppState, made: &serde_json::Value) -> serde_json::Value {
        let path = format!("/{}/progress", made["name"].as_str().unwrap());
        from(st, STRANGER, get(&path)).await.json()
    }

    #[tokio::test]
    async fn a_link_works_before_its_file_is_here() {
        let st = test_state().await;
        let file = b"%PDF-1.7 and so on".as_slice();
        let ask =
            announce(serde_json::json!({ "size": file.len(), "name": "../plan\u{202e}.pdf" }));
        let made = from(&st, TRUSTED, ask).await;
        assert_eq!(made.status, StatusCode::CREATED, "{}", made.text());
        let made = made.json();
        assert!(made.get("file").is_none());

        // Its page and its progress, for anyone; its bytes count from now on.
        let path = format!("/{}", made["name"].as_str().unwrap());
        let page = from(&st, STRANGER, get(&path)).await;
        assert_eq!(page.status, StatusCode::OK);
        let html = page.text();
        assert!(
            html.contains("plan.pdf") && html.contains("Still uploading, 0%"),
            "{html}"
        );
        assert!(html.contains("/static/arriving.js") && html.contains("Look Again"));
        let waiting = serde_json::json!({ "state": "arriving", "received": 0, "size": file.len() });
        assert_eq!(said(&st, &made).await, waiting);
        let read = from(&st, STRANGER, get(&format!("/api/v0/links{path}")))
            .await
            .json();
        assert_eq!(read["arriving"], waiting);
        assert!(read.get("file").is_none());
        let held = db::files_held(&st.pool).await.unwrap();
        assert_eq!((held.kept, held.announced), (0, file.len() as u64));

        // Only its creator sends the file, and once.
        let mut forged = made.clone();
        forged["creator_token"] = "x".into();
        let res = from(&st, TRUSTED, put(&forged, &[], "plan.pdf", file)).await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
        // From wherever they are by now: the token is the permission.
        let sent = from(
            &st,
            STRANGER,
            put(&made, &[("caption", "Monday")], "plan.pdf", file),
        )
        .await;
        assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
        assert_eq!(sent.json()["file"]["name"], "plan.pdf");
        let again = from(&st, TRUSTED, put(&made, &[], "other.pdf", file)).await;
        assert_eq!(again.status, StatusCode::NOT_FOUND);

        assert_eq!(
            said(&st, &made).await,
            serde_json::json!({ "state": "ready" })
        );
        let html = from(&st, STRANGER, get(&path)).await.text();
        assert!(html.contains("Monday") && !html.contains("uploading"));
        let own = sent.json()["file"]["path"].as_str().unwrap().to_owned();
        assert_eq!(from(&st, STRANGER, get(&own)).await.body, file);
        let held = db::files_held(&st.pool).await.unwrap();
        assert_eq!((held.kept, held.announced), (file.len() as u64, 0));
    }

    #[tokio::test]
    async fn a_waiting_link_gives_nothing_away() {
        let st = test_state().await;
        for how in [
            serde_json::json!({ "max_uses": 1 }),
            serde_json::json!({ "secret": true }),
        ] {
            let mut ask = how.clone();
            ask["size"] = 9.into();
            ask["name"] = "surprise.pdf".into();
            let made = from(&st, TRUSTED, announce(ask)).await.json();
            let path = format!("/{}", made["name"].as_str().unwrap());
            for at in [
                path.clone(),
                format!("{path}/progress"),
                format!("/api/v0/links{path}"),
            ] {
                let text = from(&st, STRANGER, get(&at)).await.text();
                assert!(
                    text.contains('9') && !text.contains("surprise"),
                    "{at}: {text}"
                );
            }
            // There is nothing to reveal, and trying spends nothing.
            let res = from(&st, STRANGER, post(&format!("{path}/reveal"))).await;
            assert!(matches!(
                res.status,
                StatusCode::SEE_OTHER | StatusCode::NOT_FOUND
            ));
            assert!(res.header("set-cookie").is_empty());
            let sent = from(&st, TRUSTED, put(&made, &[], "surprise.pdf", b"%PDF-1.7x")).await;
            assert_eq!(sent.status, StatusCode::OK);
            let one_time = how.get("max_uses").is_some();
            assert_eq!(sent.json()["file"].get("path").is_none(), one_time);
            let html = from(&st, STRANGER, get(&path)).await.text();
            assert_eq!(html.contains("Reveal File"), one_time);
        }
    }

    #[tokio::test]
    async fn a_cut_off_upload_can_be_tried_again_until_it_is_given_up_on() {
        let st = test_state().await;
        let made = from(&st, TRUSTED, announce(serde_json::json!({ "size": 30 })))
            .await
            .json();
        // The connection breaks after some of it.
        let whole = put(&made, &[], "a.bin", &[7; 30]);
        let (head, body) = whole.into_parts();
        let body = body.collect().await.unwrap().to_bytes();
        let cut = std::io::Cursor::new(body.slice(..body.len() - 20));
        let broken = tokio::io::AsyncReadExt::chain(cut, Gone);
        let body = Body::from_stream(tokio_util::io::ReaderStream::new(broken));
        let res = from(&st, TRUSTED, Request::from_parts(head, body)).await;
        assert_eq!(res.status, StatusCode::REQUEST_TIMEOUT, "{}", res.text());
        assert_eq!(said(&st, &made).await["state"], "cut_off");
        let path = format!("/{}", made["name"].as_str().unwrap());
        assert!(
            from(&st, STRANGER, get(&path))
                .await
                .text()
                .contains("was cut off")
        );
        assert!(files::tests::files_in(&st.files).is_empty());

        // The sweep leaves it alone while it waits.
        files::sweep(&st.pool, &st.files).await.unwrap();
        // More than was announced is refused.
        let more = from(&st, TRUSTED, put(&made, &[], "a.bin", &[7; 31])).await;
        assert_eq!(more.status, StatusCode::PAYLOAD_TOO_LARGE);
        let res = from(&st, TRUSTED, put(&made, &[], "a.bin", &[7; 30])).await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.text());

        // One that never comes is withdrawn, and its name forgotten; not while its
        // bytes are coming.
        let ask = announce(serde_json::json!({ "size": 30, "name": "late.pdf" }));
        let made = from(&st, TRUSTED, ask).await.json();
        let path = format!("/{}", made["name"].as_str().unwrap());
        let late = "UPDATE links SET arriving_until = datetime('now', '-1 second') \
                    WHERE arriving_until IS NOT NULL";
        let coming = st.files.begin(&path[1..], 30).unwrap();
        assert!(st.files.begin(&path[1..], 30).is_none());
        sqlx::query(late).execute(&st.pool).await.unwrap();
        files::sweep(&st.pool, &st.files).await.unwrap();
        assert_eq!(from(&st, STRANGER, get(&path)).await.status, StatusCode::OK);
        drop(coming);
        sqlx::query(late).execute(&st.pool).await.unwrap();
        files::sweep(&st.pool, &st.files).await.unwrap();
        assert_eq!(
            from(&st, STRANGER, get(&path)).await.status,
            StatusCode::GONE
        );
        let kept: Option<String> = sqlx::query_scalar("SELECT file_name FROM links WHERE name = ?")
            .bind(&path[1..])
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert_eq!(kept, None);
        assert_eq!(db::files_held(&st.pool).await.unwrap().announced, 0);
        let res = from(&st, TRUSTED, put(&made, &[], "late.pdf", &[7; 30])).await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
    }

    /// Nobody, as far as this server knows, and another.
    const OTHER: &str = "198.51.100.4";

    #[tokio::test]
    async fn anyone_has_a_part_of_the_room() {
        let mut st = test_state().await;
        // Half of it for everyone uninvited, a quarter for one.
        st.files = files::tests::test_store(u64::MAX, 40_000_000).for_anyone(Some(375));
        let ask = |mb: u64| {
            announce(serde_json::json!({ "size": mb * 1_000_000, "ttl_seconds": 604_800 }))
        };
        let first = from(&st, STRANGER, ask(9)).await;
        assert_eq!(first.status, StatusCode::CREATED, "{}", first.text());
        let res = from(&st, STRANGER, ask(2)).await;
        assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(res.text().contains("the limit is 1 MB"), "{}", res.text());
        assert_eq!(from(&st, OTHER, ask(10)).await.status, StatusCode::CREATED);
        // Nineteen of the twenty are taken, whoever asks next.
        let res = from(&st, "198.51.100.5", ask(2)).await;
        assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE);
        // The other half is still there for the ones who are trusted.
        assert_eq!(
            from(&st, TRUSTED, ask(20)).await.status,
            StatusCode::CREATED
        );
        // Deleting gives a share back.
        let made = first.json();
        let delete = Request::builder()
            .method("DELETE")
            .uri(format!("/api/v0/links/{}", made["name"].as_str().unwrap()))
            .header(
                "authorization",
                format!("Bearer {}", made["creator_token"].as_str().unwrap()),
            )
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            from(&st, STRANGER, delete).await.status,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            from(&st, STRANGER, ask(9)).await.status,
            StatusCode::CREATED
        );
    }

    #[tokio::test]
    async fn for_anyone_size_decides_the_time() {
        let mut st = test_state().await;
        st.files = files::tests::test_store(u64::MAX, 400_000_000).for_anyone(Some(1));
        let ask =
            |ttl: i64| announce(serde_json::json!({ "size": 12_000_000, "ttl_seconds": ttl }));
        // One megabyte-day is twelve megabytes for two hours.
        assert_eq!(
            from(&st, STRANGER, ask(7200)).await.status,
            StatusCode::CREATED
        );
        let res = from(&st, STRANGER, ask(7201)).await;
        assert_eq!(res.status, StatusCode::BAD_REQUEST);
        assert!(res.text().contains("up to 2 hours"), "{}", res.text());
        assert_eq!(
            from(&st, TRUSTED, ask(604_800)).await.status,
            StatusCode::CREATED
        );

        // The same in one request, where the size is only known at the end.
        let big = vec![1; 2_000_000];
        let send = |ttl: &str| form(API, &[("ttl_seconds", ttl)], &[("a.bin", &big)]);
        assert_eq!(
            from(&st, OTHER, send("43200")).await.status,
            StatusCode::CREATED
        );
        let res = from(&st, OTHER, send("50000")).await;
        assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.text());
    }

    #[tokio::test]
    async fn a_strangers_image_shows_only_here() {
        let mut st = test_state().await;
        st.files = files::tests::test_store(u64::MAX, 40_000_000).for_anyone(Some(375));
        for (who, policy) in [(STRANGER, "same-origin"), (TRUSTED, "cross-origin")] {
            let j = from(&st, who, form(API, &[], &[("a.png", &fixtures::png(&[]))]))
                .await
                .json();
            let path = j["file"]["path"].as_str().unwrap().to_owned();
            let got = from(&st, OTHER, get(&path)).await;
            assert_eq!(got.header("cross-origin-resource-policy"), policy, "{who}");
        }
        // The form is there for them, and says what it takes.
        let page = from(&st, STRANGER, get("/")).await.text();
        assert!(page.contains("data-amount=\"32400000000000\""), "{page}");
        assert!(
            !from(&st, TRUSTED, get("/"))
                .await
                .text()
                .contains("data-amount")
        );
        let page = from(&st, STRANGER, get("/invite")).await.text();
        assert!(page.contains("Anyone can share files"), "{page}");
    }

    #[tokio::test]
    async fn room_is_held_from_the_start() {
        let mut st = test_state().await;
        st.files = files::tests::test_store(1000, 1500);
        let ask = |n: u64| announce(serde_json::json!({ "size": n }));
        let first = from(&st, TRUSTED, ask(900)).await.json();
        assert_eq!(
            from(&st, TRUSTED, ask(700)).await.status,
            StatusCode::INSUFFICIENT_STORAGE
        );
        // A file no link announced has what is left.
        let res = from(&st, TRUSTED, form(API, &[], &[("a.bin", &[1; 700])])).await;
        assert_eq!(res.status, StatusCode::INSUFFICIENT_STORAGE);
        // And the one that was announced has its own.
        share(&st, &[], "b.bin", &[1; 600]).await;
        let res = from(&st, TRUSTED, put(&first, &[], "a.bin", &[1; 900])).await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.text());

        for (body, status) in [
            (serde_json::json!({ "size": 0 }), StatusCode::BAD_REQUEST),
            (
                serde_json::json!({ "size": u64::from(u32::MAX) }),
                StatusCode::PAYLOAD_TOO_LARGE,
            ),
            (
                serde_json::json!({ "size": 9, "max_uses": 2 }),
                StatusCode::BAD_REQUEST,
            ),
            (
                serde_json::json!({ "size": 9, "colour": 1 }),
                StatusCode::BAD_REQUEST,
            ),
        ] {
            assert_eq!(from(&st, TRUSTED, announce(body)).await.status, status);
        }
        let res = from(&st, STRANGER, ask(9)).await;
        assert_eq!(res.status, StatusCode::FORBIDDEN);
        let elsewhere = with(ask(9), "sec-fetch-site", "cross-site");
        assert_eq!(
            from(&st, TRUSTED, elsewhere).await.status,
            StatusCode::FORBIDDEN
        );
    }

    /// What a body reads as once its connection is gone.
    struct Gone;
    impl tokio::io::AsyncRead for Gone {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            _: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Err(std::io::Error::other("gone")))
        }
    }

    /// Deleting takes everything kept for a link.
    #[tokio::test]
    async fn a_photos_picture_goes_with_it() {
        let st = test_state().await;
        let heic = crate::heif::tests::phone_heic(b"heic", b"hvc1", &[]);
        let files: [(&str, &[u8]); 2] = [("IMG.HEIC", &heic), (VIEW, &fixtures::phone_jpeg(1))];
        let sent = form(API, &[("original", "true")], &files);
        from(&st, TRUSTED, sent).await;
        assert_eq!(files::tests::files_in(&st.files).len(), 3);
        let held = db::files_held(&st.pool).await.unwrap().kept;
        assert!(held > heic.len() as u64 + fixtures::phone_jpeg(1).len() as u64 / 2);
        sqlx::query("UPDATE links SET withdrawn = 1")
            .execute(&st.pool)
            .await
            .unwrap();
        files::sweep(&st.pool, &st.files).await.unwrap();
        assert!(files::tests::files_in(&st.files).is_empty());
    }

    /// A link's name goes to someone else in time. An address does not.
    #[tokio::test]
    async fn an_address_never_shows_another_file() {
        let st = test_state().await;
        let first = share(&st, &[], "a.png", &fixtures::png(&[])).await.json();
        let second = share(&st, &[], "b.jpg", &fixtures::phone_jpeg(1))
            .await
            .json();
        let path = first["file"]["path"].as_str().unwrap();
        assert_eq!(from(&st, STRANGER, get(path)).await.status, StatusCode::OK);
        // The first link ends, and its name is given to the second.
        let name = first["name"].as_str().unwrap();
        for sql in [
            "DELETE FROM links WHERE name = ?1",
            "UPDATE links SET name = ?1",
        ] {
            sqlx::query(sql).bind(name).execute(&st.pool).await.unwrap();
        }
        let page = from(&st, STRANGER, get(&format!("/{name}"))).await;
        assert!(page.text().contains("JPEG image"));
        assert_eq!(
            from(&st, STRANGER, get(path)).await.status,
            StatusCode::NOT_FOUND
        );
        assert_ne!(second["file"]["path"], first["file"]["path"]);
    }

    /// The sender calls every test file `text/html`: neither that nor the name
    /// decides how it is served.
    #[tokio::test]
    async fn a_page_or_a_script_is_only_ever_saved() {
        let st = test_state().await;
        for (name, bytes) in [
            ("page.html", b"<script>alert(1)</script>".as_slice()),
            (
                "logo.svg",
                b"<svg xmlns='http://www.w3.org/2000/svg'><script/></svg>",
            ),
            ("photo.png", b"<!doctype html><script>alert(1)</script>"),
        ] {
            let j = share(&st, &[], name, bytes).await.json();
            assert!(j["file"].get("image").is_none(), "{name}");
            let link = j["name"].as_str().unwrap().to_owned();
            let f = from(&st, STRANGER, get(j["file"]["path"].as_str().unwrap())).await;
            assert_eq!(f.header("cross-origin-resource-policy"), "same-origin");
            assert_eq!(f.header("content-type"), "application/octet-stream");
            assert!(f.header("content-disposition").starts_with("attachment; "));
            assert_eq!(f.body, bytes);
            assert!(
                !from(&st, STRANGER, get(&format!("/{link}")))
                    .await
                    .text()
                    .contains("<img")
            );
        }
    }

    #[tokio::test]
    async fn a_stranger_cannot_share_a_file_anywhere() {
        let st = test_state().await;
        for uri in [API, "/create", "/"] {
            let a = from(&st, STRANGER, form(uri, &[], &[("a.txt", b"hi")])).await;
            assert_eq!(a.status, StatusCode::FORBIDDEN, "{uri}");
            // Claiming a trusted address does not make it one.
            let claim = with(
                form(uri, &[], &[("a.txt", b"hi")]),
                "x-forwarded-for",
                TRUSTED,
            );
            assert_eq!(
                from(&st, STRANGER, claim).await.status,
                StatusCode::FORBIDDEN
            );
        }
        assert!(files::tests::files_in(&st.files).is_empty());
        assert!(
            !from(&st, STRANGER, get("/"))
                .await
                .text()
                .contains("type=\"file\"")
        );
        assert!(
            from(&st, TRUSTED, get("/"))
                .await
                .text()
                .contains("type=\"file\"")
        );
        // Through the proxy, the address it names counts.
        let through = with(get("/"), "x-forwarded-for", TRUSTED);
        assert!(
            from(&st, "127.0.0.1", through)
                .await
                .text()
                .contains("type=\"file\"")
        );
    }

    #[tokio::test]
    async fn another_sites_page_cannot_share_through_a_trusted_visitor() {
        let st = test_state().await;
        let req = with(
            form("/", &[], &[("a.txt", b"hi")]),
            "sec-fetch-site",
            "cross-site",
        );
        assert_eq!(from(&st, TRUSTED, req).await.status, StatusCode::FORBIDDEN);
        assert!(files::tests::files_in(&st.files).is_empty());
    }

    /// Without `Sec-Fetch-Site`, a page's own form is known by its origin, which a
    /// browser names only under this policy.
    #[tokio::test]
    async fn pages_with_a_checked_form_let_it_name_its_origin() {
        let st = test_state().await;
        db::insert_invite(&st.pool, "Anna", "t", 3600, 86_400, 1)
            .await
            .unwrap();
        for uri in ["/", "/invite", "/invite/t"] {
            let a = from(&st, TRUSTED, get(uri)).await;
            assert_eq!(a.header("referrer-policy"), "same-origin", "{uri}");
        }
        let a = from(&st, STRANGER, get("/")).await;
        assert_eq!(a.header("referrer-policy"), "no-referrer");
        let own = with(post("/invite/t"), "origin", "http://yuio.test");
        assert_eq!(from(&st, STRANGER, own).await.status, StatusCode::SEE_OTHER);
    }

    #[tokio::test]
    async fn the_form_without_a_script_shares_a_file_or_text() {
        let st = test_state().await;
        let a = from(
            &st,
            TRUSTED,
            form(
                "/",
                &[
                    ("content", ""),
                    ("link_type", "secret"),
                    ("ttl_custom", "10"),
                    ("ttl_unit", "m"),
                ],
                &[("a.pdf", b"%PDF-1.7")],
            ),
        )
        .await;
        assert_eq!(a.status, StatusCode::OK);
        assert!(a.text().contains("data-kind=\"File\""), "{}", a.text());

        // An image is on the page that made it, by an address that answers.
        let a = from(
            &st,
            TRUSTED,
            form("/", &[("content", "")], &[("a.png", &fixtures::png(&[]))]),
        )
        .await;
        let html = a.text();
        let src = html.split("<img src=\"").nth(1).unwrap();
        let src = src.split('"').next().unwrap();
        assert_eq!(
            from(&st, STRANGER, get(src)).await.status,
            StatusCode::OK,
            "{src}"
        );

        // The same form with no file chosen: the browser sends an empty part.
        let a = from(
            &st,
            TRUSTED,
            form("/", &[("content", "just words")], &[("", b"")]),
        )
        .await;
        assert_eq!(a.status, StatusCode::OK);
        assert!(a.text().contains("data-kind=\"Text\""), "{}", a.text());
        // And from someone whose pass ended while the page was open.
        let a = from(
            &st,
            STRANGER,
            form("/", &[("content", "just words")], &[("", b"")]),
        )
        .await;
        assert_eq!(a.status, StatusCode::OK);
    }

    #[tokio::test]
    async fn a_terminal_shares_a_file() {
        let st = test_state().await;
        let a = from(
            &st,
            TRUSTED,
            form("/create", &[("ttl", "10m")], &[("a.txt", b"hi")]),
        )
        .await;
        assert!(a.text().starts_with("http://yuio.test/"), "{}", a.text());
        for (field, value) in [("ttl", "soon"), ("uses", "5"), ("expires", "1d")] {
            let a = from(
                &st,
                TRUSTED,
                form("/create", &[(field, value)], &[("a.txt", b"hi")]),
            )
            .await;
            assert_eq!(a.status, StatusCode::BAD_REQUEST, "{field}={value}");
        }
        assert_eq!(
            files::tests::files_in(&st.files).len(),
            1,
            "a refused file stayed"
        );
    }

    #[tokio::test]
    async fn the_api_names_every_mistake_and_keeps_nothing() {
        let st = test_state().await;
        let fields = [("ttl_seconds", "1"), ("max_uses", "9")];
        let a = from(&st, TRUSTED, form(API, &fields, &[("a.txt", b"hi")])).await;
        assert_eq!(a.status, StatusCode::BAD_REQUEST);
        assert_eq!(a.json()["errors"].as_array().unwrap().len(), 2);
        for (fields, files) in [
            (vec![("private", "true")], vec![("a", b"hi".as_slice())]),
            (vec![("secret", "yes")], vec![("a", b"hi")]),
            (vec![], vec![]),
            (vec![], vec![("a", b"")]),
            (vec![], vec![("a", b"hi"), ("b", b"hi")]),
        ] {
            let a = from(&st, TRUSTED, form(API, &fields, &files)).await;
            assert_eq!(a.status, StatusCode::BAD_REQUEST, "{fields:?}");
        }
        assert!(files::tests::files_in(&st.files).is_empty());
    }

    #[tokio::test]
    async fn too_much_is_refused_and_leaves_nothing() {
        let st = test_state().await;
        // The test store takes 200 KB a file, 500 KB in all.
        let a = from(&st, TRUSTED, form(API, &[], &[("big", &[7; 200_001])])).await;
        assert_eq!(a.status, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(files::tests::files_in(&st.files).is_empty());
        for _ in 0..2 {
            share(&st, &[], "fits", &[7; 200_000]).await;
        }
        let a = from(&st, TRUSTED, form(API, &[], &[("one more", &[7; 200_000])])).await;
        assert_eq!(a.status, StatusCode::INSUFFICIENT_STORAGE);
        assert_eq!(files::tests::files_in(&st.files).len(), 2);
    }

    #[tokio::test]
    async fn a_one_time_file_is_for_one_browser_and_then_gone() {
        let st = test_state().await;
        let j = share(&st, &[("max_uses", "1")], "secret plan.pdf", b"%PDF-1.7")
            .await
            .json();
        let name = j["name"].as_str().unwrap();
        // Its address is told to nobody, so take it from the disk.
        assert!(j["file"].get("path").is_none(), "{j}");
        let id = files::tests::files_in(&st.files).remove(0);
        let (page, file) = (
            format!("/{name}"),
            format!("/{name}/{}", files::address(&id)),
        );

        // Before: that it is a file, and nothing about it.
        let blind = from(&st, STRANGER, get(&page)).await.text();
        assert!(blind.contains("Reveal File") && !blind.contains("secret plan"));
        assert_eq!(
            from(&st, STRANGER, get(&file)).await.status,
            StatusCode::NOT_FOUND
        );
        let api = from(&st, STRANGER, get(&format!("/api/v0/links/{name}")))
            .await
            .json();
        assert!(api.get("file").is_none(), "{api}");
        // Its creator may read what it is, spending nothing.
        let own = with(
            get(&format!("/api/v0/links/{name}")),
            "authorization",
            &format!("Bearer {}", j["creator_token"].as_str().unwrap()),
        );
        assert_eq!(
            from(&st, STRANGER, own).await.json()["file"]["name"],
            "secret plan.pdf"
        );

        let spent = from(&st, STRANGER, post(&format!("/{name}/reveal"))).await;
        assert_eq!(spent.status, StatusCode::SEE_OTHER);
        let cookie = spent.cookie();
        // This browser: the page, twice, and the file.
        for _ in 0..2 {
            let shown = from(&st, STRANGER, with(get(&page), "cookie", &cookie))
                .await
                .text();
            assert!(shown.contains("secret plan.pdf") && shown.contains("Only this browser"));
        }
        let f = from(&st, STRANGER, with(get(&file), "cookie", &cookie)).await;
        assert_eq!(f.body, b"%PDF-1.7");
        // Any other.
        assert_eq!(
            from(&st, STRANGER, get(&page)).await.status,
            StatusCode::GONE
        );
        assert_eq!(
            from(&st, STRANGER, get(&file)).await.status,
            StatusCode::NOT_FOUND
        );

        // Its time up: gone from the disk, and for this browser too.
        files::sweep(&st.pool, &st.files).await.unwrap();
        assert_eq!(files::tests::files_in(&st.files).len(), 1, "went too early");
        sqlx::query("UPDATE links SET file_until = datetime('now', '-1 second')")
            .execute(&st.pool)
            .await
            .unwrap();
        // Over from that moment, before any sweep; and asking must not make the
        // row forget the file it still has to delete.
        let over = from(&st, STRANGER, with(get(&page), "cookie", &cookie)).await;
        assert_eq!(over.status, StatusCode::GONE);
        let over = from(&st, STRANGER, with(get(&file), "cookie", &cookie)).await;
        assert_eq!(over.status, StatusCode::NOT_FOUND);
        assert_eq!(files::sweep(&st.pool, &st.files).await.unwrap(), 1);
        assert!(files::tests::files_in(&st.files).is_empty());
        let after = from(&st, STRANGER, with(get(&page), "cookie", &cookie)).await;
        assert_eq!(after.status, StatusCode::GONE);
    }

    #[tokio::test]
    async fn a_file_goes_with_its_link() {
        let st = test_state().await;
        // Withdrawn by its creator: at once.
        let j = share(&st, &[], "a.txt", b"hi").await.json();
        let name = j["name"].as_str().unwrap();
        let mut del = with(
            get(&format!("/api/v0/links/{name}")),
            "authorization",
            &format!("Bearer {}", j["creator_token"].as_str().unwrap()),
        );
        *del.method_mut() = axum::http::Method::DELETE;
        assert_eq!(
            from(&st, STRANGER, del).await.status,
            StatusCode::NO_CONTENT
        );
        assert!(files::tests::files_in(&st.files).is_empty());
        let gone = from(&st, STRANGER, get(j["file"]["path"].as_str().unwrap())).await;
        assert_eq!(gone.status, StatusCode::NOT_FOUND);

        // Expired: the row waits for its file, and then its name is free.
        share(&st, &[], "b.txt", b"hi").await;
        sqlx::query("UPDATE links SET expires_at = datetime('now', '-1 second')")
            .execute(&st.pool)
            .await
            .unwrap();
        assert_eq!(
            db::reap_expired(&st.pool).await.unwrap(),
            1,
            "only the withdrawn one"
        );
        files::sweep(&st.pool, &st.files).await.unwrap();
        assert!(files::tests::files_in(&st.files).is_empty());
        assert_eq!(db::reap_expired(&st.pool).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn an_invite_lets_one_browser_share() {
        let st = test_state().await;
        let token = "invite-token";
        db::insert_invite(&st.pool, "Anna", token, 3600, 86_400, 1)
            .await
            .unwrap();
        let uri = format!("/invite/{token}");

        // Looking, as a chat app's preview does, accepts nothing.
        for _ in 0..3 {
            let seen = from(&st, STRANGER, get(&uri)).await;
            assert_eq!(seen.status, StatusCode::OK);
            assert!(seen.text().contains("Accept Invite") && !seen.text().contains("Anna"));
        }
        let elsewhere = with(post(&uri), "sec-fetch-site", "cross-site");
        assert_eq!(
            from(&st, STRANGER, elsewhere).await.status,
            StatusCode::FORBIDDEN
        );

        let accepted = from(&st, STRANGER, post(&uri)).await;
        assert_eq!(accepted.status, StatusCode::SEE_OTHER);
        let set = accepted.header("set-cookie");
        assert!(
            set.contains("HttpOnly") && set.contains("SameSite=Lax"),
            "{set}"
        );
        let cookie = accepted.cookie();

        // Spent for everyone else.
        assert_eq!(
            from(&st, STRANGER, post(&uri)).await.status,
            StatusCode::GONE
        );
        assert_eq!(
            from(&st, STRANGER, get(&uri)).await.status,
            StatusCode::GONE
        );

        // This browser shares, and only this one.
        let mine = |req| with(req, "cookie", &cookie);
        assert!(
            from(&st, STRANGER, mine(get("/")))
                .await
                .text()
                .contains("type=\"file\"")
        );
        let a = from(&st, STRANGER, mine(form(API, &[], &[("a.txt", b"hi")]))).await;
        assert_eq!(a.status, StatusCode::CREATED);
        let forged = with(
            form(API, &[], &[("a.txt", b"hi")]),
            "cookie",
            "yl_pass=guess",
        );
        assert_eq!(
            from(&st, STRANGER, forged).await.status,
            StatusCode::FORBIDDEN
        );

        // Neither token is in the database.
        let stored: Vec<Vec<u8>> = sqlx::query_scalar(
            "SELECT token_hash FROM invites UNION ALL SELECT token_hash FROM passes",
        )
        .fetch_all(&st.pool)
        .await
        .unwrap();
        assert!(stored.len() == 2 && stored.iter().all(|h| h.len() == 32));

        // Taken back, with what it shared.
        let id = db::list_invites(&st.pool).await.unwrap()[0].id;
        let (label, n) = db::revoke_invite(&st.pool, id, true)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((label.as_str(), n), ("Anna", 1));
        let a = from(&st, STRANGER, mine(form(API, &[], &[("a.txt", b"hi")]))).await;
        assert_eq!(a.status, StatusCode::FORBIDDEN);
        files::sweep(&st.pool, &st.files).await.unwrap();
        assert!(files::tests::files_in(&st.files).is_empty());
    }

    #[tokio::test]
    async fn invites_and_passes_end_by_themselves() {
        let st = test_state().await;
        db::insert_invite(&st.pool, "late", "late", 3600, 86_400, 1)
            .await
            .unwrap();
        sqlx::query("UPDATE invites SET accept_by = datetime('now', '-1 second')")
            .execute(&st.pool)
            .await
            .unwrap();
        assert_eq!(
            from(&st, STRANGER, post("/invite/late")).await.status,
            StatusCode::GONE
        );

        db::insert_invite(&st.pool, "short", "short", 3600, 60, 1)
            .await
            .unwrap();
        let cookie = from(&st, STRANGER, post("/invite/short")).await.cookie();
        sqlx::query("UPDATE passes SET expires_at = datetime('now', '-1 second')")
            .execute(&st.pool)
            .await
            .unwrap();
        let page = from(&st, STRANGER, with(get("/"), "cookie", &cookie)).await;
        assert!(!page.text().contains("type=\"file\""));
        db::reap_invites(&st.pool).await.unwrap();
        assert!(db::list_invites(&st.pool).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn giving_up_a_pass_ends_it() {
        let st = test_state().await;
        db::insert_invite(&st.pool, "Anna", "t", 3600, 86_400, 1)
            .await
            .unwrap();
        let cookie = from(&st, STRANGER, post("/invite/t")).await.cookie();
        let left = from(
            &st,
            STRANGER,
            with(post("/invite/leave"), "cookie", &cookie),
        )
        .await;
        assert!(left.header("set-cookie").contains("Max-Age=0"));
        let a = with(form(API, &[], &[("a.txt", b"hi")]), "cookie", &cookie);
        assert_eq!(from(&st, STRANGER, a).await.status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn leftovers_of_a_crash_are_swept_once_old() {
        let st = test_state().await;
        let j = share(&st, &[], "kept.txt", b"hi").await.json();
        let kept = files::tests::files_in(&st.files);
        let dir = st.files.dir_for_tests();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7 * 3600);
        for (name, aged) in [
            (format!("{}.part", "a".repeat(32)), true),
            ("b".repeat(32), true),
            ("c".repeat(32), false),
            ("not ours".to_owned(), true),
            (kept[0].clone(), true),
        ] {
            let f = std::fs::File::options()
                .create(true)
                .append(true)
                .open(dir.join(name))
                .unwrap();
            if aged {
                f.set_modified(old).unwrap();
            }
        }
        files::sweep(&st.pool, &st.files).await.unwrap();
        let mut left = files::tests::files_in(&st.files);
        left.sort();
        let mut want = vec!["c".repeat(32), "not ours".to_owned(), kept[0].clone()];
        want.sort();
        assert_eq!(left, want);
        assert_eq!(
            from(&st, STRANGER, get(j["file"]["path"].as_str().unwrap()))
                .await
                .body,
            b"hi"
        );
    }
}
