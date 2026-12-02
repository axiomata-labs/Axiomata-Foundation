//! Who is on the other end of a connection, and whether it is served (Axiomata-OS `docs/plans/rust-core.md` §3o F6,
//! Lohe `docs/plans/lohe.md` L2-4, L2-14).
//!
//! Whoever is served acts as the owner, so two things are always asked: the other end runs as the owner's own user
//! (the listener checks that itself, nothing can switch it off), and a [`PeerCheck`] lets it through. The check the
//! apps use is [`SignedFamily`]: signed with the owner's certificate, with the identifier of an app of the family, and
//! — where the app asks for it — lying in an expected place. The signature is read by the peer's *audit token*, not
//! its PID: a PID can belong to another process between connecting and checking, the token cannot.

use std::path::{Component, Path, PathBuf};

/// The bundle identifiers of the family's apps: a program signed with the owner's certificate but under another
/// identifier (a tool someone signed by hand) is not served.
pub const FAMILY: &[&str] = &["com.axiomataos.app", "app.lirvel", "app.hauch", "app.lohe"];

/// What is known of the other end of a connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerIdentity {
    /// Its user.
    pub uid: u32,
    /// Its process, when the system says (for messages only — never to check by).
    pub pid: Option<i32>,
    /// Its audit token, when the system says.
    pub audit_token: Option<[u8; 32]>,
}

/// Whether a peer of the owner's own user is served.
pub trait PeerCheck: Send + Sync {
    /// Whether `peer` is served.
    fn allows(&self, peer: &PeerIdentity) -> bool;
}

impl<F> PeerCheck for F
where
    F: Fn(&PeerIdentity) -> bool + Send + Sync,
{
    fn allows(&self, peer: &PeerIdentity) -> bool {
        self(peer)
    }
}

/// Serves nobody: what a service uses when it was built without the owner's certificate.
#[derive(Debug, Clone, Copy, Default)]
pub struct Nobody;

impl PeerCheck for Nobody {
    fn allows(&self, _peer: &PeerIdentity) -> bool {
        false
    }
}

/// Where a served program may lie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Places {
    /// Anywhere: a development build, whose programs lie in build folders. Only for the owner's own builds;
    /// a release serves [`Places::Only`].
    Anywhere,
    /// Exactly these programs — an installed app as its bundle (`/Applications/Lohe.app`, which is what the system
    /// reports for a bundled program), a plain program as its file. Not "anything in a folder": a folder like
    /// `/Applications` is writable to an admin's own processes, so a newly signed program could be put beside the
    /// real ones; replacing an installed app's own bundle is what macOS's app protection guards.
    Only(Vec<PathBuf>),
}

impl Places {
    /// The installed apps of the family, as their bundles, and `own` (the asking program itself, so a service built
    /// as a plain program still talks to its own tools).
    #[must_use]
    pub fn installed_family(own: Option<PathBuf>) -> Self {
        let mut programs: Vec<PathBuf> = FAMILY_BUNDLES.iter().map(PathBuf::from).collect();
        programs.extend(own);
        Self::Only(programs)
    }

    /// Whether a program at `path` may be served.
    #[must_use]
    pub fn allow(&self, path: &Path) -> bool {
        match self {
            Self::Anywhere => true,
            Self::Only(programs) => {
                let plain = path.is_absolute()
                    && path
                        .components()
                        .all(|part| !matches!(part, Component::ParentDir | Component::CurDir));
                plain && programs.iter().any(|program| program == path)
            }
        }
    }
}

/// Where the family's apps are installed (each app's `scripts/build-app.sh --install`).
pub const FAMILY_BUNDLES: &[&str] = &[
    "/Applications/Axiomata-OS.app",
    "/Applications/Lirvel.app",
    "/Applications/Hauch.app",
    "/Applications/Lohe.app",
];

/// The family's check: the owner's certificate, an identifier of [`FAMILY`] (or the ones given), and a place.
#[derive(Debug, Clone)]
pub struct SignedFamily {
    requirement: String,
    places: Places,
}

impl SignedFamily {
    /// The check for programs signed with the certificate whose SHA-1 is `leaf` (40 hex digits, as `security
    /// find-certificate -Z` prints it) under one of `identifiers`, lying in `places`. `None` when `leaf` or an
    /// identifier is malformed — they become part of a code requirement, so nothing else may get in.
    #[must_use]
    pub fn new(leaf: &str, identifiers: &[&str], places: Places) -> Option<Self> {
        let leaf_ok = leaf.len() == 40 && leaf.bytes().all(|b| b.is_ascii_hexdigit());
        let ids_ok = !identifiers.is_empty()
            && identifiers.iter().all(|id| {
                !id.is_empty()
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
            });
        if !leaf_ok || !ids_ok {
            return None;
        }
        let ids = identifiers
            .iter()
            .map(|id| format!("identifier \"{id}\""))
            .collect::<Vec<_>>()
            .join(" or ");
        Some(Self {
            requirement: format!("certificate leaf = H\"{leaf}\" and ({ids})"),
            places,
        })
    }

    /// The code requirement a peer's signature must satisfy.
    #[must_use]
    pub fn requirement(&self) -> &str {
        &self.requirement
    }
}

impl PeerCheck for SignedFamily {
    fn allows(&self, peer: &PeerIdentity) -> bool {
        let Some(token) = peer.audit_token else {
            return false;
        };
        signed_program(&token, &self.requirement).is_some_and(|path| self.places.allow(&path))
    }
}

/// The program behind `token`, if its signature satisfies `requirement`.
#[cfg(target_os = "macos")]
fn signed_program(token: &[u8; 32], requirement: &str) -> Option<PathBuf> {
    use core_foundation::base::TCFType as _;
    use core_foundation::data::CFData;
    use security_framework::os::macos::code_signing::{
        Flags, GuestAttributes, SecCode, SecRequirement,
    };

    let requirement = requirement.parse::<SecRequirement>().ok()?;
    let token = CFData::from_buffer(token);
    let mut attributes = GuestAttributes::new();
    attributes.set_audit_token(token.as_concrete_TypeRef());
    let code = SecCode::copy_guest_with_attribues(None, &attributes, Flags::NONE).ok()?;
    code.check_validity(Flags::NONE, &requirement).ok()?;
    code.path(Flags::NONE).ok()?.to_path()
}

#[cfg(not(target_os = "macos"))]
fn signed_program(_token: &[u8; 32], _requirement: &str) -> Option<PathBuf> {
    None
}

/// What the system says about the other end of `stream`.
///
/// # Errors
///
/// When the system cannot say who it is.
pub fn identify(stream: &tokio::net::UnixStream) -> std::io::Result<PeerIdentity> {
    let credentials = stream.peer_cred()?;
    Ok(PeerIdentity {
        uid: credentials.uid(),
        pid: credentials.pid(),
        audit_token: audit_token(stream),
    })
}

/// The audit token of `stream`'s other end.
#[cfg(target_os = "macos")]
fn audit_token(stream: &tokio::net::UnixStream) -> Option<[u8; 32]> {
    use std::os::fd::AsRawFd as _;

    let mut token = [0_u8; 32];
    let mut length = libc::socklen_t::try_from(token.len()).ok()?;
    // SAFETY: getsockopt on a connected socket's descriptor, writing at most `length` bytes into `token`.
    let asked = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERTOKEN,
            token.as_mut_ptr().cast(),
            &raw mut length,
        )
    };
    (asked == 0 && length as usize == token.len()).then_some(token)
}

#[cfg(not(target_os = "macos"))]
fn audit_token(_stream: &tokio::net::UnixStream) -> Option<[u8; 32]> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEAF: &str = "0123456789abcdef0123456789ABCDEF01234567";

    #[test]
    fn the_requirement_names_the_certificate_and_every_identifier() {
        let check = SignedFamily::new(LEAF, &["app.lohe", "app.lirvel"], Places::Anywhere).unwrap();
        assert_eq!(
            check.requirement(),
            format!(
                "certificate leaf = H\"{LEAF}\" and (identifier \"app.lohe\" or identifier \"app.lirvel\")"
            )
        );
    }

    #[test]
    fn nothing_but_hex_and_plain_identifiers_gets_into_the_requirement() {
        assert!(SignedFamily::new("abc", FAMILY, Places::Anywhere).is_none());
        assert!(SignedFamily::new(&LEAF.replace('0', "\""), FAMILY, Places::Anywhere).is_none());
        assert!(
            SignedFamily::new(LEAF, &["app.lohe\" or anchor apple"], Places::Anywhere).is_none()
        );
        assert!(SignedFamily::new(LEAF, &[], Places::Anywhere).is_none());
        assert!(SignedFamily::new(LEAF, &[""], Places::Anywhere).is_none());
    }

    #[test]
    fn a_peer_without_an_audit_token_is_never_served() {
        let check = SignedFamily::new(LEAF, FAMILY, Places::Anywhere).unwrap();
        assert!(!check.allows(&PeerIdentity {
            uid: 501,
            pid: Some(1),
            audit_token: None
        }));
    }

    #[test]
    fn places_hold_exactly_their_programs_and_nothing_beside_them() {
        let places = Places::installed_family(Some("/Users/o/Lohe/target/release/lohe".into()));
        assert!(places.allow(Path::new("/Applications/Lohe.app")));
        assert!(places.allow(Path::new("/Applications/Axiomata-OS.app")));
        assert!(places.allow(Path::new("/Users/o/Lohe/target/release/lohe")));
        assert!(
            !places.allow(Path::new("/Applications/Evil.app")),
            "a new app beside the family is not one of it"
        );
        assert!(!places.allow(Path::new("/Applications/Lohe.app/Contents/MacOS/evil")));
        assert!(!places.allow(Path::new("/Applications/../Applications/Lohe.app")));
        assert!(!places.allow(Path::new("/Users/o/Lohe/target/release/lohe2")));
        assert!(!places.allow(Path::new("Applications/Lohe.app")));
        assert!(Places::Anywhere.allow(Path::new("/tmp/x")));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn the_test_program_itself_is_not_signed_by_the_family() {
        // A test binary is signed ad hoc at most: the family's check must refuse it, whatever certificate is named.
        let (a, _b) = tokio::net::UnixStream::pair().unwrap();
        let peer = identify(&a).unwrap();
        // SAFETY: getuid cannot fail.
        assert_eq!(peer.uid, unsafe { libc::getuid() });
        assert!(peer.audit_token.is_some());
        let check = SignedFamily::new(LEAF, FAMILY, Places::Anywhere).unwrap();
        assert!(!check.allows(&peer));
    }
}
