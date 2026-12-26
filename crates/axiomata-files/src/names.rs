//! Names Windows takes for something other than what they say.
//!
//! A check that judges a name and an open that takes it must mean the same entry. Windows reads some names as others:
//! `file:stream` as a part of `file`, `.git::$INDEX_ALLOCATION` as `.git`, `CON` and `NUL.txt` as devices, and it cuts
//! dots and spaces off the end. None of them is needed for a file, so all are refused.

use std::ffi::OsStr;

/// The device names; `COM` and `LPT` also come with a digit after them.
const DEVICES: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];

/// Why `name`, one component of a path, is refused on Windows; `None` for a plain name.
pub(crate) fn not_plain(name: &str) -> Option<&'static str> {
    if name
        .chars()
        .any(|c| c < ' ' || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
    {
        return Some("a name holds a character Windows does not allow in one");
    }
    if name.is_empty() || name.ends_with(['.', ' ']) {
        return Some("a name ends with a dot or a space, which Windows cuts off");
    }
    // A device keeps its name whatever follows a dot: `NUL.txt` is `NUL`.
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    is_device(stem).then_some("the name of a device")
}

fn is_device(stem: &str) -> bool {
    if DEVICES
        .iter()
        .any(|device| stem.eq_ignore_ascii_case(device))
    {
        return true;
    }
    let mut end = stem.char_indices().skip(3);
    let (Some((at, digit)), None) = (end.next(), end.next()) else {
        return false;
    };
    // Windows takes the raised digits for digits.
    let digit = digit.is_ascii_digit() || matches!(digit, '¹' | '²' | '³');
    digit
        && ["COM", "LPT"]
            .iter()
            .any(|port| stem[..at].eq_ignore_ascii_case(port))
}

/// Whether `real`, the name an entry has, is `name` as it was asked for. Letters may differ in case, as Windows opens
/// them; beyond ASCII, and in a name that is no text, only the exact name counts, so nothing hangs on which letters
/// Windows holds for the same.
pub(crate) fn is_own_name(name: &OsStr, real: &OsStr) -> bool {
    match (name.to_str(), real.to_str()) {
        (Some(name), Some(real)) => name.eq_ignore_ascii_case(real),
        _ => name == real,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_names_pass() {
        for name in [
            "a",
            ".git",
            ".env",
            "a.b.c",
            "Straße.md",
            "a b",
            "~",
            "PROGRA~1",
            "CONSOLE",
            "COM",
            "COM10",
            "LPTx",
            "nullable.rs",
            "com1x",
            "auxiliary",
            "[id].tsx",
            "a'b",
            "日本",
        ] {
            assert_eq!(not_plain(name), None, "{name}");
        }
    }

    #[test]
    fn names_windows_reads_as_others_are_refused() {
        for name in [
            "",
            "a.",
            "a ",
            ".git.",
            ".git ",
            "...",
            "a:b",
            ".git::$INDEX_ALLOCATION",
            ".env::$DATA",
            "a\\b",
            "a/b",
            "a\0b",
            "a\nb",
            "a*",
            "a?",
            "a|b",
            "<a",
            "a>",
            "\"a",
            "CON",
            "nul",
            "Aux.txt",
            "NUL .txt",
            "prn.a.b",
            "COM1",
            "com0.log",
            "LPT9",
            "COM¹",
            "lpt³.x",
            "CONIN$",
            "conout$",
        ] {
            assert!(not_plain(name).is_some(), "{name:?}");
        }
    }

    #[test]
    fn a_short_name_is_not_the_entry_s_own() {
        let own = |name: &str, real: &str| is_own_name(OsStr::new(name), OsStr::new(real));
        assert!(own(".GIT", ".git"));
        assert!(!own("GIT~1", ".git"));
        assert!(!own("ENV~1", ".env"));
        assert!(!own(".gıt", ".git"));
        assert!(!own("ü", "Ü"));
    }
}
