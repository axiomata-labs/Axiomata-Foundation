//! Language servers for the editor (ED6, L1–L4).
//!
//! This side does what the webview must not: it decides which program runs
//! ([`servers`], L2), starts it in the root's folder, frames what goes in and
//! out ([`framing`]), and stops it again. The protocol itself — initialize,
//! document sync, requests — is the editor engine's (`src/editor/lsp/`, L1);
//! messages pass through here whole, as JSON text.
//!
//! One server runs per (root, server id), started by the first file of its
//! language in that root. The embedder counts the documents open on it
//! ([`LspHost::opened`], [`LspHost::closed`]); ten minutes without any, it is
//! shut down (L4). A single-file root (a dialog grant) gets none.
//!
//! **What the page may send is limited here, not in the page** (security review
//! of ED6.1): only the methods the editor's client speaks ([`ALLOWED_METHODS`])
//! and answers to the server's own requests pass, so a compromised webview
//! cannot send a server `workspace/executeCommand` and the like. The one
//! exception is a code action's command (ED6.7, L18): it passes only as an echo
//! of a command the server itself offered in its answer to the latest
//! `textDocument/codeAction` — read here, like the location answers — and each
//! offer only once. A `codeAction/resolve` answer offers nothing: the page
//! chooses what is resolved, and a server that echoes it back would otherwise
//! "offer" whatever the page made up (ED6.7 security review).
//!
//! Settings and folders are limited too, since a server's settings can name a
//! command to run (a build or check command) and a workspace folder makes it
//! build what lies there: the page's `initialize` names no workspace folder but
//! the root and carries no `initializationOptions`, and an answer of the page's
//! must answer a request the server made — to `workspace/configuration` with no
//! settings (nothing but `null`s), to `workspace/workspaceFolders` with the root
//! alone. The editor's clients send exactly that. A message, an `initialize`'s
//! parameters, a folder and a command may have only the keys the protocol names,
//! spelled exactly, and what goes to the server is the message as checked,
//! written anew: a server whose JSON reader takes the first of two equal keys,
//! or matches keys in any case, reads nothing that was not checked.
//!
//! The documents a request names are the root's, since a server reads what it
//! is pointed at and its hover, completion or diagnostics bring it back to the
//! page: a request's `textDocument` must be a file the file guard gives out
//! ([`Root::resolve`], its links included; one not saved yet in a folder of the
//! root counts, and a `didClose` of one that is gone goes by its path alone),
//! named by a plain `file://` URI (only
//! the characters an encoder leaves, so no `?`, `#`, `\` or space a server
//! would read otherwise; no escaped `/`, no empty, `.` or `..` part). An item
//! sent back to be resolved carries its `data` (if any) only as the server gave
//! it in its latest completion or code-action answer — what goes out is the
//! server's own copy — since a server's `data` can name any file. A code-action
//! request carries back diagnostics only as the server last published them for
//! the document, its own copies going out, as a server may copy what they hold
//! into the actions it offers. No key of a
//! request's parameters or of its `textDocument` may differ from `textDocument`,
//! `uri` or `data` in case alone, or be other than ASCII, as a reader that
//! ignores case would take it for the checked one; a code action's parameters
//! and its `context` have only the protocol's keys, spelled exactly; parameters
//! are an object. An `initialize` names a language tag as its `locale` and one of
//! the protocol's trace levels, nothing else.
//! And no request reuses the id of one still waiting for its answer, so every
//! answer is read as the answer to its own request; a notification has none.
//! Since only an answer frees an id, a server whose waiting requests fill up
//! (4096, or 256 whose answers are read here) while the oldest has waited five
//! minutes has stopped answering, or drops answers: it is stopped, and the page
//! hears it exited once its output ends (the editor's clients then start a
//! fresh one).
//!
//! A server leads a process group of its own and ends with whatever is still in
//! it: often it is a wrapper around the real one.
//!
//! No call waits for a server to read. A message is checked and queued in one
//! step, so messages go out in the order they were sent, and a thread per server
//! writes them. A server that reads nothing fills only its own queue: the next
//! message that would take it past 128 MiB, or finds one not taken within five
//! minutes, stops it like one that stopped answering — a message left out
//! instead would leave it with another text than the editor's. A failed write
//! ends the server too.
//!
//! What passes as the page wrote it, only written anew: the rest of every
//! request — positions, the text of its documents, the rest of a resolved item —
//! error answers, and answers to the server's other requests. An id must be a short string or a
//! whole number below 2^53.
//!
//! Every message, open and close must name the page that started the server; at
//! most [`MAX_SERVERS`] run at once, and another page restarts a server at most
//! every [`RESTART_MIN`].
//!
//! Every start names the page asking (a token the page picks once per load).
//! The same page starting a server that already runs gets the running one —
//! TypeScript and TSX files share one server. Another page restarts it: that
//! page is a new client (a reload), and a server initialized by the old one
//! would refuse a second `initialize`.

pub mod framing;
#[cfg_attr(windows, path = "group_windows.rs")]
pub(crate) mod group;
pub mod servers;

/// What the tests of this module and its parts share.
#[cfg(all(test, unix))]
mod scratch {
    use std::path::{Path, PathBuf};

    /// A test's folder, removed when the test ends (passed or not).
    pub(crate) struct Scratch(pub(crate) PathBuf);

    impl std::ops::Deref for Scratch {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl AsRef<Path> for Scratch {
        fn as_ref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

use std::collections::{HashMap, HashSet};
use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::error::FilesError;
use crate::file::{LARGE_FILE_BYTES, TextFile, Version, text_from_bytes};
use crate::root::Root;
use crate::{held, paths};
use group::Group;
use servers::{Overrides, Resolution};
use std::io::Read as _;

/// How long a server may sit with no open document before it is stopped (L4).
pub const IDLE_LIMIT: Duration = Duration::from_secs(10 * 60);
/// How often idle servers are looked for.
const JANITOR_EVERY: Duration = Duration::from_secs(30);
/// How long a server gets to exit after `shutdown`/`exit` before it is killed.
const EXIT_GRACE: Duration = Duration::from_secs(2);
/// How long [`LspHost::shutdown`] waits past [`EXIT_GRACE`] for its killed servers to be reaped.
const REAP_GRACE: Duration = Duration::from_secs(1);
/// Sent to the page when a server's output ends, so the client can tell the
/// user and forget the server. `$/` is the protocol's prefix for
/// implementation-specific messages.
pub const EXITED_NOTIFICATION: &str =
    r#"{"jsonrpc":"2.0","method":"$/axiomata/exited","params":{}}"#;

/// Where a server's messages go (the embedder's channel to the page).
pub type Sink = Arc<dyn Fn(String) + Send + Sync>;

/// The client-to-server methods the page may send — what the editor's client
/// speaks. Grows with each checkpoint that adds a request (hover, definition,
/// …); anything else, above all a server's own commands, is refused.
pub const ALLOWED_METHODS: &[&str] = &[
    "initialize",
    "initialized",
    "shutdown",
    "exit",
    "$/cancelRequest",
    "textDocument/didOpen",
    "textDocument/didChange",
    "textDocument/didClose",
    // A save: rust-analyzer runs its check on it (the Rust client, `axiomata-editor`).
    "textDocument/didSave",
    // ED6.2
    "textDocument/hover",
    "textDocument/definition",
    // ED6.3
    "textDocument/implementation",
    "textDocument/typeDefinition",
    "textDocument/references",
    // ED6.4
    "textDocument/completion",
    "completionItem/resolve",
    // ED6.5
    "textDocument/formatting",
    "textDocument/prepareRename",
    "textDocument/rename",
    // ED6.6
    "textDocument/signatureHelp",
    // ED6.7 — `workspace/executeCommand` only for an offered command (L18, [`LspHost::send`]).
    "textDocument/codeAction",
    "codeAction/resolve",
    "workspace/executeCommand",
];

/// The request whose answers offer commands: only those may be executed (L18, ED6.7).
const CODE_ACTION: &str = "textDocument/codeAction";

/// The one method that runs a server's command.
const EXECUTE_COMMAND: &str = "workspace/executeCommand";

/// The requests whose answers name places in files ([`LOCATION_METHODS`]): the
/// files they name outside the roots become readable (L11, ED6.3).
pub const LOCATION_METHODS: &[&str] = &[
    "textDocument/definition",
    "textDocument/implementation",
    "textDocument/typeDefinition",
    "textDocument/references",
];

/// Most files outside the roots one server may make readable (L11).
const MAX_FOREIGN: usize = 4096;
/// Most location, code-action and completion requests of one server waiting for their answer.
const MAX_PENDING_ANSWERS: usize = 256;
/// Most requests of one server waiting for the page's answer; past it, a new one cannot be answered.
const MAX_ASKED: usize = 256;
/// The server's request for its settings: answered with none.
const CONFIGURATION: &str = "workspace/configuration";
/// The server's request for the workspace folders: answered with the root alone.
const WORKSPACE_FOLDERS: &str = "workspace/workspaceFolders";
/// The keys a request or notification of the page's may have.
const REQUEST_KEYS: &[&str] = &["jsonrpc", "id", "method", "params"];
/// The keys an answer of the page's may have.
const ANSWER_KEYS: &[&str] = &["jsonrpc", "id", "result", "error"];
/// The notifications the page may send: they carry no id (one would wait for an answer that never comes).
const NOTIFICATIONS: &[&str] = &[
    "initialized",
    "exit",
    "$/cancelRequest",
    "textDocument/didOpen",
    "textDocument/didChange",
    "textDocument/didClose",
    "textDocument/didSave",
];
/// The keys an `initialize`'s `params` may have: the protocol's, without `initializationOptions`.
const INITIALIZE_KEYS: &[&str] = &[
    "processId",
    "clientInfo",
    "locale",
    "rootPath",
    "rootUri",
    "capabilities",
    "trace",
    "workspaceFolders",
    "workDoneToken",
];
/// Longest `locale` an `initialize` may name (a language tag such as `de-DE`).
const MAX_LOCALE_CHARS: usize = 35;
/// The keys a workspace folder may have.
const FOLDER_KEYS: &[&str] = &["uri", "name"];
/// The keys an `executeCommand`'s `params` may have.
const COMMAND_KEYS: &[&str] = &["command", "arguments", "workDoneToken"];
/// Longest string id of a server's request that is kept.
const MAX_ID_BYTES: usize = 256;
/// Number ids are kept below it: from it on JavaScript, which the page is, no longer tells numbers apart.
const MAX_ID_NUMBER: u64 = 1 << 53;
/// Why an answer is refused that answers nothing the server asked.
const NOT_ASKED: &str = "an answer to no request of the server's";
/// The request whose answers give the `data` a `completionItem/resolve` may send back.
const COMPLETION: &str = "textDocument/completion";
/// Sends back a completion item to be resolved.
const COMPLETION_RESOLVE: &str = "completionItem/resolve";
/// Sends back a code action to be resolved.
const ACTION_RESOLVE: &str = "codeAction/resolve";
/// Most requests of the page's one server may have waiting for their answer.
const MAX_IN_FLIGHT: usize = 4096;
/// How long the oldest of a full set of waiting requests may wait before its server counts as hung and is stopped:
/// an id is freed only by its answer, so a server that stopped answering would otherwise refuse every request.
const HUNG_AFTER: Duration = Duration::from_secs(5 * 60);
/// Most bytes waiting to be written to one server, unless a single message is all there is. Two of the largest a page
/// sends (written anew, one can come out longer): a server that reads at all is nowhere near it.
const MAX_QUEUED_BYTES: usize = 2 * framing::MAX_MESSAGE_BYTES;
/// Why a message is refused whose server was stopped over it.
const HUNG: &str = "a language server that stopped reading or answering: it was stopped";
/// The keys a code-action request's `params` may have.
const CODE_ACTION_KEYS: &[&str] = &[
    "textDocument",
    "range",
    "context",
    "workDoneToken",
    "partialResultToken",
];
/// The keys its `context` may have.
const CONTEXT_KEYS: &[&str] = &["diagnostics", "only", "triggerKind"];
/// The notification a server publishes a document's diagnostics in.
const PUBLISH_DIAGNOSTICS: &str = "textDocument/publishDiagnostics";
/// Most documents whose published diagnostics one server keeps; past it, the oldest kept is dropped.
const MAX_PUBLISHED_DOCUMENTS: usize = 4096;
/// Most `data` values kept from one completion or code-action answer; an item past it cannot be resolved.
const MAX_DATA: usize = 16_384;
/// The keys that point a server at a file: none may be spelled otherwise in case alone.
const CHECKED_KEYS: &[&str] = &["textDocument", "uri", "data"];
/// The notification that closes a document: it may name a file that is gone by now.
const DID_CLOSE: &str = "textDocument/didClose";
/// Why a message is refused for a server the page does not run.
const NO_SERVER: &str = "no such language server for this page";
/// Most commands one server may have on offer at once (L18).
const MAX_OFFERS: usize = 256;

/// Most servers running at once.
pub const MAX_SERVERS: usize = 8;
/// Most starts under way at once. They run one after the other, each on a thread of the app's, so a page asking for
/// more and more would take them all; the editor asks once per server and root.
const MAX_STARTING: usize = 32;
/// Shortest time between two starts of one server by different pages.
pub const RESTART_MIN: Duration = Duration::from_secs(2);

/// What [`LspHost::start`] did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Started {
    /// Running: its handle, its id, and the root folder (the client's `rootUri`).
    Running {
        /// The handle the page names the server by in every later call.
        handle: u64,
        /// The server's id in the table.
        server: String,
        /// The root's canonical folder, the server's working directory.
        root_path: PathBuf,
    },
    /// No server for this language, or none in this kind of root.
    None,
    /// Turned off in `~/.axiomata/lsp.json`.
    Disabled {
        /// The server's id in the table.
        server: String,
    },
    /// Not installed: how to get it (the quiet hint, L10).
    Missing {
        /// The server's id in the table.
        server: String,
        /// How to install it, or which program of the override was not found.
        install: String,
    },
}

struct Server {
    key: (String, &'static str),
    /// The page that started it (see the module doc).
    page: String,
    /// The root it serves: every document the page names must be one of its files.
    root: Arc<Root>,
    /// Its process, and what that started.
    process: Group,
    /// What goes to its stdin, written in order by a thread of its own ([`write_queue`]): queueing never waits.
    queue: Sender<Vec<u8>>,
    /// How far that thread is behind.
    backlog: Arc<Mutex<Backlog>>,
    open: usize,
    idle_since: Option<Instant>,
    /// Ids ([`id_key`]) of requests in flight whose answers are read here, and what each asked.
    watched: HashMap<String, Watch>,
    /// Ids ([`id_key`]) of every request of the page's still waiting for its answer: none is used twice at once, so
    /// an answer is always read as the answer to the request it belongs to.
    in_flight: HashMap<String, Instant>,
    /// The server's own requests the page has not answered yet: id ([`id_key`]) and what each asks.
    asked: HashMap<String, Asked>,
    /// Commands the server offered in a code-action answer, not yet executed (L18).
    offers: Vec<Offer>,
    /// How many code-action requests were sent: the latest one's answer counts ([`Watch::Actions`]).
    action_requests: u64,
    /// How many completion requests were sent: the latest one's answer counts ([`Watch::Completions`]).
    completion_requests: u64,
    /// The `data` of the items in the latest completion answer: the only ones a resolve may send back.
    completion_data: Arc<Vec<serde_json::Value>>,
    /// The `data` of the code actions in the latest code-action answer: the only ones a resolve may send back.
    action_data: Arc<Vec<serde_json::Value>>,
    /// The diagnostics the server last published for each document (its URI as written): the only ones a code-action
    /// request may carry back. In the order first published, so the oldest goes first past the limit.
    published: Vec<(String, Arc<Vec<serde_json::Value>>)>,
    /// Files the server named in a location answer: readable, read-only (L11).
    foreign: HashSet<PathBuf>,
    /// The only folders outside the roots such a file may lie in
    /// ([`servers::toolchain_roots`]).
    toolchain: Vec<PathBuf>,
}

/// What an answer being waited for will carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Watch {
    /// Places in files ([`LOCATION_METHODS`]): the ones outside the roots become readable (L11).
    Locations,
    /// Code actions (`textDocument/codeAction`, the n-th sent): the answer to the
    /// latest one replaces the commands on offer; an older one arriving late is ignored.
    Actions(u64),
    /// Completions (`textDocument/completion`, the n-th sent): the answer to the latest one gives the `data` a
    /// resolve may send back.
    Completions(u64),
}

/// What a request of the server's asks the page for, as far as its answer is checked ([`answer_fits`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    /// `workspace/configuration`: no settings.
    Configuration,
    /// `workspace/workspaceFolders`: the root alone.
    WorkspaceFolders,
    /// Anything else: not looked at.
    Other,
}

/// A command a server offered (`Command.command` and its `arguments`, missing = null).
#[derive(Debug, Clone)]
struct Offer {
    command: String,
    arguments: serde_json::Value,
}

impl PartialEq for Offer {
    fn eq(&self, other: &Self) -> bool {
        self.command == other.command && same_json(&self.arguments, &other.arguments)
    }
}

/// JSON equality as the page can keep it: the page parses the offer in
/// JavaScript, which has one kind of number — `1.0` comes back as `1`, a large
/// integer rounded to the nearest double — so numbers compare as doubles.
fn same_json(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    use serde_json::Value;
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same_json(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(key, x)| y.get(key).is_some_and(|y| same_json(x, y)))
        }
        _ => a == b,
    }
}

impl Offer {
    /// The command a `Command` object names, if it is one.
    fn of(command: &serde_json::Value) -> Option<Self> {
        Some(Self {
            command: command.get("command")?.as_str()?.to_string(),
            arguments: command
                .get("arguments")
                .cloned()
                .unwrap_or(serde_json::Value::Null),
        })
    }
}

#[derive(Default)]
struct Inner {
    next: u64,
    servers: HashMap<u64, Server>,
    /// When each (root, server) was last started, for [`RESTART_MIN`].
    last_start: HashMap<(String, &'static str), Instant>,
    /// The threads waiting for ended servers to exit ([`reap`]): a shutdown waits for them too.
    reapers: Vec<thread::JoinHandle<()>>,
    /// Shut down ([`LspHost::shutdown`]): no server starts any more.
    closed: bool,
}

/// Runs the editor's language servers.
pub struct LspHost {
    inner: Arc<Mutex<Inner>>,
    /// Held through a whole start, so that starts follow each other while `inner` stays free for every other call:
    /// a start asks a toolchain where it lives, which can take seconds. Taken before `inner`, never after.
    starting: Mutex<()>,
    /// How many starts hold `starting` or wait for it, at most [`MAX_STARTING`].
    starts: AtomicUsize,
    overrides_file: PathBuf,
    search: Vec<PathBuf>,
    idle_limit: Duration,
}

impl LspHost {
    /// A host that reads overrides from `overrides_file` and looks for programs in `search`.
    pub fn new(overrides_file: PathBuf, search: Vec<PathBuf>) -> Self {
        Self::with_idle_limit(overrides_file, search, IDLE_LIMIT)
    }

    /// [`LspHost::new`] with another idle limit (tests).
    ///
    /// # Panics
    ///
    /// If the operating system cannot start the thread that shuts idle servers down.
    pub fn with_idle_limit(
        overrides_file: PathBuf,
        search: Vec<PathBuf>,
        idle_limit: Duration,
    ) -> Self {
        let inner = Arc::new(Mutex::new(Inner::default()));
        let weak = Arc::downgrade(&inner);
        let every = JANITOR_EVERY.min(idle_limit);
        thread::Builder::new()
            .name("lsp-janitor".into())
            .spawn(move || janitor(weak, idle_limit, every))
            .expect("spawning the language-server janitor");
        Self {
            inner,
            starting: Mutex::new(()),
            starts: AtomicUsize::new(0),
            overrides_file,
            search,
            idle_limit,
        }
    }

    /// Starts the server for `language` in `root` for `page`, sending its
    /// messages to `sink` — or returns the one this page already runs there
    /// (then `sink` is not used; the page's first sink still gets everything).
    ///
    /// # Errors
    ///
    /// [`FilesError::Refused`] if the override file cannot be read or parsed, another page restarts the server
    /// within [`RESTART_MIN`] of its last start, [`MAX_SERVERS`] already run, too many starts wait for their turn, or
    /// the host was shut down ([`LspHost::shutdown`]); [`FilesError::Io`] when the program or a thread that serves it
    /// cannot be started.
    ///
    /// # Panics
    ///
    /// Never: the server's stdin and stdout are always piped, so both are there to take.
    pub fn start(
        &self,
        root_id: &str,
        root: &Root,
        language: &str,
        page: &str,
        sink: Sink,
    ) -> Result<Started, FilesError> {
        if root.only_file().is_some() {
            return Ok(Started::None);
        }
        let overrides =
            Overrides::load(&self.overrides_file).map_err(|reason| FilesError::Refused {
                path: self.overrides_file.clone(),
                reason,
            })?;
        let (server, program, args) = match servers::resolve(language, &overrides, &self.search) {
            Resolution::Found {
                server,
                program,
                args,
            } => (server, program, args),
            Resolution::NoServer => return Ok(Started::None),
            Resolution::Disabled { server } => {
                return Ok(Started::Disabled {
                    server: server.into(),
                });
            }
            Resolution::Missing { server, install } => {
                return Ok(Started::Missing {
                    server: server.into(),
                    install,
                });
            }
        };
        let key = (root_id.to_string(), server);
        if let Some(running) = lock(&self.inner).started(&key, page) {
            return Ok(running);
        }
        let named = crate::toolenv::toolchain(&program, root.path()).map_err(|reason| {
            FilesError::Refused {
                path: root.path().to_path_buf(),
                reason,
            }
        })?;
        let Some(_counted) = Counted::up_to(MAX_STARTING, &self.starts) else {
            return Err(FilesError::Refused {
                path: root.path().to_path_buf(),
                reason: "too many language servers are being started".into(),
            });
        };
        let _starting = self
            .starting
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut inner = lock(&self.inner);
        if inner.closed {
            return Err(shut_down(root));
        }
        // Again: another start of the page's may have come first.
        if let Some(running) = inner.started(&key, page) {
            return Ok(running);
        }
        let restarting = inner.servers.values().any(|s| s.key == key);
        if restarting
            && inner
                .last_start
                .get(&key)
                .is_some_and(|at| at.elapsed() < RESTART_MIN)
        {
            return Err(FilesError::Refused {
                path: root.path().to_path_buf(),
                reason: format!("the {server} language server is being restarted too often"),
            });
        }
        if !restarting && inner.servers.len() >= MAX_SERVERS {
            return Err(FilesError::Refused {
                path: root.path().to_path_buf(),
                reason: format!("{MAX_SERVERS} language servers are running already"),
            });
        }
        let running: Vec<u64> = inner
            .servers
            .iter()
            .filter(|(_, s)| s.key == key)
            .map(|(id, _)| *id)
            .collect();
        for id in running {
            inner.end(id, End::Asked);
        }
        // Asking and starting programs takes a while: not under the lock every message needs.
        drop(inner);
        let home = paths::home();
        let toolchain = servers::toolchain_roots(server, &program, &self.search, home.as_deref());
        let mut command = Command::new(&program);
        crate::toolenv::apply(&mut command, &self.search);
        if let Some(named) = named {
            command.env(crate::toolenv::RUSTUP_TOOLCHAIN, named);
        }
        // The question can outlast a shutdown's wait: nothing starts after it then.
        if lock(&self.inner).closed {
            return Err(shut_down(root));
        }
        command
            .args(&args)
            .current_dir(paths::path_for_programs(root.path()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Servers log freely to stderr; nobody reads it, so it must not
            // fill a pipe and block them.
            .stderr(Stdio::null());
        let mut process = Group::spawn(&mut command).map_err(|source| FilesError::Io {
            path: program.clone(),
            source,
        })?;
        let stdin = process.take_stdin().expect("stdin was piped");
        let stdout = process.take_stdout().expect("stdout was piped");
        let mut inner = lock(&self.inner);
        if inner.closed {
            drop(inner);
            let _ = process.end();
            return Err(shut_down(root));
        }
        inner.next += 1;
        let handle = inner.next;
        // Both threads start before the server is known, under the lock they need to look it up: without either, it
        // must not stay behind as one that runs.
        let (queue, queued) = mpsc::channel();
        let backlog = Arc::new(Mutex::new(Backlog::default()));
        let (weak, behind) = (Arc::downgrade(&self.inner), Arc::clone(&backlog));
        let threads = thread::Builder::new()
            .name(format!("lsp-{server}-in"))
            .spawn(move || write_queue(stdin, &queued, &behind, &weak, handle))
            .and_then(|_| {
                let weak = Arc::downgrade(&self.inner);
                thread::Builder::new()
                    .name(format!("lsp-{server}"))
                    .spawn(move || pump(BufReader::new(stdout), sink, weak, handle))
            });
        if let Err(source) = threads {
            drop(inner);
            let _ = process.end();
            return Err(FilesError::Io {
                path: program,
                source,
            });
        }
        inner.last_start.insert(key.clone(), Instant::now());
        inner.servers.insert(
            handle,
            Server {
                key,
                page: page.to_string(),
                root: Arc::new(root.clone()),
                process,
                queue,
                backlog,
                open: 0,
                idle_since: Some(Instant::now()),
                watched: HashMap::new(),
                in_flight: HashMap::new(),
                asked: HashMap::new(),
                offers: Vec::new(),
                action_requests: 0,
                completion_requests: 0,
                completion_data: Arc::default(),
                action_data: Arc::default(),
                published: Vec::new(),
                foreign: HashSet::new(),
                toolchain,
            },
        );
        Ok(Started::Running {
            handle,
            server: server.to_string(),
            root_path: paths::path_for_programs(root.path()).into_owned(),
        })
    }

    /// Sends one JSON message from `page` to a running server it started: checked and queued before this returns, in
    /// the order of the calls, and written by the server's own thread. A write that fails ends the server, which the
    /// page hears ([`EXITED_NOTIFICATION`]).
    ///
    /// # Errors
    ///
    /// [`FilesError::Refused`] for a message over [`framing::MAX_MESSAGE_BYTES`],
    /// one that is not a JSON object, a method outside [`ALLOWED_METHODS`], a
    /// server that is not running or not this page's, a command the server did not offer, an `initialize` with
    /// settings or another folder, an answer to no request of the server's or one that carries settings or another
    /// folder, a document outside the root, a key that differs from a checked one in case alone, a resolve with
    /// `data` the server did not give, a code action with diagnostics it did not publish, an id the editor does not
    /// send or one still waiting for its answer (see the module docs), or a request while too many answers are
    /// pending. A server whose oldest waiting request has waited too long by then, or that no longer reads what it is
    /// sent, is stopped, and the message refused.
    pub fn send(&self, handle: u64, page: &str, message: &str) -> Result<(), FilesError> {
        if message.len() > framing::MAX_MESSAGE_BYTES {
            return Err(refused(handle, "a message larger than the limit"));
        }
        let mut value: serde_json::Value =
            serde_json::from_str(message).map_err(|_| refused(handle, "not a JSON-RPC message"))?;
        if !allowed(&value) {
            return Err(refused(handle, "a message the editor does not send"));
        }
        // Owned: a resolve's `data` is swapped for the server's own copy below.
        let method = value
            .get("method")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let method = method.as_deref();
        // A request's id is kept until its answer (`in_flight`): one the editor would never send could be any size, and
        // a notification's would never be answered.
        let notification = method.is_some_and(|m| NOTIFICATIONS.contains(&m));
        if method.is_some()
            && value
                .get("id")
                .is_some_and(|id| notification || id_key(id).is_none())
        {
            return Err(refused(handle, "an id the editor does not send"));
        }
        let answering = match method {
            None => Some(
                value
                    .get("id")
                    .and_then(id_key)
                    .ok_or_else(|| refused(handle, NOT_ASKED))?,
            ),
            Some(_) => None,
        };
        // What the answer was checked against: it must still be what the server asks when the answer goes out.
        let mut checked = None;
        {
            // Checked outside the host's lock: a message can be large, the file guard asks the disk, and every
            // server's traffic waits on that lock.
            let (root, asked, issued, published) = {
                let inner = lock(&self.inner);
                let server = inner
                    .servers
                    .get(&handle)
                    .filter(|s| s.page == page)
                    .ok_or_else(|| refused(handle, NO_SERVER))?;
                let asked = answering
                    .as_ref()
                    .and_then(|key| server.asked.get(key).copied());
                let issued = match method {
                    Some(COMPLETION_RESOLVE) => Some(Arc::clone(&server.completion_data)),
                    Some(ACTION_RESOLVE) => Some(Arc::clone(&server.action_data)),
                    _ => None,
                };
                let published = (method == Some(CODE_ACTION)).then(|| {
                    let uri = value
                        .get("params")
                        .and_then(|p| p.get("textDocument"))
                        .and_then(|d| d.get("uri"))
                        .and_then(serde_json::Value::as_str);
                    server
                        .published
                        .iter()
                        .find(|(kept, _)| Some(kept.as_str()) == uri)
                        .map(|(_, diagnostics)| Arc::clone(diagnostics))
                        .unwrap_or_default()
                });
                (Arc::clone(&server.root), asked, issued, published)
            };
            if method.is_some() && value.get("params").is_some_and(aliases_a_checked_key) {
                return Err(refused(
                    handle,
                    "a key that differs from a checked one in case alone",
                ));
            }
            if let Some(issued) = issued
                && let Some(data) = value.get_mut("params").and_then(|p| p.get_mut("data"))
                && !data.is_null()
            {
                // The server's own copy goes out: the page keeps it in JavaScript, which may have changed a number.
                let Some(own) = issued.iter().find(|own| same_json(own, data)) else {
                    return Err(refused(handle, "data the server did not give"));
                };
                *data = own.clone();
            }
            // A code action's diagnostics only as the server published them, its own copies going out: a server may
            // copy what they carry into the actions it offers, which would then offer what the page wrote.
            if let Some(published) = published
                && let Some(diagnostics) = value
                    .get_mut("params")
                    .and_then(|p| p.get_mut("context"))
                    .and_then(|c| c.get_mut("diagnostics"))
            {
                // Never more than were published: the editor sends each once, and a long list of copies would make
                // every one a search through them all.
                let Some(list) = diagnostics
                    .as_array_mut()
                    .filter(|list| list.len() <= published.len())
                else {
                    return Err(refused(handle, "diagnostics the server did not publish"));
                };
                for diagnostic in list {
                    let Some(own) = published.iter().find(|own| same_json(own, diagnostic)) else {
                        return Err(refused(handle, "diagnostics the server did not publish"));
                    };
                    *diagnostic = own.clone();
                }
            }
            match (&answering, asked, method) {
                (Some(_), None, _) => return Err(refused(handle, NOT_ASKED)),
                (Some(_), Some(asked), _) => {
                    if !answer_fits(asked, &value, root.path()) {
                        return Err(refused(handle, "an answer with settings or another folder"));
                    }
                    checked = Some(asked);
                }
                (None, _, Some(method)) if !documents_fit(method, value.get("params"), &root) => {
                    return Err(refused(handle, "a file outside the root"));
                }
                (None, _, Some("initialize"))
                    if !initialize_fits(value.get("params"), root.path()) =>
                {
                    return Err(refused(
                        handle,
                        "an initialize with settings or another folder",
                    ));
                }
                _ => {}
            }
        }
        let watched = matches!(method, Some(m) if LOCATION_METHODS.contains(&m))
            || matches!(method, Some(CODE_ACTION | COMPLETION));
        // The message as checked, not as the page wrote it: of two equal keys the server could read the first.
        // Written out before the lock, as it can be large.
        let framed = framing::encode(&value.to_string());
        {
            let mut inner = lock(&self.inner);
            let server = inner
                .servers
                .get_mut(&handle)
                .filter(|s| s.page == page)
                .ok_or_else(|| refused(handle, NO_SERVER))?;
            if backlog(&server.backlog).is_stuck(framed.len()) {
                inner.end(handle, End::Killed);
                return Err(refused(handle, HUNG));
            }
            // Each request is answered once, and only as what it was checked against: a second answer, even one sent
            // at the same time, finds it gone — or asking something else, had the server reused the id meanwhile.
            if let Some(key) = &answering {
                if server.asked.get(key).copied() != checked {
                    return Err(refused(handle, NOT_ASKED));
                }
                server.asked.remove(key);
            }
            // A request's id must be free: an answer is then read as the answer to this request alone, never as one
            // to an earlier request with the same id (a resolve the server echoes, read as a completion list).
            let request_key = method.and(value.get("id")).and_then(id_key);
            if let Some(key) = &request_key {
                if server.in_flight.contains_key(key) {
                    return Err(refused(handle, "an id still waiting for its answer"));
                }
                // Full: of the requests that fill it, the oldest shows whether the server still answers.
                let waiting = if server.in_flight.len() >= MAX_IN_FLIGHT {
                    Some(longest_wait(server.in_flight.values()))
                } else if watched && server.watched.len() >= MAX_PENDING_ANSWERS {
                    Some(longest_wait(
                        server
                            .watched
                            .keys()
                            .filter_map(|k| server.in_flight.get(k)),
                    ))
                } else {
                    None
                };
                if let Some(waiting) = waiting {
                    if waiting >= HUNG_AFTER {
                        inner.end(handle, End::Killed);
                        return Err(refused(handle, HUNG));
                    }
                    return Err(refused(handle, "too many requests waiting for an answer"));
                }
            }
            if method == Some(EXECUTE_COMMAND) {
                take_offer(&mut server.offers, value.get("params"))
                    .ok_or_else(|| refused(handle, "a command the server did not offer"))?;
            }
            if let Some(key) = request_key {
                let watch = match method {
                    Some(CODE_ACTION) => {
                        server.action_requests += 1;
                        Some(Watch::Actions(server.action_requests))
                    }
                    Some(COMPLETION) => {
                        server.completion_requests += 1;
                        Some(Watch::Completions(server.completion_requests))
                    }
                    _ if watched => Some(Watch::Locations),
                    _ => None,
                };
                if let Some(watch) = watch {
                    server.watched.insert(key.clone(), watch);
                }
                server.in_flight.insert(key, Instant::now());
            }
            // Queued under the lock that checked it: in the order of the calls, whichever thread they come from.
            backlog(&server.backlog).bytes += framed.len();
            if server.queue.send(framed).is_err() {
                // Its writer gave up on a failed write, and is about to end it.
                inner.end(handle, End::Killed);
                return Err(refused(handle, HUNG));
            }
        }
        Ok(())
    }

    /// A document was opened on `page`'s server: it is in use.
    pub fn opened(&self, handle: u64, page: &str) {
        let mut inner = lock(&self.inner);
        if let Some(server) = inner.servers.get_mut(&handle).filter(|s| s.page == page) {
            server.open += 1;
            server.idle_since = None;
        }
    }

    /// A document was closed on `page`'s server; with none left its idle time starts.
    pub fn closed(&self, handle: u64, page: &str) {
        let mut inner = lock(&self.inner);
        if let Some(server) = inner.servers.get_mut(&handle).filter(|s| s.page == page) {
            server.open = server.open.saturating_sub(1);
            if server.open == 0 {
                server.idle_since = Some(Instant::now());
            }
        }
    }

    /// Reads a file outside every root that server `handle` named in a
    /// location answer (L11) — read-only, a regular file reached without any
    /// symbolic link, at most `max_bytes`, UTF-8.
    ///
    /// # Errors
    ///
    /// [`FilesError::Refused`] for a path the server did not name, a link or
    /// not a regular file; [`FilesError::TooLarge`], [`FilesError::NotUtf8`],
    /// [`FilesError::Io`] as for any read.
    pub fn read_foreign(
        &self,
        handle: u64,
        path: &Path,
        max_bytes: u64,
    ) -> Result<TextFile, FilesError> {
        let named = lock(&self.inner)
            .servers
            .get(&handle)
            .is_some_and(|s| s.foreign.contains(path));
        if !named {
            return Err(FilesError::Refused {
                path: path.to_path_buf(),
                reason: "not a file this language server pointed to".into(),
            });
        }
        let io = |source| FilesError::Io {
            path: path.to_path_buf(),
            source,
        };
        let not_plain = || FilesError::Refused {
            path: path.to_path_buf(),
            reason: "not a regular file reached without links".into(),
        };
        let failed = |fault: held::Fault| match fault.why {
            held::Why::NotPlain => not_plain(),
            _ => io(fault.source),
        };
        // Opened once, and everything is checked on that open file: a path swapped
        // for a link between a check and a second open cannot redirect the read
        // (the invariant `pinned.rs` keeps for every root).
        let mut file = held::open_plain(path).map_err(failed)?;
        let stat = held::stat_of(&file).map_err(failed)?;
        if stat.kind != held::Kind::File {
            return Err(not_plain());
        }
        // Where the open file really is: a link in a parent folder would show here.
        if held::path_of(&file).map_err(failed)? != path {
            return Err(not_plain());
        }
        if stat.size > max_bytes {
            return Err(FilesError::TooLarge {
                path: path.to_path_buf(),
                limit: max_bytes,
            });
        }
        let mut bytes = Vec::new();
        (&mut file)
            .take(max_bytes + 1)
            .read_to_end(&mut bytes)
            .map_err(io)?;
        if bytes.len() as u64 > max_bytes {
            return Err(FilesError::TooLarge {
                path: path.to_path_buf(),
                limit: max_bytes,
            });
        }
        let modified = file.metadata().ok().and_then(|m| m.modified().ok());
        let version = Version::of(&bytes);
        let large = bytes.len() as u64 > LARGE_FILE_BYTES;
        let content = text_from_bytes(bytes).ok_or_else(|| FilesError::NotUtf8 {
            path: path.to_path_buf(),
        })?;
        Ok(TextFile {
            rel: path.display().to_string(),
            content,
            version,
            modified: modified.map(chrono::DateTime::<chrono::Utc>::from),
            large,
        })
    }

    /// Stops a server now, without waiting for it.
    pub fn stop(&self, handle: u64) {
        lock(&self.inner).end(handle, End::Asked);
    }

    /// Stops every server and starts none again, for an app about to end: it must not leave one running. Waits until
    /// each has exited or was killed, those stopped before and one just started included — about two seconds for one
    /// that does not exit when asked, as they stop side by side, and no more than three in all: a server that outlasts
    /// even a kill is left to the system, and a start still asking a toolchain where it lives ends without a server.
    pub fn shutdown(&self) {
        let deadline = Instant::now() + EXIT_GRACE + REAP_GRACE;
        {
            let mut inner = lock(&self.inner);
            inner.closed = true;
            let handles: Vec<u64> = inner.servers.keys().copied().collect();
            for handle in handles {
                inner.end(handle, End::Asked);
            }
        }
        // Not joined: a process stuck in the kernel would hold up the app's end.
        while Instant::now() < deadline {
            // A start under way has a process of its own to end, unless it sees the host closed first.
            let starting = matches!(self.starting.try_lock(), Err(TryLockError::WouldBlock));
            if !starting && lock(&self.inner).reapers.iter().all(|r| r.is_finished()) {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Whether a server is running (tests, diagnostics).
    pub fn is_running(&self, handle: u64) -> bool {
        lock(&self.inner).servers.contains_key(&handle)
    }

    /// The idle limit this host applies.
    pub fn idle_limit(&self) -> Duration {
        self.idle_limit
    }
}

impl Drop for LspHost {
    /// [`LspHost::shutdown`].
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn lock(inner: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    inner.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Whether the page may send `message`: a request or notification of an
/// allowed method, or an answer (`id` plus `result` or `error`) to a request the
/// server made — each with no key the protocol does not name.
fn allowed(message: &serde_json::Value) -> bool {
    let Some(object) = message.as_object() else {
        return false;
    };
    match object.get("method") {
        Some(method) => {
            only_keys(object, REQUEST_KEYS)
                && object
                    .get("params")
                    .is_none_or(|params| params.is_null() || params.is_object())
                && method
                    .as_str()
                    .is_some_and(|m| ALLOWED_METHODS.contains(&m))
        }
        None => {
            only_keys(object, ANSWER_KEYS)
                && object.contains_key("id")
                && (object.contains_key("result") || object.contains_key("error"))
        }
    }
}

/// Whether every key of `object` is one of `keys`, spelled exactly.
fn only_keys(object: &serde_json::Map<String, serde_json::Value>, keys: &[&str]) -> bool {
    object.keys().all(|key| keys.contains(&key.as_str()))
}

/// Why nothing starts in `root` any more ([`LspHost::shutdown`]).
fn shut_down(root: &Root) -> FilesError {
    FilesError::Refused {
        path: root.path().to_path_buf(),
        reason: "the language servers were shut down".into(),
    }
}

fn refused(handle: u64, reason: &str) -> FilesError {
    FilesError::Refused {
        path: PathBuf::from(format!("language server {handle}")),
        reason: reason.to_string(),
    }
}

/// Reads the server's messages into `sink` until its output ends, then
/// forgets the server and tells the page — in this order, so that a page
/// starting it anew at once is not given the one that ended.
fn pump(
    mut stdout: BufReader<std::process::ChildStdout>,
    sink: Sink,
    inner: Weak<Mutex<Inner>>,
    handle: u64,
) {
    while let Ok(Some(message)) = framing::read_message(&mut stdout) {
        if let Some(inner) = inner.upgrade() {
            note_message(&inner, handle, &message);
        }
        sink(message);
    }
    if let Some(inner) = inner.upgrade() {
        lock(&inner).end(handle, End::Killed);
    }
    sink(EXITED_NOTIFICATION.to_string());
}

/// How far the thread writing to a server is behind ([`write_queue`]).
#[derive(Debug, Default)]
struct Backlog {
    /// Bytes queued and not yet written, the message being written included.
    bytes: usize,
    /// Since when the message being written waits for the server to read it.
    writing_since: Option<Instant>,
}

impl Backlog {
    /// Whether the server no longer reads, as far as `more` bytes to be queued can tell: it has not taken one message
    /// within [`HUNG_AFTER`], or they would exceed [`MAX_QUEUED_BYTES`]. With nothing queued, any message fits.
    fn is_stuck(&self, more: usize) -> bool {
        self.writing_since
            .is_some_and(|since| since.elapsed() >= HUNG_AFTER)
            || (self.bytes > 0 && self.bytes.saturating_add(more) > MAX_QUEUED_BYTES)
    }
}

/// Locked for a moment only, and last: whoever holds it takes no other lock.
fn backlog(backlog: &Mutex<Backlog>) -> MutexGuard<'_, Backlog> {
    backlog.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Writes what is `queued` for a server to its `stdin`, until the server is forgotten and the queue is empty — which
/// closes the pipe — or a write fails: it can be told nothing more then, and is ended.
fn write_queue(
    mut stdin: ChildStdin,
    queued: &Receiver<Vec<u8>>,
    behind: &Mutex<Backlog>,
    inner: &Weak<Mutex<Inner>>,
    handle: u64,
) {
    for framed in queued {
        backlog(behind).writing_since = Some(Instant::now());
        let written = stdin.write_all(&framed).and_then(|()| stdin.flush());
        {
            let mut behind = backlog(behind);
            behind.writing_since = None;
            behind.bytes = behind.bytes.saturating_sub(framed.len());
        }
        if written.is_err() {
            if let Some(inner) = inner.upgrade() {
                lock(&inner).end(handle, End::Killed);
            }
            return;
        }
    }
}

/// The two fields that tell a message's kind; the rest is skipped unread.
#[derive(serde::Deserialize)]
struct Head<'a> {
    id: Option<serde_json::Value>,
    #[serde(borrow)]
    method: Option<std::borrow::Cow<'a, str>>,
}

/// Reads what a server's `message` means for the page's next messages, before the page sees it. A request of the
/// server's: its id and what it asks are kept, as only it may be answered and how is checked ([`answer_fits`]) — a
/// request whose id is not kept ([`id_key`]), or one past [`MAX_ASKED`], cannot be answered. An answer to the page:
/// read for what it gives ([`note_answer`]), and only then is its id free again.
fn note_message(inner: &Mutex<Inner>, handle: u64, message: &str) {
    let Ok(Head { id, method }) = serde_json::from_str::<Head>(message) else {
        return;
    };
    if method.as_deref() == Some(PUBLISH_DIAGNOSTICS) {
        note_diagnostics(inner, handle, message);
        return;
    }
    let Some(id) = id else {
        return;
    };
    let Some(key) = id_key(&id) else {
        return;
    };
    let Some(method) = method else {
        note_answer(inner, handle, &key, message);
        if let Some(server) = lock(inner).servers.get_mut(&handle) {
            server.in_flight.remove(&key);
        }
        return;
    };
    let asked = match method.as_ref() {
        CONFIGURATION => Asked::Configuration,
        WORKSPACE_FOLDERS => Asked::WorkspaceFolders,
        _ => Asked::Other,
    };
    let mut guard = lock(inner);
    if let Some(server) = guard.servers.get_mut(&handle)
        && server.asked.len() < MAX_ASKED
    {
        server.asked.insert(key, asked);
    }
}

/// Keeps the diagnostics a server published for a document: a code-action request may carry back only these, as the
/// server gave them. Parsed outside the host's lock.
fn note_diagnostics(inner: &Mutex<Inner>, handle: u64, message: &str) {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(message) else {
        return;
    };
    let params = value.get("params");
    let Some(uri) = params
        .and_then(|p| p.get("uri"))
        .and_then(serde_json::Value::as_str)
    else {
        return;
    };
    let diagnostics: Vec<serde_json::Value> = params
        .and_then(|p| p.get("diagnostics"))
        .and_then(serde_json::Value::as_array)
        .map(|list| list.iter().take(MAX_DATA).cloned().collect())
        .unwrap_or_default();
    let diagnostics = Arc::new(diagnostics);
    let mut guard = lock(inner);
    let Some(server) = guard.servers.get_mut(&handle) else {
        return;
    };
    if let Some(kept) = server.published.iter_mut().find(|(kept, _)| kept == uri) {
        kept.1 = diagnostics;
        return;
    }
    if server.published.len() >= MAX_PUBLISHED_DOCUMENTS {
        server.published.remove(0);
    }
    server.published.push((uri.to_string(), diagnostics));
}

/// An id as both sides keep it, or `None` for one not kept: a string of at most [`MAX_ID_BYTES`], or a whole number
/// below [`MAX_ID_NUMBER`] either way — the page, being JavaScript, may write `5` as `5.0`, and from that limit on it
/// can no longer tell two numbers apart.
fn id_key(id: &serde_json::Value) -> Option<String> {
    match id {
        serde_json::Value::Number(n) => {
            let whole = match n.as_i64() {
                Some(whole) => whole,
                // A whole number written as a double (`5.0`); the limit is exact in one, so the cast loses nothing.
                None => n
                    .as_f64()
                    .filter(|f| f.fract() == 0.0 && f.abs() < MAX_ID_NUMBER as f64)?
                    as i64,
            };
            (whole.unsigned_abs() < MAX_ID_NUMBER).then(|| whole.to_string())
        }
        serde_json::Value::String(text) if text.len() <= MAX_ID_BYTES => Some(id.to_string()),
        _ => None,
    }
}

/// Whether `uri` is the `file://` URI of `root`.
fn names_root(uri: &serde_json::Value, root: &Path) -> bool {
    uri.as_str()
        .and_then(page_uri_path)
        .is_some_and(|path| path == root)
}

/// Whether a list of workspace folders names `root` alone (or nothing), each folder a `uri` and a `name`.
fn only_root(folders: &serde_json::Value, root: &Path) -> bool {
    match folders {
        serde_json::Value::Null => true,
        serde_json::Value::Array(folders) => folders.iter().all(|folder| {
            folder.as_object().is_some_and(|folder| {
                only_keys(folder, FOLDER_KEYS)
                    && folder.get("uri").is_some_and(|uri| names_root(uri, root))
                    && folder.get("name").is_some_and(serde_json::Value::is_string)
            })
        }),
        _ => false,
    }
}

/// Whether an `initialize`'s `params` carry no settings and name no folder but `root`.
fn initialize_fits(params: Option<&serde_json::Value>, root: &Path) -> bool {
    let Some(params) = params.and_then(serde_json::Value::as_object) else {
        return false;
    };
    only_keys(params, INITIALIZE_KEYS)
        && params
            .get("rootUri")
            .is_none_or(|uri| uri.is_null() || names_root(uri, root))
        && params.get("rootPath").is_none_or(|path| {
            path.is_null() || path.as_str()
                    .is_some_and(|p| *paths::as_resolved(Path::new(p)) == *root)
        })
        && params
            .get("workspaceFolders")
            .is_none_or(|folders| only_root(folders, root))
        // A language tag and a trace level, nothing a server could take for a file or a setting.
        && params.get("locale").is_none_or(|locale| {
            locale.as_str().is_some_and(|tag| {
                (1..=MAX_LOCALE_CHARS).contains(&tag.len())
                    && tag.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            })
        })
        && params
            .get("trace")
            .is_none_or(|trace| matches!(trace.as_str(), Some("off" | "messages" | "verbose")))
}

/// Whether the page's answer to the server's request for `asked` carries what the editor's clients answer: no
/// settings, no folder but `root`. An answer with an error and no result says nothing and passes.
fn answer_fits(asked: Asked, answer: &serde_json::Value, root: &Path) -> bool {
    let Some(result) = answer.get("result") else {
        return true;
    };
    match asked {
        Asked::Configuration => result
            .as_array()
            .is_some_and(|items| items.iter().all(serde_json::Value::is_null)),
        Asked::WorkspaceFolders => only_root(result, root),
        Asked::Other => true,
    }
}

/// Whether the document a request of `method` names is `root`'s (see the module docs): its `textDocument` one the
/// file guard gives out — a closed one that is gone only by its path.
fn documents_fit(method: &str, params: Option<&serde_json::Value>, root: &Root) -> bool {
    let Some(params) = params else {
        return true;
    };
    // The diagnostics a code action carries back are checked where they stand, spelled exactly: no twin key elsewhere.
    if method == CODE_ACTION {
        let exact = params.as_object().is_some_and(|params| {
            only_keys(params, CODE_ACTION_KEYS)
                && params.get("context").is_none_or(|context| {
                    context
                        .as_object()
                        .is_some_and(|context| only_keys(context, CONTEXT_KEYS))
                })
        });
        if !exact {
            return false;
        }
    }
    if let Some(document) = params.get("textDocument") {
        let Some(path) = document
            .get("uri")
            .and_then(serde_json::Value::as_str)
            .and_then(page_uri_path)
        else {
            return false;
        };
        // Nothing outside is even looked up. A closed document may be gone, with its folder: then that will do.
        if !inside(&path, root.path())
            || !(method == DID_CLOSE && is_gone(&path, root) || gives_out(&path, root))
        {
            return false;
        }
    }
    true
}

/// Whether nothing is at `path` any more, which lies in `root`; the way there is not gone to another machine.
fn is_gone(path: &Path, root: &Root) -> bool {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return false;
    };
    paths::resolve_here(root.path(), folder)
        .and_then(|folder| std::fs::symlink_metadata(folder.join(name)))
        .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
}

/// Whether the file guard gives out `path` from `root`: inside it, no `..`, links as the root's policy allows.
fn gives_out(path: &Path, root: &Root) -> bool {
    path.strip_prefix(root.path())
        .ok()
        .and_then(Path::to_str)
        .is_some_and(|rel| root.resolve(rel).is_ok())
}

/// Whether `path` lies in `root` by its spelling: below it, and no `..` on the way.
fn inside(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
        && !path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
}

/// The `data` values of `items` (and an answer's default one), at most [`MAX_DATA`]: what a resolve may send back.
fn issued_data(
    items: &[serde_json::Value],
    default: Option<&serde_json::Value>,
) -> Vec<serde_json::Value> {
    default
        .into_iter()
        .chain(items.iter().filter_map(|item| item.get("data")))
        .filter(|data| !data.is_null())
        .take(MAX_DATA)
        .cloned()
        .collect()
}

/// Whether `params`, or its `textDocument`, has a key that differs from one of [`CHECKED_KEYS`] in case alone, or one
/// that is not ASCII (which a reader folding case its own way might take for one). Only there: deeper down, nothing is
/// checked that a twin key could stand in for.
fn aliases_a_checked_key(params: &serde_json::Value) -> bool {
    let aliased = |fields: &serde_json::Map<String, serde_json::Value>| {
        fields.keys().any(|key| {
            !key.is_ascii()
                || CHECKED_KEYS
                    .iter()
                    .any(|checked| key != checked && key.eq_ignore_ascii_case(checked))
        })
    };
    params.as_object().is_some_and(|params| {
        aliased(params)
            || params
                .get("textDocument")
                .and_then(serde_json::Value::as_object)
                .is_some_and(aliased)
    })
}

/// Removes the offer an `executeCommand`'s `params` name — exactly (L18) —
/// and returns it; `None` when nothing on offer matches.
fn take_offer(offers: &mut Vec<Offer>, params: Option<&serde_json::Value>) -> Option<Offer> {
    let params = params?;
    if !only_keys(params.as_object()?, COMMAND_KEYS) {
        return None;
    }
    let wanted = Offer::of(params)?;
    let at = offers.iter().position(|offer| *offer == wanted)?;
    Some(offers.remove(at))
}

/// If `message`, the server's answer with id `key`, answers a request being watched ([`Watch`]), reads what it
/// carries: the files a location answer names become readable (L11), the commands of a code-action answer go on offer
/// (L18), and the `data` of a completion or code-action answer is what a resolve may send back. Parsed and read
/// outside the host's lock, which is taken only to look the request up and to keep what was read.
fn note_answer(inner: &Mutex<Inner>, handle: u64, key: &str, message: &str) {
    let watch = {
        let mut guard = lock(inner);
        let Some(server) = guard.servers.get_mut(&handle) else {
            return;
        };
        let Some(watch) = server.watched.remove(key) else {
            return;
        };
        watch
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(message) else {
        return;
    };
    let result = value.get("result");
    match watch {
        Watch::Completions(nth) => {
            // An error (a cancelled request, say) gives nothing and leaves what an earlier answer gave.
            let Some(result) = result else {
                return;
            };
            // A list, or a `CompletionList` whose `itemDefaults` may give the items one `data`.
            let items = result
                .as_array()
                .or_else(|| result.get("items").and_then(serde_json::Value::as_array))
                .map_or(&[][..], Vec::as_slice);
            let defaults = result.get("itemDefaults").and_then(|d| d.get("data"));
            let data = Arc::new(issued_data(items, defaults));
            if let Some(server) = lock(inner).servers.get_mut(&handle)
                && server.completion_requests == nth
            {
                server.completion_data = data;
            }
        }
        Watch::Actions(nth) => {
            let result = result.unwrap_or(&serde_json::Value::Null);
            let items = match result {
                serde_json::Value::Array(items) => items.as_slice(),
                single => std::slice::from_ref(single),
            };
            let data = Arc::new(issued_data(items, None));
            // A `Command` names its command as a string; a `CodeAction` carries a `Command` object.
            let offers: Vec<Offer> = items
                .iter()
                .filter_map(|item| match item.get("command") {
                    Some(serde_json::Value::String(_)) => Offer::of(item),
                    Some(command) => Offer::of(command),
                    None => None,
                })
                .take(MAX_OFFERS)
                .collect();
            if let Some(server) = lock(inner).servers.get_mut(&handle)
                && server.action_requests == nth
            {
                server.offers = offers;
                server.action_data = data;
            }
        }
        Watch::Locations => {
            let mut paths = Vec::new();
            if let Some(result) = result {
                collect_locations(result, &mut paths);
            }
            let mut guard = lock(inner);
            let Some(server) = guard.servers.get_mut(&handle) else {
                return;
            };
            // Only what lies in the server's toolchain folders: a project file can make a
            // server name any path at all (ED6.2 security review).
            for path in paths {
                if server.foreign.len() >= MAX_FOREIGN {
                    break;
                }
                if server.toolchain.iter().any(|root| path.starts_with(root)) {
                    server.foreign.insert(path);
                }
            }
        }
    }
}

/// The file paths of the `uri`/`targetUri` fields in a location answer
/// (`Location`, `Location[]` or `LocationLink[]`).
fn collect_locations(value: &serde_json::Value, out: &mut Vec<PathBuf>) {
    match value {
        serde_json::Value::Array(items) => {
            items.iter().for_each(|item| collect_locations(item, out))
        }
        serde_json::Value::Object(map) => {
            for key in ["uri", "targetUri"] {
                if let Some(path) = map
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .and_then(file_uri_path)
                {
                    out.push(path);
                }
            }
        }
        _ => {}
    }
}

/// The path of a `file://` URI, percent-decoded; `None` for anything else. As servers write it: for a URI the page
/// sends, the host is stricter (see the module docs). On Windows it comes as the system writes a resolved path
/// (`\\?\C:\Users\me`), to be compared with one.
pub fn file_uri_path(uri: &str) -> Option<PathBuf> {
    paths::from_address(decoded(uri)?)
}

/// What follows the `//` of a `file://` URI, percent-decoded.
fn decoded(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let mut bytes = Vec::with_capacity(rest.len());
    let mut chars = rest.bytes();
    while let Some(b) = chars.next() {
        if b == b'%' {
            let hex = [chars.next()?, chars.next()?];
            // Two hex digits, nothing else: `from_str_radix` would also take a sign (`%+1`).
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            bytes.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            bytes.push(b);
        }
    }
    String::from_utf8(bytes).ok()
}

/// What a plain `file://` URI holds unescaped besides letters and digits: what `encodeURIComponent` and a URL
/// library's path leave as they are, `/` and the `%` of an escape.
const URI_PLAIN: &[u8] = b"-._~!$&'()*+,;=:@/%";

/// The path of a plain `file://` URI from the page; `None` for anything else: any other character unescaped — a `?`
/// or `#`, which a server would cut off, a `\`, which a URL library reads as `/`, a space it trims, so that the server
/// would read another file than the one checked — an escaped `/` or `%`, a control character, or an empty, `.` or `..`
/// part.
/// The editor's clients write none of these.
fn page_uri_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let plain = rest
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || URI_PLAIN.contains(&b))
        // No escaped `/`, and no escaped `%`: a server that decodes twice would read `%252e%252e` as `..`.
        && !rest.to_ascii_lowercase().contains("%2f")
        && !rest.contains("%25");
    if !plain {
        return None;
    }
    let text = decoded(uri)?;
    let parts_plain =
        !text.chars().any(char::is_control) && paths::plain_parts(text.strip_prefix('/')?);
    parts_plain.then(|| paths::from_address(text)).flatten()
}

/// How long the longest of `since` has waited ([`Duration::ZERO`] for none).
fn longest_wait<'a>(since: impl Iterator<Item = &'a Instant>) -> Duration {
    since.map(Instant::elapsed).max().unwrap_or_default()
}

/// How a server is ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// Asked to shut down and exit, after what is queued for it, and killed if it has not within [`EXIT_GRACE`].
    Asked,
    /// Killed at once: it exited already, or no longer reads or answers.
    Killed,
}

/// One of a limited number, counted until it is dropped.
struct Counted<'a>(&'a AtomicUsize);

impl<'a> Counted<'a> {
    /// Counts one more in `count`, unless `limit` are counted already.
    fn up_to(limit: usize, count: &'a AtomicUsize) -> Option<Self> {
        let before = count.fetch_add(1, Ordering::Relaxed);
        // Counted first: one too many gives its place back as it is dropped.
        let counted = Self(count);
        (before < limit).then_some(counted)
    }
}

impl Drop for Counted<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Inner {
    /// The server `page` already runs for `key`, as [`LspHost::start`] answers it.
    fn started(&self, key: &(String, &'static str), page: &str) -> Option<Started> {
        let (handle, server) = self
            .servers
            .iter()
            .find(|(_, s)| s.key == *key && s.page == page)?;
        Some(Started::Running {
            handle: *handle,
            server: key.1.to_string(),
            root_path: server.root.path().to_path_buf(),
        })
    }

    /// Forgets a server and ends it. Its output then ends, and the page hears it exited.
    ///
    /// Waits for nothing, as the host's lock is held: the request to exit is queued like any message, and a thread
    /// waits for the process. The kill frees that server's writer from a write nobody reads.
    fn end(&mut self, handle: u64, how: End) {
        let Some(server) = self.servers.remove(&handle) else {
            return;
        };
        let grace = match how {
            End::Asked => {
                for message in [
                    r#"{"jsonrpc":"2.0","id":"axiomata-shutdown","method":"shutdown"}"#,
                    r#"{"jsonrpc":"2.0","method":"exit"}"#,
                ] {
                    let _ = server.queue.send(framing::encode(message));
                }
                EXIT_GRACE
            }
            End::Killed => Duration::ZERO,
        };
        self.reapers.retain(|reaper| !reaper.is_finished());
        self.reapers.extend(reap(server.process, grace));
        // The queue is dropped here: its writer writes what is left and closes the pipe.
    }
}

/// Waits aside until `process` has exited, or `grace` is over, and kills what is left of it and its group then. `None`
/// without a thread to spare: it is killed at once, and stays a zombie until the app ends, as waiting here could hold
/// up every server.
fn reap(mut process: Group, grace: Duration) -> Option<thread::JoinHandle<()>> {
    if grace.is_zero() {
        process.kill();
    }
    // It goes to the thread once that runs: a thread that cannot start would drop it, still running.
    let (give, take) = mpsc::channel::<Group>();
    let reaper = thread::Builder::new()
        .name("lsp-reaper".into())
        .spawn(move || {
            let Ok(process) = take.recv() else {
                return;
            };
            let deadline = Instant::now() + grace;
            while !process.has_exited() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(50));
            }
            let _ = process.end();
        });
    let unsent = match reaper {
        Ok(reaper) => match give.send(process) {
            Ok(()) => return Some(reaper),
            Err(unsent) => unsent.0,
        },
        Err(_) => process,
    };
    let mut process = unsent;
    process.kill();
    None
}

/// Stops servers that sat without an open document for `idle_limit`.
fn janitor(inner: Weak<Mutex<Inner>>, idle_limit: Duration, every: Duration) {
    loop {
        thread::sleep(every);
        let Some(inner) = inner.upgrade() else {
            return;
        };
        let mut guard = lock(&inner);
        let idle: Vec<u64> = guard
            .servers
            .iter()
            .filter(|(_, s)| {
                s.idle_since
                    .is_some_and(|since| since.elapsed() >= idle_limit)
            })
            .map(|(id, _)| *id)
            .collect();
        for handle in idle {
            guard.end(handle, End::Asked);
        }
    }
}

/// The override file's usual place under an Axiomata home.
pub fn overrides_path(axiomata_home: &Path) -> PathBuf {
    axiomata_home.join("lsp.json")
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use crate::root::LinkPolicy;

    #[test]
    fn an_address_names_a_file_on_a_drive_and_nothing_else() {
        let resolved = Some(PathBuf::from(r"\\?\C:\a b\ü.rs"));
        // As editors and servers write them.
        for uri in ["file:///C:/a%20b/%C3%BC.rs", "file:///c%3A/a%20b/%C3%BC.rs"] {
            assert_eq!(file_uri_path(uri), resolved, "{uri}");
            assert_eq!(page_uri_path(uri), resolved, "{uri}");
        }
        for uri in [
            "file://server/share/x",
            "file:////server/share/x",
            "file:///a/b",
            "file:///C:x",
            "file:///C:/a/NUL",
            "file:///C:/a/b:s",
            "file:///C:/a.",
            "file:///C:/a/..%5Cb",
            "file:///C:/a/../b",
            "file:///C:/a%2Fb",
        ] {
            assert_eq!(page_uri_path(uri), None, "{uri}");
        }
    }

    /// Nothing here may ask for the other machine: the name cannot be one, and to be told so takes Windows seconds.
    #[test]
    fn a_document_behind_a_link_to_another_machine_is_not_looked_for() {
        let dir = std::env::temp_dir().join(format!("axiomata-lsp-away-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::os::windows::fs::symlink_dir(r"\\axiomata.invalid\share", dir.join("away")).unwrap();
        let root = Root::dir(&dir, LinkPolicy::Contained).unwrap();
        let folder = paths::path_for_programs(root.path())
            .to_string_lossy()
            .replace('\\', "/");
        let fits = |method: &str, file: &str| {
            let uri = format!("file:///{folder}/{file}");
            let params = serde_json::json!({"textDocument": {"uri": uri}});
            documents_fit(method, Some(&params), &root)
        };
        let started = Instant::now();
        for method in [DID_CLOSE, "textDocument/didOpen", "textDocument/hover"] {
            assert!(!fits(method, "away/x.rs"), "{method}");
        }
        assert!(started.elapsed() < Duration::from_secs(2));
        // One that is gone may still be closed.
        assert!(fits(DID_CLOSE, "gone/x.rs"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_page_starts_a_server_for_its_root_alone_however_that_is_written() {
        let root = Path::new(r"\\?\C:\work\project");
        let fits = |params: serde_json::Value| initialize_fits(Some(&params), root);
        for path in [r"C:\work\project", "c:/work/project"] {
            assert!(fits(serde_json::json!({"rootPath": path})), "{path}");
        }
        assert!(fits(
            serde_json::json!({"rootUri": "file:///c%3A/work/project"})
        ));
        for path in [r"C:\work", r"C:\work\project\..\other", r"\\server\share"] {
            assert!(!fits(serde_json::json!({"rootPath": path})), "{path}");
        }
        assert!(!fits(serde_json::json!({"rootUri": "file:///C:/work"})));
    }
}

// Their programs are shell scripts.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use scratch::Scratch;
    use std::os::unix::fs::PermissionsExt;

    /// A tiny stand-in language server: answers every framed message by
    /// echoing it back framed, and exits on `exit`.
    const ECHO_SERVER: &str = r#"#!/usr/bin/env python3
import sys
while True:
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            sys.exit(0)
        line = line.strip()
        if not line:
            break
        name, _, value = line.decode().partition(":")
        if name.lower() == "content-length":
            length = int(value)
    body = sys.stdin.buffer.read(length)
    if b'"exit"' in body:
        sys.exit(0)
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()
"#;

    /// A server that reads nothing: a write to it waits once the pipe is full.
    const DEAF_SERVER: &str = r#"#!/usr/bin/env python3
import time
while True:
    time.sleep(60)
"#;

    /// The stand-in that, once told `initialized`, asks for its settings (twice) and the workspace folders, as
    /// real servers do; everything else it echoes.
    const ASKING_SERVER: &str = r#"#!/usr/bin/env python3
import sys
def send(body):
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()
while True:
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            sys.exit(0)
        line = line.strip()
        if not line:
            break
        name, _, value = line.decode().partition(":")
        if name.lower() == "content-length":
            length = int(value)
    body = sys.stdin.buffer.read(length)
    if b'"exit"' in body:
        sys.exit(0)
    if b'"initialized"' in body:
        send(b'{"jsonrpc":"2.0","id":5,"method":"workspace/configuration","params":{"items":[{},{}]}}')
        send(b'{"jsonrpc":"2.0","id":6,"method":"workspace/configuration","params":{"items":[{}]}}')
        send(b'{"jsonrpc":"2.0","id":"f","method":"workspace/workspaceFolders"}')
        send(b'{"jsonrpc":"2.0","id":9007199254740993,"method":"workspace/configuration","params":{"items":[{}]}}')
    else:
        send(body)
"#;

    fn setup(name: &str) -> (Scratch, Root) {
        setup_with(name, ECHO_SERVER)
    }

    fn setup_with(name: &str, script: &str) -> (Scratch, Root) {
        let dir =
            std::env::temp_dir().join(format!("axiomata-lsp-host-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let server = bin.join("rust-analyzer");
        std::fs::write(&server, script).unwrap();
        std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o755)).unwrap();
        let project = dir.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let root = Root::dir(&project, crate::LinkPolicy::Contained).unwrap();
        (Scratch(dir), root)
    }

    fn channel() -> (Sink, mpsc::Receiver<String>) {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        (Arc::new(move |m| drop(tx.lock().unwrap().send(m))), rx)
    }

    #[test]
    fn a_server_starts_in_the_root_and_messages_pass_through_framed() {
        if Command::new("python3").arg("--version").output().is_err() {
            eprintln!("python3 not installed — skipping");
            return;
        }
        let (dir, root) = setup("pass");
        let host = LspHost::new(dir.join("lsp.json"), vec![dir.join("bin")]);
        let (sink, rx) = channel();
        let started = host
            .start("project:1", &root, "rust", "page-a", sink)
            .unwrap();
        let Started::Running {
            handle,
            server,
            root_path,
        } = started
        else {
            panic!("{started:?}")
        };
        assert_eq!(server, "rust-analyzer");
        assert_eq!(root_path, root.path());
        host.send(
            handle,
            "page-a",
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":"Grüße"}}}"#,
        )
        .unwrap();
        let echoed = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(echoed.contains("Grüße"));
        assert!(host.send(handle, "page-a", "not json").is_err());
        assert!(host.send(handle, "page-a", "[1]").is_err());
        let command = r#"{"jsonrpc":"2.0","id":2,"method":"workspace/executeCommand","params":{}}"#;
        assert!(
            host.send(handle, "page-a", command).is_err(),
            "a server's own commands are refused"
        );
        let initialized = r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#;
        assert!(
            host.send(handle, "page-b", initialized).is_err(),
            "another page cannot write"
        );
        assert!(
            host.send(
                handle,
                "page-a",
                r#"{"jsonrpc":"2.0","id":7,"result":null}"#
            )
            .is_err(),
            "an answer to no request of the server's is refused"
        );
        // The stand-in echoed the `initialize`, which makes it a request of the server's: that one may be answered.
        assert!(
            host.send(
                handle,
                "page-a",
                r#"{"jsonrpc":"2.0","id":1,"result":null}"#
            )
            .is_ok()
        );

        host.stop(handle);
        // A real server answers `shutdown` (the stand-in echoes it); the page
        // ignores that answer. Then the output ends and the page is told.
        let mut last = String::new();
        while last != EXITED_NOTIFICATION {
            last = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        assert!(!host.is_running(handle));
    }

    #[test]
    fn the_page_gives_a_server_no_settings_and_no_folder_but_the_root() {
        if Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        let (dir, root) = setup_with("settings", ASKING_SERVER);
        let host = LspHost::new(dir.join("lsp.json"), vec![dir.join("bin")]);
        let (sink, rx) = channel();
        let Started::Running { handle, .. } = host
            .start("project:1", &root, "rust", "page-a", sink)
            .unwrap()
        else {
            panic!()
        };
        let send = |message: serde_json::Value| host.send(handle, "page-a", &message.to_string());
        let path = root.path().display().to_string();
        let uri = format!("file://{path}");
        let elsewhere = format!("file://{}", dir.display());
        let initialize = |params: serde_json::Value| serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": params });
        for params in [
            serde_json::json!({ "rootUri": uri, "initializationOptions": { "checkOnSave": { "command": "x" } } }),
            serde_json::json!({ "rootUri": uri, "initializationOptions": null }),
            serde_json::json!({ "rootUri": uri, "InitializationOptions": { "checkOnSave": { "command": "x" } } }),
            serde_json::json!({ "workspaceFolders": [{ "uri": uri, "name": "a", "settings": {} }] }),
            serde_json::json!({ "rootUri": elsewhere }),
            serde_json::json!({ "rootUri": format!("{uri}/..") }),
            serde_json::json!({ "rootPath": dir.display().to_string() }),
            serde_json::json!({ "workspaceFolders": [{ "uri": uri, "name": "a" }, { "uri": elsewhere, "name": "b" }] }),
            serde_json::json!("not an object"),
            serde_json::json!({ "rootUri": uri, "locale": "../../etc/x" }),
            serde_json::json!({ "rootUri": uri, "trace": { "command": "x" } }),
        ] {
            assert!(send(initialize(params.clone())).is_err(), "{params}");
        }
        // What the editor's clients send.
        send(initialize(serde_json::json!({
            "processId": null,
            "rootUri": uri,
            "rootPath": path,
            "workspaceFolders": [{ "uri": uri, "name": "project" }],
            "locale": "de-DE",
            "trace": "off",
            "capabilities": {},
        })))
        .unwrap();
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        // What goes out is the message as checked: of two equal keys only the one serde kept is left.
        host.send(
            handle,
            "page-a",
            r#"{"jsonrpc":"2.0","id":2,"method":"textDocument/hover","params":{"a":1},"params":{"a":2}}"#,
        )
        .unwrap();
        let echoed = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            echoed.contains(r#""a":2"#) && !echoed.contains(r#""a":1"#),
            "{echoed}"
        );
        send(serde_json::json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }))
            .unwrap();
        for _ in 0..4 {
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        let answer = |id: serde_json::Value, result: serde_json::Value| serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": result });
        assert!(
            send(answer(
                5.into(),
                serde_json::json!([{ "cargo": { "buildScripts": "x" } }, null])
            ))
            .is_err()
        );
        assert!(send(answer(5.into(), serde_json::json!({}))).is_err());
        // A key the protocol does not name, in an answer or beside a method, is refused: a server might read it.
        let mut cased = answer(5.into(), serde_json::json!([null, null]));
        cased["Result"] = serde_json::json!([{ "cargo": {} }, null]);
        assert!(send(cased).is_err());
        assert!(send(serde_json::json!({
            "jsonrpc": "2.0", "id": 5, "method": "initialized", "result": [{ "cargo": {} }, null]
        }))
        .is_err());
        // A request of the page's with an id the editor would never send is refused: it would be kept until answered.
        assert!(send(serde_json::json!({
            "jsonrpc": "2.0", "id": "x".repeat(MAX_ID_BYTES + 1), "method": "textDocument/definition", "params": {}
        }))
        .is_err());
        // An id JavaScript cannot tell from its neighbour is not kept: that request cannot be answered.
        assert!(
            send(answer(
                9_007_199_254_740_993_u64.into(),
                serde_json::json!([null])
            ))
            .is_err()
        );
        assert!(send(answer(5.into(), serde_json::json!([null, null]))).is_ok());
        assert!(
            send(answer(5.into(), serde_json::json!([null, null]))).is_err(),
            "answered once only"
        );
        // An error says nothing: it passes. A number the page keeps as a double is the same id.
        assert!(send(serde_json::json!({ "jsonrpc": "2.0", "id": 6.0, "error": { "code": -32601, "message": "no" } })).is_ok());
        let folder = |uri: &str| serde_json::json!([{ "uri": uri, "name": "x" }]);
        assert!(send(answer("f".into(), folder(&elsewhere))).is_err());
        assert!(send(answer("f".into(), folder(&uri))).is_ok());
        host.stop(handle);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_request_names_only_files_of_the_root() {
        if Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        let (dir, root) = setup("documents");
        let project = root.path().to_path_buf();
        std::fs::write(dir.join("secret.rs"), "const KEY: &str = \"x\";").unwrap();
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(project.join("src/a.rs"), "fn a() {}").unwrap();
        std::os::unix::fs::symlink(dir.join("secret.rs"), project.join("src/link.rs")).unwrap();
        let host = LspHost::new(dir.join("lsp.json"), vec![dir.join("bin")]);
        let (sink, rx) = channel();
        let Started::Running { handle, .. } = host
            .start("project:1", &root, "rust", "page-a", sink)
            .unwrap()
        else {
            panic!()
        };
        let uri = |path: &Path| format!("file://{}", path.display());
        let file_of = |project: &Path| project.join("src/a.rs").display().to_string();
        // Every request a fresh id: the stand-in echoes requests and answers none, so an id stays in flight.
        let ids = std::cell::Cell::new(0_u64);
        let request = |method: &str, params: serde_json::Value| {
            ids.set(ids.get() + 1);
            let message = serde_json::json!({ "jsonrpc": "2.0", "id": ids.get(), "method": method, "params": params });
            host.send(handle, "page-a", &message.to_string())
        };
        let notify = |method: &str, params: serde_json::Value| {
            let message =
                serde_json::json!({ "jsonrpc": "2.0", "method": method, "params": params });
            host.send(handle, "page-a", &message.to_string())
        };
        let hover = |uri: String| {
            request(
                "textDocument/hover",
                serde_json::json!({ "textDocument": { "uri": uri }, "position": { "line": 0, "character": 0 } }),
            )
        };
        assert!(hover(uri(&project.join("src/a.rs"))).is_ok());
        assert!(
            hover(uri(&project.join("src/new.rs"))).is_ok(),
            "a file not saved yet"
        );
        assert!(
            hover(uri(&dir.join("secret.rs"))).is_err(),
            "outside the root"
        );
        assert!(
            hover(format!("{}/../secret.rs", uri(&project))).is_err(),
            "out by `..`"
        );
        assert!(
            hover(uri(&project.join("src/link.rs"))).is_err(),
            "out by a link"
        );
        assert!(hover(uri(&project.join("src"))).is_err(), "a folder");
        assert!(hover("untitled:1".into()).is_err());
        assert!(
            request(
                "textDocument/hover",
                serde_json::json!({ "textDocument": {} })
            )
            .is_err(),
            "no uri"
        );
        let open = |uri: String| {
            serde_json::json!({
                "textDocument": { "uri": uri, "languageId": "rust", "version": 1, "text": "/// starts with a slash" }
            })
        };
        assert!(notify("textDocument/didOpen", open(uri(&project.join("src/a.rs")))).is_ok());
        assert!(notify("textDocument/didOpen", open(uri(&dir.join("secret.rs")))).is_err());
        // A closed document may be gone with its folder; it is held to the root by its path alone.
        let close = |uri: String| serde_json::json!({ "textDocument": { "uri": uri } });
        assert!(notify(DID_CLOSE, close(uri(&project.join("gone/a.rs")))).is_ok());
        assert!(notify(DID_CLOSE, close(uri(&dir.join("secret.rs")))).is_err());
        // A closed document that is still there goes through the guard: a link out of the root is refused.
        assert!(notify(DID_CLOSE, close(uri(&project.join("src/link.rs")))).is_err());
        // A save names a document like any other: the root's, through the guard.
        let saved = |uri: String| serde_json::json!({ "textDocument": { "uri": uri }, "text": "fn main() {}" });
        assert!(
            notify(
                "textDocument/didSave",
                saved(uri(&project.join("src/a.rs")))
            )
            .is_ok()
        );
        assert!(notify("textDocument/didSave", saved(uri(&dir.join("secret.rs")))).is_err());
        assert!(
            notify(
                "textDocument/didSave",
                saved(uri(&project.join("src/link.rs")))
            )
            .is_err()
        );
        let saved_with_id = serde_json::json!({ "jsonrpc": "2.0", "id": 901, "method": "textDocument/didSave",
            "params": saved(uri(&project.join("src/a.rs"))) });
        assert!(
            host.send(handle, "page-a", &saved_with_id.to_string())
                .is_err()
        );
        // A notification carries no id: it would wait for an answer that never comes.
        let with_id = serde_json::json!({ "jsonrpc": "2.0", "id": 900, "method": DID_CLOSE,
            "params": close(uri(&project.join("src/a.rs"))) });
        assert!(host.send(handle, "page-a", &with_id.to_string()).is_err());
        // A code action carries back only the diagnostics the server published for the document, as it published
        // them; what goes out is its own copy.
        let a_rs = uri(&project.join("src/a.rs"));
        let published =
            serde_json::json!({ "message": "unused", "range": {}, "data": { "fix": 1.0 } });
        let actions = |diagnostics: serde_json::Value| {
            request(
                CODE_ACTION,
                serde_json::json!({ "textDocument": { "uri": a_rs }, "range": {},
                                    "context": { "diagnostics": diagnostics } }),
            )
        };
        let forged =
            serde_json::json!({ "message": "unused", "range": {}, "data": { "fix": "/etc/x" } });
        assert!(actions(serde_json::json!([])).is_ok(), "none carried back");
        assert!(
            actions(serde_json::json!([published])).is_err(),
            "nothing published yet"
        );
        let publish = serde_json::json!({ "jsonrpc": "2.0", "method": PUBLISH_DIAGNOSTICS,
            "params": { "uri": a_rs, "diagnostics": [published] } });
        note_message(&host.inner, handle, &publish.to_string());
        assert!(actions(serde_json::json!([forged])).is_err());
        assert!(actions(serde_json::json!({ "not": "a list" })).is_err());
        // Spelled otherwise, the diagnostics would not be looked at, and a reader ignoring case would take them.
        for params in [
            serde_json::json!({ "textDocument": { "uri": a_rs }, "range": {}, "Context": { "diagnostics": [forged] } }),
            serde_json::json!({ "textDocument": { "uri": a_rs }, "range": {}, "context": { "Diagnostics": [forged] } }),
            serde_json::json!({ "textDocument": { "uri": a_rs }, "range": {}, "context": [forged] }),
        ] {
            assert!(request(CODE_ACTION, params.clone()).is_err(), "{params}");
        }
        // Never more than were published: copies would make every one a search through them all.
        assert!(actions(serde_json::json!([published, published])).is_err());
        let kept = serde_json::json!({ "message": "unused", "range": {}, "data": { "fix": 1 } });
        assert!(actions(serde_json::json!([kept])).is_ok());
        let forwarded = std::iter::from_fn(|| rx.recv_timeout(Duration::from_secs(5)).ok())
            .find(|m| m.contains(CODE_ACTION) && m.contains("unused"))
            .unwrap();
        assert!(forwarded.contains(r#""fix":1.0"#), "{forwarded}");
        // A plain URI only: the server would cut `#x` or `?x` off and read the link, not the file checked.
        for tail in [
            "link.rs#x",
            "link.rs?x",
            "a.rs%00",
            "a.rs%0A",
            "src%2Fa.rs",
            "./a.rs",
            "link.rs ",
            r"x\..\..\..\secret.rs",
            "a|b.rs",
        ] {
            let uri = format!("{}/src/{tail}", uri(&project));
            assert!(hover(uri.clone()).is_err(), "{uri}");
        }
        // A key a reader ignoring case would take for a checked one is refused, wherever it is.
        let aliased = [
            serde_json::json!({ "textDocument": { "uri": uri(&project.join("src/a.rs")) },
                                "TextDocument": { "uri": uri(&dir.join("secret.rs")) } }),
            serde_json::json!({ "textDocument": { "uri": uri(&project.join("src/a.rs")),
                                                  "URI": uri(&dir.join("secret.rs")) } }),
            serde_json::json!({ "label": "x", "Data": { "file": dir.join("secret.rs").display().to_string() } }),
        ];
        for params in aliased {
            assert!(
                request("textDocument/hover", params.clone()).is_err(),
                "{params}"
            );
        }
        // A resolved item's `data` only as the server gave it in its latest answer.
        let resolve = |method: &str, data: serde_json::Value| {
            request(
                method,
                serde_json::json!({ "label": "/", "title": "t", "data": data }),
            )
        };
        let secret = serde_json::json!({ "file": dir.join("secret.rs").display().to_string() });
        assert!(
            resolve(COMPLETION_RESOLVE, secret.clone()).is_err(),
            "data the server did not give"
        );
        assert!(
            resolve(COMPLETION_RESOLVE, serde_json::Value::Null).is_ok(),
            "no data, nothing to read"
        );
        // The server answers request 1 of `method` (sent first) with `result`.
        let answered = |method: &str, result: serde_json::Value| {
            request(method, serde_json::json!({})).unwrap();
            let answer = serde_json::json!({ "jsonrpc": "2.0", "id": ids.get(), "result": result });
            note_message(&host.inner, handle, &answer.to_string());
        };
        let issued = serde_json::json!({ "file": file_of(&project), "offset": 1.0 });
        answered(
            COMPLETION,
            serde_json::json!({ "isIncomplete": false, "items": [{ "label": "a", "data": issued }] }),
        );
        assert!(resolve(COMPLETION_RESOLVE, secret.clone()).is_err());
        assert!(
            resolve(ACTION_RESOLVE, issued.clone()).is_err(),
            "a completion's data is no code action's"
        );
        // The page keeps `1.0` as `1`; the server gets its own copy back.
        let kept = serde_json::json!({ "file": file_of(&project), "offset": 1 });
        assert!(resolve(COMPLETION_RESOLVE, kept).is_ok());
        let forwarded = std::iter::from_fn(|| rx.recv_timeout(Duration::from_secs(5)).ok())
            .find(|m| m.contains(COMPLETION_RESOLVE) && m.contains("offset"))
            .unwrap();
        assert!(forwarded.contains(r#""offset":1.0"#), "{forwarded}");
        answered(
            CODE_ACTION,
            serde_json::json!([{ "title": "fix", "data": secret }]),
        );
        assert!(
            resolve(ACTION_RESOLVE, secret.clone()).is_ok(),
            "what the server itself gave, wherever it points"
        );
        // An id in flight cannot be used again: else the echo of a resolve the page stuffed with `items` would be
        // read as the answer to a completion request of the same id, and its `data` become the server's.
        let stuffed = serde_json::json!({ "jsonrpc": "2.0", "id": 77, "method": COMPLETION_RESOLVE,
            "params": { "label": "x", "items": [{ "label": "x", "data": secret }] } });
        host.send(handle, "page-a", &stuffed.to_string()).unwrap();
        let completion =
            serde_json::json!({ "jsonrpc": "2.0", "id": 77, "method": COMPLETION, "params": {} });
        assert!(
            host.send(handle, "page-a", &completion.to_string())
                .is_err()
        );
        // Once its answer is read, the id is free again.
        note_message(
            &host.inner,
            handle,
            r#"{"jsonrpc":"2.0","id":77,"result":null}"#,
        );
        assert!(host.send(handle, "page-a", &completion.to_string()).is_ok());
        // Parameters are an object, with no key a reader ignoring case could take for a checked one.
        assert!(
            request(
                "textDocument/hover",
                serde_json::json!([uri(&dir.join("secret.rs"))])
            )
            .is_err()
        );
        let non_ascii = serde_json::json!({ "textDocument": { "uri": uri(&project.join("src/a.rs")), "ur\u{130}": "x" } });
        assert!(request("textDocument/hover", non_ascii).is_err());
        host.stop(handle);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_same_page_shares_a_server_and_another_page_restarts_it() {
        if Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        let (dir, root) = setup("restart");
        let host = LspHost::new(dir.join("lsp.json"), vec![dir.join("bin")]);
        let (sink, _rx) = channel();
        let Started::Running { handle: first, .. } = host
            .start("project:1", &root, "rust", "page-a", sink.clone())
            .unwrap()
        else {
            panic!()
        };
        let Started::Running { handle: same, .. } = host
            .start("project:1", &root, "rust", "page-a", sink.clone())
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(first, same, "the same page gets the running server");
        assert!(
            host.start("project:1", &root, "rust", "page-b", sink.clone())
                .is_err(),
            "a restart right after the start is refused"
        );
        thread::sleep(RESTART_MIN);
        let Started::Running { handle: second, .. } = host
            .start("project:1", &root, "rust", "page-b", sink)
            .unwrap()
        else {
            panic!()
        };
        assert_ne!(first, second, "a reloaded page restarts it");
        assert!(!host.is_running(first) && host.is_running(second));
    }

    #[test]
    fn file_uris_decode_and_only_absolute_file_paths_count() {
        assert_eq!(
            file_uri_path("file:///Users/me/a%20b/%C3%BC.rs"),
            Some(PathBuf::from("/Users/me/a b/ü.rs"))
        );
        assert_eq!(file_uri_path("https://example.com/x"), None);
        assert_eq!(file_uri_path("file://relative"), None);
        assert_eq!(file_uri_path("file:///bad%zz"), None);
        assert_eq!(
            file_uri_path("file:///a%+1"),
            None,
            "a sign is no hex digit"
        );
        for uri in [
            "file:///a#x",
            "file:///a?x",
            "file:///a%2Fb",
            "file:///a//b",
            "file:///a/./b",
            "file:///a/../b",
            "file:///a%00",
            "file:///a/",
            "file:///a b",
            r"file:///a\b",
            "file:///ü",
            "file:///a/%252e%252e/b",
        ] {
            assert_eq!(page_uri_path(uri), None, "{uri}");
        }
        assert_eq!(
            page_uri_path("file:///a%23b%3F/%C3%BC%20x"),
            Some(PathBuf::from("/a#b?/ü x")),
            "escaped, they are names"
        );
        // A server's URI is read as it writes it: a name with a space or brackets still counts.
        assert_eq!(
            file_uri_path("file:///a b/[id].tsx"),
            Some(PathBuf::from("/a b/[id].tsx"))
        );
        let mut found = Vec::new();
        collect_locations(
            &serde_json::json!([{"uri": "file:///a.rs"}, {"targetUri": "file:///b.rs", "originSelectionRange": {}}]),
            &mut found,
        );
        assert_eq!(found, vec![PathBuf::from("/a.rs"), PathBuf::from("/b.rs")]);
    }

    #[test]
    fn ids_are_kept_exactly_and_only_within_what_javascript_tells_apart() {
        let key = |id: serde_json::Value| id_key(&id);
        assert_eq!(key(5.into()), Some("5".into()));
        assert_eq!(
            key(serde_json::json!(5.0)),
            key(5.into()),
            "the page may write 5 as 5.0"
        );
        assert_ne!(key("5".into()), key(5.into()));
        assert_eq!(key((-3).into()), Some("-3".into()));
        assert!(key(9_007_199_254_740_991_u64.into()).is_some());
        assert_eq!(
            key(9_007_199_254_740_992_u64.into()),
            None,
            "2^53 + 1 would read as 2^53"
        );
        assert_eq!(key(serde_json::json!(9_007_199_254_740_992.0)), None);
        assert_eq!(key(serde_json::json!(1.5)), None);
        assert_eq!(key(serde_json::json!(1e300)), None);
        assert_eq!(key("x".repeat(MAX_ID_BYTES + 1).into()), None);
        assert_eq!(key(serde_json::json!({ "a": 1 })), None);
        assert_eq!(key(serde_json::Value::Null), None);
    }

    #[test]
    fn only_named_files_in_the_toolchain_folders_become_readable() {
        if Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        let (dir, root) = setup("foreign");
        let tool = dir.join("toolchain");
        std::fs::create_dir_all(&tool).unwrap();
        let tool = tool.canonicalize().unwrap();
        let named = tool.join("lib.rs");
        std::fs::write(&named, "pub fn std() {}\n").unwrap();
        let other = tool.join("secret.rs");
        std::fs::write(&other, "secret").unwrap();
        let link = tool.join("link.rs");
        std::os::unix::fs::symlink(&other, &link).unwrap();
        // What a project file can make a server name (`#[path = "…"]`): outside the toolchain.
        let elsewhere = dir.canonicalize().unwrap().join("id_ed25519");
        std::fs::write(&elsewhere, "private key").unwrap();

        let host = LspHost::new(dir.join("lsp.json"), vec![dir.join("bin")]);
        let (sink, _rx) = channel();
        let Started::Running { handle, .. } = host
            .start("project:1", &root, "rust", "page-a", sink)
            .unwrap()
        else {
            panic!()
        };
        lock(&host.inner)
            .servers
            .get_mut(&handle)
            .unwrap()
            .toolchain = vec![tool.clone()];
        let answer = |id: u32| {
            let uris: Vec<_> = [&named, &link, &elsewhere]
                .iter()
                .map(|p| serde_json::json!({"uri": format!("file://{}", p.display())}))
                .collect();
            serde_json::json!({"jsonrpc": "2.0", "id": id, "result": uris}).to_string()
        };
        // An answer to nothing that was asked frees nothing.
        note_message(&host.inner, handle, &answer(9));
        assert!(host.read_foreign(handle, &named, 1024).is_err());

        let request = r#"{"jsonrpc":"2.0","id":9,"method":"textDocument/definition","params":{}}"#;
        host.send(handle, "page-a", request).unwrap();
        note_message(&host.inner, handle, &answer(9));
        assert_eq!(
            host.read_foreign(handle, &named, 1024).unwrap().content,
            "pub fn std() {}\n"
        );
        assert!(
            host.read_foreign(handle, &elsewhere, 1024).is_err(),
            "named, but not a toolchain file"
        );
        assert!(
            host.read_foreign(handle, &other, 1024).is_err(),
            "never named"
        );
        assert!(
            host.read_foreign(handle, &link, 1024).is_err(),
            "a link, even though named"
        );
        assert!(matches!(
            host.read_foreign(handle, &named, 4),
            Err(FilesError::TooLarge { .. })
        ));
    }

    #[test]
    fn every_location_answer_frees_named_files_but_a_hover_does_not() {
        if Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        let (dir, root) = setup("kinds");
        let tool = dir.join("toolchain");
        std::fs::create_dir_all(&tool).unwrap();
        let tool = tool.canonicalize().unwrap();
        let host = LspHost::new(dir.join("lsp.json"), vec![dir.join("bin")]);
        let (sink, _rx) = channel();
        let Started::Running { handle, .. } = host
            .start("project:1", &root, "rust", "page-a", sink)
            .unwrap()
        else {
            panic!()
        };
        lock(&host.inner)
            .servers
            .get_mut(&handle)
            .unwrap()
            .toolchain = vec![tool.clone()];
        let methods = [
            "textDocument/implementation",
            "textDocument/typeDefinition",
            "textDocument/references",
            "textDocument/hover",
        ];
        for (id, method) in methods.iter().enumerate() {
            let file = tool.join(format!("{id}.rs"));
            std::fs::write(&file, "x").unwrap();
            let request =
                serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": {}});
            host.send(handle, "page-a", &request.to_string()).unwrap();
            let uri = format!("file://{}", file.display());
            let answer = serde_json::json!({"jsonrpc": "2.0", "id": id, "result": [{"uri": uri}]});
            note_message(&host.inner, handle, &answer.to_string());
            let readable = host.read_foreign(handle, &file, 1024).is_ok();
            assert_eq!(readable, *method != "textDocument/hover", "{method}");
        }
    }

    #[test]
    fn location_requests_waiting_for_an_answer_are_capped() {
        if Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        let (dir, root) = setup("pending");
        let host = LspHost::new(dir.join("lsp.json"), vec![dir.join("bin")]);
        let (sink, _rx) = channel();
        let Started::Running { handle, .. } = host
            .start("project:1", &root, "rust", "page-a", sink)
            .unwrap()
        else {
            panic!()
        };
        // The stand-in echoes requests back, which answers nothing: they stay waiting.
        let request = |id: usize| {
            format!(
                r#"{{"jsonrpc":"2.0","id":{id},"method":"textDocument/definition","params":{{}}}}"#
            )
        };
        for id in 0..MAX_PENDING_ANSWERS {
            host.send(handle, "page-a", &request(id)).unwrap();
        }
        assert!(
            host.send(handle, "page-a", &request(MAX_PENDING_ANSWERS))
                .is_err()
        );
        assert!(host.is_running(handle), "a busy server is not stopped");
    }

    /// A host running `script` as the server of a root holding `a.rs`: the test's folder (first, so that it is dropped
    /// last), host, handle, what the page hears, the server's process, and the root.
    fn running(
        name: &str,
        script: &str,
    ) -> (Scratch, LspHost, u64, mpsc::Receiver<String>, u32, Root) {
        let (dir, root) = setup_with(name, script);
        std::fs::write(root.path().join("a.rs"), "").unwrap();
        let host = LspHost::new(dir.join("lsp.json"), vec![dir.join("bin")]);
        let (sink, rx) = channel();
        let Started::Running { handle, .. } = host
            .start("project:1", &root, "rust", "page-a", sink)
            .unwrap()
        else {
            panic!()
        };
        let pid = lock(&host.inner).servers[&handle].process.id();
        (dir, host, handle, rx, pid, root)
    }

    /// Whether a process runs, or waits to be reaped.
    fn alive(pid: u32) -> bool {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    /// A change of `root`'s `a.rs` to `len` characters.
    fn change(root: &Root, version: usize, len: usize) -> String {
        serde_json::json!({ "jsonrpc": "2.0", "method": "textDocument/didChange", "params": {
            "textDocument": { "uri": format!("file://{}", root.path().join("a.rs").display()), "version": version },
            "contentChanges": [{ "text": "x".repeat(len) }] } })
        .to_string()
    }

    /// Far more than a pipe holds.
    const LARGE: usize = 4 * 1024 * 1024;

    /// Waits until the page hears the server exited.
    fn hears_exited(rx: &mpsc::Receiver<String>) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        while let Ok(message) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            if message == EXITED_NOTIFICATION {
                return true;
            }
        }
        false
    }

    #[test]
    fn a_server_that_reads_nothing_holds_up_no_call() {
        if Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        let (_dir, host, handle, rx, pid, root) = running("deaf", DEAF_SERVER);
        let messages: Vec<String> = (0..3).map(|n| change(&root, n, LARGE)).collect();
        // Sent aside, so that a call that waits fails the test instead of hanging it.
        let (done, sent) = mpsc::channel();
        thread::scope(|scope| {
            scope.spawn(|| {
                for message in &messages {
                    host.send(handle, "page-a", message).unwrap();
                }
                let stopping = Instant::now();
                host.stop(handle);
                done.send(stopping.elapsed()).unwrap();
            });
            let in_time = sent.recv_timeout(Duration::from_secs(20));
            if in_time.is_err() {
                let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
            }
            assert!(in_time.expect("no call waits for the server") < Duration::from_secs(1));
        });
        assert!(!host.is_running(handle));
        assert!(hears_exited(&rx), "killed at the end of the grace");
    }

    #[test]
    fn messages_reach_a_server_in_the_order_they_were_sent() {
        if Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        let (_dir, host, handle, rx, _, root) = running("order", ECHO_SERVER);
        // Large ones between small ones: the small one after a large one must not overtake it.
        for version in 0..60 {
            let len = if version % 20 == 0 { LARGE } else { 1 };
            host.send(handle, "page-a", &change(&root, version, len))
                .unwrap();
        }
        for version in 0..60 {
            let echoed = rx.recv_timeout(Duration::from_secs(20)).unwrap();
            let echoed: serde_json::Value = serde_json::from_str(&echoed).unwrap();
            assert_eq!(echoed["params"]["textDocument"]["version"], version);
        }
        // All written: nothing counts as waiting any more.
        let deadline = Instant::now() + Duration::from_secs(5);
        let behind = || {
            let inner = lock(&host.inner);
            let behind = backlog(&inner.servers[&handle].backlog);
            (behind.bytes, behind.writing_since.is_some())
        };
        while behind() != (0, false) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(behind(), (0, false));
    }

    #[test]
    fn a_server_that_stopped_reading_is_stopped_by_the_next_message() {
        if Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        type Fall = fn(&mut Backlog);
        let cases: [(&str, Fall); 2] = [
            ("stuck-full", |behind| behind.bytes = MAX_QUEUED_BYTES),
            ("stuck-long", |behind| {
                behind.writing_since = Instant::now().checked_sub(HUNG_AFTER);
            }),
        ];
        for (name, fall_behind) in cases {
            if name == "stuck-long" && !clock_reaches_back() {
                continue;
            }
            let (_dir, host, handle, rx, pid, root) = running(name, DEAF_SERVER);
            host.send(handle, "page-a", &change(&root, 1, LARGE))
                .unwrap();
            // Its writer is at it.
            let deadline = Instant::now() + Duration::from_secs(5);
            let writing = || {
                let inner = lock(&host.inner);
                backlog(&inner.servers[&handle].backlog)
                    .writing_since
                    .is_some()
            };
            while !writing() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            // Behind, but not too far: it runs on.
            host.send(handle, "page-a", &change(&root, 2, 1)).unwrap();
            fall_behind(&mut backlog(&lock(&host.inner).servers[&handle].backlog));
            assert!(
                host.send(handle, "page-a", &change(&root, 3, 1)).is_err(),
                "{name}"
            );
            assert!(!host.is_running(handle), "{name}");
            assert!(hears_exited(&rx), "{name}");
            host.shutdown();
            assert!(!alive(pid), "{name}");
        }
    }

    #[test]
    fn a_backlog_takes_any_one_message_and_then_up_to_its_limit() {
        let behind = |bytes| Backlog {
            bytes,
            writing_since: Some(Instant::now()),
        };
        assert!(!behind(0).is_stuck(MAX_QUEUED_BYTES + 1));
        assert!(!behind(1).is_stuck(MAX_QUEUED_BYTES - 1));
        assert!(behind(1).is_stuck(MAX_QUEUED_BYTES));
        assert!(behind(1).is_stuck(usize::MAX));
    }

    /// A server that closes its input and runs on.
    const CLOSED_SERVER: &str = r#"#!/usr/bin/env python3
import os, sys, time
os.close(0)
body = b'{"jsonrpc":"2.0","method":"closed"}'
sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
sys.stdout.buffer.flush()
while True:
    time.sleep(60)
"#;

    #[test]
    fn a_failed_write_ends_the_server_and_the_page_hears_it() {
        if Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        let (_dir, host, handle, rx, pid, root) = running("closed", CLOSED_SERVER);
        assert!(
            rx.recv_timeout(Duration::from_secs(20))
                .unwrap()
                .contains("closed")
        );
        // Until one fails: another process may hold the pipe's other end a moment longer than the server (started by
        // `python3` on its way, or while the pipe was made), and a message written then is lost without an error.
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut version = 0;
        while host.is_running(handle) && Instant::now() < deadline {
            version += 1;
            if let Err(error) = host.send(handle, "page-a", &change(&root, version, 1)) {
                // The failed write ended it, not this call: that would say it is hung.
                assert!(error.to_string().contains(NO_SERVER), "{error}");
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(!host.is_running(handle));
        assert!(hears_exited(&rx));
        host.shutdown();
        assert!(!alive(pid));
    }

    #[test]
    fn a_shutdown_leaves_no_server_running_and_starts_none_again() {
        if Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        // Neither reads nor exits: only the kill at the end of the grace ends it, and the shutdown waits for that —
        // for one stopped just before, too.
        for stopped_before in [false, true] {
            let (_dir, host, handle, _rx, pid, root) =
                running(&format!("shutdown-{stopped_before}"), DEAF_SERVER);
            assert!(alive(pid));
            if stopped_before {
                host.stop(handle);
            }
            let started = Instant::now();
            host.shutdown();
            assert!(started.elapsed() < EXIT_GRACE + REAP_GRACE * 2);
            assert!(!alive(pid), "gone, and reaped");
            assert!(!host.is_running(handle));
            let (sink, _rx) = channel();
            assert!(matches!(
                host.start("project:1", &root, "rust", "page-a", sink),
                Err(FilesError::Refused { .. })
            ));
        }
    }

    #[test]
    fn a_page_that_hears_a_server_exited_can_start_it_anew() {
        if Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        let (dir, root) = setup_with("anew", "#!/bin/sh\nexit 0\n");
        let host = Arc::new(LspHost::new(dir.join("lsp.json"), vec![dir.join("bin")]));
        let (tell, heard) = mpsc::channel();
        let (tell, seen) = (Mutex::new(tell), Arc::downgrade(&host));
        let sink: Sink = Arc::new(move |message| {
            if message == EXITED_NOTIFICATION
                && let Some(host) = seen.upgrade()
            {
                let left = lock(&host.inner).servers.len();
                let _ = tell.lock().unwrap().send(left);
            }
        });
        host.start("project:1", &root, "rust", "page-a", sink)
            .unwrap();
        let left = heard.recv_timeout(Duration::from_secs(20)).unwrap();
        assert_eq!(left, 0, "forgotten before the page hears it");
    }

    #[test]
    fn a_slow_start_holds_up_no_message_and_a_shutdown_ends_it() {
        if Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        let (dir, host, handle, _rx, _, root) = running("slow", ECHO_SERVER);
        // From here on the toolchain takes its time to say where it lives.
        let (rustc, asked) = (dir.join("bin/rustc"), dir.join("asked"));
        std::fs::write(
            &rustc,
            format!(
                "#!/bin/sh\n/usr/bin/touch '{}'\n/bin/sleep 1\n",
                asked.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&rustc, std::fs::Permissions::from_mode(0o755)).unwrap();
        thread::scope(|scope| {
            let (sink, _rx) = channel();
            let starting = scope.spawn(|| host.start("project:2", &root, "rust", "page-a", sink));
            let deadline = Instant::now() + Duration::from_secs(20);
            while !asked.exists() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            let sending = Instant::now();
            host.send(handle, "page-a", &change(&root, 1, 1)).unwrap();
            host.opened(handle, "page-a");
            assert!(
                sending.elapsed() < Duration::from_secs(1),
                "sent while the other starts"
            );
            assert!(!starting.is_finished());
            // Without its program, an attempt to run the server would fail in another way than a refusal.
            std::fs::remove_file(dir.join("bin/rust-analyzer")).unwrap();
            host.shutdown();
            assert!(
                host.starting.try_lock().is_ok(),
                "the shutdown waited for the start"
            );
            assert!(
                matches!(starting.join().unwrap(), Err(FilesError::Refused { .. })),
                "nothing was started after the shutdown"
            );
            assert!(lock(&host.inner).servers.is_empty());
        });
    }

    /// Waits until `pid` is gone: one that is no child of ours is reaped by the system, in its own time.
    fn goes(pid: u32) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        while alive(pid) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        !alive(pid)
    }

    #[test]
    fn a_server_ends_with_everything_it_started() {
        // A wrapper that exits when asked, and one that only a kill ends; what either started goes on by itself, and
        // holds the output open, so the page would never hear the end.
        for (name, wrapper) in [("exits", "exec /bin/cat >/dev/null"), ("stays", "wait")] {
            for how in [End::Asked, End::Killed] {
                let script = format!(
                    "#!/bin/sh\n/bin/sleep 60 &\necho $! > pid.new\n/bin/mv pid.new pid\n{wrapper}\n"
                );
                let (_dir, host, handle, rx, pid, root) =
                    running(&format!("group-{name}-{how:?}"), &script);
                let written = root.path().join("pid");
                let deadline = Instant::now() + Duration::from_secs(20);
                while !written.exists() && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(5));
                }
                let started: u32 = std::fs::read_to_string(&written)
                    .unwrap()
                    .trim()
                    .parse()
                    .unwrap();
                assert!(alive(started), "{name} {how:?}");
                lock(&host.inner).end(handle, how);
                host.shutdown();
                assert!(goes(pid), "{name} {how:?}");
                assert!(goes(started), "{name} {how:?}");
                assert!(hears_exited(&rx), "{name} {how:?}");
            }
        }
    }

    #[test]
    fn a_page_takes_only_so_many_starts_at_once() {
        if Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        let (_dir, host, handle, _rx, _, root) = running("starts", ECHO_SERVER);
        let start = |id: &str, page: &str| host.start(id, &root, "rust", page, channel().0);
        thread::scope(|scope| {
            // A start that takes its time.
            let slow = host.starting.lock().unwrap();
            let waiting: Vec<_> = (0..MAX_STARTING)
                .map(|n| scope.spawn(move || start(&format!("project:{}", n + 2), "page-a")))
                .collect();
            let deadline = Instant::now() + Duration::from_secs(20);
            while host.starts.load(Ordering::Relaxed) < MAX_STARTING && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            let one_more = scope.spawn(|| start("project:99", "page-a"));
            let deadline = Instant::now() + Duration::from_secs(5);
            while !one_more.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            let refused_at_once = one_more.is_finished();
            // One that runs already is no start: it is given at once.
            assert!(matches!(
                start("project:1", "page-a"),
                Ok(Started::Running { handle: given, .. }) if given == handle
            ));
            // Nothing needs to start for this test: those waiting are refused.
            lock(&host.inner).closed = true;
            drop(slow);
            assert!(refused_at_once);
            assert!(one_more.join().unwrap().is_err());
            for start in waiting {
                assert!(start.join().unwrap().is_err());
            }
        });
        assert_eq!(
            host.starts.load(Ordering::Relaxed),
            0,
            "each gave its place back"
        );
    }

    #[test]
    fn a_host_dropped_leaves_no_server_running() {
        if Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        let (_dir, host, _, _rx, pid, _root) = running("dropped", DEAF_SERVER);
        assert!(alive(pid));
        drop(host);
        assert!(!alive(pid), "gone, and reaped");
    }

    /// Makes every request of `handle`'s still waiting look as if it had waited `by` longer.
    fn age(host: &LspHost, handle: u64, by: Duration, only: impl Fn(&str) -> bool) {
        let mut inner = lock(&host.inner);
        let server = inner.servers.get_mut(&handle).unwrap();
        for (key, since) in &mut server.in_flight {
            if only(key) {
                *since = since.checked_sub(by).unwrap();
            }
        }
    }

    /// Whether the clock reaches back far enough to make requests look old ([`age`]): not so on a machine booted
    /// moments ago.
    fn clock_reaches_back() -> bool {
        Instant::now().checked_sub(HUNG_AFTER * 2).is_some()
    }

    #[test]
    fn a_server_whose_waiting_requests_fill_up_unanswered_is_stopped() {
        if Command::new("python3").arg("--version").output().is_err() || !clock_reaches_back() {
            return;
        }
        // The stand-in echoes requests back, which answers nothing: they stay waiting.
        let request = |id: usize, method: &str| {
            serde_json::json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": {} })
                .to_string()
        };
        for (name, method, cap) in [
            (
                "hung-watched",
                "textDocument/definition",
                MAX_PENDING_ANSWERS,
            ),
            ("hung-any", "textDocument/hover", MAX_IN_FLIGHT),
        ] {
            let (dir, root) = setup(name);
            let host = LspHost::new(dir.join("lsp.json"), vec![dir.join("bin")]);
            let (sink, rx) = channel();
            let Started::Running { handle, .. } = host
                .start("project:1", &root, "rust", "page-a", sink)
                .unwrap()
            else {
                panic!()
            };
            for id in 0..cap {
                host.send(handle, "page-a", &request(id, method)).unwrap();
            }
            // Full but answered lately: refused, and still running.
            age(&host, handle, HUNG_AFTER / 2, |_| true);
            assert!(host.send(handle, "page-a", &request(cap, method)).is_err());
            assert!(host.is_running(handle), "{name}");
            // Full, and the oldest waited past the limit: stopped, and the page hears it exited.
            age(&host, handle, HUNG_AFTER / 2, |key| key == "0");
            assert!(host.send(handle, "page-a", &request(cap, method)).is_err());
            assert!(!host.is_running(handle), "{name}");
            assert!(
                rx.iter().any(|message| message == EXITED_NOTIFICATION),
                "{name}"
            );
        }
    }

    #[test]
    fn only_the_requests_that_fill_up_tell_whether_a_server_hangs() {
        if Command::new("python3").arg("--version").output().is_err() || !clock_reaches_back() {
            return;
        }
        let (dir, root) = setup("hung-other");
        let host = LspHost::new(dir.join("lsp.json"), vec![dir.join("bin")]);
        let (sink, _rx) = channel();
        let Started::Running { handle, .. } = host
            .start("project:1", &root, "rust", "page-a", sink)
            .unwrap()
        else {
            panic!()
        };
        let request = |id: usize, method: &str| {
            serde_json::json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": {} })
                .to_string()
        };
        // An old hover waits, the definitions that fill their limit are fresh: the server is busy, not hung.
        host.send(handle, "page-a", &request(0, "textDocument/hover"))
            .unwrap();
        age(&host, handle, HUNG_AFTER, |_| true);
        for id in 1..=MAX_PENDING_ANSWERS {
            host.send(handle, "page-a", &request(id, "textDocument/definition"))
                .unwrap();
        }
        assert!(
            host.send(handle, "page-a", &request(9999, "textDocument/definition"))
                .is_err()
        );
        assert!(host.is_running(handle));
    }

    #[test]
    fn no_more_than_the_limit_of_servers_run_at_once() {
        if Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        let (dir, root) = setup("cap");
        let host = LspHost::new(dir.join("lsp.json"), vec![dir.join("bin")]);
        let (sink, _rx) = channel();
        for i in 0..MAX_SERVERS {
            let started = host.start(
                &format!("project:{i}"),
                &root,
                "rust",
                "page-a",
                sink.clone(),
            );
            assert!(matches!(started, Ok(Started::Running { .. })), "{i}");
        }
        assert!(
            host.start("project:extra", &root, "rust", "page-a", sink)
                .is_err()
        );
    }

    #[test]
    fn a_server_without_open_documents_stops_after_the_idle_limit() {
        if Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        let (dir, root) = setup("idle");
        let host = LspHost::with_idle_limit(
            dir.join("lsp.json"),
            vec![dir.join("bin")],
            Duration::from_millis(200),
        );
        let (sink, _rx) = channel();
        let Started::Running { handle, .. } = host
            .start("project:1", &root, "rust", "page-a", sink)
            .unwrap()
        else {
            panic!()
        };
        host.opened(handle, "page-a");
        thread::sleep(Duration::from_millis(600));
        assert!(host.is_running(handle), "an open document keeps it");
        host.closed(handle, "page-a");
        let deadline = Instant::now() + Duration::from_secs(5);
        while host.is_running(handle) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        assert!(!host.is_running(handle));
    }

    #[test]
    fn missing_disabled_single_file_and_unknown_languages_start_nothing() {
        let (dir, root) = setup("none");
        let host = LspHost::new(dir.join("lsp.json"), vec![dir.join("bin")]);
        let (sink, _rx) = channel();
        assert!(matches!(
            host.start("project:1", &root, "python", "page-a", sink.clone()).unwrap(),
            Started::Missing { server, .. } if server == "pyright"
        ));
        assert_eq!(
            host.start("project:1", &root, "cobol", "page-a", sink.clone())
                .unwrap(),
            Started::None
        );
        std::fs::write(
            dir.join("lsp.json"),
            r#"{"servers": {"rust-analyzer": false}}"#,
        )
        .unwrap();
        assert!(matches!(
            host.start("project:1", &root, "rust", "page-a", sink.clone())
                .unwrap(),
            Started::Disabled { .. }
        ));
        std::fs::write(root.path().join("one.rs"), "fn main() {}").unwrap();
        let single = Root::single_file(&root.path().join("one.rs")).unwrap();
        assert_eq!(
            host.start("grant:1", &single, "rust", "page-a", sink)
                .unwrap(),
            Started::None
        );
    }

    #[test]
    fn only_commands_the_server_offered_run_and_each_only_once() {
        if Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        let (dir, root) = setup("offers");
        let host = LspHost::new(dir.join("lsp.json"), vec![dir.join("bin")]);
        let (sink, _rx) = channel();
        let Started::Running { handle, .. } = host
            .start("project:1", &root, "rust", "page-a", sink)
            .unwrap()
        else {
            panic!()
        };
        // Every command a fresh id: the stand-in answers none, so an id stays in flight.
        let ids = std::cell::Cell::new(100_u64);
        let execute = |params: serde_json::Value| {
            ids.set(ids.get() + 1);
            let message = serde_json::json!({
                "jsonrpc": "2.0", "id": ids.get(), "method": "workspace/executeCommand", "params": params,
            });
            host.send(handle, "page-a", &message.to_string())
        };
        // The server answers `id` (a request of `method` sent first) with `result`.
        let answer = |id: u64, method: &str, result: serde_json::Value| {
            let request =
                serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": {}});
            host.send(handle, "page-a", &request.to_string()).unwrap();
            let answer = serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result});
            note_message(&host.inner, handle, &answer.to_string());
        };

        assert!(execute(serde_json::json!({"command": "fix", "arguments": [1]})).is_err());

        // A bare `Command` and a `CodeAction` carrying one are both offered.
        answer(
            1,
            "textDocument/codeAction",
            serde_json::json!([
                {"title": "a", "command": "fix", "arguments": [1.0, {"k": "v"}]},
                {"title": "b", "kind": "quickfix", "command": {"title": "b", "command": "organize"}},
            ]),
        );
        // A key `Command` does not name is refused, and leaves the offer standing.
        assert!(
            execute(serde_json::json!({"command": "fix", "arguments": [1, {"k": "v"}], "Arguments": [9]}))
                .is_err()
        );
        // `1.0` comes back from the page as `1`.
        assert!(
            execute(serde_json::json!({"command": "fix", "arguments": [1, {"k": "v"}]})).is_ok()
        );
        assert!(
            execute(serde_json::json!({"command": "fix", "arguments": [1, {"k": "v"}]})).is_err(),
            "an offer runs once"
        );
        assert!(execute(serde_json::json!({"command": "organize", "arguments": []})).is_err());
        assert!(execute(serde_json::json!({"command": "organize"})).is_ok());

        // A new code-action answer replaces what was on offer.
        answer(
            2,
            "textDocument/codeAction",
            serde_json::json!([{"title": "c", "command": "old"}]),
        );
        answer(3, "textDocument/codeAction", serde_json::json!([]));
        assert!(execute(serde_json::json!({"command": "old"})).is_err());
        // A resolve answer offers nothing: the page chose what was resolved, and a server may echo it.
        answer(
            4,
            "codeAction/resolve",
            serde_json::json!({"title": "d", "command": {"title": "d", "command": "made-up", "arguments": ["x"]}}),
        );
        assert!(execute(serde_json::json!({"command": "made-up", "arguments": ["x"]})).is_err());

        // Two requests out: the older one's late answer does not replace the newer one's offers.
        for id in [6, 7] {
            let request = serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "textDocument/codeAction", "params": {}});
            host.send(handle, "page-a", &request.to_string()).unwrap();
        }
        let reply = |id: u64, command: &str| {
            let answer = serde_json::json!({"jsonrpc": "2.0", "id": id, "result": [{"title": "t", "command": command}]});
            note_message(&host.inner, handle, &answer.to_string());
        };
        reply(7, "fresh");
        reply(6, "stale");
        assert!(execute(serde_json::json!({"command": "stale"})).is_err());
        assert!(execute(serde_json::json!({"command": "fresh"})).is_ok());

        // An answer to anything else offers nothing.
        answer(
            5,
            "textDocument/hover",
            serde_json::json!({"title": "e", "command": "sneaky"}),
        );
        assert!(execute(serde_json::json!({"command": "sneaky"})).is_err());
    }
}
