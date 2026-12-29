//! The file service behind Axiomata-OS's file app and its own editor
//! (milestone ED0).
//!
//! Everything a webview may touch on disk goes through a [`Root`]: a
//! canonical directory (or, for a single file picked in the open dialog, that
//! one file) plus a [`LinkPolicy`]. A caller names a file as *root + relative
//! path*, never as an absolute path, and [`Root::resolve`] is the one guard
//! that decides whether that path stays inside the root. Reads return a
//! [`Version`] of the content, and a write can demand that version still be
//! current, so an agent writing to the same file is noticed instead of
//! silently overwritten.
//!
//! Like `axiomata-terminal`, this crate has no dependency on `axiomata-core`
//! or Tauri: which roots exist (the Second-Brain workspace, IDE projects,
//! agent worktrees) is the embedder's business, answered through a
//! [`RootResolver`]. The one kind of root this crate owns itself is the
//! [`Grant`] — a file or folder the owner picked in the open dialog — since
//! a standalone editor needs those too.

pub mod dir;
pub mod error;
pub mod file;
pub mod format;
pub mod grants;
pub mod held;
pub mod index;
pub mod lsp;
#[cfg(any(windows, test))]
mod names;
mod paths;
mod pinned;
pub mod root;
pub mod search;
#[cfg(test)]
mod testing;
pub mod toolenv;
pub mod watch;

pub use dir::{
    DirEntry, EntryKind, Listing, MAX_COUNT, MAX_LISTING, count_tree, delete_tree, list_dir,
    make_dir, make_dirs, make_parent_dirs, rename_entry,
};
pub use error::FilesError;
#[allow(deprecated)] // Still offered to who used it in 0.1.0.
pub use file::ensure_top_level_dir;
pub use file::{
    AUDIO_TYPES, Audio, IMAGE_TYPES, Image, LARGE_FILE_BYTES, MAX_AUDIO_BYTES, MAX_IMAGE_BYTES,
    MAX_READ_BYTES, MAX_WRITE_BYTES, TextFile, Version, audio_mime, create_text, current_version,
    delete, image_from_bytes, image_mime, read_audio, read_bytes, read_image, read_text,
    text_from_bytes, write_text,
};
pub use grants::{Grant, GrantKind, GrantStore};
pub use index::{FileIndex, MAX_INDEX, index_files};
pub use paths::{path_for_programs, resolve_here};
pub use root::{LinkPolicy, Root, RootResolver};
pub use search::{FileMatches, LineMatch, MAX_MATCHES, SearchQuery, SearchSummary, search};
pub use watch::{Change, ChangeKind, FileWatcher};
