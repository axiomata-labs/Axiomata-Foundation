//! A folder held open, and actions on one entry of it by its name.
//!
//! For code that acts where someone else can change the folders meanwhile, as an app does in the folder an agent works
//! in: a path that was checked can lead elsewhere a moment later, a folder that is held cannot. The guards of this crate
//! ([`Root`](crate::Root)) stand on it. An app needs it only for what no root covers; it brings **no guard of its
//! own**: which folders and names may be touched is up to the caller.
//!
//! What holds on every system:
//!
//! * An entry is looked up in the folder that is held and nowhere else, wherever that folder is moved to.
//! * A link is never followed. Each call says what it does with one: refuse it, or act on the link itself.
//! * A name is one entry of the folder. A path, `.` and `..` are refused ([`Why::Alias`]), and on Windows whatever is
//!   read as something else: a stream (`file:x`), a device (`NUL`), a dot or a space at the end, a short name
//!   (`GIT~1`). Letters may differ in case where the file system does not tell them apart.
//!
//! On Windows every reparse point counts: a symbolic link, a junction and a mounted folder are a [`Kind::Link`], any
//! other (a file kept in the cloud, for one) is a [`Kind::Other`], and neither is opened.
//!
//! ```no_run
//! use std::ffi::OsStr;
//! use std::path::Path;
//!
//! use axiomata_files::held::{Dir, Existing, Why};
//!
//! # fn main() -> Result<(), axiomata_files::held::Fault> {
//! let from = Dir::open_without_links(Path::new("/work/project"))?;
//! let to = Dir::open_without_links(Path::new("/work/aside"))?;
//! let name = OsStr::new("made-by-a-command");
//! match from.rename(name, &to, name, Existing::Refuse) {
//!     Err(fault) if fault.why == Why::OtherVolume => { /* copy it, or leave it where it is */ }
//!     moved => moved?,
//! }
//! # Ok(())
//! # }
//! ```

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod imp;
#[cfg(test)]
mod tests;
#[cfg(all(test, windows))]
mod windows_tests;

pub(crate) use imp::{create_private, open_plain, path_of};
#[cfg(windows)]
pub(crate) use imp::{links_at, real_name};

/// What an entry is, a link itself rather than its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A regular file.
    File,
    /// A folder.
    Dir,
    /// A symbolic link; on Windows a junction or a mounted folder too.
    Link,
    /// A FIFO, a socket, a device; on Windows any other reparse point.
    Other,
}

/// Which file or folder it is, whatever it is called: two entries with the same one are the same. The system may give
/// it again to a new file once the old one is gone; only while the file is held open it stands for that one alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Id {
    /// The device or volume.
    pub volume: u64,
    /// The file's number on it.
    pub file: u128,
}

/// What the system says of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Stat {
    /// What it is.
    pub kind: Kind,
    /// Its length in bytes.
    pub size: u64,
    /// Which one it is.
    pub id: Id,
    /// How many names it has.
    pub links: u64,
    /// When its content last changed. Anyone who may write the file can set it.
    pub modified: SystemTime,
    /// When anything about it last changed: its content, its names, its rights (`ctime`, on Windows `ChangeTime`).
    pub changed: SystemTime,
}

/// One entry as a folder lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Entry {
    /// Its name. It may be one the calls of [`Dir`] refuse: Windows' own programs cannot make such a name, others can.
    pub name: OsString,
    /// What it is, where the listing says it; else [`Dir::stat`] does.
    pub kind: Option<Kind>,
}

/// Whether a rename may take the place of what is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Existing {
    /// It takes the place in one step.
    Replace,
    /// It fails with [`Why::Exists`].
    Refuse,
}

/// Why the system did not do it, as far as callers tell reasons apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Why {
    /// Nothing of that name is there.
    NotFound,
    /// A link or a file stands where a folder is needed, or a link where a file is.
    NotPlain,
    /// Something of that name is there already.
    Exists,
    /// The folder has entries.
    NotEmpty,
    /// The two folders lie on different volumes, and nothing is moved or linked across them.
    OtherVolume,
    /// The name is not one entry's own: a path, `.` or `..`; on Windows also a short name, a stream, a device.
    Alias,
    /// Anything else; [`Fault::source`] says it. A reason may get a name of its own here later.
    Other,
}

/// A failed call: the reason, and the system's own error.
#[derive(Debug, thiserror::Error)]
#[error("{source}")]
#[non_exhaustive]
pub struct Fault {
    /// The reason.
    pub why: Why,
    /// The system's own error.
    pub source: io::Error,
}

impl Fault {
    fn new(why: Why, source: io::Error) -> Self {
        Self { why, source }
    }

    fn alias(reason: &'static str) -> Self {
        Self::new(
            Why::Alias,
            io::Error::new(io::ErrorKind::InvalidFilename, reason),
        )
    }
}

impl From<io::Error> for Fault {
    fn from(source: io::Error) -> Self {
        Self::new(imp::why(&source), source)
    }
}

impl From<Fault> for io::Error {
    fn from(fault: Fault) -> Self {
        fault.source
    }
}

/// What the calls here return.
pub type Result<T> = std::result::Result<T, Fault>;

/// A folder held open. It stays the same folder when it is renamed or another one takes its place.
///
/// The system's own handle is there for what this type does not do (`AsFd` on macOS and Linux, `AsHandle` on Windows);
/// calls made with it keep none of the promises above by themselves.
#[derive(Debug)]
pub struct Dir(imp::Dir);

impl Dir {
    /// Opens the folder at `path`, a whole one: from `/` or the drive on one folder at a time, none of them a link.
    ///
    /// A path with a link in it is refused even where nobody but the system made it (`/tmp` on macOS); resolve it once,
    /// when the folder is chosen ([`Path::canonicalize`]), and keep that. On Windows `C:\…`, `\\server\share\…` and
    /// their `\\?\` forms are taken; a letter that stands for a folder or for another machine's share is a link too.
    ///
    /// # Errors
    ///
    /// [`Why::NotPlain`] for a link or a file on the way, [`Why::Alias`] for a path that is not whole or has a `..`,
    /// [`Why::NotFound`] where a folder is missing.
    pub fn open_without_links(path: &Path) -> Result<Self> {
        let (top, below) = imp::top_of(path)?;
        let mut dir = Self(top);
        for part in below.components() {
            match part {
                Component::Normal(name) => dir = dir.open_dir(name)?,
                Component::CurDir | Component::RootDir => {}
                Component::ParentDir | Component::Prefix(_) => {
                    return Err(Fault::alias("not a plain path"));
                }
            }
        }
        Ok(dir)
    }

    /// Opens the folder at `path`, a root's own: it is looked up by its path, this once.
    pub(crate) fn open_root(path: &Path) -> Result<Self> {
        imp::Dir::open_root(path).map(Self)
    }

    /// Opens the folder `name`.
    ///
    /// # Errors
    ///
    /// [`Why::NotPlain`] where it is a link or no folder; see [`Why`] for the rest.
    pub fn open_dir(&self, name: &OsStr) -> Result<Self> {
        self.0.open_dir(name).map(Self)
    }

    /// Opens `name` for reading; waits for nothing, whatever it is. It may be no regular file: ask [`stat_of`].
    ///
    /// # Errors
    ///
    /// [`Why::NotPlain`] where it is a link; see [`Why`] for the rest.
    pub fn open_file(&self, name: &OsStr) -> Result<File> {
        self.0.open_file(name)
    }

    /// Creates the file `name` for writing.
    ///
    /// # Errors
    ///
    /// [`Why::Exists`] where anything of that name is there, a link too; see [`Why`] for the rest.
    pub fn create_new(&self, name: &OsStr) -> Result<File> {
        self.0.create_new(name)
    }

    /// [`create_new`](Self::create_new), for its owner alone.
    pub(crate) fn create_new_private(&self, name: &OsStr) -> Result<File> {
        self.0.create_new_private(name)
    }

    /// What `name` is, a link itself.
    ///
    /// # Errors
    ///
    /// See [`Why`].
    pub fn stat(&self, name: &OsStr) -> Result<Stat> {
        self.0.stat(name)
    }

    /// Makes the folder `name`.
    ///
    /// # Errors
    ///
    /// [`Why::Exists`] where anything of that name is there; see [`Why`] for the rest.
    pub fn make_dir(&self, name: &OsStr) -> Result<()> {
        self.0.make_dir(name)
    }

    /// Gives `file` the access the regular file `name` has: its permission bits, on Windows its access list and whether
    /// it is read-only, hidden or the system's.
    pub(crate) fn keep_access(&self, name: &OsStr, file: &File) -> Result<()> {
        self.0.keep_access(name, file)
    }

    /// Renames the entry `from`, a link itself, to `to` in the folder `target`, which may be this one.
    ///
    /// # Errors
    ///
    /// [`Why::OtherVolume`] where `target` lies on another volume, [`Why::Exists`] where something is there that may
    /// not be replaced; see [`Why`] for the rest.
    pub fn rename(
        &self,
        from: &OsStr,
        target: &Self,
        to: &OsStr,
        existing: Existing,
    ) -> Result<()> {
        self.0.rename(from, &target.0, to, existing)
    }

    /// Gives the file `name` a second name, `to` in the folder `target`.
    ///
    /// # Errors
    ///
    /// [`Why::NotPlain`] where `name` is no regular file, [`Why::Exists`] where something of the new name is there,
    /// [`Why::OtherVolume`] where `target` lies on another volume; see [`Why`] for the rest.
    pub fn hard_link(&self, name: &OsStr, target: &Self, to: &OsStr) -> Result<()> {
        self.0.hard_link(name, &target.0, to)
    }

    /// Where the link `name` leads, as it is written: it may be relative, and nothing need be there. On Windows it is
    /// what the system follows, not the text shown for it.
    ///
    /// # Errors
    ///
    /// Fails where `name` is no link; see [`Why`] for the rest.
    pub fn read_link(&self, name: &OsStr) -> Result<PathBuf> {
        self.0.read_link(name)
    }

    /// Makes `to` in the folder `target` a link like `name`: of the same kind, leading to the same place as written.
    ///
    /// On Windows a junction can be made by everyone, a symbolic link only by an administrator or in the developer mode.
    ///
    /// # Errors
    ///
    /// [`Why::Exists`] where anything of the new name is there; fails where `name` is no link. See [`Why`] for the
    /// rest.
    pub fn copy_link(&self, name: &OsStr, target: &Self, to: &OsStr) -> Result<()> {
        self.0.copy_link(name, &target.0, to)
    }

    /// Removes `name`, a link itself; not a folder.
    ///
    /// # Errors
    ///
    /// Fails where it is a folder; see [`Why`] for the rest.
    pub fn remove_file(&self, name: &OsStr) -> Result<()> {
        self.0.remove_file(name)
    }

    /// Removes the empty folder `name`.
    ///
    /// # Errors
    ///
    /// [`Why::NotEmpty`] where it has entries, [`Why::NotPlain`] where it is no folder; see [`Why`] for the rest.
    pub fn remove_dir(&self, name: &OsStr) -> Result<()> {
        self.0.remove_dir(name)
    }

    /// The folder's entries, without `.` and `..`. Each call lists it anew, also beside another still being read.
    ///
    /// # Errors
    ///
    /// Fails where the folder cannot be listed, and an item fails where reading on does.
    pub fn entries(&self) -> Result<impl Iterator<Item = Result<Entry>> + use<>> {
        self.0.entries()
    }

    /// Opens `name`, whatever it is and a link itself, and keeps it where it is for as long as the file is open:
    /// neither it nor a folder it lies in can be renamed or removed meanwhile. Others may read and write it, and so turn
    /// an empty folder into a junction where it stands. For the folders around it, that is how NTFS does it.
    ///
    /// # Errors
    ///
    /// Fails where someone has it open to remove or rename it, or its access list lets this user not read it; see
    /// [`Why`] for the rest.
    #[cfg(windows)]
    pub fn hold_in_place(&self, name: &OsStr) -> Result<File> {
        self.0.hold_in_place(name)
    }
}

#[cfg(unix)]
impl std::os::fd::AsFd for Dir {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.0.0.as_fd()
    }
}

#[cfg(windows)]
impl std::os::windows::io::AsHandle for Dir {
    fn as_handle(&self) -> std::os::windows::io::BorrowedHandle<'_> {
        self.0.0.as_handle()
    }
}

/// Makes the folder at `path`, with those above it, where it is missing, and gives it and everything in it to the user
/// this process runs as and to the system alone, whatever the folder above allows others: for what an app must be able
/// to trust, such as code it loads. On macOS and Linux that is the mode `0700`.
///
/// # Errors
///
/// [`Why::NotPlain`] where a link or a file is in its place; [`Why::Other`] where the folder or something in it belongs
/// to another user, or its access cannot be changed; see [`Why`] for the rest.
#[cfg(windows)]
pub fn make_private_dir(path: &Path) -> Result<()> {
    imp::make_private_dir(path)
}

/// What the open `file` is.
///
/// # Errors
///
/// Fails where the system does not say.
pub fn stat_of(file: &File) -> Result<Stat> {
    imp::stat_of(file)
}

/// Every name the open `file` has on its volume, as whole paths (`\\?\C:\…`): a file with a harmless name can have
/// another one. Asked by the file itself; each name is as it was at that moment.
///
/// # Errors
///
/// Fails where the file system does not say, and where a folder one of the names lies in cannot be asked for its path:
/// what is left out would look like there is no such name.
#[cfg(windows)]
pub fn names_of(file: &File) -> Result<Vec<PathBuf>> {
    imp::names_of(file)
}
