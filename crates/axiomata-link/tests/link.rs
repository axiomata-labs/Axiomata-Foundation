//! The link over a real socket: binding, who is served, the handshake, calls, states by revision and streams.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axiomata_link::client::Client;
use axiomata_link::frame::MAX_FRAME;
use axiomata_link::outbox::STREAM_LIMIT;
use axiomata_link::peer::{Nobody, PeerCheck, PeerIdentity};
use axiomata_link::server::Listener;
use axiomata_link::{Down, LinkError, Protocol, Up, Welcome};

struct Board;
impl Protocol for Board {
    const APP: &'static str = "board";
    const VERSION: u32 = 3;
    type Command = String;
    type Reply = String;
    type Topic = u32;
    type State = String;
    type Chunk = Vec<u8>;
}

/// The same app, a newer version of its messages.
struct BoardNext;
impl Protocol for BoardNext {
    const APP: &'static str = "board";
    const VERSION: u32 = 4;
    type Command = String;
    type Reply = String;
    type Topic = u32;
    type State = String;
    type Chunk = Vec<u8>;
}

/// Another app.
struct Voice;
impl Protocol for Voice {
    const APP: &'static str = "voice";
    const VERSION: u32 = 3;
    type Command = String;
    type Reply = String;
    type Topic = u32;
    type State = String;
    type Chunk = Vec<u8>;
}

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A fresh folder for a socket; short, because a socket path may have at most 103 bytes on macOS.
fn scratch() -> PathBuf {
    let dir = PathBuf::from(format!(
        "/tmp/axl-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn everyone() -> Arc<dyn PeerCheck> {
    Arc::new(|_: &PeerIdentity| true)
}

async fn connect<P: Protocol>(path: &Path) -> Result<Client<P>, LinkError> {
    Client::<P>::connect(path, everyone()).await
}

/// Serves `listener`: a call is answered with its command reversed; a subscription gets its state at revision 1 —
/// topic 9 also three pieces of a stream, topic 10 more pieces than may wait, topic 11 a state too large to send.
fn serve(listener: Listener<Board>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let Ok(arriving) = listener.accept().await else {
                continue;
            };
            // A silent peer must not hold the next ones: each is welcomed on its own task.
            tokio::spawn(async move {
                let Ok(mut peer) = arriving.welcome().await else {
                    return;
                };
                let outbox = peer.outbox();
                while let Ok(Some(message)) = peer.recv().await {
                    match message {
                        Up::Call { id, command } => {
                            outbox.reply(id, command.chars().rev().collect());
                        }
                        Up::Subscribe { topic: 10 } => {
                            for seq in 0..u64::try_from(STREAM_LIMIT + 10).unwrap() {
                                outbox.chunk(10, seq, vec![1]);
                            }
                        }
                        Up::Subscribe { topic: 11 } => {
                            outbox.state(11, 1, "x".repeat(MAX_FRAME + 1));
                        }
                        Up::Subscribe { topic } => {
                            outbox.state(topic, 1, format!("state of {topic}"));
                            if topic == 9 {
                                for seq in 0..3 {
                                    outbox.chunk(topic, seq, vec![u8::try_from(seq).unwrap()]);
                                }
                            }
                        }
                        Up::Unsubscribe { topic } => outbox.forget(&topic),
                    }
                }
            });
        }
    })
}

#[tokio::test]
async fn a_view_calls_subscribes_and_reads_a_stream() {
    let dir = scratch();
    let path = dir.join("s.sock");
    let listener = Listener::<Board>::bind(&path, everyone()).await.unwrap();
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let server = serve(listener);

    let mut client = connect::<Board>(&path).await.unwrap();
    client
        .send(&Up::Call {
            id: 7,
            command: "lohe".into(),
        })
        .await
        .unwrap();
    match client.recv().await.unwrap().unwrap() {
        Down::Reply { id, reply } => assert_eq!((id, reply.as_str()), (7, "ehol")),
        _ => panic!("expected the reply"),
    }

    client.send(&Up::Subscribe { topic: 9 }).await.unwrap();
    let mut seen = Vec::new();
    while seen.len() < 4 {
        match client.recv().await.unwrap().unwrap() {
            Down::State {
                topic,
                revision,
                state,
            } => seen.push(format!("{topic}@{revision} {state}")),
            Down::Chunk { topic, seq, chunk } => seen.push(format!("{topic}#{seq} {chunk:?}")),
            _ => panic!("unexpected message"),
        }
    }
    assert_eq!(seen, ["9#0 [0]", "9#1 [1]", "9#2 [2]", "9@1 state of 9"]);
    server.abort();
    let _ = server.await;
    assert!(!path.exists(), "the socket goes with its listener");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_stream_the_reader_cannot_keep_up_with_is_told_to_resync() {
    let dir = scratch();
    let path = dir.join("s.sock");
    let server = serve(Listener::<Board>::bind(&path, everyone()).await.unwrap());
    let mut client = connect::<Board>(&path).await.unwrap();
    client.send(&Up::Subscribe { topic: 10 }).await.unwrap();
    // All pieces were put in before the writer ran once: the first ones were cut for a resync.
    assert!(matches!(
        client.recv().await.unwrap().unwrap(),
        Down::Resync { topic: 10 }
    ));
    match client.recv().await.unwrap().unwrap() {
        Down::Chunk { seq, .. } => assert!(seq > 0, "the pieces after the cut follow"),
        _ => panic!("expected a piece after the resync"),
    }
    server.abort();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_state_too_large_to_send_ends_the_connection() {
    let dir = scratch();
    let path = dir.join("s.sock");
    let server = serve(Listener::<Board>::bind(&path, everyone()).await.unwrap());
    let mut client = connect::<Board>(&path).await.unwrap();
    client.send(&Up::Subscribe { topic: 11 }).await.unwrap();
    assert!(
        matches!(client.recv().await, Ok(None) | Err(_)),
        "nothing comes, the connection ends"
    );
    server.abort();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn another_version_or_app_is_refused_and_told_why() {
    let dir = scratch();
    let path = dir.join("s.sock");
    let server = serve(Listener::<Board>::bind(&path, everyone()).await.unwrap());

    match connect::<BoardNext>(&path).await {
        Err(LinkError::Refused(Welcome::Version { protocol })) => assert_eq!(protocol, 3),
        other => panic!("expected a version refusal, got {:?}", other.err()),
    }
    match connect::<Voice>(&path).await {
        Err(LinkError::Refused(Welcome::WrongApp { app })) => assert_eq!(app, "board"),
        other => panic!("expected a wrong-app refusal, got {:?}", other.err()),
    }
    // The service goes on serving after refusals.
    assert!(connect::<Board>(&path).await.is_ok());
    server.abort();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_peer_the_check_does_not_allow_is_never_welcomed() {
    let dir = scratch();
    let path = dir.join("s.sock");
    let listener = Listener::<Board>::bind(&path, Arc::new(Nobody))
        .await
        .unwrap();
    let accepting =
        tokio::spawn(async move { listener.accept().await.unwrap().welcome().await.map(|_| ()) });
    let connected = connect::<Board>(&path).await;
    assert!(connected.is_err(), "a refused peer gets no welcome");
    assert!(matches!(
        accepting.await.unwrap(),
        Err(LinkError::PeerRefused)
    ));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_view_does_not_talk_to_a_service_its_check_does_not_allow() {
    let dir = scratch();
    let path = dir.join("s.sock");
    let server = serve(Listener::<Board>::bind(&path, everyone()).await.unwrap());
    // A program that put its socket where the service's was is refused before anything is sent to it.
    assert!(matches!(
        Client::<Board>::connect(&path, Arc::new(Nobody)).await,
        Err(LinkError::PeerRefused)
    ));
    server.abort();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_second_service_is_refused_a_left_socket_replaced_and_a_foreign_file_kept() {
    let dir = scratch();
    let path = dir.join("s.sock");
    let first = Listener::<Board>::bind(&path, everyone()).await.unwrap();
    assert!(matches!(
        Listener::<Board>::bind(&path, everyone()).await,
        Err(LinkError::AlreadyServing(_))
    ));

    // A socket nobody answers on any more (its service crashed) is replaced.
    let left = std::os::unix::net::UnixListener::bind(dir.join("left.sock")).unwrap();
    drop(left);
    assert!(
        Listener::<Board>::bind(&dir.join("left.sock"), everyone())
            .await
            .is_ok()
    );

    std::fs::write(dir.join("file.sock"), "not a socket").unwrap();
    assert!(matches!(
        Listener::<Board>::bind(&dir.join("file.sock"), everyone()).await,
        Err(LinkError::UnsafePlace(_))
    ));
    assert_eq!(
        std::fs::read_to_string(dir.join("file.sock")).unwrap(),
        "not a socket"
    );
    drop(first);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn an_ending_service_leaves_a_socket_bound_since_alone() {
    let dir = scratch();
    let path = dir.join("s.sock");
    let old = Listener::<Board>::bind(&path, everyone()).await.unwrap();
    // Something replaced the socket file while the old service still ran.
    std::fs::remove_file(&path).unwrap();
    let new = Listener::<Board>::bind(&path, everyone()).await.unwrap();
    drop(old);
    assert!(
        path.exists(),
        "the old service's end does not take the new socket"
    );
    drop(new);
    assert!(!path.exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_silent_peer_is_let_go_after_the_handshake_wait() {
    let dir = scratch();
    let path = dir.join("s.sock");
    let listener = Listener::<Board>::bind(&path, everyone()).await.unwrap();
    let _silent = tokio::net::UnixStream::connect(&path).await.unwrap();
    let arriving = listener.accept().await.unwrap();
    tokio::time::pause();
    assert!(matches!(
        arriving.welcome().await,
        Err(LinkError::HandshakeTimeout)
    ));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_socket_folder_that_is_a_link_or_a_path_too_long_is_refused() {
    let dir = scratch();
    std::fs::create_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink("/tmp", dir.join("via")).unwrap();
    assert!(matches!(
        Listener::<Board>::bind(&dir.join("via").join("s.sock"), everyone()).await,
        Err(LinkError::UnsafePlace(_))
    ));
    let long = dir.join("x".repeat(120)).join("s.sock");
    assert!(matches!(
        Listener::<Board>::bind(&long, everyone()).await,
        Err(LinkError::UnsafePlace(_))
    ));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_window_in_the_services_own_process_talks_over_a_local_pair() {
    let (arriving, end) = axiomata_link::server::local::<Board>().unwrap();
    assert_eq!(
        arriving.identity().pid,
        i32::try_from(std::process::id()).ok(),
        "both ends are this process"
    );
    let service = tokio::spawn(async move {
        let mut peer = arriving.welcome().await.unwrap();
        let outbox = peer.outbox();
        while let Ok(Some(message)) = peer.recv().await {
            if let Up::Call { id, command } = message {
                outbox.reply(id, command.to_uppercase());
            }
        }
    });
    let mut client = Client::<Board>::local(end).await.unwrap();
    client
        .send(&Up::Call {
            id: 1,
            command: "lohe".into(),
        })
        .await
        .unwrap();
    match client.recv().await.unwrap().unwrap() {
        Down::Reply { id, reply } => assert_eq!((id, reply.as_str()), (1, "LOHE")),
        _ => panic!("expected the reply"),
    }
    drop(client);
    service.await.unwrap();
}

#[tokio::test]
async fn a_local_pair_of_another_version_is_refused_too() {
    let (arriving, end) = axiomata_link::server::local::<Board>().unwrap();
    let service = tokio::spawn(async move { arriving.welcome().await.err() });
    match Client::<BoardNext>::local(end).await {
        Err(LinkError::Refused(Welcome::Version { protocol })) => assert_eq!(protocol, 3),
        other => panic!("expected a version refusal, got {:?}", other.err()),
    }
    assert!(service.await.unwrap().is_some());
}

#[tokio::test]
async fn a_local_pair_waits_for_a_slow_service_and_learns_of_one_that_never_came() {
    // Slower than the handshake wait of a socket: the own service reads its database first.
    let (arriving, end) = axiomata_link::server::local::<Board>().unwrap();
    let service = tokio::spawn(async move {
        tokio::time::sleep(
            axiomata_link::server::HANDSHAKE_WAIT + std::time::Duration::from_millis(500),
        )
        .await;
        let mut peer = arriving.welcome().await.unwrap();
        let _ = peer.recv().await;
    });
    let client = Client::<Board>::local(end).await;
    assert!(client.is_ok(), "the window waits for its own service");
    drop(client);
    service.await.unwrap();

    // A service that drops its end without a welcome: the window learns so at once.
    let (arriving, end) = axiomata_link::server::local::<Board>().unwrap();
    drop(arriving);
    // Closed, or a broken pipe if the hello finds the other end gone already.
    assert!(Client::<Board>::local(end).await.is_err());
}
