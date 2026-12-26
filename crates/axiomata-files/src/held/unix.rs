//! macOS and Linux: folders by descriptor, every entry with an `*at` call and `O_NOFOLLOW`.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustix::fs::{AtFlags, FileType, Mode, OFlags, RawMode, RenameFlags};
use rustix::io::Errno;

use super::{Entry, Existing, Fault, Id, Kind, Result, Stat, Why};

const DIR: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);
const READ: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY)
    .union(OFlags::CLOEXEC);
const CREATE: OFlags = OFlags::WRONLY
    .union(OFlags::CREATE)
    .union(OFlags::EXCL)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// A folder held open by its descriptor.
#[derive(Debug)]
pub(super) struct Dir(pub(super) OwnedFd);

/// The system's root and what `path` names below it.
pub(super) fn top_of(path: &Path) -> Result<(Dir, &Path)> {
    let below = path
        .strip_prefix("/")
        .map_err(|_| Fault::alias("not a whole path"))?;
    Ok((Dir::open_root(Path::new("/"))?, below))
}

/// `name`, if it is one entry's: the `*at` calls would walk a path, through links on its way too.
fn entry(name: &OsStr) -> Result<&OsStr> {
    match name.as_bytes() {
        b"" | b"." | b".." => Err(Fault::alias("not the name of an entry")),
        bytes if bytes.contains(&b'/') => Err(Fault::alias("a path, not a name")),
        _ => Ok(name),
    }
}

/// The result of a system call as the callers get it.
fn done<T>(result: rustix::io::Result<T>) -> Result<T> {
    result.map_err(|err| io::Error::from(err).into())
}

impl Dir {
    pub(super) fn open_root(path: &Path) -> Result<Self> {
        done(rustix::fs::open(path, DIR, Mode::empty())).map(Self)
    }

    pub(super) fn open_dir(&self, name: &OsStr) -> Result<Self> {
        let flags = DIR | OFlags::NOFOLLOW;
        done(rustix::fs::openat(
            &self.0,
            entry(name)?,
            flags,
            Mode::empty(),
        ))
        .map(Self)
    }

    /// `O_NONBLOCK` keeps a FIFO from blocking the open; it has no effect on a regular file.
    pub(super) fn open_file(&self, name: &OsStr) -> Result<File> {
        done(rustix::fs::openat(
            &self.0,
            entry(name)?,
            READ,
            Mode::empty(),
        ))
        .map(File::from)
    }

    pub(super) fn create_new(&self, name: &OsStr) -> Result<File> {
        self.create(name, 0o666)
    }

    pub(super) fn create_new_private(&self, name: &OsStr) -> Result<File> {
        self.create(name, 0o600)
    }

    fn create(&self, name: &OsStr, mode: RawMode) -> Result<File> {
        let mode = Mode::from_raw_mode(mode);
        done(rustix::fs::openat(&self.0, entry(name)?, CREATE, mode)).map(File::from)
    }

    pub(super) fn stat(&self, name: &OsStr) -> Result<Stat> {
        self.raw_stat(name).map(|stat| stat_from(&stat))
    }

    fn raw_stat(&self, name: &OsStr) -> Result<rustix::fs::Stat> {
        done(rustix::fs::statat(
            &self.0,
            entry(name)?,
            AtFlags::SYMLINK_NOFOLLOW,
        ))
    }

    pub(super) fn make_dir(&self, name: &OsStr) -> Result<()> {
        let mode = Mode::from_raw_mode(0o755);
        done(rustix::fs::mkdirat(&self.0, entry(name)?, mode))
    }

    /// So a script keeps its `+x`.
    pub(super) fn keep_access(&self, name: &OsStr, file: &File) -> Result<()> {
        if let Ok(stat) = self.raw_stat(name)
            && FileType::from_raw_mode(stat.st_mode as RawMode) == FileType::RegularFile
        {
            let mode = Mode::from_raw_mode(stat.st_mode as RawMode & 0o7777);
            done(rustix::fs::fchmod(file, mode))?;
        }
        Ok(())
    }

    pub(super) fn rename(
        &self,
        from: &OsStr,
        target: &Self,
        to: &OsStr,
        existing: Existing,
    ) -> Result<()> {
        let (from, to) = (entry(from)?, entry(to)?);
        done(match existing {
            Existing::Replace => rustix::fs::renameat(&self.0, from, &target.0, to),
            Existing::Refuse => {
                rustix::fs::renameat_with(&self.0, from, &target.0, to, RenameFlags::NOREPLACE)
            }
        })
    }

    pub(super) fn hard_link(&self, name: &OsStr, target: &Self, to: &OsStr) -> Result<()> {
        if self.stat(name)?.kind != Kind::File {
            return Err(io::Error::from(Errno::LOOP).into());
        }
        // Without a flag the call links a link itself, should one have taken the file's place.
        done(rustix::fs::linkat(
            &self.0,
            name,
            &target.0,
            entry(to)?,
            AtFlags::empty(),
        ))
    }

    pub(super) fn read_link(&self, name: &OsStr) -> Result<PathBuf> {
        let leads = done(rustix::fs::readlinkat(&self.0, entry(name)?, Vec::new()))?;
        Ok(OsString::from_vec(leads.into_bytes()).into())
    }

    pub(super) fn copy_link(&self, name: &OsStr, target: &Self, to: &OsStr) -> Result<()> {
        let leads = self.read_link(name)?;
        done(rustix::fs::symlinkat(&leads, &target.0, entry(to)?))
    }

    pub(super) fn remove_file(&self, name: &OsStr) -> Result<()> {
        done(rustix::fs::unlinkat(
            &self.0,
            entry(name)?,
            AtFlags::empty(),
        ))
    }

    pub(super) fn remove_dir(&self, name: &OsStr) -> Result<()> {
        done(rustix::fs::unlinkat(
            &self.0,
            entry(name)?,
            AtFlags::REMOVEDIR,
        ))
    }

    pub(super) fn entries(&self) -> Result<impl Iterator<Item = Result<Entry>> + use<>> {
        // It opens the folder anew by its descriptor, so two listings do not share how far they are.
        let listed = done(rustix::fs::Dir::read_from(&self.0))?;
        Ok(listed.filter_map(|item| {
            let item = match done(item) {
                Ok(item) => item,
                Err(fault) => return Some(Err(fault)),
            };
            let name = item.file_name().to_bytes();
            (name != b"." && name != b"..").then(|| {
                Ok(Entry {
                    name: OsString::from_vec(name.to_vec()),
                    kind: match item.file_type() {
                        FileType::Unknown => None,
                        known => Some(kind_from(known)),
                    },
                })
            })
        }))
    }
}

pub(super) fn stat_of(file: &File) -> Result<Stat> {
    done(rustix::fs::fstat(file)).map(|stat| stat_from(&stat))
}

// The casts are none on some systems.
#[allow(clippy::unnecessary_cast)]
fn stat_from(stat: &rustix::fs::Stat) -> Stat {
    Stat {
        kind: kind_from(FileType::from_raw_mode(stat.st_mode as RawMode)),
        size: stat.st_size as u64,
        id: Id {
            volume: stat.st_dev as u64,
            file: u128::from(stat.st_ino as u64),
        },
        links: stat.st_nlink as u64,
        modified: time(stat.st_mtime as i64, stat.st_mtime_nsec as u32),
        changed: time(stat.st_ctime as i64, stat.st_ctime_nsec as u32),
    }
}

/// Seconds since 1970, or before it, and the nanoseconds after that second.
fn time(seconds: i64, nanos: u32) -> SystemTime {
    let whole = Duration::from_secs(seconds.unsigned_abs());
    let second = if seconds < 0 {
        UNIX_EPOCH.checked_sub(whole)
    } else {
        UNIX_EPOCH.checked_add(whole)
    };
    second
        .and_then(|second| second.checked_add(Duration::from_nanos(u64::from(nanos))))
        .unwrap_or(UNIX_EPOCH)
}

fn kind_from(file_type: FileType) -> Kind {
    match file_type {
        FileType::RegularFile => Kind::File,
        FileType::Directory => Kind::Dir,
        FileType::Symlink => Kind::Link,
        _ => Kind::Other,
    }
}

/// The reason in a system error.
pub(super) fn why(err: &io::Error) -> Why {
    match Errno::from_io_error(err) {
        Some(Errno::NOENT) => Why::NotFound,
        Some(Errno::LOOP | Errno::NOTDIR) => Why::NotPlain,
        Some(Errno::EXIST) => Why::Exists,
        Some(Errno::NOTEMPTY) => Why::NotEmpty,
        Some(Errno::XDEV) => Why::OtherVolume,
        _ => Why::Other,
    }
}

/// Opens the file at `path` for reading; a link in its place is refused ([`Why::NotPlain`]). Where the file really
/// is, [`path_of`] says.
pub(crate) fn open_plain(path: &Path) -> Result<File> {
    done(rustix::fs::open(path, READ, Mode::empty())).map(File::from)
}

/// The path of the open `file`, every link on the way to it resolved.
pub(crate) fn path_of(file: &File) -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    let path = done(rustix::fs::getpath(file))?.into_bytes();
    // Linux has no `F_GETPATH`: its `/proc` names the open file the same way.
    #[cfg(not(target_os = "macos"))]
    let path = {
        use std::os::fd::AsRawFd as _;
        let link = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()));
        link?.into_os_string().into_vec()
    };
    Ok(OsString::from_vec(path).into())
}

/// Creates the file at `path`, which must not exist, for its owner alone (`0600`).
pub(crate) fn create_private(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}
