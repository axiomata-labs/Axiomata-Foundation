//! How the Axiomata apps find and talk to each other's service on the same Mac (Lohe `docs/plans/lohe.md` §3b).
//!
//! Every app is a service and views: the service owns what runs and the data, a view only draws and talks to a
//! service. This crate is the talking, for any app:
//!
//! - [`card`]: an app's visiting card in `~/.axiomata-labs/apps/` — name, socket, protocol version, program, PID.
//! - [`server::Listener`]: the socket, `0600` in a folder of the owner's alone, serving only the owner's own user and
//!   only programs a [`peer::PeerCheck`] lets through ([`peer::SignedFamily`]: the owner's certificate, an app of the
//!   family, a place on disk).
//! - [`frame`]: every message a length and its CBOR bytes.
//! - The handshake ([`Hello`], [`Welcome`]): the app's name and its protocol version, which must match exactly.
//! - [`Up`] and [`Down`]: a connection carries numbered calls and their replies, subscriptions to a topic's whole
//!   state by revision, and numbered streams; [`outbox::Outbox`] keeps a slow reader from piling up — only a topic's
//!   newest state waits, and a stream that overflows is cut and told to start again ([`Down::Resync`]).
//!
//! What the calls, states and streams *are* is the app's: it names them in a [`Protocol`]. A crate that only names
//! them (an app's message crate) takes this one without its default feature `io`: the shapes, no socket and no
//! async runtime.

#[cfg(feature = "io")]
pub mod card;
#[cfg(feature = "io")]
pub mod client;
#[cfg(feature = "io")]
pub mod frame;
#[cfg(feature = "io")]
pub mod outbox;
#[cfg(feature = "io")]
pub mod peer;
#[cfg(feature = "io")]
pub mod server;

use std::fmt::Debug;
use std::hash::Hash;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// An app's messages on its link: what it is called, which version of its messages it speaks, and their types.
///
/// A reader built from other types than the writer's may misread or fail on a message that still decodes. So the
/// version must change with every change to any of the types, and both ends must speak the same one
/// ([`Welcome::Version`]).
pub trait Protocol: Send + Sync + 'static {
    /// The app's name, as on its visiting card (`lohe`).
    const APP: &'static str;
    /// The version of these messages; a peer speaking another is refused at the handshake.
    const VERSION: u32;
    /// What a view asks the service to do or to tell.
    type Command: Serialize + DeserializeOwned + Send + 'static;
    /// The service's answer to one command.
    type Reply: Serialize + DeserializeOwned + Send + 'static;
    /// What a view may subscribe to: a state (a board, the waiting agents) or a stream (a terminal's output).
    type Topic: Serialize + DeserializeOwned + Clone + Eq + Hash + Debug + Send + Sync + 'static;
    /// A topic's whole state.
    type State: Serialize + DeserializeOwned + Send + 'static;
    /// One piece of a stream.
    type Chunk: Serialize + DeserializeOwned + Send + 'static;
}

/// What a view sends its service.
#[derive(Serialize, Deserialize)]
#[serde(bound = "")]
pub enum Up<P: Protocol> {
    /// Do or tell `command`; the reply carries the same `id`.
    Call {
        /// Chosen by the caller, echoed in the reply.
        id: u64,
        /// What to do.
        command: P::Command,
    },
    /// Send `topic`'s state now and whenever it changes, or its stream from now on.
    Subscribe {
        /// What to follow.
        topic: P::Topic,
    },
    /// Stop sending `topic`.
    Unsubscribe {
        /// What to stop following.
        topic: P::Topic,
    },
}

/// What a service sends a view.
#[derive(Serialize, Deserialize)]
#[serde(bound = "")]
pub enum Down<P: Protocol> {
    /// The answer to the call numbered `id`.
    Reply {
        /// The call's number.
        id: u64,
        /// Its answer.
        reply: P::Reply,
    },
    /// `topic`'s whole state at `revision`; a later one always has a higher revision.
    State {
        /// Whose state.
        topic: P::Topic,
        /// Its revision, rising.
        revision: u64,
        /// The whole state.
        state: P::State,
    },
    /// Piece `seq` of `topic`'s stream.
    Chunk {
        /// Whose stream.
        topic: P::Topic,
        /// Its number, rising by one.
        seq: u64,
        /// The piece.
        chunk: P::Chunk,
    },
    /// Pieces of `topic`'s stream were dropped because the reader fell behind: fetch the whole state again (it says
    /// up to which piece it reaches) and go on with the pieces after it; pieces that follow this message may already
    /// be in that state.
    Resync {
        /// Whose stream.
        topic: P::Topic,
    },
}

/// A view's first message: which app it wants and which version of its messages it speaks. Fixed for every app and
/// version, so a refusal can always be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    /// The app the view wants to talk to.
    pub app: String,
    /// The version of the app's messages the view speaks.
    pub protocol: u32,
}

/// The service's answer to [`Hello`]. Fixed for every app and version, like it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Welcome {
    /// Served: from now on [`Up`] and [`Down`].
    Ok,
    /// This socket serves another app, named here.
    WrongApp {
        /// The app this socket serves.
        app: String,
    },
    /// The service speaks another version of the app's messages: one of the two must be updated.
    Version {
        /// The version the service speaks.
        protocol: u32,
    },
}

/// What can go wrong on a link.
#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    /// Reading or writing the socket or a file failed.
    #[error("link i/o: {0}")]
    Io(#[from] std::io::Error),
    /// A message could not be encoded or decoded.
    #[error("link message: {0}")]
    Message(String),
    /// A frame announced more bytes than a frame may have.
    #[error("a frame of {0} bytes is over the limit")]
    FrameTooLarge(usize),
    /// The other end closed the connection.
    #[error("the other end closed the link")]
    Closed,
    /// The other end did not finish the handshake in time.
    #[error("the handshake took too long")]
    HandshakeTimeout,
    /// The service refused the handshake.
    #[error("refused: {0:?}")]
    Refused(Welcome),
    /// Another service answers on the socket already.
    #[error("another service answers on {0} already")]
    AlreadyServing(std::path::PathBuf),
    /// The socket's place is unsafe or taken by something else.
    #[error("unsafe socket place: {0}")]
    UnsafePlace(String),
    /// The other end is not served: another user, or a program the peer check does not let through.
    #[error("peer not served")]
    PeerRefused,
    /// A visiting card could not be read or written.
    #[error("visiting card: {0}")]
    Card(String),
}
