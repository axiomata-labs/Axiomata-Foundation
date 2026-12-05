//! A view's side of a link: connect to a service's socket, say [`Hello`], then send [`Up`] and read [`Down`].

use std::marker::PhantomData;
use std::path::Path;
use std::sync::Arc;

use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

use crate::peer::{PeerCheck, identify};
use crate::server::{HANDSHAKE_WAIT, HELLO_MAX, check_socket_path};
use crate::{Down, Hello, LinkError, Protocol, Up, Welcome, frame};

/// A connection to a service, after its welcome.
pub struct Client<P: Protocol> {
    sender: Sender<P>,
    receiver: Receiver<P>,
}

/// The sending half of a [`Client`].
pub struct Sender<P: Protocol> {
    writer: OwnedWriteHalf,
    _protocol: PhantomData<fn() -> P>,
}

/// The receiving half of a [`Client`].
pub struct Receiver<P: Protocol> {
    reader: OwnedReadHalf,
    _protocol: PhantomData<fn() -> P>,
}

impl<P: Protocol> Client<P> {
    /// Connects to the socket at `path`, makes sure the service there is one `check` allows — before anything is
    /// sent: a program of the owner's own user could have put its own socket where the service's was, to hear what
    /// the views send and to show them what it likes — and asks for app `P::APP` in version `P::VERSION`.
    ///
    /// # Errors
    ///
    /// When nobody answers, the service is not one `check` allows ([`LinkError::PeerRefused`]), it refuses (another
    /// app, another version — [`LinkError::Refused`]) or does not answer in time.
    pub async fn connect(path: &Path, check: Arc<dyn PeerCheck>) -> Result<Self, LinkError> {
        check_socket_path(path)?;
        let stream = UnixStream::connect(path).await?;
        let service = identify(&stream)?;
        // SAFETY: getuid cannot fail.
        let owner = unsafe { libc::getuid() };
        let allowed = service.uid == owner
            && tokio::task::spawn_blocking(move || check.allows(&service))
                .await
                .unwrap_or(false);
        if !allowed {
            return Err(LinkError::PeerRefused);
        }
        Self::greet(stream, Some(HANDSHAKE_WAIT)).await
    }

    /// Says [`Hello`] on the app's own end of a [`crate::server::local`] pair and waits for the welcome. Nothing is
    /// checked: both ends are this process. It waits as long as the service takes to start — a cold start reads its
    /// database before it welcomes anyone — and learns of a service that could not start from the closed pair.
    ///
    /// # Errors
    ///
    /// When the service refuses or dropped the pair, or the connection breaks.
    pub async fn local(end: crate::server::LocalEnd) -> Result<Self, LinkError> {
        Self::greet(end.0, None).await
    }

    async fn greet(
        stream: UnixStream,
        wait: Option<std::time::Duration>,
    ) -> Result<Self, LinkError> {
        let (mut reader, mut writer) = stream.into_split();
        frame::write(
            &mut writer,
            &Hello {
                app: P::APP.to_owned(),
                protocol: P::VERSION,
            },
        )
        .await?;
        let read = frame::read_at_most(&mut reader, HELLO_MAX);
        let welcome: Welcome = match wait {
            Some(wait) => tokio::time::timeout(wait, read)
                .await
                .map_err(|_| LinkError::HandshakeTimeout)??,
            None => read.await?,
        }
        .ok_or(LinkError::Closed)?;
        if welcome != Welcome::Ok {
            return Err(LinkError::Refused(welcome));
        }
        Ok(Self {
            sender: Sender {
                writer,
                _protocol: PhantomData,
            },
            receiver: Receiver {
                reader,
                _protocol: PhantomData,
            },
        })
    }

    /// Sends `message`.
    ///
    /// # Errors
    ///
    /// When it cannot be encoded or the connection broke.
    pub async fn send(&mut self, message: &Up<P>) -> Result<(), LinkError> {
        self.sender.send(message).await
    }

    /// The service's next message; `None` when it closed the connection.
    ///
    /// # Errors
    ///
    /// When the connection breaks or a message cannot be read.
    pub async fn recv(&mut self) -> Result<Option<Down<P>>, LinkError> {
        self.receiver.recv().await
    }

    /// The two halves, to send and read from different tasks.
    #[must_use]
    pub fn split(self) -> (Sender<P>, Receiver<P>) {
        (self.sender, self.receiver)
    }
}

impl<P: Protocol> Sender<P> {
    /// Sends `message`.
    ///
    /// # Errors
    ///
    /// When it cannot be encoded or the connection broke.
    pub async fn send(&mut self, message: &Up<P>) -> Result<(), LinkError> {
        frame::write(&mut self.writer, message).await
    }
}

impl<P: Protocol> Receiver<P> {
    /// The service's next message; `None` when it closed the connection.
    ///
    /// # Errors
    ///
    /// When the connection breaks or a message cannot be read.
    pub async fn recv(&mut self) -> Result<Option<Down<P>>, LinkError> {
        frame::read(&mut self.reader).await
    }
}
