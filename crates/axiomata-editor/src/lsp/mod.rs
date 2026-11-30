//! The editor's side of the Language Server Protocol (Axiomata-OS `editor/lsp/`; `docs/plans/rust-core.md` P1–P14).
//! Starting the server, framing its messages and the methods a page may send stay the host's (`axiomata-files`); this
//! is the protocol itself, without input or output of its own: JSON in, JSON out, the time from the caller (P2).
//!
//! * [`LspClient`] — one server: the handshake, the documents open on it, the requests and what it publishes
//!   (`client`).
//! * The answers, read leniently: [`hover_markdown`], [`Location`]s, [`WorkspaceEdit`]s (`answers`); diagnostics and
//!   their [`DiagnosticSet`] (`diagnostics`); completion items with their filter and ranking (`completion`); a call's
//!   [`SignatureView`] (`signature`); code actions in the menu's order (`code_actions`).
//! * Positions between the editor's bytes and the server's columns ([`PositionEncoding`], `encoding`), `file://` URIs
//!   (`uri`), and JSON-RPC (`rpc`).
//!
//! Nothing here is a sentence the owner reads: kinds and severities are enums the surface puts into words; what a
//! server writes — hover text, messages, titles — is its data (P6).

mod answers;
mod client;
mod code_actions;
mod completion;
mod diagnostics;
mod encoding;
mod rpc;
mod signature;
mod uri;

pub use answers::{
    Coords, FileEdits, Location, MAX_EDIT_FILES, ProtocolEdit, RefusedEdit, WorkspaceEdit,
    hover_markdown, parse_locations, parse_protocol_edits, parse_workspace_edit, to_bytes,
};
pub use client::{
    APPLY_EDIT_GRACE, Answer, Asked, CHANGE_DELAY, COMMAND_LIMIT, Capabilities, ClientState,
    EXITED_METHOD, LocationKind, LspClient, LspError, LspEvent, RequestId, ServerRequestId,
    SyncKind,
};
pub use code_actions::{
    ActionTag, CODE_ACTION_KINDS, CodeActionItem, MAX_ACTIONS, ServerCommand, action_tag,
    filter_actions, fixes_only, order_actions, parse_code_action, parse_code_actions,
};
pub use completion::{
    CompletionAnswer, CompletionItem, CompletionKind, MAX_ITEMS, filter_items, match_score,
    parse_completion, parse_item,
};
pub use diagnostics::{
    Counts, Diagnostic, DiagnosticMark, DiagnosticSet, LineDiagnostics, MAX_DIAGNOSTICS,
    ProtocolDiagnostic, Severity, parse_diagnostics,
};
pub use encoding::{
    LspPos, LspRange, PositionEncoding, byte_col, from_protocol, protocol_col, range_from_protocol,
    range_to_protocol, to_protocol,
};
pub use rpc::{CONTENT_MODIFIED, REQUEST_CANCELLED, RpcError};
pub use signature::{SignatureView, parse_signature_help};
pub use uri::{document_uri, file_uri, uri_path};

#[cfg(test)]
mod tests;
