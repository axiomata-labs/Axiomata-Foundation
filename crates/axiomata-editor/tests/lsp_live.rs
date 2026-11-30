//! The language client against a real server, through the host that runs it in the app (`rust-core.md` P7):
//! rust-analyzer on a small Cargo project — the handshake, a document opened and changed, its diagnostics, a hover.
//!
//! Started by hand, as it needs the server installed and takes a while:
//! `cargo test -p axiomata-editor --test lsp_live -- --ignored --nocapture`. Without rust-analyzer it says so and
//! passes.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axiomata_editor::lsp::{
    Answer, ClientState, LspClient, LspEvent, PositionEncoding, document_uri,
};
use axiomata_editor::{
    Change, Document, EditKind, Indent, IndentKind, Millis, Pos, Range, Selection,
};
use axiomata_files::lsp::{LspHost, Started, servers};
use axiomata_files::{LinkPolicy, Root};

const PAGE: &str = "live-test";
const WAIT: Duration = Duration::from_secs(90);
const MAIN: &str = "fn main() {\n    let größe: u32 = \"text\";\n    println!(\"{größe}\");\n}\n";

/// A Cargo project in a fresh folder of its own.
fn project() -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("axiomata-lsp-live-{stamp}"));
    std::fs::create_dir_all(dir.join("src")).expect("a temporary folder");
    std::fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"live\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("a manifest");
    std::fs::write(dir.join("src/main.rs"), MAIN).expect("a source file");
    dir
}

/// Sends what the client has to send, through the host.
fn send(host: &LspHost, handle: u64, client: &mut LspClient) {
    for message in client.take_outgoing() {
        host.send(handle, PAGE, &message)
            .expect("the host passes the client's messages");
    }
}

fn now(start: Instant) -> Millis {
    Millis(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX))
}

/// Feeds the server's messages to the client until `done` says so; every event on the way, in order.
fn until(
    host: &LspHost,
    handle: u64,
    client: &mut LspClient,
    rx: &Receiver<String>,
    start: Instant,
    mut done: impl FnMut(&LspEvent) -> bool,
) -> Vec<LspEvent> {
    let deadline = Instant::now() + WAIT;
    let mut seen = Vec::new();
    while Instant::now() < deadline {
        send(host, handle, client);
        let Ok(message) = rx.recv_timeout(Duration::from_millis(200)) else {
            client.tick(now(start));
            continue;
        };
        for event in client.receive(&message, now(start)) {
            let finished = done(&event);
            seen.push(event);
            if finished {
                send(host, handle, client);
                return seen;
            }
        }
    }
    panic!("no answer from the server within {WAIT:?}; seen {seen:?}");
}

#[test]
#[ignore = "needs rust-analyzer; started by hand"]
fn talks_to_rust_analyzer_through_the_host() {
    let dir = project();
    let Some((host, handle, root_path, rx)) = start_server(&dir) else {
        return;
    };
    let start = Instant::now();
    let mut client = LspClient::new(&root_path.to_string_lossy());
    until(&host, handle, &mut client, &rx, start, |e| {
        matches!(e, LspEvent::Ready)
    });
    assert_eq!(client.state(), ClientState::Ready);
    // rust-analyzer counts in bytes when offered (P3).
    assert_eq!(client.capabilities().encoding, PositionEncoding::Utf8);

    let uri = document_uri(&root_path.to_string_lossy(), "src/main.rs");
    let mut doc = Document::new(
        MAIN,
        Indent {
            kind: IndentKind::Spaces,
            size: 4,
        },
    );
    host.opened(handle, PAGE);
    client.open(&uri, "rust", &mut doc);
    // The mismatched type: an error on line 1, on the characters of the text — rust-analyzer may publish an empty
    // list first.
    let deadline = Instant::now() + WAIT;
    loop {
        until(
            &host,
            handle,
            &mut client,
            &rx,
            start,
            |e| matches!(e, LspEvent::Diagnostics { uri: u } if *u == uri),
        );
        let set = client.diagnostics(&uri).expect("open");
        if let Some(error) = set.all().iter().find(|d| d.range.start.line == 1) {
            assert_eq!(doc.rope().check_range(error.range), Ok(()));
            eprintln!("diagnostic: {:?} {}", error.range, error.message);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no error on line 1: {:?}",
            set.all()
        );
    }

    // A change, then a hover on the renamed variable: the server answers about the changed text.
    rename_variable(&mut doc);
    client.changed(&uri, &mut doc, now(start));
    let hovering = client
        .hover(&uri, &mut doc, Pos::new(2, 17))
        .expect("a hover");
    let events = until(
        &host,
        handle,
        &mut client,
        &rx,
        start,
        |e| matches!(e, LspEvent::Answer { id, .. } | LspEvent::AnswerFailed { id, .. } if *id == hovering),
    );
    match events.last() {
        Some(LspEvent::Answer {
            answer: Answer::Hover(Some(text)),
            ..
        }) => {
            assert!(
                text.contains("weite"),
                "the hover is about the changed text: {text}"
            );
        }
        other => panic!("a hover answer, got {other:?}"),
    }

    client.close(&uri, &mut doc);
    send(&host, handle, &mut client);
    host.closed(handle, PAGE);
    host.stop(handle);
    drop(std::fs::remove_dir_all(&dir));
}

/// `größe` renamed to `weite` where it is declared and where it is printed.
fn rename_variable(doc: &mut Document) {
    let at = Pos::new(1, 8);
    for range in [
        Range::new(at, Pos::new(1, 15)),
        Range::new(Pos::new(2, 15), Pos::new(2, 22)),
    ] {
        doc.edit(
            &[Change {
                range,
                text: "weite".to_owned(),
            }],
            Selection::cursor(at),
            EditKind::Other,
            Millis(0),
        )
        .expect("an edit");
    }
}

/// rust-analyzer started by the host on `dir`: the host, the server's handle, its root and what it says — `None`
/// when it is not installed.
fn start_server(dir: &Path) -> Option<(LspHost, u64, PathBuf, Receiver<String>)> {
    let root = Root::dir(dir, LinkPolicy::Contained).expect("a root");
    let search = servers::search_path(
        std::env::var_os("PATH").as_deref(),
        std::env::home_dir().as_deref(),
    );
    let host = LspHost::new(dir.join("no-overrides.json"), search);
    let (tx, rx) = channel();
    let tx = Arc::new(Mutex::new(tx));
    let sink: axiomata_files::lsp::Sink = Arc::new(move |m| {
        if let Ok(tx) = tx.lock() {
            drop(tx.send(m));
        }
    });
    let started = host
        .start("project:live", &root, "rust", PAGE, sink)
        .expect("the host starts");
    let Started::Running {
        handle, root_path, ..
    } = started
    else {
        eprintln!("rust-analyzer is not installed — nothing to check ({started:?})");
        return None;
    };
    Some((host, handle, root_path, rx))
}
