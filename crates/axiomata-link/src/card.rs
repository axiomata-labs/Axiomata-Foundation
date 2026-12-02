//! Visiting cards: how one app finds another's service (Axiomata-OS `docs/plans/rust-core.md` §3o F6).
//!
//! A running service writes `~/.axiomata-labs/apps/<name>.toml` — its name, socket, protocol version, program and
//! PID — and removes it when it ends cleanly. A card left by a crash is told apart by its socket not answering; the
//! reader decides that by connecting, never by the card alone. A card is a hint, never a trust: a program of the
//! owner's own user can write one, so a client checks the service it reaches ([`crate::client::Client::connect`]) and
//! never starts the program a card names.

use std::io::{Read as _, Write as _};
use std::os::unix::fs::{
    DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::LinkError;

/// The variable that moves `~/.axiomata-labs` elsewhere — read by development builds only (tests, a second set of
/// apps): a released app started with it would look for its family where its caller says.
pub const LABS_HOME_ENV: &str = "AXIOMATA_LABS_HOME";

/// The longest card read: a few lines of text.
const MAX_CARD: u64 = 64 * 1024;

/// One app's visiting card. Fields a newer app adds are passed over, so an older reader still finds the socket and
/// lets the handshake say what does not fit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    /// The app's name, also the card's file name: lower-case letters, digits and `-`.
    pub name: String,
    /// The service's socket.
    pub socket: PathBuf,
    /// The version of the app's messages the service speaks.
    pub protocol: u32,
    /// The program that serves (for the owner to read; never started from here).
    pub program: PathBuf,
    /// The serving process.
    pub pid: u32,
}

/// `~/.axiomata-labs`, or, in a development build, what [`LABS_HOME_ENV`] names.
///
/// # Errors
///
/// When there is no home folder.
pub fn labs_home() -> Result<PathBuf, LinkError> {
    if cfg!(debug_assertions)
        && let Some(home) = std::env::var_os(LABS_HOME_ENV).filter(|home| !home.is_empty())
    {
        return Ok(PathBuf::from(home));
    }
    std::env::home_dir()
        .map(|home| home.join(".axiomata-labs"))
        .ok_or_else(|| LinkError::Card("no home folder".into()))
}

/// The folder of the cards in `labs_home`.
#[must_use]
pub fn apps_dir(labs_home: &Path) -> PathBuf {
    labs_home.join("apps")
}

/// Whether `name` may name an app (and a file).
#[must_use]
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
}

/// Writes `card` into `dir` (made for the owner alone), replacing an earlier one at once.
///
/// # Errors
///
/// When the name is invalid, a folder is no plain folder of the owner's, or writing fails.
pub fn write(dir: &Path, card: &Card) -> Result<(), LinkError> {
    static WRITES: AtomicU64 = AtomicU64::new(0);
    if !valid_name(&card.name) {
        return Err(LinkError::Card(format!("invalid app name {:?}", card.name)));
    }
    // Missing folders above are made for the owner alone; an existing one above is left as it is (it may be `~`).
    private_dir(dir)?;
    let text = toml::to_string(card).map_err(|error| LinkError::Card(error.to_string()))?;
    let path = dir.join(format!("{}.toml", card.name));
    // A name of its own for every write, made anew (never an existing file or link opened): two writes in one
    // process do not meet, and nothing planted there is written through.
    let temporary = dir.join(format!(
        ".{}.{}.{}.tmp",
        card.name,
        std::process::id(),
        WRITES.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&temporary)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&temporary, &path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    Ok(written?)
}

/// Reads app `name`'s card from `dir`; `None` when there is none.
///
/// # Errors
///
/// When the name is invalid, the card is no plain file, too long, or cannot be read or understood.
pub fn read(dir: &Path, name: &str) -> Result<Option<Card>, LinkError> {
    if !valid_name(name) {
        return Err(LinkError::Card(format!("invalid app name {name:?}")));
    }
    let path = dir.join(format!("{name}.toml"));
    // Opened without following a link and without waiting on a pipe, then checked on what was opened — not on a
    // path that could be swapped between the look and the read.
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) if error.raw_os_error() == Some(libc::ELOOP) => {
            return Err(LinkError::Card(format!("{} is a link", path.display())));
        }
        Err(error) => return Err(error.into()),
    };
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(LinkError::Card(format!(
            "{} is no plain file",
            path.display()
        )));
    }
    if meta.len() > MAX_CARD {
        return Err(LinkError::Card(format!(
            "{} is too long for a card",
            path.display()
        )));
    }
    let mut text = String::new();
    file.take(MAX_CARD).read_to_string(&mut text)?;
    let card: Card = toml::from_str(&text).map_err(|error| LinkError::Card(error.to_string()))?;
    if card.name != name {
        return Err(LinkError::Card(format!(
            "{} names app {:?}",
            path.display(),
            card.name
        )));
    }
    Ok(Some(card))
}

/// Removes app `name`'s card from `dir` if it is still the one process `pid` wrote: a service that ends never takes
/// away the card of another that started after it. Read and remove are two steps; the app's own single-instance lock,
/// held until after this, keeps a new service from writing its card in between.
///
/// # Errors
///
/// When the card cannot be read or removed.
pub fn remove(dir: &Path, name: &str, pid: u32) -> Result<(), LinkError> {
    if let Some(card) = read(dir, name)?
        && card.pid == pid
    {
        std::fs::remove_file(dir.join(format!("{name}.toml")))?;
    }
    Ok(())
}

/// Makes `dir` if it is missing and makes sure it is a plain folder of the owner's that nobody else may enter.
///
/// # Errors
///
/// When it is a link or something else, belongs to another user, or cannot be made.
pub fn private_dir(dir: &Path) -> Result<(), LinkError> {
    match std::fs::symlink_metadata(dir) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
        Err(error) => return Err(error.into()),
    }
    // Not through a link: a folder a variable names must not make another folder of the owner's private.
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.is_dir() {
        return Err(LinkError::UnsafePlace(format!(
            "{} is no plain folder",
            dir.display()
        )));
    }
    // SAFETY: getuid cannot fail.
    if meta.uid() != unsafe { libc::getuid() } {
        return Err(LinkError::UnsafePlace(format!(
            "{} is not the owner's",
            dir.display()
        )));
    }
    if meta.permissions().mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(pid: u32) -> Card {
        Card {
            name: "lohe".into(),
            socket: "/tmp/lohe.sock".into(),
            protocol: 3,
            program: "/Applications/Lohe.app/Contents/MacOS/lohe".into(),
            pid,
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("axiomata-link-card-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_card_is_written_private_read_back_and_removed_only_by_its_writer() {
        let labs = scratch("roundtrip");
        let dir = apps_dir(&labs);
        write(&dir, &card(41)).unwrap();
        assert_eq!(
            std::fs::metadata(&labs).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let file = dir.join("lohe.toml");
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(read(&dir, "lohe").unwrap(), Some(card(41)));

        // A later service took over: the earlier one's end leaves the new card.
        write(&dir, &card(42)).unwrap();
        remove(&dir, "lohe", 41).unwrap();
        assert_eq!(read(&dir, "lohe").unwrap(), Some(card(42)));
        remove(&dir, "lohe", 42).unwrap();
        assert_eq!(read(&dir, "lohe").unwrap(), None);
        std::fs::remove_dir_all(&labs).unwrap();
    }

    #[test]
    fn names_that_could_leave_the_folder_are_refused() {
        for name in ["", "../x", "a/b", "Lohe", "-x", "a.b"] {
            assert!(!valid_name(name), "{name}");
        }
        assert!(valid_name("lohe"));
        assert!(valid_name("terminal-2"));
        let dir = scratch("names");
        assert!(read(&dir, "../etc").is_err());
    }

    #[test]
    fn a_link_where_the_card_lies_is_not_read() {
        let labs = scratch("link");
        let dir = apps_dir(&labs);
        private_dir(&labs).unwrap();
        private_dir(&dir).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", dir.join("lohe.toml")).unwrap();
        assert!(read(&dir, "lohe").is_err());
        std::fs::remove_dir_all(&labs).unwrap();
    }

    #[test]
    fn a_card_naming_another_app_is_refused() {
        let labs = scratch("other");
        let dir = apps_dir(&labs);
        write(&dir, &card(1)).unwrap();
        std::fs::rename(dir.join("lohe.toml"), dir.join("hauch.toml")).unwrap();
        assert!(read(&dir, "hauch").is_err());
        std::fs::remove_dir_all(&labs).unwrap();
    }

    #[test]
    fn a_folder_open_to_others_is_closed() {
        let dir = scratch("open");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        private_dir(&dir).unwrap();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_pipe_where_the_card_lies_is_refused_without_waiting_on_it() {
        let labs = scratch("pipe");
        let dir = apps_dir(&labs);
        private_dir(&dir).unwrap();
        let pipe =
            std::ffi::CString::new(dir.join("lohe.toml").into_os_string().into_encoded_bytes())
                .unwrap();
        // SAFETY: mkfifo with a valid, NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        assert!(read(&dir, "lohe").is_err());
        std::fs::remove_dir_all(&labs).unwrap();
    }

    #[test]
    fn a_card_from_a_newer_app_with_more_fields_is_still_read() {
        let labs = scratch("newer");
        let dir = apps_dir(&labs);
        write(&dir, &card(5)).unwrap();
        let path = dir.join("lohe.toml");
        let text = std::fs::read_to_string(&path).unwrap() + "colour = \"amber\"\n";
        std::fs::write(&path, text).unwrap();
        assert_eq!(read(&dir, "lohe").unwrap(), Some(card(5)));
        std::fs::remove_dir_all(&labs).unwrap();
    }

    #[test]
    fn writing_leaves_no_temporary_file_behind() {
        let labs = scratch("temporary");
        let dir = apps_dir(&labs);
        write(&dir, &card(1)).unwrap();
        write(&dir, &card(2)).unwrap();
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["lohe.toml"]);
        std::fs::remove_dir_all(&labs).unwrap();
    }
}
