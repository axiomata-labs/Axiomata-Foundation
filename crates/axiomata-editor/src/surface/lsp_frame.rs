//! What the language server's menus and cards show in a frame (Lohe L3d-3 d4, L3d-12): plain data at a cell, which
//! the host lays over the text with its own parts. Nothing here is a sentence: kinds and severities stay enums for the
//! host's words; a server's text (hover, documentation, messages, titles) is its data.

use std::ops::Range;

use crate::lsp::{ActionTag, CompletionKind, Location, LocationKind, Severity};

/// One menu or card, hung below the cell `cell` of row `row` (above it where there is no room below).
#[derive(Debug, Clone, PartialEq)]
pub struct Popup {
    /// The absolute row it hangs from.
    pub row: usize,
    /// The cell, from the window's left edge.
    pub cell: usize,
    /// What it shows.
    pub body: PopupBody,
}

/// What a popup shows.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum PopupBody {
    /// The completions for the typed word, best first, one lit; the lit one's documentation once the server sent
    /// it.
    Completion {
        /// The items.
        items: Vec<CompletionRow>,
        /// The lit one.
        selected: usize,
        /// The lit item's documentation (Markdown).
        documentation: Option<String>,
    },
    /// The call's signature while its arguments are typed.
    Signature(SignatureLine),
    /// What is known at a place: the problems there, then the server's note (Markdown).
    Hover {
        /// The problems, worst first.
        problems: Vec<HoverProblem>,
        /// The server's note.
        markdown: Option<String>,
        /// Whether the card offers "Fix…": code actions for its first problem.
        fix: bool,
    },
    /// The code actions, numbered 1–9, narrowed by what was typed.
    Actions {
        /// The actions.
        items: Vec<ActionRow>,
        /// The lit one.
        selected: usize,
        /// What was typed.
        query: String,
    },
    /// The places a request found, when there are several (or every use): the host shows each with its line.
    Places {
        /// What was asked for.
        kind: LocationKind,
        /// The places.
        items: Vec<Location>,
        /// The lit one.
        selected: usize,
    },
}

/// One completion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionRow {
    /// What it reads.
    pub label: String,
    /// Its kind, for an icon.
    pub kind: Option<CompletionKind>,
    /// The server's detail (a type, a signature), quiet beside it.
    pub detail: String,
    /// The bytes of `label` the typed word matched, to stand out.
    pub hits: Vec<Range<usize>>,
}

/// A call's signature: before, the active parameter, after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureLine {
    /// The whole signature.
    pub label: String,
    /// The active parameter's bytes in `label`.
    pub active: Option<Range<usize>>,
    /// Its documentation, else the signature's (Markdown).
    pub documentation: Option<String>,
    /// Which overload, one-based, of how many.
    pub overloads: Option<(usize, usize)>,
}

/// A problem on a hover card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoverProblem {
    /// How bad.
    pub severity: Severity,
    /// The server's message.
    pub message: String,
    /// Who says so and its code (`rustc E0308`), when known.
    pub source: Option<String>,
}

/// One code action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionRow {
    /// Its title.
    pub title: String,
    /// What kind of action, for an icon.
    pub tag: ActionTag,
    /// Whether the server prefers it.
    pub preferred: bool,
    /// Why it cannot run here, when it cannot.
    pub disabled: Option<String>,
}
