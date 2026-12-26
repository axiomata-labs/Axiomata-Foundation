//! Acting on a resolved path without re-walking it by name.
//!
//! [`Root::resolve`](crate::Root::resolve) proves a path safe at one moment.
//! Handing that path as a string to a later `open`/`rename`/`unlink` would
//! let a process inside the root swap a directory for a symlink in between,
//! and the kernel would follow the swap — the TOCTOU the ED0.1 security audit
//! reported. So every action here first *pins* the parent directory: it opens
//! the root's directory and walks down to the parent one component at a time
//! with `openat(…, O_DIRECTORY | O_NOFOLLOW)` (on Windows with `NtCreateFile`
//! relative to the folder's handle, refusing every reparse point), then acts
//! relative to the file descriptor it ends up holding. A component swapped for a symlink
//! fails the walk instead of redirecting it; one swapped after the walk no
//! longer matters, because nothing below it is looked up by name again.
//!
//! The walk follows the *canonical* path the guard produced, which contains
//! no symlinks by construction — so `O_NOFOLLOW` at every step is correct
//! for both link policies. What stays out of reach is the root's own path
//! above its directory, which lies outside the root and is not something a
//! process confined to the root can change.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::path::{Component, Path};

use crate::error::{FilesError, refused};
use crate::held::{self, Dir, Existing, Fault, Kind, Why};
use crate::root::{LinkPolicy, Root};

/// Suffix of the temp file a write goes through before its rename.
const TMP_SUFFIX: &str = ".axiomata-tmp";

/// A directory held open, plus the name of the entry in it.
pub(crate) struct Pinned<'a> {
    pub(crate) dir: Dir,
    pub(crate) name: &'a OsStr,
}

/// Pins the parent directory of `path`, a canonical path inside `root`.
pub(crate) fn pin<'a>(root: &Root, rel: &str, path: &'a Path) -> Result<Pinned<'a>, FilesError> {
    let inside = path
        .strip_prefix(root.path())
        .map_err(|_| refused(rel, "resolves outside the root"))?;
    let name = inside
        .file_name()
        .ok_or_else(|| refused(rel, "path has no file name"))?;
    // Callers validate first; this holds on its own too — a link is stopped
    // by the walk, not a literal `..`, which the kernel would take to the real parent.
    if inside
        .components()
        .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(refused(rel, "path must stay inside its root"));
    }
    let mut dir = Dir::open_root(root.path()).map_err(fault(rel, root.path()))?;
    for component in inside.parent().into_iter().flat_map(Path::components) {
        dir = dir
            .open_dir(component.as_os_str())
            .map_err(fault(rel, path))?;
    }
    Ok(Pinned { dir, name })
}

/// Opens the file at `target` for reading, re-checking on the open file
/// what the guard checked by name: a regular file, and under
/// [`LinkPolicy::Strict`] no hard link.
pub(crate) fn open_read(root: &Root, rel: &str, target: &Path) -> Result<File, FilesError> {
    let pinned = pin(root, rel, target)?;
    let file = pinned
        .dir
        .open_file(pinned.name)
        .map_err(fault(rel, target))?;
    let stat = held::stat_of(&file).map_err(fault(rel, target))?;
    if stat.kind != Kind::File {
        return Err(refused(rel, "not a regular file"));
    }
    if root.policy() == LinkPolicy::Strict && stat.links > 1 {
        return Err(refused(rel, "hard-linked files are refused"));
    }
    Ok(file)
}

/// Writes `bytes` to a fresh temp file beside `target` and renames it over,
/// both relative to the pinned parent. The temp file is created as a new one,
/// so a leftover or planted entry at its name fails the write instead of
/// being followed or reused. An existing target's access (its permission
/// bits, on Windows its access list) is given to the temp file before the
/// content, so a script keeps its `+x`; until then the temp file is its
/// owner's alone, so nobody who may not read the target holds it open.
pub(crate) fn replace(
    root: &Root,
    rel: &str,
    target: &Path,
    bytes: &[u8],
) -> Result<(), FilesError> {
    use std::io::Write as _;

    let Pinned { dir, name } = pin(root, rel, target)?;
    let mut tmp_name = OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(TMP_SUFFIX);
    let mut file = match dir.stat(name) {
        Ok(stat) if stat.kind == Kind::File => dir.create_new_private(&tmp_name),
        // Its access could not be kept: a link that came in between, a pipe, on Windows a file kept in the cloud.
        Ok(_) => return Err(refused(rel, "not a regular file")),
        Err(err) if err.why == Why::NotFound => dir.create_new(&tmp_name),
        Err(err) => Err(err),
    }
    .map_err(fault(rel, target))?;

    let written = (|| -> Result<(), FilesError> {
        dir.keep_access(name, &file).map_err(fault(rel, target))?;
        file.write_all(bytes).map_err(|source| FilesError::Io {
            path: target.to_path_buf(),
            source,
        })?;
        dir.rename(&tmp_name, &dir, name, Existing::Replace)
            .map_err(fault(rel, target))
    })();
    if written.is_err() {
        // The temp file is ours: this call created it. Not every file system of Windows removes a read-only one.
        #[cfg(windows)]
        if let Ok(meta) = file.metadata() {
            let mut permissions = meta.permissions();
            #[allow(
                clippy::permissions_set_readonly_false,
                reason = "Windows knows no others' bits"
            )]
            permissions.set_readonly(false);
            let _ = file.set_permissions(permissions);
        }
        let _ = dir.remove_file(&tmp_name);
    }
    written
}

/// Creates `target` as a new, empty file — never over something already there.
pub(crate) fn create_new(root: &Root, rel: &str, target: &Path) -> Result<(), FilesError> {
    let pinned = pin(root, rel, target)?;
    match pinned.dir.create_new(pinned.name) {
        Ok(_) => Ok(()),
        Err(err) if err.why == Why::Exists => {
            Err(refused(rel, "something with this name is already there"))
        }
        Err(other) => Err(fault(rel, target)(other)),
    }
}

/// Removes the directory entry at `entry` — for a symlink, the link itself.
pub(crate) fn unlink(root: &Root, rel: &str, entry: &Path) -> Result<(), FilesError> {
    let pinned = pin(root, rel, entry)?;
    pinned
        .dir
        .remove_file(pinned.name)
        .map_err(fault(rel, entry))
}

/// Maps a failed call onto [`FilesError`]. A link or a file where a folder was
/// means a component changed after the guard ran — refused, not an I/O
/// accident; nothing there means the file vanished.
pub(crate) fn fault<'a>(rel: &'a str, path: &'a Path) -> impl FnOnce(Fault) -> FilesError + 'a {
    move |fault| match fault.why {
        Why::NotPlain => refused(rel, "changed while being opened"),
        Why::NotFound => FilesError::NotFound { path: rel.into() },
        Why::Alias => refused(rel, fault.source.to_string()),
        Why::Exists | Why::NotEmpty | Why::OtherVolume | Why::Other => FilesError::Io {
            path: path.to_path_buf(),
            source: fault.source,
        },
    }
}
