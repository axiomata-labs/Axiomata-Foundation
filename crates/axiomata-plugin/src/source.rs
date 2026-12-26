//! Where a plugin comes from (plugins.md Q1): the newest release of a GitHub repository (`owner/repo`), a direct
//! address of a release's `plugin.json` with its `plugin.wasm` beside it, or a folder on this Mac while a plugin is
//! being written. Only HTTPS, every redirect HTTPS too, every download within a size.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::manifest::{MANIFEST, WASM};
use crate::{Error, Result};

/// The most a manifest may weigh when fetched or read.
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
/// The most a component may weigh: it is translated into machine code before the user is asked, which takes time
/// and memory with its size. A plugin with `QuickJS` inside weighs 1.4 MiB.
pub(crate) const MAX_WASM_BYTES: u64 = 16 * 1024 * 1024;
/// GitHub's answer about a release, which lists every asset.
const MAX_RELEASE_BYTES: u64 = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(60);
const MAX_REDIRECTS: usize = 5;
/// No name or address of a person rides along: the same words for everyone.
const USER_AGENT: &str = concat!("axiomata-plugin/", env!("CARGO_PKG_VERSION"));
/// The GitHub account whose plugins the apps show as "Von Axiomata" (plugins.md Q4).
pub const OURS: &str = "axiomata-labs";

/// Where a plugin comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Source {
    /// The newest release of `owner/repo` on GitHub.
    GitHub {
        /// The account that owns the repository.
        owner: String,
        /// The repository's name.
        repo: String,
    },
    /// A release's `plugin.json` at an HTTPS address; `plugin.wasm` beside it.
    Address {
        /// The address of `plugin.json`: HTTPS, with no user, password, query or fragment.
        url: String,
    },
    /// A folder holding `plugin.json` and `plugin.wasm`, while a plugin is being written.
    Folder {
        /// The folder's full path, its links resolved where it exists; on Windows written `C:\…`.
        path: PathBuf,
    },
}

impl Source {
    /// Reads what the user typed: `owner/repo`, `https://github.com/owner/repo`, an HTTPS address of a
    /// `plugin.json`, or a folder (absolute, under `~`, or starting with `./` or `../`; on Windows with `\` as well as
    /// `/`, and only on a drive).
    ///
    /// # Errors
    ///
    /// [`Error::Source`] when the text is none of these. Among them: an `http://` address; an HTTPS address that does
    /// not read, has no host, carries a user, a password, a query or a fragment, or does not end in `/plugin.json`; an
    /// owner or repository name that is not 1–100 ASCII letters, digits, `-`, `_` and `.`, or starts with `.`; a folder
    /// under `~` while no home folder is known; a folder path that cannot be made absolute; on Windows a folder on
    /// another machine (`\\server\share`), which is not even asked for.
    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim();
        if let Some(rest) = text.strip_prefix("https://github.com/") {
            let mut parts = rest.trim_end_matches('/').split('/');
            if let (Some(owner), Some(repo), None) = (parts.next(), parts.next(), parts.next()) {
                return Self::github(owner, repo.trim_end_matches(".git"));
            }
        }
        if text.starts_with("https://") {
            let url = reqwest::Url::parse(text)
                .map_err(|err| Error::Source(format!("not an address: {err}")))?;
            if !url.path().ends_with(&format!("/{MANIFEST}"))
                || url.host_str().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err(Error::Source(format!(
                    "an address must lead to a release's {MANIFEST}, and only that"
                )));
            }
            return Ok(Self::Address {
                url: url.to_string(),
            });
        }
        if text.starts_with("http://") {
            return Err(Error::Source("only HTTPS addresses".into()));
        }
        if names_folder(text) {
            return Ok(Self::Folder {
                path: folder(text)?,
            });
        }
        let mut parts = text.split('/');
        if let (Some(owner), Some(repo), None) = (parts.next(), parts.next(), parts.next()) {
            return Self::github(owner, repo.trim_end_matches(".git"));
        }
        Err(Error::Source(format!(
            "{text:?} is no owner/repo, HTTPS address or folder"
        )))
    }

    fn github(owner: &str, repo: &str) -> Result<Self> {
        let fits = |part: &str| {
            (1..=100).contains(&part.len())
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                && !part.starts_with('.')
        };
        if !fits(owner) || !fits(repo) {
            return Err(Error::Source(format!(
                "{owner}/{repo} is not a GitHub repository's name"
            )));
        }
        Ok(Self::GitHub {
            owner: owner.to_owned(),
            repo: repo.to_owned(),
        })
    }

    /// Who publishes from here, as the app shows it: the GitHub account, the address's host, or "local".
    pub fn publisher(&self) -> String {
        match self {
            Self::GitHub { owner, .. } => owner.clone(),
            // The host and the first part of the path: on a shared host (github.com, a pages site) the path, not
            // the host, says whose it is.
            Self::Address { url } => reqwest::Url::parse(url)
                .ok()
                .map(|url| {
                    let first = url
                        .path_segments()
                        .and_then(|mut parts| parts.next())
                        .unwrap_or_default();
                    let host = url.host_str().unwrap_or_default();
                    if first.is_empty() || first == MANIFEST {
                        host.to_owned()
                    } else {
                        format!("{host}/{first}")
                    }
                })
                .unwrap_or_default(),
            Self::Folder { .. } => "local".to_owned(),
        }
    }

    /// Whether it is one of ours: only a GitHub repository of [`OURS`] — never what a manifest claims.
    pub fn is_ours(&self) -> bool {
        matches!(self, Self::GitHub { owner, .. } if owner.eq_ignore_ascii_case(OURS))
    }

    /// Where the user can look at it.
    pub fn shown(&self) -> String {
        match self {
            Self::GitHub { owner, repo } => format!("github.com/{owner}/{repo}"),
            Self::Address { url } => url.clone(),
            Self::Folder { path } => path.display().to_string(),
        }
    }

    /// Fetches the manifest's and the component's bytes.
    pub(crate) fn fetch(&self) -> Result<Fetched> {
        let (manifest, wasm) = self.fetch_manifest()?;
        Ok(Fetched {
            manifest,
            wasm: wasm.fetch()?,
        })
    }

    /// Fetches the manifest alone, and where its component lies: a look for an update fetches the component only for
    /// a newer version, so a daily look costs a publisher no more than a small file and the user's computer no
    /// translation.
    pub(crate) fn fetch_manifest(&self) -> Result<(Vec<u8>, Component)> {
        match self {
            Self::Folder { path } => Ok((
                read_file(&path.join(MANIFEST), MAX_MANIFEST_BYTES)?,
                Component::File(path.join(WASM)),
            )),
            Self::Address { url } => {
                let client = client()?;
                let wasm_url = format!("{}{WASM}", url.trim_end_matches(MANIFEST));
                Ok((
                    download(&client, url, MAX_MANIFEST_BYTES)?,
                    Component::Url(wasm_url),
                ))
            }
            Self::GitHub { owner, repo } => {
                let client = client()?;
                let api = format!("https://api.github.com/repos/{owner}/{repo}/releases/latest");
                let release: Release =
                    serde_json::from_slice(&download(&client, &api, MAX_RELEASE_BYTES)?)
                        .map_err(|err| fetch_failed(&api, &err.to_string()))?;
                // Only assets of this repository's releases on github.com: a repository that moved elsewhere, or an
                // answer that points away, is no release of what the user typed.
                let own =
                    format!("https://github.com/{owner}/{repo}/releases/download/").to_lowercase();
                let asset = |name: &str| {
                    release
                        .assets
                        .iter()
                        .find(|asset| asset.name == name)
                        .map(|asset| asset.browser_download_url.clone())
                        .filter(|url| url.to_lowercase().starts_with(&own))
                };
                let (Some(manifest), Some(wasm)) = (asset(MANIFEST), asset(WASM)) else {
                    return Err(Error::Source(format!(
                        "the newest release of {owner}/{repo} ({:?}) has no {MANIFEST} and {WASM} of its own",
                        release.tag_name.chars().take(64).collect::<String>()
                    )));
                };
                Ok((
                    download(&client, &manifest, MAX_MANIFEST_BYTES)?,
                    Component::Url(wasm),
                ))
            }
        }
    }
}

/// Where a release's component lies, its manifest read.
pub(crate) enum Component {
    File(PathBuf),
    Url(String),
}

impl Component {
    pub(crate) fn fetch(self) -> Result<Vec<u8>> {
        match self {
            Self::File(path) => read_file(&path, MAX_WASM_BYTES),
            Self::Url(url) => download(&client()?, &url, MAX_WASM_BYTES),
        }
    }
}

/// What a source gave.
pub(crate) struct Fetched {
    pub manifest: Vec<u8>,
    pub wasm: Vec<u8>,
}

/// The part of GitHub's answer about a release that is read.
#[derive(Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

fn client() -> Result<reqwest::blocking::Client> {
    let redirects = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            attempt.error("too many redirects")
        } else if attempt.url().scheme() != "https" {
            attempt.error("a redirect away from HTTPS")
        } else {
            attempt.follow()
        }
    });
    reqwest::blocking::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(TIMEOUT)
        .redirect(redirects)
        .https_only(true)
        .build()
        .map_err(|err| Error::Source(format!("no HTTPS client: {err}")))
}

fn download(client: &reqwest::blocking::Client, url: &str, most: u64) -> Result<Vec<u8>> {
    let response = client
        .get(url)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|err| fetch_failed(url, &err.to_string()))?;
    if response
        .content_length()
        .is_some_and(|length| length > most)
    {
        return Err(fetch_failed(url, &format!("larger than {most} bytes")));
    }
    let mut bytes = Vec::new();
    response
        .take(most + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| fetch_failed(url, &err.to_string()))?;
    if bytes.len() as u64 > most {
        return Err(fetch_failed(url, &format!("larger than {most} bytes")));
    }
    Ok(bytes)
}

fn read_file(path: &Path, most: u64) -> Result<Vec<u8>> {
    let failed = |why: String| Error::Fetch {
        what: path.display().to_string(),
        why,
    };
    // The folder was looked at when it was named; what is in it, and where it leads, can have changed since.
    #[cfg(windows)]
    let path = &on_a_drive(path).map_err(|err| failed(err.to_string()))?;
    // Only a plain file, read no further than `most`: a device reports no length (`/dev/zero`), a pipe never ends.
    if !std::fs::metadata(path).is_ok_and(|meta| meta.is_file()) {
        return Err(failed("no plain file".to_owned()));
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    // Opening a pipe swapped in meanwhile would wait for a writer.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, NONBLOCK);
    let file = options.open(path).map_err(|err| failed(err.to_string()))?;
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return Err(failed("no plain file".to_owned()));
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(file, most + 1), &mut bytes)
        .map_err(|err| failed(err.to_string()))?;
    if bytes.len() as u64 > most {
        return Err(failed(format!("larger than {most} bytes")));
    }
    Ok(bytes)
}

/// `O_NONBLOCK`, which the standard library does not name.
#[cfg(target_os = "linux")]
const NONBLOCK: i32 = 0o4000;
#[cfg(all(unix, not(target_os = "linux")))]
const NONBLOCK: i32 = 0x0004;

fn fetch_failed(what: &str, why: &str) -> Error {
    Error::Fetch {
        what: what.to_owned(),
        why: why.to_owned(),
    }
}

/// Whether `text` is written as a folder's path rather than as `owner/repo`.
fn names_folder(text: &str) -> bool {
    let starts = |starts: &[&str]| starts.iter().any(|start| text.starts_with(start));
    starts(&["/", "~/", "./", "../"])
        || cfg!(windows)
            && (starts(&[r"~\", r".\", r"..\"])
                || matches!(text.as_bytes(), [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic()))
}

/// The folder `text` names. One folder is one source however it was typed: `~/x`, `./x` and its full path alike.
fn folder(text: &str) -> Result<PathBuf> {
    let below_home = text
        .strip_prefix("~/")
        .or_else(|| cfg!(windows).then(|| text.strip_prefix(r"~\")).flatten());
    let written = match below_home {
        Some(rest) => home()?.join(rest),
        None => PathBuf::from(text),
    };
    let path =
        std::path::absolute(&written).map_err(|err| Error::Source(format!("{text}: {err}")))?;
    here(text, path)
}

/// `path` with its links resolved, where it exists.
#[cfg(unix)]
#[allow(
    clippy::unnecessary_wraps,
    reason = "on Windows not every folder is taken"
)]
fn here(_text: &str, path: PathBuf) -> Result<PathBuf> {
    Ok(std::fs::canonicalize(&path).unwrap_or(path))
}

/// `path` with its links resolved, where it exists, written `C:\…`; not a folder on another machine, which Windows
/// would log on to when it looks the path up. Nor one that only a letter of this machine stands for.
#[cfg(windows)]
fn here(text: &str, path: PathBuf) -> Result<PathBuf> {
    match on_a_drive(&path) {
        Ok(path) => Ok(path),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(path),
        Err(err) => Err(Error::Source(format!("{text}: {err}"))),
    }
}

/// `path` with its links resolved, written `C:\…`: only where it lies on a drive of this computer, and so does every
/// step on the way.
#[cfg(windows)]
fn on_a_drive(path: &Path) -> std::io::Result<PathBuf> {
    use std::path::{Component, Prefix};

    let check = |path: &Path| match path.components().next() {
        Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) =>
        {
            Ok(())
        }
        _ => Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "not on a drive of this computer",
        )),
    };
    check(path)?;
    let path = axiomata_files::resolve_here(path, path)?;
    check(&path)?;
    Ok(axiomata_files::path_for_programs(&path).into_owned())
}

fn home() -> Result<PathBuf> {
    std::env::home_dir().ok_or_else(|| Error::Source("no home folder".into()))
}

#[cfg(test)]
mod tests {
    use super::read_file;

    #[cfg(windows)]
    #[test]
    fn a_folder_on_a_drive_is_one_source_and_one_on_another_machine_none() {
        use super::Source;
        let dir = std::env::temp_dir().join(format!("axiomata-plugin-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let typed = dir.to_str().unwrap();
        let source = Source::parse(typed).unwrap();
        assert_eq!(Source::parse(&typed.replace('\\', "/")).unwrap(), source);
        let shown = source.shown();
        assert!(shown.as_bytes()[1..].starts_with(br":\"), "{shown}");
        assert_eq!(Source::parse(&shown).unwrap(), source);
        for relative in [r".\plugin", r"..\plugin", r"~\plugin", "~/plugin"] {
            assert!(Source::parse(relative).is_ok(), "{relative}");
        }
        for other in [
            r"\\server\share\plugin",
            "//server/share/plugin",
            r"~\\\server\share",
            "~///server/share",
            r"\\?\UNC\server\share",
            r"\\.\C:\plugin",
            "C:plugin",
        ] {
            assert!(Source::parse(other).is_err(), "{other}");
        }
        // Nor by a link, which is not followed there: the name cannot be a machine, and to be told so takes seconds.
        let away = dir.join("away");
        std::os::windows::fs::symlink_dir(r"\\axiomata.invalid\share", &away).unwrap();
        let started = std::time::Instant::now();
        assert!(Source::parse(away.to_str().unwrap()).is_err());
        // Nor by what is in the folder, or where the folder itself leads by now.
        let there = r"\\axiomata.invalid\share\plugin.json";
        std::os::windows::fs::symlink_file(there, dir.join("plugin.json")).unwrap();
        for path in [dir.clone(), away, r"\\axiomata.invalid\share".into()] {
            assert!(Source::Folder { path }.fetch_manifest().is_err());
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_s_file_is_read_only_when_plain_and_small_enough() {
        let dir = std::env::temp_dir().join(format!("axiomata-plugin-read-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("plugin.json");
        std::fs::write(&file, "1234").unwrap();
        assert_eq!(read_file(&file, 4).unwrap(), b"1234");
        assert!(read_file(&file, 3).is_err());
        assert!(read_file(&dir, 100).is_err(), "a folder");
        #[cfg(unix)]
        assert!(
            read_file(std::path::Path::new("/dev/zero"), 100).is_err(),
            "a device"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
