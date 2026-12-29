//! Reading, writing and deleting files under a [`Root`] (E3/E4
//! of milestone ED0).
//!
//! Writes are atomic: the content goes to a temp file next to the target,
//! opened with `O_EXCL` (a planted symlink at the temp path is never
//! followed), which is then renamed over the target. The rename keeps the
//! target's permission bits, so saving a script does not lose its `+x`.
//! Every open, rename and unlink acts relative to a pinned parent directory,
//! not by path name, so a parent swapped for a symlink between two steps cannot lead the write out of the root.

use std::fs;
use std::io::Read;
use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::dir::make_dirs;
use crate::error::{FilesError, io, refused};
use crate::pinned;
use crate::root::{Root, validate_components};

/// Largest file the editor reads at all.
pub const MAX_READ_BYTES: u64 = 16 * 1024 * 1024;
/// Above this a read is flagged [`TextFile::large`]; the editor edits such a
/// file in its light mode, without syntax colours (T2).
pub const LARGE_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// Largest content the editor writes — everything it can read, it can edit (T2).
pub const MAX_WRITE_BYTES: u64 = MAX_READ_BYTES;
/// Largest image [`read_image`] inlines. Photos routinely exceed a MiB;
/// base64 inflates this by a third over IPC, still small for a local call.
pub const MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;
/// Largest audio file [`read_audio`] returns: a half-hour podcast episode at 64 kbps is about 15 MiB; a longer or
/// richer file belongs in a player of its own, not over IPC.
pub const MAX_AUDIO_BYTES: u64 = 64 * 1024 * 1024;

/// An opaque fingerprint of a file's content: its length and a 64-bit
/// FNV-1a hash, rendered as `<len>-<hash>`. Content-based on purpose — a
/// `touch` or an mtime with coarse resolution neither causes nor hides a
/// conflict. FNV-1a is not cryptographic; it only has to notice accidental
/// change, and it is stable across Rust versions, unlike `DefaultHasher`,
/// so a version kept in a recovery file still compares after an update.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Version(String);

impl Version {
    /// The version of `bytes`.
    pub fn of(bytes: &[u8]) -> Self {
        const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
        const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
        let hash = bytes.iter().fold(FNV_OFFSET, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(FNV_PRIME)
        });
        Self(format!("{}-{hash:016x}", bytes.len()))
    }

    /// The textual form, as it travels over IPC and the CLI.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for Version {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A text file as read from a root.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TextFile {
    /// The relative path as requested, with `/` separators.
    pub rel: String,
    /// The whole file as text.
    pub content: String,
    /// Fingerprint of `content`, to hand back to [`write_text`].
    pub version: Version,
    /// Last modification time, if the file system reports one.
    pub modified: Option<DateTime<Utc>>,
    /// Over [`LARGE_FILE_BYTES`]: edited in the light mode.
    pub large: bool,
}

/// A raster image, base64-encoded, ready for a `data:` URI.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Image {
    /// The relative path as requested, with `/` separators.
    pub rel: String,
    /// One of the MIME types [`image_mime`] maps an extension onto.
    pub mime: &'static str,
    /// The file's bytes in standard base64 with padding.
    pub base64: String,
}

/// An audio file's bytes and type, for a player.
#[derive(Debug, Clone, PartialEq)]
pub struct Audio {
    /// The relative path as requested, with `/` separators.
    pub rel: String,
    /// One of the MIME types [`audio_mime`] maps an extension onto.
    pub mime: &'static str,
    /// The whole file.
    pub bytes: Vec<u8>,
}

/// Reads a UTF-8 text file of at most `max_bytes`.
///
/// # Errors
///
/// [`FilesError::NotFound`] if it does not exist,
/// [`FilesError::TooLarge`] over `max_bytes` (also if it grows past it
/// while being read), [`FilesError::NotUtf8`] for binary content (see
/// [`text_from_bytes`]), every guard failure of [`Root::resolve`], and [`FilesError::Io`] if its folder is missing or
/// the file cannot be read.
pub fn read_text(root: &Root, rel: &str, max_bytes: u64) -> Result<TextFile, FilesError> {
    let resolved = root.resolve_entry(rel)?;
    if !resolved.exists {
        return Err(FilesError::NotFound { path: rel.into() });
    }
    let (bytes, meta) = read_capped(root, rel, &resolved.target, max_bytes)?;
    let version = Version::of(&bytes);
    let large = bytes.len() as u64 > LARGE_FILE_BYTES;
    let content = text_from_bytes(bytes).ok_or_else(|| FilesError::NotUtf8 { path: rel.into() })?;
    Ok(TextFile {
        rel: normalise(rel),
        content,
        version,
        modified: meta.modified().ok().map(DateTime::<Utc>::from),
        large,
    })
}

/// Reads a file of at most `max_bytes` as it is, whatever its name and content — for a caller that hands the bytes on
/// (a PDF to a plugin). The whole file is held in memory: choose `max_bytes` by what one read may cost, not `u64::MAX`.
///
/// The bytes come without a [`Version`]: where one is needed, [`Version::of`] makes it from them.
///
/// # Errors
///
/// [`FilesError::NotFound`] if it does not exist, [`FilesError::TooLarge`] over `max_bytes` (also if it grows past it
/// while being read), [`FilesError::Io`] if its folder is missing, it cannot be read or memory does not hold it, and
/// every guard failure of [`Root::resolve`].
pub fn read_bytes(root: &Root, rel: &str, max_bytes: u64) -> Result<Vec<u8>, FilesError> {
    let resolved = root.resolve_entry(rel)?;
    if !resolved.exists {
        return Err(FilesError::NotFound { path: rel.into() });
    }
    let (bytes, _) = read_capped(root, rel, &resolved.target, max_bytes)?;
    Ok(bytes)
}

/// `bytes` as text, or `None` for binary content: not UTF-8, or valid UTF-8
/// with a NUL byte in it (which no text file has, and the editor could not
/// show). The one rule for "is this text" — the editor's `read_text` and the
/// base side of a diff (M7.3 H2) both go through it, so the two sides of one
/// diff can never disagree about the same content.
pub fn text_from_bytes(bytes: Vec<u8>) -> Option<String> {
    String::from_utf8(bytes)
        .ok()
        .filter(|text| !text.contains('\0'))
}

/// The current version of a file, or `None` if it does not exist — what a
/// watcher compares against to tell its own writes from someone else's.
///
/// # Errors
///
/// As [`read_text`] with [`MAX_READ_BYTES`] as the limit, except that a missing file is `Ok(None)` and the
/// content need not be UTF-8.
pub fn current_version(root: &Root, rel: &str) -> Result<Option<Version>, FilesError> {
    let resolved = root.resolve_entry(rel)?;
    if !resolved.exists {
        return Ok(None);
    }
    let (bytes, _) = read_capped(root, rel, &resolved.target, MAX_READ_BYTES)?;
    Ok(Some(Version::of(&bytes)))
}

/// Atomically writes `content`, creating the file if it is missing, and
/// returns the new version.
///
/// With `expected`, the file on disk must still have that version — a
/// missing file counts as changed too. Without it the write is blind, as
/// the older workspace commands have always been. The check and the rename
/// are two steps, so a writer racing into that gap is not caught; the watcher
/// (E5) reports it right after.
///
/// The file on disk is a new one that took the name of the old. It keeps who
/// may read and write it, and on Windows whether it is read-only, hidden or
/// the system's; not what else a file system can hold of a file: extended
/// attributes, on Windows streams beside the content (the mark of a download
/// among them) and encryption by the system.
///
/// # Errors
///
/// [`FilesError::TooLarge`] over `max_bytes`, [`FilesError::Conflict`]
/// for a stale `expected`, [`FilesError::Io`] if the parent directory is
/// missing or the write fails, and every guard failure of [`Root::resolve`].
pub fn write_text(
    root: &Root,
    rel: &str,
    content: &str,
    expected: Option<&Version>,
    max_bytes: u64,
) -> Result<Version, FilesError> {
    if content.len() as u64 > max_bytes {
        return Err(FilesError::TooLarge {
            path: rel.into(),
            limit: max_bytes,
        });
    }
    let resolved = root.resolve_entry(rel)?;
    if let Some(expected) = expected {
        let on_disk = if resolved.exists {
            Some(Version::of(
                &read_capped(root, rel, &resolved.target, MAX_READ_BYTES)?.0,
            ))
        } else {
            None
        };
        if on_disk.as_ref() != Some(expected) {
            return Err(FilesError::Conflict { path: rel.into() });
        }
    }
    pinned::replace(root, rel, &resolved.target, content.as_bytes())?;
    Ok(Version::of(content.as_bytes()))
}

/// Makes `rel` a new, empty text file and returns its version; refused if
/// anything is already there — never an overwrite (the tree's "New file", W13).
///
/// # Errors
///
/// [`FilesError::Refused`] if something exists at `rel` or the guard
/// refuses it, [`FilesError::Io`] if the parent folder is missing.
pub fn create_text(root: &Root, rel: &str) -> Result<Version, FilesError> {
    let resolved = root.resolve_entry(rel)?;
    if resolved.exists {
        return Err(refused(rel, "something with this name is already there"));
    }
    pinned::create_new(root, rel, &resolved.entry)?;
    Ok(Version::of(b""))
}

/// Deletes a file. For an allowed symlink this removes the link, never the
/// file it points to.
///
/// # Errors
///
/// [`FilesError::NotFound`] if it does not exist, [`FilesError::Io`] if
/// the unlink fails, and every guard failure of [`Root::resolve`].
pub fn delete(root: &Root, rel: &str) -> Result<(), FilesError> {
    let resolved = root.resolve_entry(rel)?;
    if !resolved.exists {
        return Err(FilesError::NotFound { path: rel.into() });
    }
    pinned::unlink(root, rel, &resolved.entry)
}

/// Reads a raster image of at most `max_bytes`, base64-encoded.
///
/// # Errors
///
/// [`FilesError::Refused`] for an extension [`image_mime`] does not know
/// (checked before the file system is touched), [`FilesError::NotFound`],
/// [`FilesError::TooLarge`], [`FilesError::Io`], and every guard failure of [`Root::resolve`].
pub fn read_image(root: &Root, rel: &str, max_bytes: u64) -> Result<Image, FilesError> {
    let mime = image_mime(rel).ok_or_else(|| {
        refused(
            rel,
            "not a supported image type (png/jpeg/gif/webp/bmp/tiff/heic/avif)",
        )
    })?;
    let bytes = read_bytes(root, rel, max_bytes)?;
    Ok(encode_image(rel, mime, &bytes))
}

/// Reads an audio file of at most `max_bytes` through the pinned walk, as [`read_image`] reads a picture.
///
/// # Errors
///
/// [`FilesError::Refused`] for an extension [`audio_mime`] does not know
/// (checked before the file system is touched), [`FilesError::NotFound`],
/// [`FilesError::TooLarge`], [`FilesError::Io`], and every guard failure of [`Root::resolve`].
pub fn read_audio(root: &Root, rel: &str, max_bytes: u64) -> Result<Audio, FilesError> {
    let mime = audio_mime(rel)
        .ok_or_else(|| refused(rel, "not a supported audio type (mp3/m4a/wav/flac/ogg)"))?;
    Ok(Audio {
        rel: normalise(rel),
        mime,
        bytes: read_bytes(root, rel, max_bytes)?,
    })
}

/// Bytes that came from somewhere other than a root — a git blob (M7.3 H8) —
/// as the same [`Image`] `read_image` returns, or `None` for an extension
/// [`image_mime`] does not know.
pub fn image_from_bytes(rel: &str, bytes: &[u8]) -> Option<Image> {
    image_mime(rel).map(|mime| encode_image(rel, mime, bytes))
}

fn encode_image(rel: &str, mime: &'static str, bytes: &[u8]) -> Image {
    use base64::Engine as _;
    Image {
        rel: normalise(rel),
        mime,
        base64: base64::engine::general_purpose::STANDARD.encode(bytes),
    }
}

/// Makes the folder `rel` lies in, if it is missing and lies directly under the root. A deeper missing folder, one
/// already there, anything else under its name and a single picked file's root are left to the write that follows:
/// `Ok` says nothing about whether `rel` may be written.
///
/// Since 0.1.1 the folder is made through the pinned walk of [`make_dirs`], which makes none for version-control data.
///
/// # Errors
///
/// [`FilesError::Refused`] for an absolute path or `..`, and where the missing folder would be version-control data
/// (`.git`); otherwise as [`make_dirs`].
#[deprecated(
    since = "0.1.1",
    note = "use `make_parent_dirs`, which makes every missing folder"
)]
pub fn ensure_top_level_dir(root: &Root, rel: &str) -> Result<(), FilesError> {
    validate_components(Path::new(rel))?;
    let Some(parent) = Path::new(rel).parent().and_then(Path::to_str) else {
        return Ok(());
    };
    let one_level = Path::new(parent).components().count() == 1;
    if !one_level || root.only_file().is_some() {
        return Ok(());
    }
    if fs::symlink_metadata(root.path().join(parent)).is_ok() {
        return Ok(());
    }
    make_dirs(root, parent)
}

/// The raster images the file service reads as pictures, `(extension, MIME type)`: the types the app's Markdown
/// renderer allows inline (`core/markdown.ts`'s `DATA_IMAGE_RE`, held to this list by a test in the app) and that
/// the file app opens as a picture (it asks the app for this list). SVG is never included: it can carry `<script>`.
/// Whether BMP/TIFF/HEIC/AVIF actually render is up to `WebKit`'s image stack, not this list.
pub const IMAGE_TYPES: [(&str, &str); 11] = [
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("bmp", "image/bmp"),
    ("tif", "image/tiff"),
    ("tiff", "image/tiff"),
    ("heic", "image/heic"),
    ("heif", "image/heic"),
    ("avif", "image/avif"),
];

/// The audio a web view's `<audio>` plays, `(extension, MIME type)` (`WebKit`: MP3, AAC in M4A, WAV, FLAC; Ogg where
/// the system has it). A bare `.aac` is an ADTS stream, not an MP4 container.
pub const AUDIO_TYPES: [(&str, &str); 8] = [
    ("mp3", "audio/mpeg"),
    ("m4a", "audio/mp4"),
    ("aac", "audio/aac"),
    ("wav", "audio/wav"),
    ("flac", "audio/flac"),
    ("ogg", "audio/ogg"),
    ("oga", "audio/ogg"),
    ("opus", "audio/ogg"),
];

/// The type `rel`'s extension has in `table`, ignoring case.
fn mime_in(table: &[(&'static str, &'static str)], rel: &str) -> Option<&'static str> {
    let ext = Path::new(rel).extension()?.to_str()?.to_ascii_lowercase();
    table
        .iter()
        .find(|(known, _)| *known == ext)
        .map(|(_, mime)| *mime)
}

/// Maps an extension onto the raster MIME types of [`IMAGE_TYPES`].
pub fn image_mime(rel: &str) -> Option<&'static str> {
    mime_in(&IMAGE_TYPES, rel)
}

/// Maps an extension onto the audio MIME types of [`AUDIO_TYPES`].
pub fn audio_mime(rel: &str) -> Option<&'static str> {
    mime_in(&AUDIO_TYPES, rel)
}

/// Reads at most `max_bytes` from `target`; one byte more means too large,
/// which also catches a file that grew after its metadata was read.
fn read_capped(
    root: &Root,
    rel: &str,
    target: &Path,
    max_bytes: u64,
) -> Result<(Vec<u8>, fs::Metadata), FilesError> {
    let too_large = || FilesError::TooLarge {
        path: rel.into(),
        limit: max_bytes,
    };
    let file = pinned::open_read(root, rel, target)?;
    let meta = file.metadata().map_err(io(target))?;
    if meta.len() > max_bytes {
        return Err(too_large());
    }
    let bytes = read_at_most(file, meta.len(), max_bytes)
        .map_err(io(target))?
        .ok_or_else(too_large)?;
    Ok((bytes, meta))
}

/// All of `reader`, or `None` if it holds more than `max_bytes`. `expected` is how much it is said to hold; memory is
/// asked for, not taken, since a sparse file may claim any size and a failed allocation would end the whole program.
/// That stops only a size the system will not promise: what keeps a read small is `max_bytes`.
fn read_at_most(
    reader: impl Read,
    expected: u64,
    max_bytes: u64,
) -> std::io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(usize::try_from(expected).unwrap_or(usize::MAX))?;
    // Saturating: `u64::MAX` would wrap to a limit of nothing and read every file as empty.
    reader
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= max_bytes).then_some(bytes))
}

fn normalise(rel: &str) -> String {
    rel.replace('\\', "/")
}

#[cfg(test)]
mod tests;
