//! How paths are written: as the system resolves them, as programs take them, and as `file://` addresses name them.
//!
//! On Windows a resolved path starts with `\\?\` (`\\?\C:\Users\me`), which many programs do not take. Inside this
//! crate paths keep that form, so that two of them can be compared; programs and addresses get `C:\Users\me`.
//! Elsewhere all are the same.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

/// `path` as other programs take it: as a working folder, an argument, or to show and to store.
///
/// Windows writes a resolved path as `\\?\C:\Users\me` ([`Root::path`](crate::Root::path) too), which many programs
/// refuse; this gives `C:\Users\me`. A share (`\\?\UNC\…`) stays as it is, and so does every path elsewhere.
#[must_use]
pub fn path_for_programs(path: &Path) -> Cow<'_, Path> {
    #[cfg(windows)]
    if let Some(rest) = path
        .to_str()
        .and_then(|text| text.strip_prefix(r"\\?\"))
        .filter(|rest| starts_with_drive(rest))
    {
        return Cow::Borrowed(Path::new(rest));
    }
    Cow::Borrowed(path)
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
        for kept in [r"\\?\UNC\server\share\x", r"\\?\Volume{1}\x", r"relative\x"] {
            assert_eq!(*path_for_programs(Path::new(kept)), *Path::new(kept));
        }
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
