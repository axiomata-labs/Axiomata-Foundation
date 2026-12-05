//! A service's socket (Lohe `docs/plans/lohe.md` L2-3, L2-4, L2-6).
//!
//! [`Listener::bind`] makes the socket in a folder of the owner's alone; a socket an ended service left behind is
//! replaced, one another service still answers on is left alone. The caller must make sure it is the only service of
//! its app while it binds (Lohe holds a lock file): two starting at once could each take the other's socket for one
//! left behind. [`Listener::accept`] takes the next connection of the owner's own user — at most [`MAX_PEERS`] at a
//! time; [`Arriving::welcome`] then checks the peer's signature (on a blocking thread: it reads the peer's files) and
//! answers the handshake. Spawn `welcome` on a task of its own: a silent peer holds it for [`HANDSHAKE_WAIT`].
//!
//! A welcomed [`Peer`] reads the view's messages, while a task of its own writes what its [`Outbox`] holds; a write
//! that does not finish within [`WRITE_WAIT`] (the view stopped reading) ends the connection.

use std::marker::PhantomData;
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::AsyncWriteExt as _;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::card::private_dir;
use crate::outbox::{BYTE_BUDGET, Outbox, STREAM_LIMIT};
use crate::peer::{PeerCheck, PeerIdentity, identify};
use crate::{Hello, LinkError, Protocol, Up, Welcome, frame};

/// How long a peer has to say [`Hello`].
pub const HANDSHAKE_WAIT: Duration = Duration::from_secs(5);
/// How long one write to a peer may take before the peer is given up.
pub const WRITE_WAIT: Duration = Duration::from_secs(10);
/// The connections served at once, handshakes included: a program that connects in a loop cannot crowd out the
/// owner's views for longer than its connections stay open.
pub const MAX_PEERS: usize = 32;
/// The longest [`Hello`] read: it is a name and a number.
pub const HELLO_MAX: usize = 4096;
/// The longest socket path macOS takes (`sun_path` holds 104 bytes with its closing zero).
pub const MAX_SOCKET_PATH: usize = 103;
/// How long to wait after a failed accept (out of file descriptors, say) before the next.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

/// A service's socket while it serves; the socket goes when it is dropped, if it is still this one.
pub struct Listener<P: Protocol> {
    socket: UnixListener,
    path: PathBuf,
    /// The socket file's device and inode, so a drop never removes a socket another service bound since.
    file: (u64, u64),
    check: Arc<dyn PeerCheck>,
    permits: Arc<Semaphore>,
    _protocol: PhantomData<fn() -> P>,
}

/// Refuses a socket path the system would cut short.
///
/// # Errors
///
/// When `path` is longer than [`MAX_SOCKET_PATH`].
pub fn check_socket_path(path: &Path) -> Result<(), LinkError> {
    let length = path.as_os_str().len();
    if length > MAX_SOCKET_PATH {
        return Err(LinkError::UnsafePlace(format!(
            "the socket path {} has {length} bytes, more than the {MAX_SOCKET_PATH} the system takes",
            path.display()
        )));
    }
    Ok(())
}

/// The app's own end of a connection inside the service's process ([`local`]); [`crate::client::Client::local`] greets
/// over it.
pub struct LocalEnd(pub(crate) UnixStream);

/// A connection within one process, for an app whose window and service run together (Lohe L-4, L-5): the window
/// speaks the same messages as any view, over a connected socket pair that never touches the file system. The
/// service's end arrives as any connection does and is served by the same code; its check lets it through, since
/// nothing crossed a process boundary. It does not count against [`MAX_PEERS`].
///
/// # Errors
///
/// When the system has no socket pair to give (out of file descriptors).
pub fn local<P: Protocol>() -> Result<(Arriving<P>, LocalEnd), LinkError> {
    let (service, app) = UnixStream::pair()?;
    let identity = identify(&service)?;
    let own: Arc<dyn PeerCheck> = Arc::new(|_: &PeerIdentity| true);
    let permit = Arc::new(Semaphore::new(1))
        .try_acquire_owned()
        .map_err(|_| LinkError::Closed)?;
    Ok((
        Arriving {
            stream: service,
            identity,
            check: own,
            permit,
            _protocol: PhantomData,
        },
        LocalEnd(app),
    ))
}

impl<P: Protocol> Listener<P> {
    /// Binds the socket at `path`. Its folder is made or kept for the owner alone.
    ///
    /// # Errors
    ///
    /// When the path is too long or its folder unsafe, something other than a socket lies at `path`, another service
    /// answers there, or binding fails.
    pub async fn bind(path: &Path, check: Arc<dyn PeerCheck>) -> Result<Self, LinkError> {
        check_socket_path(path)?;
        let folder = path
            .parent()
            .ok_or_else(|| LinkError::UnsafePlace("the socket has no folder".into()))?;
        private_dir(folder)?;
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            if !meta.file_type().is_socket() {
                return Err(LinkError::UnsafePlace(format!(
                    "something else lies at {}",
                    path.display()
                )));
            }
            if UnixStream::connect(path).await.is_ok() {
                return Err(LinkError::AlreadyServing(path.to_path_buf()));
            }
            std::fs::remove_file(path)?;
        }
        let socket = UnixListener::bind(path)?;
        // The folder already keeps everyone else out; the socket's own mode says the same for itself.
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        let meta = std::fs::symlink_metadata(path)?;
        Ok(Self {
            socket,
            path: path.to_path_buf(),
            file: (meta.dev(), meta.ino()),
            check,
            permits: Arc::new(Semaphore::new(MAX_PEERS)),
            _protocol: PhantomData,
        })
    }

    /// The socket's path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Waits until a connection may be served and for the next one, of the owner's own user.
    ///
    /// # Errors
    ///
    /// [`LinkError::PeerRefused`] for another user's connection (closed at once); an I/O error when accepting fails,
    /// after a short pause, so a loop that goes on does not spin. Either way the listener goes on serving.
    pub async fn accept(&self) -> Result<Arriving<P>, LinkError> {
        let permit = Arc::clone(&self.permits)
            .acquire_owned()
            .await
            .map_err(|_| LinkError::Closed)?;
        let stream = match self.socket.accept().await {
            Ok((stream, _)) => stream,
            Err(error) => {
                tokio::time::sleep(ACCEPT_BACKOFF).await;
                return Err(error.into());
            }
        };
        let identity = identify(&stream)?;
        // SAFETY: getuid cannot fail.
        if identity.uid != unsafe { libc::getuid() } {
            return Err(LinkError::PeerRefused);
        }
        Ok(Arriving {
            stream,
            identity,
            check: Arc::clone(&self.check),
            permit,
            _protocol: PhantomData,
        })
    }
}

impl<P: Protocol> Drop for Listener<P> {
    fn drop(&mut self) {
        if std::fs::symlink_metadata(&self.path)
            .is_ok_and(|meta| (meta.dev(), meta.ino()) == self.file)
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// A connection of the owner's own user, not yet checked or welcomed.
pub struct Arriving<P: Protocol> {
    stream: UnixStream,
    identity: PeerIdentity,
    check: Arc<dyn PeerCheck>,
    permit: OwnedSemaphorePermit,
    _protocol: PhantomData<fn() -> P>,
}

impl<P: Protocol> Arriving<P> {
    /// Who connected.
    #[must_use]
    pub fn identity(&self) -> &PeerIdentity {
        &self.identity
    }

    /// Checks the peer and answers its [`Hello`]: served when the check allows it and it wants this app in this
    /// version, refused (and told why, if it got as far as the handshake) else.
    ///
    /// # Errors
    ///
    /// [`LinkError::PeerRefused`] when the check does not allow the peer; else when it says nothing in time, says
    /// something else, wants another app or version, or the connection breaks.
    pub async fn welcome(self) -> Result<Peer<P>, LinkError> {
        let Self {
            stream,
            identity,
            check,
            permit,
            ..
        } = self;
        let asked = identity.clone();
        let allowed = tokio::task::spawn_blocking(move || check.allows(&asked))
            .await
            .unwrap_or(false);
        if !allowed {
            return Err(LinkError::PeerRefused);
        }
        let (mut reader, mut writer) = stream.into_split();
        let hello: Hello =
            tokio::time::timeout(HANDSHAKE_WAIT, frame::read_at_most(&mut reader, HELLO_MAX))
                .await
                .map_err(|_| LinkError::HandshakeTimeout)??
                .ok_or(LinkError::Closed)?;
        let welcome = if hello.app != P::APP {
            Welcome::WrongApp {
                app: P::APP.to_owned(),
            }
        } else if hello.protocol != P::VERSION {
            Welcome::Version {
                protocol: P::VERSION,
            }
        } else {
            Welcome::Ok
        };
        tokio::time::timeout(WRITE_WAIT, frame::write(&mut writer, &welcome))
            .await
            .map_err(|_| LinkError::Closed)??;
        if welcome != Welcome::Ok {
            return Err(LinkError::Refused(welcome));
        }
        let outbox = Outbox::new(STREAM_LIMIT, BYTE_BUDGET);
        tokio::spawn(write_all(outbox.clone(), writer, permit));
        Ok(Peer {
            reader,
            outbox,
            identity,
        })
    }
}

/// Writes what `outbox` holds until it is closed, given up or a write fails or stalls; then the connection ends
/// (the outbox is closed so nothing more piles up) and its place among the [`MAX_PEERS`] is free.
async fn write_all<P: Protocol>(
    outbox: Outbox<P>,
    mut writer: OwnedWriteHalf,
    permit: OwnedSemaphorePermit,
) {
    while let Some(bytes) = outbox.next().await {
        let written = tokio::time::timeout(WRITE_WAIT, async {
            writer.write_all(&bytes).await?;
            writer.flush().await
        })
        .await;
        if !matches!(written, Ok(Ok(()))) {
            break;
        }
    }
    outbox.close();
    let _ = writer.shutdown().await;
    drop(permit);
}

/// A served view: what it sends is read here, what goes to it is put into its [`Outbox`].
pub struct Peer<P: Protocol> {
    reader: OwnedReadHalf,
    outbox: Outbox<P>,
    identity: PeerIdentity,
}

impl<P: Protocol> Peer<P> {
    /// Who it is.
    #[must_use]
    pub fn identity(&self) -> &PeerIdentity {
        &self.identity
    }

    /// Where its replies, states and pieces go.
    #[must_use]
    pub fn outbox(&self) -> Outbox<P> {
        self.outbox.clone()
    }

    /// Its next message; `None` when it closed the connection or the connection was given up. Not cancellation-safe
    /// ([`frame`]): await it to its end, never in a `select!` with other branches.
    ///
    /// # Errors
    ///
    /// When the connection breaks or a message cannot be read — the peer is then done with.
    pub async fn recv(&mut self) -> Result<Option<Up<P>>, LinkError> {
        if self.outbox.given_up() {
            return Ok(None);
        }
        frame::read(&mut self.reader).await
    }
}

impl<P: Protocol> Drop for Peer<P> {
    fn drop(&mut self) {
        // What still waits is written (within the write wait), then the writing task ends.
        self.outbox.close();
    }
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsRawFd as _;

    use super::*;

    struct Plain;
    impl Protocol for Plain {
        const APP: &'static str = "plain";
        const VERSION: u32 = 1;
        type Command = String;
        type Reply = String;
        type Topic = u32;
        type State = String;
        type Chunk = Vec<u8>;
    }

    #[tokio::test]
    async fn both_ends_of_a_local_pair_are_closed_when_a_program_starts() {
        let (arriving, end) = local::<Plain>().unwrap();
        for fd in [arriving.stream.as_raw_fd(), end.0.as_raw_fd()] {
            // SAFETY: F_GETFD only reads the flags of a descriptor this test holds open.
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
            assert!(
                flags & libc::FD_CLOEXEC != 0,
                "a started program would inherit it"
            );
        }
    }
}
