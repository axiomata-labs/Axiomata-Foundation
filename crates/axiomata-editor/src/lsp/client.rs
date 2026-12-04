//! One language server as the editor sees it (Axiomata-OS `editor/lsp/client.ts`; ED6, L1; `rust-core.md` P2–P14):
//! the `initialize` handshake, the documents open on it, the requests, and what it publishes about them.
//!
//! **No input or output of its own** (P2). The caller hands in what the host read from the server
//! ([`LspClient::receive`]), takes out what to send ([`LspClient::take_outgoing`]), and says what time it is. The
//! documents are the caller's; the client follows each with a bookmark of its own (S3).
//!
//! **Document sync** (P4, P8). A document is opened with its text as it would be saved, then every change is read
//! from the bookmark, converted against a copy of the server's text, applied to that copy, and sent after
//! [`CHANGE_DELAY`] of quiet — as ranges when the server takes them, else the whole text. Before every request what is
//! pending goes out at once, so a server never answers about an old text.
//!
//! **Answers** (P5) are converted against the text their request was asked about and carry its revision; the caller
//! drops what no longer fits. **Diagnostics** (P14) are converted against the version they name and carried along
//! every change since, so they never end inside a character.

use std::collections::{HashMap, VecDeque};

use serde_json::{Value, json};

use super::answers::{
    Coords, Location, RefusedEdit, WorkspaceEdit, hover_markdown, parse_locations,
    parse_protocol_edits, parse_workspace_edit, range_json, to_bytes,
};
use super::code_actions::{
    CODE_ACTION_KINDS, CodeActionItem, ServerCommand, parse_code_action, parse_code_actions,
};
use super::completion::{CompletionAnswer, CompletionItem, parse_completion, parse_item};
use super::diagnostics::{
    Diagnostic, DiagnosticSet, ProtocolDiagnostic, parse_diagnostics, sort_diagnostics,
};
use super::encoding::{PositionEncoding, range_to_protocol, to_protocol};
use super::rpc::{self, Incoming, RpcError};
use super::signature::{SignatureView, parse_signature_help};
use super::uri::{document_key, file_uri};
use crate::detect::{FileShape, join_for_save};
use crate::document::{Change, Document, Follower, Millis};
use crate::position::{Pos, Range};
use crate::rope::Rope;
use crate::text_edits::{TextEdit, map_position};

/// Quiet time after the last change before the server hears about it.
pub const CHANGE_DELAY: Millis = Millis(150);

/// How long after a command of ours finished the server may still send its edit (`workspace/applyEdit`, L23) — some
/// answer the command first.
pub const APPLY_EDIT_GRACE: Millis = Millis(1000);

/// The longest a command of ours may run before the client gives up on it (L23): a server that never answers must
/// not keep the door for its edits open.
pub const COMMAND_LIMIT: Millis = Millis(60_000);

/// What the host sends when the server's output ended (it crashed or was stopped); `axiomata-files`'
/// `EXITED_NOTIFICATION`.
pub const EXITED_METHOD: &str = "$/axiomata/exited";

/// Versions of a document kept for diagnostics still to come (P14); a server further behind than that is answered
/// against the current text.
const MAX_VERSIONS: usize = 64;

/// Files not open here whose diagnostics are kept.
const MAX_ELSEWHERE: usize = 4096;

/// What the client tells a server it may refuse with, when it asks for an edit outside a command of ours.
const UNASKED_EDIT: &str = "Axiomata applies edits only for a command it ran";

/// What the client tells a server whose edit is about a text it has not been sent yet.
const STALE_EDIT: &str = "the document changed; ask again";

/// One request of the client's, to match its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RequestId(pub u64);

/// A request of the server's, to answer (`workspace/applyEdit`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerRequestId(Value);

/// Where the client stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClientState {
    /// The handshake runs.
    Starting,
    /// The server answers.
    Ready,
    /// The handshake failed.
    Failed,
    /// The server is gone.
    Exited,
}

/// How a server wants to hear about changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SyncKind {
    /// Not at all.
    None,
    /// The whole text each time.
    #[default]
    Full,
    /// The changed ranges.
    Incremental,
}

/// What a server said it can do, at the handshake.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag per capability the server states; they are independent, not a hidden state machine"
)]
pub struct Capabilities {
    /// How it hears about changes.
    pub sync: SyncKind,
    /// How it counts columns.
    pub encoding: PositionEncoding,
    /// Whether it completes at all.
    pub completes: bool,
    /// The characters after which it offers completions (`.`, `:`).
    pub completion_triggers: Vec<String>,
    /// Whether it fills in an item when asked (`completionItem/resolve`).
    pub resolves_completion: bool,
    /// Whether it renames.
    pub renames: bool,
    /// Whether it checks a place before renaming (`prepareRename`).
    pub prepares_rename: bool,
    /// The characters after which it offers a signature (`(`, `,`).
    pub signature_triggers: Vec<String>,
    /// The characters that refresh an open signature.
    pub signature_retriggers: Vec<String>,
    /// Whether it offers code actions.
    pub code_actions: bool,
    /// Whether it fills in a chosen action (`codeAction/resolve`).
    pub resolves_code_action: bool,
}

/// The requests that answer with places (the method is `textDocument/<kind>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LocationKind {
    /// Where the symbol is defined.
    Definition,
    /// Its implementations.
    Implementation,
    /// Where its type is defined.
    TypeDefinition,
    /// Every use, the declaration included.
    References,
}

impl LocationKind {
    const fn method(self) -> &'static str {
        match self {
            Self::Definition => "textDocument/definition",
            Self::Implementation => "textDocument/implementation",
            Self::TypeDefinition => "textDocument/typeDefinition",
            Self::References => "textDocument/references",
        }
    }
}

/// A server's answer, read.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    /// What it says about the symbol, as Markdown; `None` when nothing.
    Hover(Option<String>),
    /// The places it names.
    Locations(Vec<Location>),
    /// What it offers.
    Completion(CompletionAnswer),
    /// An item with what it filled in.
    ResolvedCompletion(Box<CompletionItem>),
    /// The call's signature; `None` when the cursor left the call.
    Signature(Option<SignatureView>),
    /// Whether the symbol can be renamed, and its current name.
    PrepareRename(Option<String>),
    /// A rename's edits.
    Rename(WorkspaceEdit),
    /// A formatting's edits, in bytes; `None` when it does not format.
    Formatting(Option<Vec<TextEdit>>),
    /// The code actions for a range.
    CodeActions(Vec<CodeActionItem>),
    /// An action with its edit filled in.
    ResolvedCodeAction(Box<CodeActionItem>),
    /// A command ran.
    CommandDone,
}

/// Why something the client was asked for did not happen.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum LspError {
    /// The handshake has not finished.
    #[error("the language server is not ready")]
    NotReady,
    /// The server is gone, or never came up.
    #[error("the language server is gone")]
    Gone,
    /// The document is not open on this server.
    #[error("{0} is not open on the language server")]
    NotOpen(String),
    /// A command of ours ran past [`COMMAND_LIMIT`] without an answer.
    #[error("the language server did not answer in time")]
    TimedOut,
    /// A command of ours still runs: whose edit would be whose (L23).
    #[error("another command is still running")]
    CommandRunning,
    /// The server answered with an error.
    #[error(transparent)]
    Rpc(#[from] RpcError),
    /// The edit was refused: it would create, move or delete files (L16), or names too many.
    #[error(transparent)]
    RefusedEdit(#[from] RefusedEdit),
}

/// What happened, read from the server.
#[derive(Debug, Clone, PartialEq)]
pub enum LspEvent {
    /// The handshake finished.
    Ready,
    /// The handshake failed: the server's reason.
    Failed(String),
    /// The server is gone; its diagnostics are, too.
    Exited,
    /// The diagnostics of `uri` changed.
    Diagnostics {
        /// The document.
        uri: String,
    },
    /// The answer to request `id`, read against the text asked about — that text's revision.
    Answer {
        /// The request.
        id: RequestId,
        /// The document's revision the request was asked at.
        revision: u64,
        /// What the server said.
        answer: Answer,
    },
    /// Request `id` failed.
    AnswerFailed {
        /// The request.
        id: RequestId,
        /// Why.
        error: LspError,
    },
    /// While a command of ours runs, the server asks for an edit: apply it and answer with
    /// [`LspClient::answer_apply_edit`] (L23).
    ApplyEdit {
        /// The server's request, to answer.
        id: ServerRequestId,
        /// The edit, in bytes for the files open here. One about a text the server has not been sent the client has
        /// refused itself — which it can tell only for what [`LspClient::changed`] has read.
        edit: WorkspaceEdit,
    },
}

/// What [`LspClient::prepare_rename`] and the resolving requests do: ask the server, or answer at once when there is
/// nothing to ask.
#[derive(Debug, Clone, PartialEq)]
pub enum Asked {
    /// Asked: the answer comes as an event.
    Sent(RequestId),
    /// Nothing to ask: here is the answer.
    Answered(Answer),
}

#[derive(Debug, Clone)]
enum Kind {
    Initialize,
    Hover,
    Locations,
    Completion,
    ResolveCompletion(Box<CompletionItem>),
    Signature,
    PrepareRename(String),
    Rename,
    Formatting,
    CodeActions,
    ResolveCodeAction(Box<CodeActionItem>),
    ExecuteCommand,
}

#[derive(Debug)]
struct Pending {
    kind: Kind,
    /// The document asked about (its key, [`document_key`]), its text then, and its revision.
    uri: String,
    snapshot: Rope,
    revision: u64,
    /// The version each open document had on the server when asked: a place in another open file is read against
    /// its copy only while that is still the version.
    versions: Vec<(String, i64)>,
}

/// Where the text a server's place in a file is about stands.
enum Lookup<'a> {
    /// Known: this text.
    Text(&'a Rope),
    /// The file is not open here.
    NotOpen,
    /// The file is open, but the server's text and this one have parted since.
    Stale,
}

/// One version sent, kept for diagnostics about it (P14).
#[derive(Debug)]
struct Version {
    number: i64,
    rope: Rope,
    /// Where in the document's change log the changes after this version start.
    log_at: usize,
}

#[derive(Debug)]
struct OpenDoc {
    /// The URI as the caller named it: what the server is told.
    name: String,
    language_id: String,
    users: usize,
    follower: Option<Follower>,
    /// Whether the server has been told (it may be opened before the handshake ends).
    announced: bool,
    version: i64,
    /// The server's text, in the store's form: what every change is converted against.
    mirror: Rope,
    shape: FileShape,
    queued: Vec<Value>,
    full: bool,
    due: Option<Millis>,
    versions: VecDeque<Version>,
    /// Every change since the oldest kept version, in bytes, in order.
    log: Vec<Change>,
    diagnostics: DiagnosticSet,
}

/// The command of ours whose edits the server may send, and until when (L23).
impl OpenDoc {
    /// Whether the server has this text exactly — nothing pending — and `version`, when an edit names one, is the
    /// one sent.
    fn in_step(&self, version: Option<i64>) -> bool {
        self.due.is_none()
            && self.queued.is_empty()
            && !self.full
            && version.is_none_or(|v| v == self.version)
    }

    /// Drops the first `count` versions kept, and the changes before the first one left.
    fn drop_versions(&mut self, count: usize) {
        self.versions.drain(..count.min(self.versions.len()));
        let cut = self
            .versions
            .front()
            .map_or(self.log.len(), |k| k.log_at)
            .min(self.log.len());
        self.log.drain(..cut);
        for k in &mut self.versions {
            k.log_at -= cut.min(k.log_at);
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Applier {
    /// The `workspace/executeCommand` request.
    id: u64,
    /// Whether it still runs.
    running: bool,
    /// Until when its edits are taken: [`COMMAND_LIMIT`] after it started while it runs, [`APPLY_EDIT_GRACE`] after
    /// its answer once it answered.
    until: Millis,
}

/// One language server's client.
#[derive(Debug)]
pub struct LspClient {
    state: ClientState,
    failure: Option<String>,
    caps: Capabilities,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    docs: HashMap<String, OpenDoc>,
    /// What servers published about documents not open here, as they counted.
    elsewhere: HashMap<String, Vec<ProtocolDiagnostic>>,
    applier: Option<Applier>,
    outgoing: Vec<String>,
    /// The workspace folder, as the handshake named it — the answer to `workspace/workspaceFolders`.
    folders: Value,
}

/// The client's capabilities as the handshake states them.
fn client_capabilities() -> Value {
    json!({
        "general": { "positionEncodings": ["utf-8", "utf-16"] },
        "textDocument": {
            // A save is told (`didSave`): rust-analyzer runs `cargo check` on it, and its errors are only renewed then.
            "synchronization": { "dynamicRegistration": false, "willSave": false, "didSave": true },
            "publishDiagnostics": { "relatedInformation": false, "versionSupport": true },
            "hover": { "contentFormat": ["markdown", "plaintext"] },
            "definition": { "linkSupport": true },
            "implementation": { "linkSupport": true },
            "typeDefinition": { "linkSupport": true },
            "references": {},
            "completion": {
                "contextSupport": true,
                "completionItem": {
                    "snippetSupport": true,
                    "documentationFormat": ["markdown", "plaintext"],
                    "labelDetailsSupport": true,
                    "insertReplaceSupport": true,
                    "resolveSupport": { "properties": ["documentation", "detail", "additionalTextEdits"] },
                },
                "completionList": { "itemDefaults": ["editRange", "insertTextFormat"] },
            },
            "formatting": {},
            "signatureHelp": {
                "contextSupport": true,
                "signatureInformation": {
                    "documentationFormat": ["markdown", "plaintext"],
                    "parameterInformation": { "labelOffsetSupport": true },
                    "activeParameterSupport": true,
                },
            },
            "rename": { "prepareSupport": true },
            "codeAction": {
                "codeActionLiteralSupport": { "codeActionKind": { "valueSet": CODE_ACTION_KINDS } },
                "isPreferredSupport": true,
                "disabledSupport": true,
                "dataSupport": true,
                "resolveSupport": { "properties": ["edit"] },
            },
        },
        // A rename's edits come as text only: moving or creating files is not offered (L16).
        "workspace": {
            "workspaceFolders": true,
            "configuration": false,
            "workspaceEdit": { "documentChanges": true, "resourceOperations": [] },
            // Only for a command of ours, while it runs (L23).
            "applyEdit": true,
            "executeCommand": { "dynamicRegistration": false },
        },
        "window": { "workDoneProgress": false },
    })
}

/// The server's `textDocumentSync`: a kind, or options carrying one; options without `change` mean no edits.
fn sync_kind_of(value: Option<&Value>) -> SyncKind {
    let kind = match value {
        None => return SyncKind::Full,
        Some(Value::Object(o)) => o.get("change").and_then(Value::as_u64).unwrap_or(0),
        Some(v) => v.as_u64().unwrap_or(1),
    };
    match kind {
        0 => SyncKind::None,
        2 => SyncKind::Incremental,
        _ => SyncKind::Full,
    }
}

/// A list of strings in a capability, others skipped.
fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).map_or_else(Vec::new, |list| {
        list.iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    })
}

/// Whether a capability is on: `true`, or options.
fn offered(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Bool(true) | Value::Object(_)))
}

fn read_capabilities(result: &Value) -> Capabilities {
    let caps = result.get("capabilities").unwrap_or(&Value::Null);
    let completion = caps.get("completionProvider");
    let rename = caps.get("renameProvider");
    let signature = caps.get("signatureHelpProvider");
    let actions = caps.get("codeActionProvider");
    let flag =
        |v: Option<&Value>, key: &str| v.and_then(|v| v.get(key)) == Some(&Value::Bool(true));
    Capabilities {
        sync: sync_kind_of(caps.get("textDocumentSync")),
        encoding: PositionEncoding::from_name(caps.get("positionEncoding").and_then(Value::as_str)),
        completes: completion.is_some_and(Value::is_object),
        completion_triggers: strings(completion.and_then(|c| c.get("triggerCharacters"))),
        resolves_completion: flag(completion, "resolveProvider"),
        renames: offered(rename),
        prepares_rename: flag(rename, "prepareProvider"),
        signature_triggers: strings(signature.and_then(|s| s.get("triggerCharacters"))),
        signature_retriggers: strings(signature.and_then(|s| s.get("retriggerCharacters"))),
        code_actions: offered(actions),
        resolves_code_action: flag(actions, "resolveProvider"),
    }
}

/// `text` with its line breaks in `shape`'s line ending — the server's copy is the text as it would be saved (P8).
fn with_eol(text: &str, shape: FileShape) -> String {
    let eol = shape.eol.as_str();
    if eol == "\n" {
        text.to_owned()
    } else {
        text.replace('\n', eol)
    }
}

impl LspClient {
    /// A client for a server working in `root_path`; the handshake is the first message to send.
    #[must_use]
    pub fn new(root_path: &str) -> Self {
        let mut client = Self {
            state: ClientState::Starting,
            failure: None,
            caps: Capabilities::default(),
            next_id: 1,
            pending: HashMap::new(),
            docs: HashMap::new(),
            elsewhere: HashMap::new(),
            applier: None,
            outgoing: Vec::new(),
            folders: Value::Null,
        };
        let root_uri = file_uri(root_path);
        let name = root_path
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .filter(|n| !n.is_empty())
            .unwrap_or(&root_uri);
        let params = json!({
            "processId": null,
            "clientInfo": { "name": "Axiomata-OS" },
            "rootUri": root_uri,
            "rootPath": root_path,
            "workspaceFolders": [{ "uri": root_uri, "name": name }],
            "capabilities": client_capabilities(),
        });
        client.folders = params["workspaceFolders"].clone();
        client.send_request(
            "initialize",
            &params,
            Pending {
                kind: Kind::Initialize,
                uri: String::new(),
                snapshot: Rope::new(""),
                revision: 0,
                versions: Vec::new(),
            },
        );
        client
    }

    /// Where the client stands.
    #[must_use]
    pub fn state(&self) -> ClientState {
        self.state
    }

    /// Why the handshake failed, when it did.
    #[must_use]
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    /// What the server said it can do (defaults until the handshake ends).
    #[must_use]
    pub fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    /// The messages to send, in order.
    pub fn take_outgoing(&mut self) -> Vec<String> {
        std::mem::take(&mut self.outgoing)
    }

    fn send_request(&mut self, method: &str, params: &Value, pending: Pending) -> RequestId {
        let id = self.next_id;
        self.next_id += 1;
        self.outgoing.push(rpc::request(id, method, params));
        self.pending.insert(id, pending);
        RequestId(id)
    }

    fn notify(&mut self, method: &str, params: &Value) {
        self.outgoing.push(rpc::notification(method, params));
    }

    // ------------------------------------------------------------------------------------------------ documents

    /// Opens `doc` on the server as `uri` and keeps it in sync until [`LspClient::close`]. The same URI opened again
    /// shares the server document (two panes on one file): it is counted, and only the last close tells the server.
    /// The first opener's document is the one followed. Before the handshake ends it is told once the server is
    /// ready.
    pub fn open(&mut self, uri: &str, language_id: &str, doc: &mut Document) {
        let name = uri;
        let uri = &document_key(uri);
        if let Some(open) = self.docs.get_mut(uri) {
            open.users += 1;
            return;
        }
        let mirror = doc.rope().clone();
        let mut open = OpenDoc {
            name: name.to_owned(),
            language_id: language_id.to_owned(),
            users: 1,
            follower: Some(doc.follow()),
            announced: false,
            version: 1,
            versions: VecDeque::from([Version {
                number: 1,
                rope: mirror.clone(),
                log_at: 0,
            }]),
            mirror,
            shape: doc.shape(),
            queued: Vec::new(),
            full: false,
            due: None,
            log: Vec::new(),
            diagnostics: DiagnosticSet::default(),
        };
        // What the server published before the document was opened here, as it counted then.
        if let Some(published) = self.elsewhere.remove(uri) {
            open.diagnostics = self.convert_diagnostics(&open, published, None);
        }
        self.docs.insert(uri.to_owned(), open);
        if self.state == ClientState::Ready {
            self.announce(uri);
        }
    }

    /// Tells the server about `uri`, with its text as it would be saved.
    fn announce(&mut self, uri: &str) {
        let Some(open) = self.docs.get_mut(uri) else {
            return;
        };
        open.announced = true;
        // What the server hears now is version `open.version`; diagnostics are about it or later.
        open.versions = VecDeque::from([Version {
            number: open.version,
            rope: open.mirror.clone(),
            log_at: 0,
        }]);
        open.log.clear();
        let text = join_for_save(open.mirror.text(), open.shape);
        let params = json!({
            "textDocument": { "uri": open.name, "languageId": open.language_id, "version": open.version, "text": text },
        });
        self.notify("textDocument/didOpen", &params);
    }

    /// Closes `uri` for one of its users; the last one tells the server and gives the bookmark back to `doc`.
    pub fn close(&mut self, uri: &str, doc: &mut Document) {
        let uri = &document_key(uri);
        let Some(open) = self.docs.get_mut(uri) else {
            return;
        };
        open.users = open.users.saturating_sub(1);
        if open.users > 0 {
            return;
        }
        self.read_changes(uri, doc);
        self.flush(uri);
        if let Some(mut open) = self.docs.remove(uri)
            && let Some(follower) = open.follower.take()
        {
            doc.unfollow(follower);
            if open.announced && self.state == ClientState::Ready {
                self.notify(
                    "textDocument/didClose",
                    &json!({ "textDocument": { "uri": open.name } }),
                );
            }
        }
    }

    /// Tells the server `doc` was saved as `uri`, after what changed went out: a server that checks on save
    /// (rust-analyzer's `cargo check`) does it now, and the problems it found before a fix go.
    pub fn saved(&mut self, uri: &str, doc: &mut Document) {
        let key = document_key(uri);
        let Some(name) = self
            .docs
            .get(&key)
            .filter(|open| open.announced && self.state == ClientState::Ready)
            .map(|open| open.name.clone())
        else {
            return;
        };
        self.read_changes(&key, doc);
        self.flush(&key);
        self.notify(
            "textDocument/didSave",
            &json!({ "textDocument": { "uri": name } }),
        );
    }

    /// Reads `doc`'s changes for `uri` and sends them after [`CHANGE_DELAY`] of quiet.
    pub fn changed(&mut self, uri: &str, doc: &mut Document, now: Millis) {
        let uri = &document_key(uri);
        if self.read_changes(uri, doc)
            && let Some(open) = self.docs.get_mut(uri)
        {
            open.due = Some(Millis(now.0.saturating_add(CHANGE_DELAY.0)));
        }
    }

    /// Sends what has been quiet for [`CHANGE_DELAY`], and gives up on a command of ours that ran past
    /// [`COMMAND_LIMIT`] (its request fails with [`LspError::TimedOut`]).
    pub fn tick(&mut self, now: Millis) -> Vec<LspEvent> {
        let mut events = Vec::new();
        if let Some(applier) = self.applier
            && applier.running
            && now > applier.until
        {
            self.applier = None;
            if self.pending.remove(&applier.id).is_some() {
                events.push(LspEvent::AnswerFailed {
                    id: RequestId(applier.id),
                    error: LspError::TimedOut,
                });
            }
        }
        let due: Vec<String> = self
            .docs
            .iter()
            .filter(|(_, open)| open.due.is_some_and(|d| d <= now))
            .map(|(uri, _)| uri.clone())
            .collect();
        for uri in due {
            self.flush(&uri);
        }
        events
    }

    /// Reads the changes since the bookmark into the server's copy, the queue and the diagnostics; whether there were
    /// any.
    fn read_changes(&mut self, uri: &str, doc: &mut Document) -> bool {
        let sync = self.caps.sync;
        let encoding = self.caps.encoding;
        let live = self.state == ClientState::Ready;
        let Some(open) = self.docs.get_mut(uri) else {
            return false;
        };
        let Some(follower) = &open.follower else {
            return false;
        };
        let changes = doc.changes_since(follower);
        if changes.is_empty() {
            return false;
        }
        open.shape = doc.shape();
        // Before the server is told (the opening text will hold all of it) or once it is gone, nothing is queued or
        // kept for it — only its copy and the diagnostics follow the text.
        let hearing = live && open.announced;
        let mut moved = Vec::with_capacity(changes.len());
        for c in &changes {
            let range = Range {
                start: c.start,
                end: c.old_end,
            };
            let whole = c.start == Pos::default() && c.old_end == open.mirror.end();
            if !hearing {
                // Nothing to send.
            } else if sync == SyncKind::Incremental && !open.full && !whole {
                open.queued.push(json!({
                    "range": range_json(range_to_protocol(&open.mirror, range, encoding)),
                    "text": with_eol(&c.text, open.shape),
                }));
            } else {
                open.full = true;
            }
            if let Ok(next) = open.mirror.replace(range, &c.text) {
                open.mirror = next.rope;
            } else {
                // A change that does not fit the copy is a bug; the whole text puts the server right again.
                open.mirror = doc.rope().clone();
                open.full = true;
                moved.push(Change {
                    range,
                    text: c.text.to_string(),
                });
                break;
            }
            moved.push(Change {
                range,
                text: c.text.to_string(),
            });
        }
        debug_assert_eq!(
            open.mirror.text(),
            doc.rope().text(),
            "the server's copy follows the text"
        );
        if open.mirror.len() != doc.rope().len() {
            open.mirror = doc.rope().clone();
            open.full = true;
        }
        if hearing {
            open.log.extend(moved.iter().cloned());
        }
        let carried = carry(
            open.diagnostics.all().to_vec(),
            &moved,
            &open.mirror,
            encoding,
        );
        open.diagnostics = DiagnosticSet::new(carried, &open.mirror);
        true
    }

    /// Sends `uri`'s pending changes now, under a new version.
    fn flush(&mut self, uri: &str) {
        if self.state != ClientState::Ready {
            return;
        }
        let Some(open) = self.docs.get_mut(uri) else {
            return;
        };
        open.due = None;
        if !open.announced
            || self.caps.sync == SyncKind::None
            || (!open.full && open.queued.is_empty())
        {
            open.queued.clear();
            open.full = false;
            return;
        }
        let changes = if open.full {
            vec![json!({ "text": join_for_save(open.mirror.text(), open.shape) })]
        } else {
            std::mem::take(&mut open.queued)
        };
        open.queued.clear();
        open.full = false;
        open.version += 1;
        open.versions.push_back(Version {
            number: open.version,
            rope: open.mirror.clone(),
            log_at: open.log.len(),
        });
        // A server that never says which version it judged must not make the kept text grow without end.
        let over = open.versions.len().saturating_sub(MAX_VERSIONS);
        if over > 0 {
            open.drop_versions(over);
        }
        let params = json!({
            "textDocument": { "uri": open.name, "version": open.version },
            "contentChanges": changes,
        });
        self.notify("textDocument/didChange", &params);
    }

    fn flush_all(&mut self) {
        let uris: Vec<String> = self.docs.keys().cloned().collect();
        for uri in uris {
            self.flush(&uri);
        }
    }

    // ------------------------------------------------------------------------------------------------ diagnostics

    /// The diagnostics of an open document, in bytes of its current text.
    #[must_use]
    pub fn diagnostics(&self, uri: &str) -> Option<&DiagnosticSet> {
        self.docs
            .get(&document_key(uri))
            .map(|open| &open.diagnostics)
    }

    /// What the server published about a document not open here, as it counts.
    #[must_use]
    pub fn published(&self, uri: &str) -> &[ProtocolDiagnostic] {
        self.elsewhere
            .get(&document_key(uri))
            .map_or(&[], Vec::as_slice)
    }

    /// Diagnostics published for `version` (the latest sent when the server names none), converted against that
    /// version's text and carried to the current one (P14).
    fn convert_diagnostics(
        &self,
        open: &OpenDoc,
        published: Vec<ProtocolDiagnostic>,
        version: Option<i64>,
    ) -> DiagnosticSet {
        let kept = match version {
            Some(v) => open.versions.iter().find(|k| k.number == v),
            None => open.versions.back(),
        };
        // Unknown or long gone: the current text is the best guess.
        let (rope, since) = kept.map_or((&open.mirror, &[][..]), |k| {
            (&k.rope, &open.log[k.log_at.min(open.log.len())..])
        });
        let coords = Coords {
            rope,
            encoding: self.caps.encoding,
        };
        let converted: Vec<Diagnostic> = published
            .into_iter()
            .map(|d| Diagnostic {
                range: coords.range(d.range),
                severity: d.severity,
                message: d.message,
                source: d.source,
                code: d.code,
                raw: d.raw,
            })
            .collect();
        DiagnosticSet::new(
            carry(converted, since, &open.mirror, self.caps.encoding),
            &open.mirror,
        )
    }

    fn published_diagnostics(&mut self, params: &Value) -> Option<LspEvent> {
        let uri = document_key(params.get("uri")?.as_str()?);
        let published = parse_diagnostics(params.get("diagnostics").unwrap_or(&Value::Null));
        let version = params.get("version").and_then(Value::as_i64);
        let Some(open) = self.docs.get(&uri) else {
            if published.is_empty() {
                self.elsewhere.remove(&uri);
            } else if self.elsewhere.len() < MAX_ELSEWHERE || self.elsewhere.contains_key(&uri) {
                self.elsewhere.insert(uri.clone(), published);
            } else {
                // A server naming more files than any project has is ignored past the bound.
                return None;
            }
            return Some(LspEvent::Diagnostics { uri });
        };
        let set = self.convert_diagnostics(open, published, version);
        if let Some(open) = self.docs.get_mut(&uri) {
            open.diagnostics = set;
            // Versions before the one judged are of no more use, nor the changes before it.
            if let Some(v) = version
                && let Some(at) = open.versions.iter().position(|k| k.number == v)
            {
                open.drop_versions(at);
            }
        }
        Some(LspEvent::Diagnostics { uri })
    }

    // ------------------------------------------------------------------------------------------------ requests

    /// Reads `doc`'s changes, sends everything pending, and returns the text asked about and its revision.
    fn begin(&mut self, uri: &str, doc: &mut Document) -> Result<(Rope, u64), LspError> {
        match self.state {
            ClientState::Ready => {}
            ClientState::Starting => return Err(LspError::NotReady),
            ClientState::Failed | ClientState::Exited => return Err(LspError::Gone),
        }
        let key = document_key(uri);
        if !self.docs.contains_key(&key) {
            return Err(LspError::NotOpen(uri.to_owned()));
        }
        self.read_changes(&key, doc);
        self.flush_all();
        Ok((doc.rope().clone(), doc.revision()))
    }

    fn ask(
        &mut self,
        uri: &str,
        doc: &mut Document,
        method: &str,
        kind: Kind,
        params: impl FnOnce(&Rope, PositionEncoding) -> Value,
    ) -> Result<RequestId, LspError> {
        let (snapshot, revision) = self.begin(uri, doc)?;
        let params = params(&snapshot, self.caps.encoding);
        let versions = self
            .docs
            .iter()
            .map(|(key, open)| (key.clone(), open.version))
            .collect();
        Ok(self.send_request(
            method,
            &params,
            Pending {
                kind,
                uri: document_key(uri),
                snapshot,
                revision,
                versions,
            },
        ))
    }

    /// What the server says about the symbol at `at` (ED6.2).
    ///
    /// # Errors
    /// When the server is not ready or gone, or `uri` is not open.
    pub fn hover(&mut self, uri: &str, doc: &mut Document, at: Pos) -> Result<RequestId, LspError> {
        self.ask(uri, doc, "textDocument/hover", Kind::Hover, |rope, enc| {
            json!({ "textDocument": { "uri": uri }, "position": pos_json(rope, at, enc) })
        })
    }

    /// The places a location request names for the symbol at `at` (ED6.2/ED6.3).
    ///
    /// # Errors
    /// When the server is not ready or gone, or `uri` is not open.
    pub fn locations(
        &mut self,
        kind: LocationKind,
        uri: &str,
        doc: &mut Document,
        at: Pos,
    ) -> Result<RequestId, LspError> {
        self.ask(uri, doc, kind.method(), Kind::Locations, |rope, enc| {
            let mut params =
                json!({ "textDocument": { "uri": uri }, "position": pos_json(rope, at, enc) });
            if kind == LocationKind::References {
                params["context"] = json!({ "includeDeclaration": true });
            }
            params
        })
    }

    /// What the server offers at `at` (ED6.4). `trigger` is the character just typed when it is one of the server's
    /// trigger characters; `again` when the last answer was incomplete.
    ///
    /// # Errors
    /// When the server is not ready or gone, or `uri` is not open.
    pub fn completion(
        &mut self,
        uri: &str,
        doc: &mut Document,
        at: Pos,
        trigger: Option<&str>,
        again: bool,
    ) -> Result<RequestId, LspError> {
        // The protocol's trigger kinds: invoked, a trigger character, re-asked for an incomplete list.
        let context = match trigger {
            Some(ch) => json!({ "triggerKind": 2, "triggerCharacter": ch }),
            None => json!({ "triggerKind": if again { 3 } else { 1 } }),
        };
        self.ask(uri, doc, "textDocument/completion", Kind::Completion, |rope, enc| {
            json!({ "textDocument": { "uri": uri }, "position": pos_json(rope, at, enc), "context": context })
        })
    }

    /// `item` with what the server fills in only when asked (documentation, an auto-import's edits); the item as it
    /// is when the server does not resolve. The answer carries the revision asked at now; the item's own range is the
    /// completion list's, so a caller drops the item when the text changed since the list came.
    ///
    /// # Errors
    /// When the server is not ready or gone, or `uri` is not open.
    pub fn resolve_completion(
        &mut self,
        uri: &str,
        doc: &mut Document,
        item: &CompletionItem,
    ) -> Result<Asked, LspError> {
        if !self.caps.resolves_completion || item.from_file {
            return Ok(Asked::Answered(Answer::ResolvedCompletion(Box::new(
                item.clone(),
            ))));
        }
        let raw = item.raw.clone();
        self.ask(
            uri,
            doc,
            "completionItem/resolve",
            Kind::ResolveCompletion(Box::new(item.clone())),
            |_, _| raw,
        )
        .map(Asked::Sent)
    }

    /// The signature of the call at `at` (ED6.6). `trigger` is the character just typed, `retrigger` whether one is
    /// showing already.
    ///
    /// # Errors
    /// When the server is not ready or gone, or `uri` is not open.
    pub fn signature_help(
        &mut self,
        uri: &str,
        doc: &mut Document,
        at: Pos,
        trigger: Option<&str>,
        retrigger: bool,
    ) -> Result<RequestId, LspError> {
        // The protocol's trigger kinds: invoked, a trigger character, the content changed.
        let mut context = json!({
            "triggerKind": if trigger.is_some() { 2 } else if retrigger { 3 } else { 1 },
            "isRetrigger": retrigger,
        });
        if let Some(ch) = trigger {
            context["triggerCharacter"] = json!(ch);
        }
        self.ask(uri, doc, "textDocument/signatureHelp", Kind::Signature, |rope, enc| {
            json!({ "textDocument": { "uri": uri }, "position": pos_json(rope, at, enc), "context": context })
        })
    }

    /// Whether the symbol at `at` can be renamed, and its current name (ED6.5, L17). A server without the check is
    /// answered at once with `fallback` (the word at `at`), or nothing when it is empty.
    ///
    /// # Errors
    /// When the server is not ready or gone, or `uri` is not open.
    pub fn prepare_rename(
        &mut self,
        uri: &str,
        doc: &mut Document,
        at: Pos,
        fallback: &str,
    ) -> Result<Asked, LspError> {
        if !self.caps.prepares_rename {
            let name = (!fallback.is_empty()).then(|| fallback.to_owned());
            return Ok(Asked::Answered(Answer::PrepareRename(name)));
        }
        self.ask(uri, doc, "textDocument/prepareRename", Kind::PrepareRename(fallback.to_owned()), |rope, enc| {
            json!({ "textDocument": { "uri": uri }, "position": pos_json(rope, at, enc) })
        })
        .map(Asked::Sent)
    }

    /// Renames the symbol at `at` to `new_name` (ED6.5, L16): the edits per file. An edit that would move or create
    /// files fails with [`LspError::RefusedEdit`].
    ///
    /// # Errors
    /// When the server is not ready or gone, or `uri` is not open.
    pub fn rename(
        &mut self,
        uri: &str,
        doc: &mut Document,
        at: Pos,
        new_name: &str,
    ) -> Result<RequestId, LspError> {
        self.ask(uri, doc, "textDocument/rename", Kind::Rename, |rope, enc| {
            json!({ "textDocument": { "uri": uri }, "position": pos_json(rope, at, enc), "newName": new_name })
        })
    }

    /// The server's formatting of `uri` (ED6.5, L13).
    ///
    /// # Errors
    /// When the server is not ready or gone, or `uri` is not open.
    pub fn formatting(
        &mut self,
        uri: &str,
        doc: &mut Document,
        tab_size: usize,
        insert_spaces: bool,
    ) -> Result<RequestId, LspError> {
        self.ask(uri, doc, "textDocument/formatting", Kind::Formatting, |_, _| {
            json!({ "textDocument": { "uri": uri }, "options": { "tabSize": tab_size, "insertSpaces": insert_spaces } })
        })
    }

    /// The code actions for `range` (ED6.7); `diagnostics` are the server's own objects for the problems there
    /// ([`Diagnostic::raw`]).
    ///
    /// # Errors
    /// When the server is not ready or gone, or `uri` is not open.
    pub fn code_actions(
        &mut self,
        uri: &str,
        doc: &mut Document,
        range: Range,
        diagnostics: &[Value],
    ) -> Result<RequestId, LspError> {
        self.ask(
            uri,
            doc,
            "textDocument/codeAction",
            Kind::CodeActions,
            |rope, enc| {
                json!({
                    "textDocument": { "uri": uri },
                    "range": range_json(range_to_protocol(rope, range, enc)),
                    // The protocol's trigger kind "invoked": asked for by a key or the button.
                    "context": { "diagnostics": diagnostics, "triggerKind": 1 },
                })
            },
        )
    }

    /// `item` with what the server fills in only when it is chosen (its edit); the item as it is when there is
    /// nothing to resolve.
    ///
    /// # Errors
    /// When the server is not ready or gone, or `uri` is not open.
    pub fn resolve_code_action(
        &mut self,
        uri: &str,
        doc: &mut Document,
        item: &CodeActionItem,
    ) -> Result<Asked, LspError> {
        let Some(raw) = item
            .raw
            .clone()
            .filter(|_| item.edit.is_none() && self.caps.resolves_code_action)
        else {
            return Ok(Asked::Answered(Answer::ResolvedCodeAction(Box::new(
                item.clone(),
            ))));
        };
        self.ask(
            uri,
            doc,
            "codeAction/resolve",
            Kind::ResolveCodeAction(Box::new(item.clone())),
            |_, _| raw,
        )
        .map(Asked::Sent)
    }

    /// Runs a command the server offered (ED6.7, L18). An edit the server sends meanwhile — or up to
    /// [`APPLY_EDIT_GRACE`] after — comes as [`LspEvent::ApplyEdit`] (L23); at any other time the client refuses it.
    /// One command at a time: the server's edit does not say which command it belongs to.
    ///
    /// # Errors
    /// [`LspError::CommandRunning`] while another runs; when the server is not ready or gone.
    pub fn execute_command(
        &mut self,
        command: &ServerCommand,
        now: Millis,
    ) -> Result<RequestId, LspError> {
        match self.state {
            ClientState::Ready => {}
            ClientState::Starting => return Err(LspError::NotReady),
            ClientState::Failed | ClientState::Exited => return Err(LspError::Gone),
        }
        if self.applier.is_some_and(|a| a.running && now <= a.until) {
            return Err(LspError::CommandRunning);
        }
        self.flush_all();
        let mut params = json!({ "command": command.command });
        if let Some(arguments) = &command.arguments {
            params["arguments"] = Value::Array(arguments.clone());
        }
        let id = self.send_request(
            "workspace/executeCommand",
            &params,
            Pending {
                kind: Kind::ExecuteCommand,
                uri: String::new(),
                snapshot: Rope::new(""),
                revision: 0,
                versions: Vec::new(),
            },
        );
        self.applier = Some(Applier {
            id: id.0,
            running: true,
            until: Millis(now.0.saturating_add(COMMAND_LIMIT.0)),
        });
        Ok(id)
    }

    /// Gives up on command `id` — the host refused to send it, so no answer will come: its edits are refused from now
    /// on, and another command may run.
    pub fn abort_command(&mut self, id: RequestId) {
        if self.applier.is_some_and(|a| a.id == id.0) {
            self.applier = None;
        }
        self.pending.remove(&id.0);
    }

    /// Answers the server's `workspace/applyEdit` `id`: whether the edit was applied, and why not.
    pub fn answer_apply_edit(
        &mut self,
        id: &ServerRequestId,
        applied: bool,
        failure_reason: Option<&str>,
    ) {
        let mut result = json!({ "applied": applied });
        if let Some(reason) = failure_reason {
            result["failureReason"] = json!(reason);
        }
        self.outgoing.push(rpc::answer(&id.0, &result));
    }

    /// A raw `WorkspaceEdit` (a code action's) as the edits per file, in bytes for the files open here.
    ///
    /// # Errors
    /// [`RefusedEdit`] when it would create, move or delete a file, or names too many files.
    pub fn workspace_edit(&self, raw: &Value) -> Result<WorkspaceEdit, RefusedEdit> {
        let mut edit = parse_workspace_edit(raw)?;
        // A file not in step gets no bytes; the caller sees it and asks again.
        self.fill_bytes(&mut edit, None);
        Ok(edit)
    }

    /// Fills in the bytes of every file open here: against `asked` for the document a request was about, else
    /// against the server's copy.
    ///
    /// An open file whose text the server has not been sent in full — changes still pending, or a version the edit
    /// names that is not the one sent — gets no bytes: they would land in the wrong place. Whether every open file got
    /// its bytes.
    fn fill_bytes(&self, edit: &mut WorkspaceEdit, asked: Option<&Pending>) -> bool {
        let mut fresh = true;
        for file in &mut edit.files {
            file.bytes = match self.text_for(&file.uri, asked, file.version) {
                Lookup::Text(rope) => Some(to_bytes(&file.edits, rope, self.caps.encoding)),
                Lookup::NotOpen => None,
                Lookup::Stale => {
                    fresh = false;
                    None
                }
            };
        }
        fresh
    }

    /// The text a server's place in `uri` is about. For the document a request asked about, its text then; for
    /// another open one its copy — while the server has it exactly (nothing pending), at the version the request saw
    /// and the one `version` names, when it names one.
    fn text_for<'a>(
        &'a self,
        uri: &str,
        asked: Option<&'a Pending>,
        version: Option<i64>,
    ) -> Lookup<'a> {
        let key = document_key(uri);
        if let Some(pending) = asked
            && pending.uri == key
        {
            return Lookup::Text(&pending.snapshot);
        }
        let Some(open) = self.docs.get(&key) else {
            return Lookup::NotOpen;
        };
        let seen = asked.and_then(|p| p.versions.iter().find(|(k, _)| *k == key).map(|(_, v)| *v));
        if open.in_step(version) && seen.is_none_or(|v| v == open.version) {
            Lookup::Text(&open.mirror)
        } else {
            Lookup::Stale
        }
    }

    // ------------------------------------------------------------------------------------------------ incoming

    /// Reads one message from the server; what it means comes back as events. Call [`LspClient::changed`] for every
    /// open document first: an edit the server asks for is checked against what the client has read of the text.
    pub fn receive(&mut self, text: &str, now: Millis) -> Vec<LspEvent> {
        match rpc::parse(text) {
            Incoming::Response { id, result } => self.answered(id, result, now),
            Incoming::Notification { method, params } => match method.as_str() {
                "textDocument/publishDiagnostics" => {
                    self.published_diagnostics(&params).into_iter().collect()
                }
                EXITED_METHOD => self.exited(),
                _ => Vec::new(),
            },
            Incoming::Request { id, method, params } => {
                if method == "workspace/applyEdit" {
                    self.apply_edit_asked(id, &params, now)
                } else if method == "workspace/workspaceFolders" {
                    // The client said it has workspace folders; this is the one.
                    self.outgoing.push(rpc::answer(&id, &self.folders));
                    Vec::new()
                } else {
                    self.outgoing
                        .push(rpc::default_answer(&id, &method, &params));
                    Vec::new()
                }
            }
            Incoming::Junk => Vec::new(),
        }
    }

    fn apply_edit_asked(&mut self, id: Value, params: &Value, now: Millis) -> Vec<LspEvent> {
        let open_window =
            self.state == ClientState::Ready && self.applier.is_some_and(|a| now <= a.until);
        if !open_window {
            self.answer_apply_edit(&ServerRequestId(id), false, Some(UNASKED_EDIT));
            return Vec::new();
        }
        let mut edit = match parse_workspace_edit(params.get("edit").unwrap_or(&Value::Null)) {
            Ok(edit) => edit,
            Err(e) => {
                self.answer_apply_edit(&ServerRequestId(id), false, Some(&e.to_string()));
                return Vec::new();
            }
        };
        // An edit about a text the server has not got yet would land in the wrong place.
        if !self.fill_bytes(&mut edit, None) {
            self.answer_apply_edit(&ServerRequestId(id), false, Some(STALE_EDIT));
            return Vec::new();
        }
        vec![LspEvent::ApplyEdit {
            id: ServerRequestId(id),
            edit,
        }]
    }

    fn exited(&mut self) -> Vec<LspEvent> {
        self.state = ClientState::Exited;
        // No command of ours runs on a server that is gone.
        self.applier = None;
        let mut events = vec![LspEvent::Exited];
        for (uri, open) in &mut self.docs {
            if !open.diagnostics.is_empty() {
                open.diagnostics = DiagnosticSet::default();
                events.push(LspEvent::Diagnostics { uri: uri.clone() });
            }
        }
        for uri in self.elsewhere.drain().map(|(uri, _)| uri) {
            events.push(LspEvent::Diagnostics { uri });
        }
        let mut ids: Vec<u64> = self
            .pending
            .drain()
            .filter(|(_, p)| !matches!(p.kind, Kind::Initialize))
            .map(|(id, _)| id)
            .collect();
        ids.sort_unstable();
        events.extend(ids.into_iter().map(|id| LspEvent::AnswerFailed {
            id: RequestId(id),
            error: LspError::Gone,
        }));
        self.outgoing.clear();
        events
    }

    fn answered(&mut self, id: u64, result: Result<Value, RpcError>, now: Millis) -> Vec<LspEvent> {
        // An answer nobody waits for (the host's own shutdown, say) is dropped.
        let Some(pending) = self.pending.remove(&id) else {
            return Vec::new();
        };
        if matches!(pending.kind, Kind::ExecuteCommand)
            && let Some(applier) = &mut self.applier
            && applier.id == id
        {
            applier.running = false;
            applier.until = Millis(now.0.saturating_add(APPLY_EDIT_GRACE.0));
        }
        if matches!(pending.kind, Kind::Initialize) {
            return self.initialized(result);
        }
        let id = RequestId(id);
        let revision = pending.revision;
        match result
            .map_err(LspError::from)
            .and_then(|value| self.read_answer(&pending, &value))
        {
            Ok(answer) => vec![LspEvent::Answer {
                id,
                revision,
                answer,
            }],
            Err(error) => vec![LspEvent::AnswerFailed { id, error }],
        }
    }

    fn initialized(&mut self, result: Result<Value, RpcError>) -> Vec<LspEvent> {
        match result {
            Ok(value) => {
                self.caps = read_capabilities(&value);
                self.state = ClientState::Ready;
                self.notify("initialized", &json!({}));
                let waiting: Vec<String> = self
                    .docs
                    .iter()
                    .filter(|(_, open)| !open.announced)
                    .map(|(uri, _)| uri.clone())
                    .collect();
                for uri in waiting {
                    // Changes made before the handshake are part of the text announced.
                    if let Some(open) = self.docs.get_mut(&uri) {
                        open.queued.clear();
                        open.full = false;
                    }
                    self.announce(&uri);
                }
                vec![LspEvent::Ready]
            }
            Err(error) => {
                self.state = ClientState::Failed;
                self.failure = Some(error.message.clone());
                vec![LspEvent::Failed(error.message)]
            }
        }
    }

    fn read_answer(&self, pending: &Pending, value: &Value) -> Result<Answer, LspError> {
        let coords = Coords {
            rope: &pending.snapshot,
            encoding: self.caps.encoding,
        };
        Ok(match &pending.kind {
            Kind::Initialize | Kind::ExecuteCommand => Answer::CommandDone,
            Kind::Hover => {
                let text = hover_markdown(value.get("contents").unwrap_or(&Value::Null));
                Answer::Hover((!text.trim().is_empty()).then(|| text.trim().to_owned()))
            }
            Kind::Locations => Answer::Locations(
                parse_locations(value)
                    .into_iter()
                    .map(|mut l| {
                        if let Lookup::Text(rope) = self.text_for(&l.uri, Some(pending), None) {
                            l.bytes = Some(l.range_in(rope, self.caps.encoding));
                        }
                        l
                    })
                    .collect(),
            ),
            Kind::Completion => Answer::Completion(parse_completion(value, coords)),
            Kind::ResolveCompletion(item) => Answer::ResolvedCompletion(Box::new(
                parse_item(value, None, coords)
                    .map_or_else(|| (**item).clone(), |resolved| item.resolved_with(resolved)),
            )),
            Kind::Signature => Answer::Signature(parse_signature_help(value, self.caps.encoding)),
            Kind::PrepareRename(fallback) => Answer::PrepareRename(match value {
                Value::Null => None,
                v => Some(
                    v.get("placeholder")
                        .and_then(Value::as_str)
                        .unwrap_or(fallback)
                        .to_owned(),
                ),
            }),
            Kind::Rename => {
                let mut edit = parse_workspace_edit(value)?;
                // Another open file not in step gets no bytes; the caller sees it.
                self.fill_bytes(&mut edit, Some(pending));
                Answer::Rename(edit)
            }
            Kind::Formatting => Answer::Formatting(value.as_array().map(|edits| {
                to_bytes(
                    &parse_protocol_edits(edits),
                    &pending.snapshot,
                    self.caps.encoding,
                )
            })),
            Kind::CodeActions => Answer::CodeActions(parse_code_actions(value)),
            Kind::ResolveCodeAction(item) => {
                Answer::ResolvedCodeAction(Box::new(match parse_code_action(value) {
                    // Only the edit is resolved (the capability says so); the command stays the one offered — the host
                    // lets only that one run (L18).
                    Some(resolved) => CodeActionItem {
                        fixes: item.fixes,
                        command: item.command.clone(),
                        ..resolved
                    },
                    None => (**item).clone(),
                }))
            }
        })
    }
}

/// `p` of `rope` as the protocol writes it.
fn pos_json(rope: &Rope, p: Pos, encoding: PositionEncoding) -> Value {
    let p = to_protocol(rope, p, encoding);
    json!({ "line": p.line, "character": p.character })
}

/// `diagnostics` carried through `changes` (each in the coordinates the one before left) onto `rope`, the text after
/// them — clamped onto its characters, so a mark never ends inside one. The server's own object follows: it goes back
/// as a code action's context, and a range of a text long gone would name the wrong place.
fn carry(
    mut diagnostics: Vec<Diagnostic>,
    changes: &[Change],
    rope: &Rope,
    encoding: PositionEncoding,
) -> Vec<Diagnostic> {
    for d in &mut diagnostics {
        let (mut start, mut end) = (d.range.start, d.range.end);
        for c in changes {
            let one = std::slice::from_ref(c);
            start = map_position(start, one);
            end = map_position(end, one);
        }
        d.range = Range::new(rope.clamp(start), rope.clamp(end));
        if let Some(raw) = d.raw.as_object_mut() {
            raw.insert(
                "range".to_owned(),
                range_json(range_to_protocol(rope, d.range, encoding)),
            );
        }
    }
    sort_diagnostics(&mut diagnostics);
    diagnostics
}
