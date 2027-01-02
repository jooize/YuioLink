//! The files behind `kind = file` links: receiving one, keeping it on disk,
//! and deleting it.
//!
//! A file is bytes in one directory, named by a random id; everything else about
//! it (its name, size, image type, when it goes) is on its row in `links`. The
//! directory is apart from the database so that a database backup never holds a
//! file, which would outlive the link that promised to expire.
//!
//! What arrives is trusted to be nothing in particular, whoever sent it:
//!
//! - Only an image a browser draws by itself ([`Image`]), recognized by its own
//!   bytes, is ever served as what it is. Everything else is
//!   `application/octet-stream`, to be saved: a page or a script uploaded here
//!   never runs as this site.
//! - A photo carries where and when it was taken, and by which device. That is
//!   taken out on arrival ([`without_details`]), before the file has a name
//!   anyone could open, and the picture itself is not re-encoded. Its own name
//!   goes too. An image this cannot be done to is no image here but a file. The
//!   place alone is written back when the sender asks for it ([`Location`]).
//! - A file is kept exactly as it was sent, with whatever it holds, and the
//!   sender and the recipient are told so. An image is one when its sender asks
//!   for the original.
//! - A file's name is reduced to plain visible characters ([`clean_name`]), so
//!   the page cannot be made to show one extension while the file has another. Its
//!   sender may give it another extension, and the page then says when the contents
//!   are something else (`holds.rs`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use axum::body::Body;
use img_parts::jpeg::{Jpeg, JpegSegment, markers};
use img_parts::png::{Png, PngChunk};
use img_parts::riff::{RiffChunk, RiffContent};
use img_parts::webp::{CHUNK_XMP, WebP};
use img_parts::{Bytes, ImageEXIF};
use rand::RngCore;
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use tokio::io::AsyncWriteExt;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::io::ReaderStream;

use crate::access::Uploader;
use crate::anyone::Anyone;
use crate::details::{self, Blocks, Chosen, Field, Notes, orientation};
use crate::holds::Holds;
use crate::notes;
use crate::{db, heif, jxl};

/// Uploads received at once. More wait their turn.
const AT_ONCE: usize = 4;

/// The largest image that is cleaned, which happens in memory, one at a time and
/// in about four times its size, on a server with little of it. A larger one is
/// kept as a file. Phones and screenshots stay well under this.
pub const IMAGE_MAX: u64 = 32_000_000;

/// An upload that sends nothing for this long is given up on, so a stalled
/// connection does not hold one of the [`AT_ONCE`] places.
const STALL: Duration = Duration::from_secs(30);

/// How old a file no link knows must be before [`sweep`] deletes it. Longer than
/// any upload takes between its first byte and its link.
const ORPHAN_AGE: Duration = Duration::from_secs(6 * 60 * 60);

/// Longest file name kept, in bytes: what common file systems take.
const NAME_MAX: usize = 200;

/// Longest caption taken, in characters. app.js stops typing there.
pub const CAPTION_MAX: usize = 500;

/// The images told apart from other files. SVG is a document that can hold
/// script, and is not one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Image {
    Png,
    Jpeg,
    Gif,
    WebP,
    Avif,
    Heic,
    Jxl,
}

impl Image {
    const ALL: [Image; 7] = [
        Image::Png,
        Image::Jpeg,
        Image::Gif,
        Image::WebP,
        Image::Avif,
        Image::Heic,
        Image::Jxl,
    ];

    /// Whether a link's page shows it: every current browser draws these. Only
    /// Safari draws HEIC, and JPEG XL is missing from Edge and from what is a year
    /// old (2027-01), so those are there to save.
    pub fn is_shown(self) -> bool {
        !matches!(self, Image::Heic | Image::Jxl)
    }

    /// Told by the file's first bytes, never by its name or by what the sender
    /// called it.
    pub fn sniff(head: &[u8]) -> Option<Self> {
        use imagesize::{Compression, ImageType};
        match imagesize::image_type(head).ok()? {
            ImageType::Png => Some(Image::Png),
            ImageType::Jpeg => Some(Image::Jpeg),
            ImageType::Gif => Some(Image::Gif),
            ImageType::Webp => Some(Image::WebP),
            ImageType::Heif(Compression::Av1) => Some(Image::Avif),
            ImageType::Heif(Compression::Hevc) => Some(Image::Heic),
            ImageType::Jxl => Some(Image::Jxl),
            _ => None,
        }
    }

    pub fn media_type(self) -> &'static str {
        match self {
            Image::Png => "image/png",
            Image::Jpeg => "image/jpeg",
            Image::Gif => "image/gif",
            Image::WebP => "image/webp",
            Image::Avif => "image/avif",
            Image::Heic => "image/heic",
            Image::Jxl => "image/jxl",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Image::Png => "PNG",
            Image::Jpeg => "JPEG",
            Image::Gif => "GIF",
            Image::WebP => "WebP",
            Image::Avif => "AVIF",
            Image::Heic => "HEIC",
            Image::Jxl => "JPEG XL",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Image::Png => "png",
            Image::Jpeg => "jpeg",
            Image::Gif => "gif",
            Image::WebP => "webp",
            Image::Avif => "avif",
            Image::Heic => "heic",
            Image::Jxl => "jxl",
        }
    }

    /// Back from the stored column, which only ever holds one of these.
    pub fn from_media_type(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.media_type() == s)
    }
}

/// What became of what a camera wrote into the file: place, time, device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Details {
    /// An image that held none.
    None,
    Removed,
    /// A file, kept as it was sent, so it may hold them and anything else. The
    /// sender is told, and so is whoever opens the link.
    Kept,
}

impl Details {
    pub fn as_str(self) -> &'static str {
        match self {
            Details::None => "none",
            Details::Removed => "removed",
            Details::Kept => "kept",
        }
    }
}

/// How what is kept compares with what the sender had.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Fidelity {
    /// Byte for byte the same.
    Original,
    /// Without its hidden details, or with only the place written back. The
    /// picture itself is as it was.
    Cleaned,
    /// Made anew in another format by the sender's browser, since what they had
    /// could not be cleaned.
    Converted,
    /// Drawn again at a quality its sender chose, in their browser.
    Redrawn,
}

impl Fidelity {
    pub fn as_str(self) -> &'static str {
        match self {
            Fidelity::Original => "original",
            Fidelity::Cleaned => "cleaned",
            Fidelity::Converted => "converted",
            Fidelity::Redrawn => "redrawn",
        }
    }

    /// Back from the stored column, which only ever holds one of these.
    pub fn from_stored(s: &str) -> Option<Self> {
        let all = [
            Self::Original,
            Self::Cleaned,
            Self::Converted,
            Self::Redrawn,
        ];
        all.into_iter().find(|k| k.as_str() == s)
    }
}

/// Why an image could not be cleaned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotCleaned {
    /// Over [`IMAGE_MAX`].
    TooLarge,
    /// Broken, or laid out in a way that is not understood.
    Unreadable,
}

/// Why a file was not taken.
#[derive(Debug)]
pub enum FileError {
    /// Over the size limit, which is carried along to be said.
    TooLarge(u64),
    /// The server's room for files is used up.
    Full,
    Empty,
    /// What was sent to be shown for it is no image a browser draws.
    NoView,
    /// An image whose hidden details could not be taken out. It is only kept with them
    /// when its sender says so (`original`).
    NotCleaned(NotCleaned),
    /// More arrived than was announced.
    MoreThanSaid,
    /// The connection stalled or broke off.
    Interrupted,
    Internal(String),
}

impl FileError {
    /// Over what is left for this sender: said as a limit, while it is one that a
    /// smaller file could keep to.
    fn over(left: u64) -> Self {
        if left >= 1_000_000 {
            FileError::TooLarge(left)
        } else {
            FileError::Full
        }
    }
}

impl From<std::io::Error> for FileError {
    fn from(e: std::io::Error) -> Self {
        FileError::Internal(e.to_string())
    }
}

/// How much room all files together may take.
#[derive(Clone, Copy, Debug)]
pub enum Room {
    /// This many percent of what the disk has for them: its free space and what
    /// files already take. It shrinks as anything else fills the disk.
    /// Never into the last `spare` bytes, though.
    Percent { percent: u8, spare: u64 },
    #[cfg(test)]
    Bytes(u64),
}

/// Where files are kept, and how much of them.
#[derive(Clone)]
pub struct Store {
    dir: Arc<Path>,
    pub max_file: u64,
    room: Room,
    places: Arc<Semaphore>,
    /// Held while an image is cleaned: one at a time.
    cleaning: Arc<Semaphore>,
    /// Bytes received for files that are not kept yet, and those of them that no
    /// link announced.
    arriving: Arc<AtomicU64>,
    unannounced: Arc<AtomicU64>,
    /// The files on their way to a link that is already made, by its name.
    underway: Arc<Mutex<HashMap<String, Arc<Upload>>>>,
    /// Set where anyone may share, invited or not.
    anyone: Option<Arc<Anyone>>,
}

/// How far a file has come that its link is waiting for.
#[derive(Debug)]
struct Upload {
    size: u64,
    received: AtomicU64,
    /// It stopped before all of it was here.
    cut: AtomicBool,
}

/// Held by whoever receives such a file. Dropped before [`Underway::done`], the
/// upload was cut off.
#[derive(Debug)]
pub struct Underway {
    all: Arc<Mutex<HashMap<String, Arc<Upload>>>>,
    name: String,
    upload: Arc<Upload>,
}

impl Underway {
    fn done(self) {
        locked(&self.all).remove(&self.name);
    }
}

impl Drop for Underway {
    fn drop(&mut self) {
        self.upload.cut.store(true, Ordering::Relaxed);
    }
}

/// What is known of an upload: its state, and the bytes of it that are here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Progress {
    pub state: Arrival,
    pub received: u64,
    pub size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Arrival {
    /// Not begun, or under way.
    Arriving,
    /// All of it is here and is being looked at.
    Finishing,
    CutOff,
}

/// The map, also after a thread died holding it: each entry stands for itself.
fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A file received in full, cleaned and on disk under its id, with no link yet.
/// Dropped without [`Received::keep`], it is deleted again.
#[derive(Debug)]
pub struct Received {
    pub id: String,
    pub name: String,
    /// Its type, if it is an image that was cleaned, shown or not.
    pub cleaned: Option<Image>,
    pub size: u64,
    /// The type its page shows it as.
    pub shown: Option<Image>,
    pub pixels: Option<(u32, u32)>,
    pub details: Details,
    /// For an image kept as the file it was sent as: a copy of it cleaned, and
    /// that copy's size.
    pub copy: Option<(Image, u64)>,
    /// For a photo few browsers draw: the type and size of the picture its
    /// sender's browser made of it, for the page to show.
    pub view: Option<(Image, u64)>,
    /// Why an image sent to be shown is a file instead.
    pub caption: Option<String>,
    pub location: Option<Location>,
    pub keywords: Option<String>,
    /// Whether some of what a camera wrote was chosen to come along, and did.
    pub chosen: bool,
    /// The names of those that were chosen and could not.
    pub not_kept: Vec<String>,
    /// For a file kept as it was sent: what is in it, where that is known.
    pub holds: Option<Holds>,
    pub state: Fidelity,
    /// The SHA-256 of what is kept, in hex.
    pub sha256: String,
    on_disk: Vec<OnDisk>,
    _arriving: Arriving,
    underway: Option<Underway>,
}

impl Received {
    /// The link exists: the file stays.
    pub fn keep(mut self) {
        if let Some(underway) = self.underway.take() {
            underway.done();
        }
        for path in &mut self.on_disk {
            path.0 = None;
        }
    }
}

/// A path deleted when dropped, for every way an upload can end early.
#[derive(Debug)]
struct OnDisk(Option<PathBuf>);

impl Drop for OnDisk {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            // Best effort: what is left behind, `sweep` finds.
            let _ = std::fs::remove_file(path);
        }
    }
}

/// One upload's part of [`Store::arriving`], given back when dropped.
#[derive(Debug)]
struct Arriving {
    all: Arc<AtomicU64>,
    /// Only for a file no link announced.
    unannounced: Option<Arc<AtomicU64>>,
    mine: u64,
}

impl Arriving {
    fn add(&mut self, bytes: u64) {
        self.mine += bytes;
        self.all.fetch_add(bytes, Ordering::Relaxed);
        if let Some(n) = &self.unannounced {
            n.fetch_add(bytes, Ordering::Relaxed);
        }
    }
}

impl Drop for Arriving {
    fn drop(&mut self) {
        self.all.fetch_sub(self.mine, Ordering::Relaxed);
        if let Some(n) = &self.unannounced {
            n.fetch_sub(self.mine, Ordering::Relaxed);
        }
    }
}

/// An upload under way: chunks go to a `.part` file as they come.
pub struct Receiving {
    /// The most it may be, in bytes, for whoever sends it.
    most: u64,
    store: Store,
    /// Bytes of files already kept or announced when this one started, and how
    /// many there may be in all.
    kept: u64,
    room: u64,
    underway: Option<Underway>,
    file: tokio::fs::File,
    part: OnDisk,
    size: u64,
    /// A picture to show for it, once one begins to arrive, and its size.
    view: Option<(tokio::fs::File, OnDisk, u64)>,
    arriving: Arriving,
    sum: Sha256,
    _place: OwnedSemaphorePermit,
}

impl Store {
    /// Opens the directory, making it if needed, for this user alone.
    pub fn open(dir: &Path, max_file: u64, room: Room) -> std::io::Result<Self> {
        let mut make = std::fs::DirBuilder::new();
        make.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
        make.create(dir)?;
        Ok(Self {
            dir: Arc::from(dir),
            max_file,
            room,
            places: Arc::new(Semaphore::new(AT_ONCE)),
            cleaning: Arc::new(Semaphore::new(1)),
            arriving: Arc::default(),
            unannounced: Arc::default(),
            underway: Arc::default(),
            anyone: None,
        })
    }

    /// Lets anyone share this many megabytes times days a file, if any.
    pub fn for_anyone(mut self, megabyte_days: Option<u64>) -> Self {
        self.anyone = megabyte_days.map(|n| Arc::new(Anyone::new(n)));
        self
    }

    pub fn anyone(&self) -> Option<&Anyone> {
        self.anyone.as_deref()
    }

    /// The largest file `who` may share now, in bytes.
    pub async fn most(&self, pool: &SqlitePool, who: &Uploader) -> Result<u64, FileError> {
        let held = files_held(pool).await?;
        let others = self.unannounced.load(Ordering::Relaxed);
        let free = self.room(held.kept)?.saturating_sub(held.all() + others);
        Ok(free
            .min(self.share_left(pool, who).await?)
            .min(self.max_file))
    }

    /// What is left of the part of the room that is for `who`: all of it, but for
    /// someone neither invited nor trusted half of it with all the others like them,
    /// and a quarter alone.
    async fn share_left(&self, pool: &SqlitePool, who: &Uploader) -> Result<u64, FileError> {
        let Uploader::Anyone { sender } = who else {
            return Ok(u64::MAX);
        };
        let Some(anyone) = self.anyone() else {
            return Ok(0);
        };
        let held = files_held(pool).await?;
        let room = self.room(held.kept)?;
        let theirs = db::files_held_by(pool, &anyone.links_of(sender))
            .await
            .map_err(|e| FileError::Internal(e.to_string()))?;
        Ok((room / 2)
            .saturating_sub(held.from_anyone)
            .min((room / 4).saturating_sub(theirs)))
    }

    /// Refuses `size` bytes that `who` has no share of the room left for. They may
    /// have been here already when this is asked.
    pub async fn check_share(
        &self,
        pool: &SqlitePool,
        who: &Uploader,
        size: u64,
    ) -> Result<(), FileError> {
        match self.share_left(pool, who).await? {
            left if size <= left => Ok(()),
            left => Err(FileError::over(left)),
        }
    }

    /// Only ids this server made name a path; anything else has none.
    fn path_of(&self, id: &str) -> Option<PathBuf> {
        is_id(id).then(|| self.dir.join(id))
    }

    /// Whether there is room for `size` more bytes, for a link that announces them.
    pub async fn has_room(&self, pool: &SqlitePool, size: u64) -> Result<bool, FileError> {
        let held = files_held(pool).await?;
        let others = self.unannounced.load(Ordering::Relaxed);
        Ok(held.all() + others + size <= self.room(held.kept)?)
    }

    /// Starts to receive the file that the link `name` waits for. `None` while it
    /// is already on its way.
    pub fn begin(&self, name: &str, size: u64) -> Option<Underway> {
        let name = name.to_ascii_lowercase();
        let mut all = locked(&self.underway);
        if all
            .get(&name)
            .is_some_and(|u| !u.cut.load(Ordering::Relaxed))
        {
            return None;
        }
        let upload = Arc::new(Upload {
            size,
            received: AtomicU64::new(0),
            cut: AtomicBool::new(false),
        });
        all.insert(name.clone(), Arc::clone(&upload));
        drop(all);
        Some(Underway {
            all: Arc::clone(&self.underway),
            name,
            upload,
        })
    }

    /// How far the file of the link `name` has come, of `size` announced.
    pub fn progress(&self, name: &str, size: u64) -> Progress {
        let all = locked(&self.underway);
        let upload = all.get(&name.to_ascii_lowercase());
        let received = upload.map_or(0, |u| u.received.load(Ordering::Relaxed));
        let state = match upload {
            Some(u) if u.cut.load(Ordering::Relaxed) => Arrival::CutOff,
            Some(u) if received >= u.size => Arrival::Finishing,
            _ => Arrival::Arriving,
        };
        Progress {
            state,
            received: received.min(size),
            size,
        }
    }

    /// How many bytes all files may take now, when links hold `kept`.
    fn room(&self, kept: u64) -> std::io::Result<u64> {
        match self.room {
            Room::Percent { percent, spare } => {
                let disk = rustix::fs::statvfs(&*self.dir)?;
                let ours = kept + self.arriving.load(Ordering::Relaxed);
                let usable = disk.f_bavail.saturating_mul(disk.f_frsize) + ours;
                Ok((usable / 100 * u64::from(percent)).min(usable.saturating_sub(spare)))
            }
            #[cfg(test)]
            Room::Bytes(n) => Ok(n),
        }
    }

    /// Starts an upload, once there is a place for it and room to keep it. The room
    /// for one a link announced (`underway`) was found then.
    pub async fn receive(
        &self,
        pool: &SqlitePool,
        underway: Option<Underway>,
    ) -> Result<Receiving, FileError> {
        let place = take(&self.places).await?;
        let held = files_held(pool).await?;
        let (kept, room) = (held.all(), self.room(held.kept)?);
        if underway.is_none() && kept >= room {
            return Err(FileError::Full);
        }
        let (file, part) = self.part().await?;
        Ok(Receiving {
            store: self.clone(),
            kept,
            room,
            file,
            part,
            size: 0,
            view: None,
            arriving: Arriving {
                all: Arc::clone(&self.arriving),
                unannounced: underway.is_none().then(|| Arc::clone(&self.unannounced)),
                mine: 0,
            },
            underway,
            most: u64::MAX,
            sum: Sha256::new(),
            _place: place,
        })
    }

    /// A new file for bytes that are still arriving.
    async fn part(&self) -> std::io::Result<(tokio::fs::File, OnDisk)> {
        let path = self.dir.join(format!("{}.part", new_id()));
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let file = options.open(&path).await?;
        Ok((file, OnDisk(Some(path))))
    }

    /// The bytes of a file, or of what is kept beside it, as a response body, read
    /// from disk as they are sent, and their number. `None` when the file is gone.
    /// One deleted while it is being sent is still sent whole.
    pub async fn stream(&self, id: &str, which: Which) -> std::io::Result<Option<(Body, u64)>> {
        let Some(path) = self.path_of(id).map(|p| which.of(&p)) else {
            return Ok(None);
        };
        let file = match tokio::fs::File::open(path).await {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let size = file.metadata().await?.len();
        Ok(Some((Body::from_stream(ReaderStream::new(file)), size)))
    }

    /// Deletes a file and what is beside it. Already gone is as good as deleted.
    fn delete(&self, id: &str) -> std::io::Result<()> {
        let Some(path) = self.path_of(id) else {
            return Ok(());
        };
        for which in [Which::View, Which::Copy, Which::File] {
            match std::fs::remove_file(which.of(&path)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        Ok(())
    }
}

/// What is on disk for one file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    File,
    /// Its cleaned copy ([`Received::copy`]).
    Copy,
    /// The picture its page shows for it ([`Received::view`]).
    View,
}

impl Which {
    /// Where it is, when the file itself is at `path`.
    fn of(self, path: &Path) -> PathBuf {
        match self {
            Which::File => path.to_owned(),
            Which::Copy => path.with_extension("copy"),
            Which::View => path.with_extension("view"),
        }
    }
}

async fn files_held(pool: &SqlitePool) -> Result<db::Held, FileError> {
    db::files_held(pool)
        .await
        .map_err(|e| FileError::Internal(e.to_string()))
}

async fn take(places: &Arc<Semaphore>) -> Result<OwnedSemaphorePermit, FileError> {
    Arc::clone(places)
        .acquire_owned()
        .await
        .map_err(|e| FileError::Internal(e.to_string()))
}

impl Receiving {
    /// Takes no more than this many bytes in all.
    pub fn at_most(mut self, most: u64) -> Self {
        self.most = most;
        self
    }

    /// Waits for `next` no longer than an upload may stall.
    pub async fn patiently<T>(next: impl Future<Output = T>) -> Result<T, FileError> {
        tokio::time::timeout(STALL, next)
            .await
            .map_err(|_| FileError::Interrupted)
    }

    /// Counts bytes that arrived against the room there is.
    fn count(&mut self, bytes: u64) -> Result<(), FileError> {
        self.arriving.add(bytes);
        if let Some(Underway { upload, .. }) = &self.underway {
            if self.arriving.mine > upload.size {
                return Err(FileError::MoreThanSaid);
            }
            upload.received.store(self.arriving.mine, Ordering::Relaxed);
            return Ok(());
        }
        if self.arriving.mine > self.most {
            return Err(FileError::over(self.most));
        }
        let others = self.store.unannounced.load(Ordering::Relaxed);
        if self.kept + others > self.room {
            return Err(FileError::Full);
        }
        Ok(())
    }

    pub async fn write(&mut self, chunk: &[u8]) -> Result<(), FileError> {
        self.size += chunk.len() as u64;
        if self.size > self.store.max_file {
            return Err(FileError::TooLarge(self.store.max_file));
        }
        self.count(chunk.len() as u64)?;
        self.sum.update(chunk);
        self.file.write_all(chunk).await?;
        Ok(())
    }

    /// The same for the picture to show for it.
    pub async fn write_view(&mut self, chunk: &[u8]) -> Result<(), FileError> {
        self.count(chunk.len() as u64)?;
        let (file, _, size) = match &mut self.view {
            Some(view) => view,
            none => {
                let (file, part) = self.store.part().await?;
                none.insert((file, part, 0))
            }
        };
        *size += chunk.len() as u64;
        if *size > IMAGE_MAX {
            return Err(FileError::TooLarge(IMAGE_MAX));
        }
        file.write_all(chunk).await?;
        Ok(())
    }

    /// All of it has arrived: give it its id, and see whether it is an image and
    /// can be cleaned.
    pub async fn finish(mut self, sent_name: &str, said: Said) -> Result<Received, FileError> {
        let Said {
            naming,
            original,
            caption,
            location,
            keywords,
            keep,
            redrawn,
        } = said;
        let sum = self.sum;
        let size = self.size;
        if size == 0 {
            return Err(FileError::Empty);
        }
        self.file.flush().await?;
        if let Some((view, ..)) = &mut self.view {
            view.flush().await?;
        }
        // Its place is free while it waits to be cleaned.
        drop(self._place);
        let turn = take(&self.store.cleaning).await?;
        let id = new_id();
        let path = self.store.dir.join(&id);
        let sent_name = sent_name.to_owned();
        let (part, sent_view, arriving) = (self.part, self.view, self.arriving);
        let underway = self.underway;
        // Reading, cleaning and writing a photo is work for a thread that may
        // block.
        tokio::task::spawn_blocking(move || {
            let _turn = turn;
            let from = part.0.as_deref().expect("set until dropped");
            let head = read_head(from)?;
            let sniffed = Image::sniff(&head);
            let image = sniffed.filter(|_| size <= IMAGE_MAX);
            // What comes along, by its sender's choice.
            let (mut chosen, mut not_kept) = (Notes::default(), Vec::new());
            let clean = match image {
                Some(kind) => {
                    let sent = Bytes::from(std::fs::read(from)?);
                    if !original && !keep.is_empty() {
                        (chosen, not_kept) = Notes::pick(&blocks_of(kind, &sent), &keep);
                    }
                    without_details(kind, &sent).map(|clean| (kind, sent, clean))
                }
                None => None,
            };
            // Cleaned like any image: a browser that draws a picture anew leaves its
            // details behind, but that is only what the sender's page says.
            let view = match sent_view {
                Some((_, part, _)) => {
                    let sent = Bytes::from(std::fs::read(part.0.as_deref().expect("as above"))?);
                    let kind = Image::sniff(&sent).filter(|k| k.is_shown());
                    let clean = kind.and_then(|k| Some((k, without_details(k, &sent)?)));
                    Some(clean.ok_or(FileError::NoView)?)
                }
                None => None,
            };
            // Only for a photo that needs one, or to take its place.
            if view.is_some() && !redrawn && sniffed.is_none_or(Image::is_shown) {
                return Err(FileError::NoView);
            }
            // One that cannot be cleaned is not kept: the picture made of it is all
            // there is to show without its details.
            let (clean, view, converted) = match (clean, view) {
                (None, Some((kind, view))) if !original => {
                    (Some((kind, Bytes::new(), view)), None, true)
                }
                // The one drawn again takes its place. It came along only for the
                // details its sender chose, which are picked by now.
                (_, Some((kind, view))) if redrawn => {
                    (Some((kind, Bytes::new(), view)), None, true)
                }
                (clean, view) => (clean, view, false),
            };
            if redrawn && clean.is_none() {
                return Err(FileError::NoView);
            }
            if clean.is_none() && sniffed.is_some() && !original {
                return Err(FileError::NotCleaned(match image {
                    Some(_) => NotCleaned::Unreadable,
                    None => NotCleaned::TooLarge,
                }));
            }
            let some_chosen = !chosen.is_empty();
            chosen.exif.extend(
                location
                    .filter(|_| !original)
                    .iter()
                    .flat_map(|l| l.fields()),
            );
            let mut received = Received {
                name: String::new(),
                cleaned: None,
                size,
                shown: None,
                pixels: None,
                details: Details::Kept,
                copy: None,
                view: None,
                caption,
                location,
                keywords,
                chosen: false,
                not_kept,
                holds: None,
                state: Fidelity::Original,
                sha256: hex(&sum.finalize()),
                on_disk: vec![OnDisk(Some(path.clone()))],
                _arriving: arriving,
                underway,
                id,
            };
            match clean {
                // Nothing in it to clean, so the copy would be the same.
                Some((_, sent, clean)) if original && sent == clean => {}
                None => {}
                Some((kind, _, clean)) if original => {
                    let copy = Which::Copy.of(&path);
                    received.on_disk.push(OnDisk(Some(copy.clone())));
                    write_new(&copy, &clean)?;
                    received._arriving.add(clean.len() as u64);
                    received.copy = Some((kind, clean.len() as u64));
                }
                Some((kind, sent, clean)) => {
                    let changed = sent != clean;
                    let told = with_details(kind, &clean, &sent, &chosen);
                    received.chosen = some_chosen && told.is_some();
                    let changed_back = told.is_some();
                    let clean = told.unwrap_or(clean);
                    if changed || changed_back {
                        std::fs::write(from, &clean)?;
                        received.sha256 = hex(&Sha256::digest(&clean));
                        received.state = Fidelity::Cleaned;
                    }
                    if redrawn {
                        received.state = Fidelity::Redrawn;
                    } else if converted {
                        received.state = Fidelity::Converted;
                    }
                    received.cleaned = Some(kind);
                    received.size = clean.len() as u64;
                    received.shown = view
                        .as_ref()
                        .map(|v| v.0)
                        .or(Some(kind))
                        .filter(|k| k.is_shown());
                    received.details = if changed {
                        Details::Removed
                    } else {
                        Details::None
                    };
                    let (kind, drawn) = view.as_ref().map_or((kind, &clean), |(k, v)| (*k, v));
                    received.pixels = received.shown.and_then(|_| {
                        let s = imagesize::blob_size(drawn).ok()?;
                        let turned = kind == Image::Jpeg && is_turned(drawn);
                        let (w, h) = (u32::try_from(s.width).ok()?, u32::try_from(s.height).ok()?);
                        Some(if turned { (h, w) } else { (w, h) })
                    });
                }
            }
            if let Some((kind, view)) = view {
                // It says what the sender chose too.
                let told = with_details(kind, &view, &view, &chosen);
                received.chosen |= some_chosen && told.is_some();
                let view = told.unwrap_or(view);
                let beside = Which::View.of(&path);
                received.on_disk.push(OnDisk(Some(beside.clone())));
                write_new(&beside, &view)?;
                received.view = Some((kind, view.len() as u64));
            }
            // A name that ends as the photo did says something else than what is kept.
            let naming = match naming {
                Naming::As(name) if converted && extension(&name) == extension(&sent_name) => {
                    Naming::As(stem(&name).to_owned())
                }
                other => other,
            };
            received.name = naming.name(&received.id, &sent_name, received.cleaned);
            if received.cleaned.is_none() {
                received.holds = Holds::sniff(&head);
            }
            std::fs::rename(from, &path)?;
            Ok(received)
        })
        .await
        .map_err(|e| FileError::Internal(e.to_string()))?
    }
}

/// Writes a file only this server's user may read.
fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(bytes)
}

/// Deletes the files of links that are over: expired, withdrawn, or a one-time
/// link's once its time is up. The row forgets its file only after the file is
/// gone, and an expired row is only deleted once it has (`db::reap_expired`), so
/// a failure here is tried again on the next sweep. Files no link knows, left by
/// a crash in the middle of an upload, go when they are old.
pub async fn sweep(pool: &SqlitePool, store: &Store) -> Result<u64, sqlx::Error> {
    // A link does not wait forever for a file that has stopped coming.
    for name in db::overdue(pool).await? {
        if locked(&store.underway)
            .get(&name.to_ascii_lowercase())
            .is_some_and(|u| !u.cut.load(Ordering::Relaxed))
        {
            db::wait_on(pool, &name).await?;
        }
    }
    for name in db::give_up(pool).await? {
        locked(&store.underway).remove(&name.to_ascii_lowercase());
    }
    let mut deleted = 0;
    for id in db::files_over(pool).await? {
        match store.delete(&id) {
            Ok(()) => {
                db::forget_file(pool, &id).await?;
                deleted += 1;
            }
            Err(e) => tracing::error!(error = %e, "could not delete a file"),
        }
    }
    if let Err(e) = sweep_orphans(pool, store).await {
        tracing::error!(error = %e, "could not look for leftover files");
    }
    Ok(deleted)
}

async fn sweep_orphans(pool: &SqlitePool, store: &Store) -> anyhow::Result<()> {
    let mut old = Vec::new();
    for entry in std::fs::read_dir(&store.dir)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        // Only names this server gives, in case the directory is shared.
        if !is_id(file_of(&name)) {
            continue;
        }
        let age = SystemTime::now()
            .duration_since(entry.metadata()?.modified()?)
            .unwrap_or_default();
        if age > ORPHAN_AGE {
            old.push(name);
        }
    }
    if old.is_empty() {
        return Ok(());
    }
    let known = db::files_known(pool).await?;
    for name in old {
        if !known.contains(file_of(&name)) {
            std::fs::remove_file(store.dir.join(&name))?;
            tracing::info!("deleted a leftover file");
        }
    }
    Ok(())
}

fn new_id() -> String {
    let mut bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex(&bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The id in the name of anything in the directory.
fn file_of(name: &str) -> &str {
    name.split('.').next().unwrap_or_default()
}

/// What a file is called in its own address, `/NAME/ADDRESS`: twelve characters
/// made from its random id. A link's name goes back to be used again when it
/// expires, and `/NAME` can then lead to something else. An address with this in
/// it shows this file or nothing.
///
/// Nothing is kept to make sure of that, since a list of spent addresses would
/// outlive the links it is about. Chance does it: 12^12 is 43 bits, so a later
/// file under the same name has the same address once in nine trillion.
///
/// The characters are picked so that none looks like another letter or digit,
/// whichever font it is read in. Out went both of nearly every pair that can be
/// mistaken: 1 l i, 0 o, 2 z, 5 s, 6 8 b, 9 g q, c e, u v, h n, and m, which rn
/// looks like. f went for t's sake. No vowels are left, so no words either.
pub fn address(id: &str) -> String {
    const CHARS: &[u8; 12] = b"djkprtwxy347";
    let mut n = u128::from_str_radix(id, 16).unwrap_or_default();
    (0..12)
        .map(|_| {
            let c = CHARS[(n % 12) as usize];
            n /= 12;
            char::from(c)
        })
        .collect()
}

fn is_id(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn read_head(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut head = Vec::with_capacity(4096);
    std::fs::File::open(path)?
        .take(4096)
        .read_to_end(&mut head)?;
    Ok(head)
}

// --------------------------------------------------------------------------
// What a camera writes into a photo
// --------------------------------------------------------------------------

/// The image without what is written beside the picture: place, time, device,
/// software, captions, an embedded thumbnail. The same bytes when there was
/// nothing of the kind; `None` when the file cannot be taken apart.
///
/// Each format keeps a list of what stays, not of what goes, so a kind of note
/// nobody here has heard of goes too. The color profile stays, and so does which
/// way up a photo is, written back alone.
fn without_details(kind: Image, bytes: &Bytes) -> Option<Bytes> {
    match kind {
        Image::Jpeg => clean_jpeg(bytes.clone()),
        Image::Png => clean_png(bytes.clone()),
        Image::WebP => clean_webp(bytes.clone()),
        Image::Gif => clean_gif(bytes),
        Image::Avif | Image::Heic => heif::without_details(bytes).map(Bytes::from),
        Image::Jxl => jxl::without_details(bytes).map(Bytes::from),
    }
}

fn clean_jpeg(bytes: Bytes) -> Option<Bytes> {
    let mut jpeg = Jpeg::from_bytes(bytes).ok()?;
    let turn = jpeg.exif().and_then(|e| orientation(&e));
    jpeg.segments_mut().retain(|s| match s.marker() {
        // JFIF's own header, and the note that says how Adobe stored color.
        markers::APP0 => s.contents().starts_with(b"JFIF\0"),
        markers::APP14 => s.contents().starts_with(b"Adobe"),
        markers::APP2 => s.contents().starts_with(b"ICC_PROFILE\0"),
        markers::APP1..=markers::APP15 | markers::COM => false,
        _ => true,
    });
    // The library keeps everything after the first scan as one piece. A phone
    // appends more pictures there, or a video, each with details of its own, so
    // the file ends where the picture does.
    let last = jpeg.segments_mut().pop()?;
    if last.marker() != markers::SOS {
        return None;
    }
    let contents = last.contents().clone();
    let mut whole = Bytes::from(last.encoder().bytes().to_vec());
    let scan = whole.split_off(4 + contents.len());
    let end = end_of_picture(&scan)?;
    jpeg.segments_mut().push(JpegSegment::new_with_entropy(
        markers::SOS,
        contents,
        scan.slice(..end),
    ));
    if let Some(turn) = turn {
        jpeg.set_exif(Some(only_orientation(turn)));
    }
    Some(jpeg.encoder().bytes())
}

/// Where a JPEG's picture ends in `scan`, what follows its first scan header:
/// just past the end marker. Later scans of a progressive picture are walked
/// over by their headers' lengths.
fn end_of_picture(scan: &[u8]) -> Option<usize> {
    let mut i = 0;
    loop {
        i += scan.get(i..)?.iter().position(|&b| b == markers::P)?;
        match *scan.get(i + 1)? {
            // A plain 0xFF in the data, a restart marker, or a fill byte.
            0x00 | markers::RST0..=markers::RST7 => i += 2,
            markers::P => i += 1,
            markers::EOI => return Some(i + 2),
            _ => {
                let len = u16::from_be_bytes([*scan.get(i + 2)?, *scan.get(i + 3)?]);
                i += 2 + usize::from(len.max(2));
            }
        }
    }
}

fn clean_png(bytes: Bytes) -> Option<Bytes> {
    /// Beside the critical chunks (an uppercase first letter): color,
    /// transparency, size on paper, and animation.
    const KEPT: [&[u8; 4]; 13] = [
        b"tRNS", b"gAMA", b"cHRM", b"sRGB", b"iCCP", b"cICP", b"sBIT", b"bKGD", b"pHYs", b"hIST",
        b"acTL", b"fcTL", b"fdAT",
    ];
    let mut png = Png::from_bytes(bytes).ok()?;
    let turn = png.exif().and_then(|e| orientation(&e));
    png.chunks_mut()
        .retain(|c| c.kind()[0].is_ascii_uppercase() || KEPT.contains(&&c.kind()));
    if let Some(turn) = turn {
        png.set_exif(Some(only_orientation(turn)));
    }
    Some(png.encoder().bytes())
}

fn clean_webp(bytes: Bytes) -> Option<Bytes> {
    /// The picture, its alpha, its animation, its color profile.
    const KEPT: [&[u8; 4]; 7] = [
        b"VP8 ", b"VP8L", b"VP8X", b"ALPH", b"ANIM", b"ANMF", b"ICCP",
    ];
    let mut webp = WebP::from_bytes(bytes).ok()?;
    let turn = webp.exif().and_then(|e| orientation(&e));
    webp.remove_chunks_by_id(CHUNK_XMP);
    webp.chunks_mut().retain(|c| KEPT.contains(&&c.id()));
    // Also brings the header's list of what the file holds up to date.
    webp.set_exif(turn.map(only_orientation));
    Some(webp.encoder().bytes())
}

/// A GIF's frames, their timing and how often they repeat. Comments go, and what
/// programs add, which is where XMP is.
fn clean_gif(bytes: &Bytes) -> Option<Bytes> {
    /// The end of a run of sub-blocks, each led by its length, the last empty.
    fn past(bytes: &[u8], mut at: usize) -> Option<usize> {
        loop {
            let len = usize::from(*bytes.get(at)?);
            at += 1 + len;
            if len == 0 {
                return Some(at);
            }
        }
    }
    /// The colors a flags byte says follow it.
    fn colors(flags: u8) -> usize {
        if flags & 0x80 == 0 {
            0
        } else {
            3 << ((flags & 7) + 1)
        }
    }
    let mut at = 13 + colors(*bytes.get(10)?);
    let mut out = bytes.get(..at)?.to_vec();
    loop {
        let start = at;
        let keep = match *bytes.get(at)? {
            // The end. Anything after it goes.
            0x3B => {
                out.push(0x3B);
                return Some(out.into());
            }
            // A frame: its place and size, its colors, and its pixels.
            0x2C => {
                at = past(bytes, at + 11 + colors(*bytes.get(at + 9)?))?;
                true
            }
            0x21 => {
                let kind = *bytes.get(at + 1)?;
                let looping =
                    matches!(bytes.get(at + 3..at + 14)?, b"NETSCAPE2.0" | b"ANIMEXTS1.0");
                at = past(bytes, at + 2)?;
                kind == 0xF9 || (kind == 0xFF && looping)
            }
            _ => return None,
        };
        if keep {
            out.extend_from_slice(&bytes[start..at]);
        }
    }
}

/// How XMP begins in a JPEG's segment, and in a PNG's chunk: there with no
/// compression, language or translated name.
const XMP_JPEG: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const XMP_PNG: &[u8] = b"XML:com.adobe.xmp\0\0\0\0\0";

/// What an image says of itself.
fn blocks_of(kind: Image, sent: &Bytes) -> Blocks {
    let mut found = Blocks::default();
    match kind {
        Image::Jpeg => {
            let Ok(jpeg) = Jpeg::from_bytes(sent.clone()) else {
                return found;
            };
            let after = |marker, start: &'static [u8]| {
                let mut all = jpeg.segments_by_marker(marker).map(JpegSegment::contents);
                all.find(|c| c.starts_with(start)).cloned()
            };
            found.exif = jpeg.exif();
            found.xmp = after(markers::APP1, XMP_JPEG).map(|c| c.slice(XMP_JPEG.len()..));
            found.iptc = after(markers::APP13, notes::PHOTOSHOP)
                .and_then(|c| notes::list(&c).map(|list| c.slice_ref(list)));
        }
        Image::Png => {
            let Ok(png) = Png::from_bytes(sent.clone()) else {
                return found;
            };
            found.exif = png.exif();
            let mut texts = png.chunks_by_type(*b"iTXt").map(PngChunk::contents);
            let xmp = texts.find(|c| c.starts_with(XMP_PNG));
            found.xmp = xmp.map(|c| c.slice(XMP_PNG.len()..));
        }
        Image::WebP => {
            let Ok(webp) = WebP::from_bytes(sent.clone()) else {
                return found;
            };
            found.exif = webp.exif();
            let xmp = webp.chunk_by_id(CHUNK_XMP);
            found.xmp = xmp.and_then(|c| c.content().data()).cloned();
        }
        Image::Heic | Image::Avif => {
            found.exif = heif::exif(sent).map(Bytes::from);
            found.xmp = heif::xmp(sent).map(Bytes::from);
        }
        Image::Jxl => {
            found.exif = jxl::exif(sent).map(Bytes::from);
            found.xmp = jxl::xmp(sent).map(Bytes::from);
        }
        Image::Gif => {}
    }
    found
}

/// A cleaned image with the details its sender chose to share written back,
/// alone, so that they are still there once the image is saved. `None` when there
/// are none, or for a format this does not write. `sent` is the image before it was
/// cleaned.
fn with_details(kind: Image, clean: &Bytes, sent: &Bytes, notes: &Notes) -> Option<Bytes> {
    if notes.is_empty() {
        return None;
    }
    // Also with none of its own, since it says which way up the picture is.
    let exif = |old: Option<Bytes>| {
        let turn = old.and_then(|e| orientation(&e));
        (turn.is_some() || !notes.exif.is_empty()).then(|| details::write(turn, &notes.exif))
    };
    let xmp = (!notes.xmp.is_empty()).then(|| notes::packet(&notes.xmp));
    match kind {
        Image::Jpeg => {
            let mut jpeg = Jpeg::from_bytes(clean.clone()).ok()?;
            jpeg.set_exif(exif(jpeg.exif()));
            // After JFIF's own header and Exif, which some readers want first.
            let all = jpeg.segments_mut();
            let at = all
                .iter()
                .position(|s| !matches!(s.marker(), markers::APP0 | markers::APP1))
                .unwrap_or(all.len());
            if !notes.iptc.is_empty() {
                let list = notes::segment(&notes.iptc).into();
                all.insert(at, JpegSegment::new_with_contents(markers::APP13, list));
            }
            if let Some(xmp) = xmp {
                let xmp = [XMP_JPEG, &xmp].concat().into();
                all.insert(at, JpegSegment::new_with_contents(markers::APP1, xmp));
            }
            Some(jpeg.encoder().bytes())
        }
        Image::Png => {
            let mut png = Png::from_bytes(clean.clone()).ok()?;
            png.set_exif(exif(png.exif()));
            if let Some(xmp) = xmp {
                // After the header, which is always first.
                let xmp = [XMP_PNG, &xmp].concat().into();
                png.chunks_mut().insert(1, PngChunk::new(*b"iTXt", xmp));
            }
            Some(png.encoder().bytes())
        }
        Image::WebP => {
            let mut webp = WebP::from_bytes(clean.clone()).ok()?;
            if let Some(xmp) = xmp {
                let xmp = RiffChunk::new(CHUNK_XMP, RiffContent::Data(xmp.into()));
                webp.chunks_mut().push(xmp);
            }
            // Brings the header's list of what the file holds up to date, too.
            webp.set_exif(exif(webp.exif()));
            Some(webp.encoder().bytes())
        }
        // Which way up it is stands elsewhere in these.
        Image::Avif | Image::Heic => {
            let exif = (!notes.exif.is_empty()).then(|| details::write(None, &notes.exif));
            heif::with_details(clean, sent, exif.as_deref(), xmp.as_deref()).map(Bytes::from)
        }
        Image::Jxl => {
            let exif = (!notes.exif.is_empty()).then(|| details::write(None, &notes.exif));
            jxl::with_details(clean, exif.as_deref(), xmp.as_deref()).map(Bytes::from)
        }
        Image::Gif => None,
    }
}

/// Whether [`with_details`] can write into this kind.
pub fn takes_details(kind: Image) -> bool {
    kind != Image::Gif
}

/// An Exif block that says which way up the picture is and nothing else.
fn only_orientation(turn: u16) -> Bytes {
    let mut out = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01".to_vec();
    out.extend(turn.to_be_bytes());
    out.extend([0; 6]); // the rest of the value, and no further directory
    Bytes::from(out)
}

/// Whether a JPEG lies on its side, so that it is drawn with its width and
/// height exchanged.
fn is_turned(jpeg: &Bytes) -> bool {
    Jpeg::from_bytes(jpeg.clone())
        .ok()
        .and_then(|j| j.exif())
        .and_then(|e| orientation(&e))
        .is_some_and(|turn| turn >= 5)
}

// --------------------------------------------------------------------------
// What the sender says of a file
// --------------------------------------------------------------------------

/// Everything but the file and the link's terms.
#[derive(Debug, Default)]
pub struct Said {
    pub naming: Naming,
    /// Keep an image as the file it was sent as.
    pub original: bool,
    pub caption: Option<String>,
    pub location: Option<Location>,
    /// Words a photo is filed under, one to a line, for its page.
    pub keywords: Option<String>,
    /// What a camera or a program wrote that may come along ([`details::parse`]).
    pub keep: Vec<Chosen>,
    /// The picture was drawn again at a quality its sender chose. It is the `view`
    /// when there is one, and the file is then only there for its details.
    pub redrawn: bool,
}

/// A place on Earth in degrees, north and east positive.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Location {
    north: f64,
    east: f64,
}

impl Location {
    /// From `59.3293,18.0686`.
    pub fn parse(s: &str) -> Option<Self> {
        let (north, east) = s.split_once(',')?;
        let within = |s: &str, max: f64| {
            let n = s.trim().parse::<f64>().ok()?;
            (n.abs() <= max).then_some(n)
        };
        Some(Self {
            north: within(north, 90.0)?,
            east: within(east, 180.0)?,
        })
    }

    /// For a person: `59.32930\u{b0} N, 18.06860\u{b0} E`.
    pub fn words(self) -> String {
        format!(
            "{:.5}\u{b0} {}, {:.5}\u{b0} {}",
            self.north.abs(),
            if self.north < 0.0 { 'S' } else { 'N' },
            self.east.abs(),
            if self.east < 0.0 { 'W' } else { 'E' },
        )
    }

    /// A map with a pin there.
    pub fn map_url(self) -> String {
        let (n, e) = (self.north, self.east);
        format!("https://www.openstreetmap.org/?mlat={n:.5}&mlon={e:.5}#map=15/{n:.5}/{e:.5}")
    }

    /// The place as a photo's GPS directory says it.
    fn fields(self) -> Vec<Field> {
        let side = |n: f64, plus, minus| if n < 0.0 { minus } else { plus };
        let angle = |n: f64| {
            // Degrees, minutes, and thousandths of a second: about 3 cm.
            let all = (n.abs() * 3_600_000.0).round() as u32;
            [
                (all / 3_600_000, 1),
                (all / 60_000 % 60, 1),
                (all % 60_000, 1000),
            ]
        };
        vec![
            Field::gps_bytes(0, &[2, 3, 0, 0]),
            Field::gps_text(1, side(self.north, "N", "S")),
            Field::gps_rationals(2, &angle(self.north)),
            Field::gps_text(3, side(self.east, "E", "W")),
            Field::gps_rationals(4, &angle(self.east)),
        ]
    }
}

/// As it is stored and as [`Location::parse`] reads it. Five decimals are a meter.
impl std::fmt::Display for Location {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:.5},{:.5}", self.north, self.east)
    }
}

/// A caption as it is kept: without characters that hide, its line breaks plain.
/// `Ok(None)` when nothing is left, `Err` when it is over [`CAPTION_MAX`].
pub fn clean_caption(sent: &str) -> Result<Option<String>, ()> {
    let plain = sent.replace("\r\n", "\n").replace('\r', "\n");
    let plain: String = crate::views::without_hidden(&plain, false)
        .chars()
        .filter(|&c| c == '\n' || !c.is_control())
        .collect();
    let plain = plain.trim();
    if plain.chars().count() > CAPTION_MAX {
        return Err(());
    }
    Ok((!plain.is_empty()).then(|| plain.to_owned()))
}

/// Most keywords taken, and the longest, in characters.
const KEYWORDS_MAX: usize = 50;
const KEYWORD_MAX: usize = 64;

/// Keywords as they are kept: one to a line, plain, none twice. `Err` when there
/// are too many or one is too long.
pub fn clean_keywords(sent: &str) -> Result<Option<String>, ()> {
    let mut kept: Vec<String> = Vec::new();
    for word in sent.lines() {
        let Some(word) = clean_caption(word)? else {
            continue;
        };
        if word.chars().count() > KEYWORD_MAX {
            return Err(());
        }
        if !kept.contains(&word) {
            kept.push(word);
        }
    }
    if kept.len() > KEYWORDS_MAX {
        return Err(());
    }
    Ok((!kept.is_empty()).then(|| kept.join("\n")))
}

// --------------------------------------------------------------------------
// Names
// --------------------------------------------------------------------------

/// What the sender wants a file called. Whatever that is, the end of the name
/// says what the file is, and is not the sender's to change.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Naming {
    /// Not said: an image that was cleaned gets a random name, since its own can
    /// say when it was taken. Anything else keeps its own.
    #[default]
    Unsaid,
    Random,
    As(String),
}

impl Naming {
    fn name(&self, id: &str, sent: &str, cleaned: Option<Image>) -> String {
        let own = clean_name(sent);
        let end = cleaned.map(Image::extension).or_else(|| extension(&own));
        let with_end = |stem: &str| match end {
            Some(end) => clean_name(&format!("{stem}.{end}")),
            None => stem.to_owned(),
        };
        match self {
            Naming::Unsaid if cleaned.is_none() => own,
            Naming::Unsaid | Naming::Random => with_end(&address(id)),
            Naming::As(name) => {
                let name = clean_name(name);
                // Its extension is the sender's to change, and stays when left out.
                // The 2 of "v1.2" is no extension. app.js `endIn` reads it the same.
                let said = extension(&name).is_some_and(|said| {
                    end == Some(said) || !said.bytes().all(|b| b.is_ascii_digit())
                });
                if said {
                    name
                } else {
                    with_end(name.trim_end_matches('.'))
                }
            }
        }
    }
}

/// A name without its extension.
pub fn stem(name: &str) -> &str {
    match extension(name) {
        Some(end) => &name[..name.len() - end.len() - 1],
        None => name,
    }
}

/// The end of a name that says what a file is: short, with no space in it, and
/// with something before its dot. app.js reads it the same way.
pub fn extension(name: &str) -> Option<&str> {
    let (stem, end) = name.rsplit_once('.')?;
    let fits = !stem.is_empty() && (1..=15).contains(&end.len()) && !end.contains(' ');
    fits.then_some(end)
}

/// The name a file is shown and saved under: the last part of any path, without
/// hidden or control characters, at most [`NAME_MAX`] bytes with its extension
/// kept. A file sent without a usable name gets a plain one.
pub fn clean_name(sent: &str) -> String {
    let base = sent.rsplit(['/', '\\']).next().unwrap_or_default();
    // Everything a page would mark as hidden, reading the name as an address:
    // the strict reading, since nobody can inspect a file name.
    let base = crate::views::without_hidden(base, true);
    let base: String = base
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect();
    let base = base.trim();
    if base.is_empty() || base.chars().all(|c| c == '.') {
        return "file".to_owned();
    }
    if base.len() <= NAME_MAX {
        return base.to_owned();
    }
    let ext = base
        .rfind('.')
        .map(|dot| &base[dot..])
        .filter(|e| e.len() <= 16)
        .unwrap_or_default();
    let mut end = NAME_MAX - ext.len();
    while !base.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{ext}", &base[..end])
}

/// A `Content-Disposition` naming the file (RFC 6266): in full as UTF-8, with a
/// plain ASCII name before it for whatever does not read that form.
pub fn disposition(name: &str, attachment: bool) -> String {
    let ascii: String = name
        .chars()
        .map(|c| match c {
            '"' | '\\' | '%' => '_',
            ' '..='~' => c,
            _ => '_',
        })
        .collect();
    let mut full = String::with_capacity(name.len());
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
            full.push(b as char);
        } else {
            full.push_str(&format!("%{b:02X}"));
        }
    }
    let how = if attachment { "attachment" } else { "inline" };
    format!("{how}; filename=\"{ascii}\"; filename*=UTF-8''{full}")
}

/// "842 bytes", "1.2 MB": decimal units, as phones and file browsers count.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 3] = ["KB", "MB", "GB"];
    if bytes < 1000 {
        return format!("{bytes} byte{}", if bytes == 1 { "" } else { "s" });
    }
    let mut n = bytes as f64 / 1000.0;
    let mut unit = 0;
    // 999.95 would print as 1000.0.
    while n >= 999.5 && unit < UNITS.len() - 1 {
        n /= 1000.0;
        unit += 1;
    }
    // One decimal under ten, unless it would be a zero.
    let tenths = (n * 10.0).round();
    if tenths < 100.0 && tenths % 10.0 != 0.0 {
        format!("{:.1} {}", tenths / 10.0, UNITS[unit])
    } else {
        format!("{n:.0} {}", UNITS[unit])
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    pub fn test_store(max_file: u64, max_total: u64) -> Store {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("yuiolink-files-{}-{n}", std::process::id()));
        Store::open(&dir, max_file, Room::Bytes(max_total)).expect("open test store")
    }

    impl Store {
        pub fn dir_for_tests(&self) -> &Path {
            &self.dir
        }
    }

    pub fn files_in(store: &Store) -> Vec<String> {
        std::fs::read_dir(&store.dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    /// Exif as a phone writes it: which way up, and a place in plain sight.
    fn exif(turn: u16) -> Vec<u8> {
        let mut out = only_orientation(turn).to_vec();
        out.extend(b"GPS 59.3293 18.0686");
        out
    }

    fn segment(marker: u8, contents: &[u8]) -> Vec<u8> {
        let mut out = vec![0xFF, marker];
        out.extend((contents.len() as u16 + 2).to_be_bytes());
        out.extend(contents);
        out
    }

    /// The shape of a phone's JPEG: Exif, a second description, a color
    /// profile, a comment, one 4 x 2 frame, two scans, and another picture
    /// appended with its own place in it.
    pub fn phone_jpeg(turn: u16) -> Vec<u8> {
        let mut out = vec![0xFF, 0xD8];
        out.extend(segment(0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0"));
        out.extend(segment(0xE1, &[b"Exif\0\0".to_vec(), exif(turn)].concat()));
        out.extend(segment(0xE1, b"http://ns.adobe.com/xap/1.0/\0GPS too"));
        out.extend(segment(0xE2, b"ICC_PROFILE\0\x01\x01profile"));
        out.extend(segment(0xED, b"Photoshop 3.0\0GPS caption"));
        out.extend(segment(0xFE, b"GPS comment"));
        out.extend(segment(0xC0, &[8, 0, 2, 0, 4, 1, 1, 0x11, 0]));
        out.extend(segment(0xDA, &[1, 1, 0, 0, 63, 0]));
        out.extend([0x12, 0xFF, 0x00, 0x34, 0xFF, 0xD0, 0x56]);
        // A table between scans whose contents look like an end marker.
        out.extend(segment(0xC4, &[0xFF, 0xD9, 0x01]));
        out.extend(segment(0xDA, &[1, 1, 0, 0, 63, 0]));
        out.extend([0x78, 0xFF, 0xD9]);
        out.extend(b"\xFF\xD8 second picture, GPS and all \xFF\xD9");
        out
    }

    pub fn png(extra: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        use img_parts::png::PngChunk;
        let chunk = |kind: [u8; 4], data: &[u8]| {
            PngChunk::new(kind, Bytes::copy_from_slice(data))
                .encoder()
                .bytes()
        };
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        out.extend(chunk(*b"IHDR", &[0, 0, 0, 3, 0, 0, 0, 5, 8, 0, 0, 0, 0]));
        for (kind, data) in extra {
            out.extend(chunk(**kind, data));
        }
        out.extend(chunk(*b"IDAT", b"pixels"));
        out.extend(chunk(*b"IEND", b""));
        out
    }

    fn has(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    #[test]
    fn a_photo_loses_its_details_and_keeps_its_picture() {
        let clean = without_details(Image::Jpeg, &phone_jpeg(6).into()).unwrap();
        assert!(!has(&clean, b"GPS"), "a place survived");
        assert!(!has(&clean, b"second picture"));
        assert!(has(&clean, b"ICC_PROFILE\0\x01\x01profile"));
        assert!(has(&clean, b"JFIF"));
        // Both scans and the table between them, up to the real end marker.
        assert!(clean.ends_with(&[0x78, 0xFF, 0xD9]));
        assert!(has(&clean, &[0x12, 0xFF, 0x00, 0x34, 0xFF, 0xD0, 0x56]));
        let jpeg = Jpeg::from_bytes(clean.clone()).unwrap();
        assert_eq!(orientation(&jpeg.exif().unwrap()), Some(6));
        assert_eq!(jpeg.dimensions(), Some((4, 2)));
        // Nothing left to take: a second pass changes nothing.
        assert_eq!(without_details(Image::Jpeg, &clean).unwrap(), clean);
    }

    #[test]
    fn a_place_is_written_back_alone_when_asked_for() {
        let place = Location::parse("-59.3293, 18.0686").unwrap();
        assert_eq!(place.to_string(), "-59.32930,18.06860");
        assert_eq!(place.words(), "59.32930\u{b0} S, 18.06860\u{b0} E");
        for not in ["", "59", "91,0", "0,181", "NaN,0", "inf,0", "a,b", "1,2,3"] {
            assert_eq!(Location::parse(not), None, "{not}");
        }
        // Two directories, then 59\u{b0} 19' 45.480" and 18\u{b0} 4' 6.960".
        let angles: Vec<u8> = [59, 1, 19, 1, 45480, 1000, 18, 1, 4, 1, 6960, 1000u32]
            .iter()
            .flat_map(|n| n.to_be_bytes())
            .collect();
        let placed = Notes {
            exif: place.fields(),
            ..Notes::default()
        };
        for turn in [1, 6] {
            let clean = without_details(Image::Jpeg, &phone_jpeg(turn).into()).unwrap();
            let sent = with_details(Image::Jpeg, &clean, &clean, &placed).unwrap();
            let exif = Jpeg::from_bytes(sent.clone()).unwrap().exif().unwrap();
            assert!(exif.ends_with(&angles));
            assert_eq!(orientation(&exif), (turn > 1).then_some(turn));
            // Nothing else came with it, and it cleans away again.
            assert!(!has(&sent, b"GPS"));
            assert_eq!(without_details(Image::Jpeg, &sent).unwrap(), clean);
        }
        let plain = Bytes::from(png(&[]));
        let sent = with_details(Image::Png, &plain, &plain, &placed).unwrap();
        assert!(
            Png::from_bytes(sent)
                .unwrap()
                .exif()
                .unwrap()
                .ends_with(&angles)
        );
        let plain = Bytes::from(gif());
        assert!(with_details(Image::Gif, &plain, &plain, &placed).is_none());
    }

    #[test]
    fn a_caption_is_plain_text() {
        let kept = |s: &str| clean_caption(s).unwrap();
        assert_eq!(
            kept("  By the lake\r\nin May "),
            Some("By the lake\nin May".into())
        );
        assert_eq!(kept("a\u{202E}b\0c"), Some("abc".into()));
        assert_eq!(kept(" \n\u{200B}"), None);
        assert!(clean_caption(&"\u{e5}".repeat(CAPTION_MAX)).is_ok());
        assert!(clean_caption(&"a".repeat(CAPTION_MAX + 1)).is_err());
    }

    #[test]
    fn an_upright_photo_keeps_no_exif_at_all() {
        let clean = without_details(Image::Jpeg, &phone_jpeg(1).into()).unwrap();
        assert!(!has(&clean, b"Exif"));
    }

    #[test]
    fn a_png_loses_its_notes_and_keeps_its_color() {
        let sent = png(&[
            (b"gAMA", &[0, 0, 0xB1, 0x8F]),
            (b"tEXt", b"Comment\0GPS 59.3293"),
            (b"eXIf", &exif(1)),
            (b"caBX", b"GPS in a box nobody here knows"),
        ]);
        let clean = without_details(Image::Png, &sent.into()).unwrap();
        assert!(!has(&clean, b"GPS"));
        assert!(has(&clean, b"gAMA") && has(&clean, b"pixels"));
        let plain = Bytes::from(png(&[]));
        assert_eq!(without_details(Image::Png, &plain).unwrap(), plain);
    }

    #[test]
    fn a_webp_loses_its_notes() {
        let chunk = |id: &[u8; 4], data: &[u8]| {
            let mut out = id.to_vec();
            out.extend((data.len() as u32).to_le_bytes());
            out.extend(data);
            if data.len() % 2 == 1 {
                out.push(0);
            }
            out
        };
        let mut body = b"WEBP".to_vec();
        // Flags: Exif and XMP. Canvas 4 x 2.
        body.extend(chunk(b"VP8X", &[0x0C, 0, 0, 0, 3, 0, 0, 1, 0, 0]));
        body.extend(chunk(b"VP8 ", b"\x50\x5a\x00\x9d\x01\x2a\x04\x00\x02\x00"));
        body.extend(chunk(b"EXIF", &exif(1)));
        body.extend(chunk(b"XMP ", b"GPS"));
        let mut file = b"RIFF".to_vec();
        file.extend((body.len() as u32).to_le_bytes());
        file.extend(body);
        assert_eq!(Image::sniff(&file), Some(Image::WebP));
        let clean = without_details(Image::WebP, &file.into()).unwrap();
        assert!(!has(&clean, b"GPS") && has(&clean, b"VP8 "));
    }

    /// Two frames that repeat, with a comment and XMP between them, and a table
    /// of two colors.
    pub fn gif() -> Vec<u8> {
        let frame = [0x2C, 0, 0, 0, 0, 3, 0, 2, 0, 0, 2, 2, 0x4C, 1, 0];
        let mut out = b"GIF89a\x03\0\x02\0\x80\0\0\0\0\0\xFF\xFF\xFF".to_vec();
        out.extend(b"\x21\xFF\x0BNETSCAPE2.0\x03\x01\0\0\0");
        out.extend(b"\x21\xFE\x0BGPS comment\0");
        out.extend(b"\x21\xF9\x04\0\x0A\0\0\0");
        out.extend(frame);
        out.extend(b"\x21\xFF\x0BXMP DataXMP\x03GPS\0");
        out.extend(frame);
        out.extend(b"\x3BGPS after the end");
        out
    }

    #[test]
    fn a_gif_loses_its_notes_and_keeps_moving() {
        let clean = without_details(Image::Gif, &gif().into()).unwrap();
        assert!(!has(&clean, b"GPS") && !has(&clean, b"XMP"));
        assert!(has(&clean, b"NETSCAPE2.0"));
        assert_eq!(clean.iter().filter(|&&b| b == 0x4C).count(), 2);
        assert_eq!(clean.last(), Some(&0x3B));
        assert_eq!(without_details(Image::Gif, &clean).unwrap(), clean);
        for cut in 0..gif().len() - 18 {
            assert!(without_details(Image::Gif, &gif()[..cut].to_vec().into()).is_none());
        }
    }

    #[test]
    fn an_address_has_only_characters_nothing_else_looks_like() {
        let some = address("00112233445566778899aabbccddeeff");
        assert_eq!(some.len(), 12);
        assert_ne!(some, address("00112233445566778899aabbccddeefe"));
        for _ in 0..200 {
            let made = address(&new_id());
            assert!(!made.contains(|c: char| "0o1li2z5s6b89gqceuvmnhaf".contains(c)));
        }
    }

    #[test]
    fn room_follows_the_disk() {
        let mut store = test_store(1, 1);
        let of = |percent, spare| Room::Percent { percent, spare };
        store.room = of(50, 0);
        let half = store.room(0).unwrap();
        // What files take already counts as theirs to use.
        let more = store.room(1_000_000_000_000).unwrap();
        assert!(half > 0 && more >= half / 2 + 500_000_000_000);
        // The spare is never touched: here it is all but a little of the disk,
        // then more than all of it.
        store.room = of(100, half);
        assert!(store.room(0).unwrap() < half * 3 / 2);
        store.room = of(50, u64::MAX);
        assert_eq!(store.room(0).unwrap(), 0);
    }

    #[test]
    fn a_broken_photo_is_left_alone() {
        // Cut short, or nothing but a header: not ours to repair.
        let whole = phone_jpeg(1);
        for cut in [2, 4, 30, 150, whole.len() - 60] {
            let _ = without_details(Image::Jpeg, &Bytes::from(whole[..cut].to_vec()));
        }
        assert!(without_details(Image::Jpeg, &Bytes::from_static(b"\xFF\xD8\xFF")).is_none());
    }

    #[test]
    fn only_real_images_are_shown() {
        assert_eq!(Image::sniff(&phone_jpeg(1)), Some(Image::Jpeg));
        assert_eq!(Image::sniff(&png(&[])), Some(Image::Png));
        assert_eq!(Image::sniff(&gif()), Some(Image::Gif));
        let heic = heif::tests::phone_heic(b"heic", b"hvc1", &[]);
        assert_eq!(Image::sniff(&heic), Some(Image::Heic));
        let avif = heif::tests::phone_heic(b"avif", b"av01", &[]);
        assert_eq!(Image::sniff(&avif), Some(Image::Avif));
        for not in [
            b"<svg xmlns='http://www.w3.org/2000/svg'><script/></svg>".as_slice(),
            b"<!doctype html><script>alert(1)</script>",
            b"%PDF-1.7 and so on",
            b"",
            b"x",
        ] {
            assert_eq!(Image::sniff(not), None);
        }
    }

    #[test]
    fn a_name_shows_what_it_is() {
        for (sent, kept) in [
            ("photo.jpg", "photo.jpg"),
            ("../../etc/passwd", "passwd"),
            ("C:\\Users\\me\\plan.pdf", "plan.pdf"),
            // A right-to-left override that would draw "exe" as "gpj".
            ("harmless\u{202E}gpj.exe", "harmlessgpj.exe"),
            ("a\u{200B}b\r\n.txt", "ab.txt"),
            (
                "r\u{e9}sum\u{e9} \u{1F600}.pdf",
                "r\u{e9}sum\u{e9} \u{1F600}.pdf",
            ),
            ("  spaced\u{a0}out .txt ", "spaced out .txt"),
            ("..", "file"),
            ("", "file"),
        ] {
            assert_eq!(clean_name(sent), kept, "{sent:?}");
        }
        let long = clean_name(&format!("{}.tar", "\u{e5}".repeat(300)));
        assert!(long.len() <= NAME_MAX && long.ends_with(".tar"), "{long}");
    }

    #[test]
    fn a_name_is_the_senders_and_keeps_its_extension_when_left_out() {
        let id = "00112233445566778899aabbccddeeff";
        let random = address(id);
        let called = |naming: &Naming, sent, cleaned| naming.name(id, sent, cleaned);
        let to = |s: &str| Naming::As(s.to_owned());
        let jpeg = Some(Image::Jpeg);
        for (naming, sent, cleaned, name) in [
            (Naming::Unsaid, "a.jpg", None, "a.jpg".to_owned()),
            (Naming::Unsaid, "a.jpg", jpeg, format!("{random}.jpeg")),
            (Naming::Random, "a.pdf", None, format!("{random}.pdf")),
            (Naming::Random, "Makefile", None, random.clone()),
            (to("Trip"), "a.jpg", jpeg, "Trip.jpeg".to_owned()),
            (to("Trip."), "a.jpg", jpeg, "Trip.jpeg".to_owned()),
            (to("Trip.JPG"), "a.jpg", jpeg, "Trip.JPG".to_owned()),
            (to("Trip.jpg"), "a.jpg", None, "Trip.jpg".to_owned()),
            (to("v1.2"), "a.pdf", None, "v1.2.pdf".to_owned()),
            (to("part.001"), "a.001", None, "part.001".to_owned()),
            // Another extension is theirs to give; hidden characters are not.
            (to("page.txt"), "a.html", None, "page.txt".to_owned()),
            (to("LICENSE.txt"), "LICENSE", None, "LICENSE.txt".to_owned()),
            (to("x\u{202E}gpj"), "a.exe", None, "xgpj.exe".to_owned()),
            (to("x\u{202E}gpj.exe"), "a.exe", None, "xgpj.exe".to_owned()),
            (to("../up"), "a.txt", None, "up.txt".to_owned()),
            (to("Notes"), "README", None, "Notes".to_owned()),
            (to("\u{200B}"), "a.txt", None, "file.txt".to_owned()),
        ] {
            assert_eq!(called(&naming, sent, cleaned), name, "{naming:?} {sent}");
        }
        let long = called(&to(&"\u{e5}".repeat(300)), "a.tar", None);
        assert!(long.len() <= NAME_MAX && long.ends_with(".tar"), "{long}");
    }

    #[test]
    fn a_disposition_cannot_be_broken_out_of() {
        assert_eq!(
            disposition("a\"b; x=\u{e9}.txt", true),
            "attachment; filename=\"a_b; x=_.txt\"; filename*=UTF-8''a%22b%3B%20x%3D%C3%A9.txt"
        );
        assert!(disposition("p.png", false).starts_with("inline; "));
    }

    #[test]
    fn sizes_read_as_a_file_browser_says_them() {
        for (n, said) in [
            (1, "1 byte"),
            (999, "999 bytes"),
            (1000, "1 KB"),
            (1234, "1.2 KB"),
            (25_000_000, "25 MB"),
            (999_999, "1 MB"),
            (1_500_000_000, "1.5 GB"),
        ] {
            assert_eq!(human_size(n), said);
        }
    }
}
