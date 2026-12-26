//! How paths are written: as the system resolves them, as programs take them, and as `file://` addresses name them.
//!
//! On Windows a resolved path starts with `\\?\` (`\\?\C:\Users\me`), which many programs do not take. Inside this
//! crate paths keep that form, so that two of them can be compared; programs and addresses get `C:\Users\me`.
//! Elsewhere all are the same.

use std::borrow::Cow;
use std::io;
use std::path::{Path, PathBuf};

/// `path` as other programs take it: as a working folder, an argument, or to show and to store.
///
/// Windows writes a resolved path as `\\?\C:\Users\me` ([`Root::path`](crate::Root::path) too), which many programs
/// refuse; this gives `C:\Users\me`. A share (`\\?\UNC\…`) stays as it is, and so does a path with a name in it that
/// means another entry without the `\\?\` (`x.` would be `x`), and every path elsewhere.
#[must_use]
pub fn path_for_programs(path: &Path) -> Cow<'_, Path> {
    #[cfg(windows)]
    if let Some(rest) = path
        .to_str()
        .and_then(|text| text.strip_prefix(r"\\?\"))
        .filter(|rest| starts_with_drive(rest))
        .filter(|rest| {
            let mut names = rest[3..].split('\\').filter(|name| !name.is_empty());
            names.all(|name| crate::names::not_plain(name).is_none())
        })
    {
        return Cow::Borrowed(Path::new(rest));
    }
    Cow::Borrowed(path)
}

/// `path`, as seen from the folder `base`, with its links resolved, as [`Path::canonicalize`] does it, and never by way
/// of another machine.
///
/// For a path or a link somebody else wrote. On Windows merely looking up `\\server\share` logs the user on there, and
/// tells whoever runs that server what it takes to try their password. So each step is looked at before it is taken:
/// only a drive, or the share `base` lies on itself, is gone to. A letter the user gave a share counts as a drive. A
/// link to `\x`, without a drive, is refused too: it can stand for either. On other systems nothing is refused.
///
/// # Errors
///
/// [`io::ErrorKind::PermissionDenied`] where the path leads to another machine; as [`Path::canonicalize`] for the rest.
pub fn resolve_here(base: &Path, path: &Path) -> io::Result<PathBuf> {
    let path = base.join(path);
    #[cfg(windows)]
    stays_here(base, &path)?;
    path.canonicalize()
}

/// Fails where the way along `path`, through every link on it, leaves this machine and the share `base` lies on. What
/// is not there ends the way.
#[cfg(windows)]
pub(crate) fn stays_here(base: &Path, path: &Path) -> io::Result<()> {
    /// As many as Windows itself follows.
    const MOST_LINKS: usize = 63;

    if !is_here(base, path) {
        return Err(elsewhere());
    }
    // As the calls of Windows read it, which know names (`NUL`, `x.`) a link's target does not go through.
    let mut path = std::path::absolute(path)?;
    'links: for _ in 0..=MOST_LINKS {
        if !is_here(base, &path) {
            return Err(elsewhere());
        }
        let (mut at, names) = steps(&path)?;
        let mut names = names.into_iter();
        while let Some(name) = names.next() {
            let folder = at.clone();
            at.push(name);
            match std::fs::symlink_metadata(&at) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    let target = std::fs::read_link(&at)?;
                    // `\x` is the drive's `x`, or a name of the system's own that can stand for the network: a link's
                    // text does not tell which.
                    if target.has_root() && !target.is_absolute() {
                        return Err(elsewhere());
                    }
                    path = folder.join(target);
                    path.extend(names);
                    continue 'links;
                }
                Ok(_) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(err) => return Err(err),
            }
        }
        return Ok(());
    }
    Err(denied("too many links"))
}

/// The root of `path`, and the names from there on. As in Windows `x\..` is nothing, whatever `x` is, a link or not
/// there at all; the root is written `\\?\C:\`, so that each name stands for itself.
#[cfg(windows)]
fn steps(path: &Path) -> io::Result<(PathBuf, Vec<std::ffi::OsString>)> {
    use std::path::Component;

    let mut root = PathBuf::new();
    let mut names = Vec::new();
    for part in path.components() {
        match part {
            Component::Prefix(_) | Component::RootDir => root.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                names.pop();
            }
            // Appended, `C:x` would take the place of the whole path.
            Component::Normal(name) if name.to_string_lossy().contains(':') => {
                return Err(denied("a name with a `:` in it"));
            }
            Component::Normal(name) => names.push(name.to_owned()),
        }
    }
    Ok((as_resolved(&root).into_owned(), names))
}

#[cfg(windows)]
fn denied(why: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, why)
}

#[cfg(windows)]
fn elsewhere() -> io::Error {
    denied("the path leads to another machine")
}

/// Whether `path` starts on a drive or a volume of this machine, or on the share `base` lies on.
#[cfg(windows)]
fn is_here(base: &Path, path: &Path) -> bool {
    use std::path::{Component, Prefix};

    fn prefix(path: &Path) -> Option<Prefix<'_>> {
        match path.components().next() {
            Some(Component::Prefix(prefix)) => Some(prefix.kind()),
            _ => None,
        }
    }
    let share = |path| match prefix(path) {
        Some(Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share)) => {
            Some((server.to_ascii_lowercase(), share.to_ascii_lowercase()))
        }
        _ => None,
    };
    match prefix(path) {
        Some(Prefix::Disk(_) | Prefix::VerbatimDisk(_)) => path.has_root(),
        // A volume without a letter, mounted in a folder. Other names of this form can stand for the network.
        Some(Prefix::Verbatim(name)) => name.to_string_lossy().starts_with("Volume{"),
        Some(Prefix::UNC(..) | Prefix::VerbatimUNC(..)) => share(path) == share(base),
        _ => false,
    }
}

/// `path` as the system writes a resolved one, without looking at the disk: to compare it with one.
#[cfg(not(windows))]
pub(crate) fn as_resolved(path: &Path) -> Cow<'_, Path> {
    Cow::Borrowed(path)
}

/// `path` as the system writes a resolved one, without looking at the disk: to compare it with one.
#[cfg(windows)]
pub(crate) fn as_resolved(path: &Path) -> Cow<'_, Path> {
    match path.to_str() {
        Some(text) if starts_with_drive(text) => {
            let (drive, rest) = text.split_at(1);
            let rest = rest.replace('/', r"\");
            Cow::Owned(PathBuf::from(format!(
                r"\\?\{}{rest}",
                drive.to_ascii_uppercase()
            )))
        }
        _ => Cow::Borrowed(path),
    }
}

/// The path the decoded part of a `file://` address after the `//` names; `None` where it is not a whole one on this
/// machine.
#[cfg(not(windows))]
pub(crate) fn from_address(text: String) -> Option<PathBuf> {
    let path = PathBuf::from(text);
    path.is_absolute().then_some(path)
}

/// The path the decoded part of a `file://` address after the `//` names; `None` where it is not a whole one on this
/// machine. Written `/C:/Users/me`; the path comes as the system writes a resolved one.
#[cfg(windows)]
pub(crate) fn from_address(text: String) -> Option<PathBuf> {
    let rest = text
        .strip_prefix('/')
        .filter(|rest| starts_with_drive(rest))?;
    Some(as_resolved(Path::new(rest)).into_owned())
}

/// Whether the parts of an address's path (behind its first `/`) are plain names: none empty, `.` or `..`. On Windows
/// the first is a drive, and no other stands for something else (`crate::names`).
pub(crate) fn plain_parts(text: &str) -> bool {
    let mut parts = text.split('/');
    #[cfg(windows)]
    {
        let drive = parts
            .next()
            .is_some_and(|part| part.len() == 2 && starts_with_drive(&format!("{part}/")));
        if !drive {
            return false;
        }
    }
    parts.all(|part| {
        #[cfg(windows)]
        if crate::names::not_plain(part).is_some() {
            return false;
        }
        !matches!(part, "" | "." | "..")
    })
}

/// Whether `text` starts with a drive and its root: `C:\` or `C:/`.
#[cfg(windows)]
fn starts_with_drive(text: &str) -> bool {
    matches!(text.as_bytes(), [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic())
}

/// The user's home folder, as this system names it.
pub(crate) fn home() -> Option<PathBuf> {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(name).map(PathBuf::from)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_resolved_path_is_written_for_programs_and_back() {
        let resolved = Path::new(r"\\?\C:\Users\me");
        assert_eq!(*path_for_programs(resolved), *Path::new(r"C:\Users\me"));
        assert_eq!(*as_resolved(Path::new(r"c:/Users/me")), *resolved);
        assert_eq!(*as_resolved(resolved), *resolved);
        for kept in [
            r"\\?\UNC\server\share\x",
            r"\\?\Volume{1}\x",
            r"relative\x",
            // Without the `\\?\` these are `x`, and a device.
            r"\\?\C:\x.",
            r"\\?\C:\x \y",
            r"\\?\C:\a\NUL",
        ] {
            assert_eq!(*path_for_programs(Path::new(kept)), *Path::new(kept));
        }
    }

    #[test]
    fn only_drives_and_the_share_one_is_on_are_here() {
        let drive = Path::new(r"\\?\C:\work");
        let share = Path::new(r"\\?\UNC\server\share\work");
        for (base, path, here) in [
            (drive, r"C:\x", true),
            (drive, r"\\?\D:\x", true),
            (drive, r"\\?\Volume{0-1}\x", true),
            (drive, r"\\server\share\x", false),
            (drive, "//server/share/x", false),
            (drive, r"\\?\UNC\server\share\x", false),
            (drive, r"\\?\GLOBALROOT\Device\Mup\server\share", false),
            (drive, r"\\.\pipe\x", false),
            (drive, r"\\.\C:\x", false),
            (drive, "C:x", false),
            (drive, r"\x", false),
            (drive, "x", false),
            (share, r"\\SERVER\Share\other", true),
            (share, r"\\server\other\x", false),
            (share, r"\\another\share\x", false),
        ] {
            assert_eq!(is_here(base, Path::new(path)), here, "{path}");
        }
    }

    #[test]
    fn a_way_to_another_machine_is_not_gone() {
        let dir = std::env::temp_dir().join(format!("axiomata-files-here-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("real/deep")).unwrap();
        let base = dir.canonicalize().unwrap();
        // Never asked for: a name that cannot be one (RFC 6761) would take long to be told so.
        let away = r"\\axiomata.invalid\share";
        for (target, link) in [
            (away, "away"),
            ("away", "twice"),
            ("real", "near"),
            ("round", "round"),
        ] {
            std::os::windows::fs::symlink_dir(target, dir.join(link)).unwrap();
        }
        let started = std::time::Instant::now();
        for path in [
            away,
            "//axiomata.invalid/share/x",
            "away",
            "away/x",
            "twice/x",
            "real/../away",
            "near/../away/x",
            r"\\.\pipe\x",
            "round",
            "real/C:x",
        ] {
            let found = resolve_here(&base, Path::new(path));
            assert_eq!(
                found.unwrap_err().kind(),
                io::ErrorKind::PermissionDenied,
                "{path}"
            );
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        let deep = base.join("real").join("deep");
        for path in ["near/deep", "real/deep", "near/../real/./deep"] {
            assert_eq!(
                resolve_here(&base, Path::new(path)).unwrap(),
                deep,
                "{path}"
            );
        }
        let missing = resolve_here(&base, Path::new("near/none")).unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A folder that is not there, or a link, before a `..` hides nothing: Windows takes both away as text, and so does
    /// the look at the way, however the path it starts with is written.
    #[test]
    fn the_way_is_read_as_windows_reads_it() {
        let dir = std::env::temp_dir().join(format!("axiomata-files-way-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("real/deep")).unwrap();
        let resolved = dir.canonicalize().unwrap();
        let plain = path_for_programs(&resolved).into_owned();
        for (target, link) in [
            (r"\\axiomata.invalid\share", "away"),
            (r"missing\..\away", "hidden"),
            (r"near\..\away", "beside"),
            (r"missing\..\real", "found"),
            (r"real\deep", "near"),
            (r"near\..\real", "over"),
            (r"\Windows", "rooted"),
        ] {
            std::os::windows::fs::symlink_dir(target, dir.join(link)).unwrap();
        }
        // By way of a link with a whole path in it, which is read without the `\\?\`.
        std::os::windows::fs::symlink_dir(plain.join("hidden"), dir.join("whole")).unwrap();
        let started = std::time::Instant::now();
        for base in [&resolved, &plain] {
            for path in [
                "hidden",
                "hidden/x",
                "beside",
                "whole",
                "missing/../away",
                "rooted",
            ] {
                let found = resolve_here(base, Path::new(path));
                assert_eq!(
                    found.unwrap_err().kind(),
                    io::ErrorKind::PermissionDenied,
                    "{path} from {}",
                    base.display()
                );
            }
            for path in ["found", "over", "missing/../real"] {
                assert_eq!(
                    resolve_here(base, Path::new(path)).unwrap(),
                    resolved.join("real"),
                    "{path} from {}",
                    base.display()
                );
            }
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_address_names_a_path_with_a_drive() {
        let path = |text: &str| from_address(text.to_owned());
        assert_eq!(
            path("/c:/a b/x.rs"),
            Some(PathBuf::from(r"\\?\C:\a b\x.rs"))
        );
        for other in ["/a/b", "/C:x", "server/share", "", "/", "C:/x"] {
            assert_eq!(path(other), None, "{other}");
        }
        assert!(plain_parts("C:/a/b.rs"));
        for odd in [
            "C:/a:b",
            "a/b",
            "C:/a/NUL",
            "C:/a//b",
            "C:/a/../b",
            r"C:/a\b",
            "C:/a.",
            "CC:/a",
            "",
        ] {
            assert!(!plain_parts(odd), "{odd}");
        }
    }
}
