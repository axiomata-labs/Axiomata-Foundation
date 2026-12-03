//! The text core of a code editor (Axiomata-OS `docs/plans/rust-core.md`, E4 steps 1 and 2, R1–R7 and S1–S8): the
//! text as a rope of lines, positions, the file's own shape (line ending, final line break, indentation), an open
//! document with its selections and undo history, and characters as a person sees them (step 1); the editing
//! [`commands`] and several cursors ([`multicursor`]), a formatter's or server's changes as small edits
//! ([`text_changes`], [`apply_text_edits`] over the line [`diff`]), snippets and their tab stops ([`snippet`]), and an
//! agent's trail ([`trail_of`]) (step 2); the text as rows on screen ([`layout`]: wrapping, the rows of a view and
//! where things are on them, sticky scroll, line numbers, the minimap, indentation guides and the cursor's glide) and
//! folding ([`fold`]) (step 3, L1–L10); the diff view ([`diff`]: hunks, word marks, folded gaps, unified and split
//! panes as read-only documents with their [`layout::LineDecoration`]s, and one open [`DiffView`]) (step 4, D1–D13);
//! a language server client without input or output of its own ([`lsp`]) (step 5, P1–P14); syntax trees that follow
//! the text, with colours, outline, the folds of the tree and the text objects function, class and argument
//! ([`syntax`], the grammars built in) (step 6, Y1–Y10); the find bar and Vi's search ([`search`]: one pattern
//! language, replacement templates, every match of a text, jumping, and the find bar's model) (step 7, Z1–Z9). No UI:
//! Lohe draws it on Schimmer.
//!
//! It is a port of the editor engine in Axiomata-OS (`apps/axiomata/src/editor/`), case by case, with three changes
//! the move to Rust brings:
//!
//! * **Positions count UTF-8 bytes** ([`Pos::col`]), never UTF-16 units, and always lie on a character boundary: a
//!   range that would cut a character in two is refused ([`EditError::NotACharBoundary`]). Where a person sees
//!   characters — moving, deleting, selecting a word — the editor steps by grapheme instead ([`text`]).
//! * **A versioned text is a cheap value.** A [`Rope`] shares its nodes with the version it came from; a clone is a
//!   snapshot another thread may read (search, syntax, saving) while the document goes on changing.
//! * **Nothing panics on what a caller passes.** A range outside the text is an [`EditError`], and an edit that fails
//!   halfway changes nothing.

#![forbid(unsafe_code)]

pub mod commands;
mod detect;
pub mod diff;
mod document;
mod error;
pub mod fold;
mod language;
pub mod layout;
pub mod lsp;
pub mod multicursor;
mod position;
mod rope;
pub mod search;
pub mod snippet;
pub mod surface;
pub mod syntax;
#[cfg(test)]
mod testing;
pub mod text;
mod text_edits;
mod trail;
pub mod vi;

pub use commands::{Command, CommandContext, completion_targets, run};
pub use detect::{
    FileShape, Indent, IndentKind, LineEnding, body_for_store, detect_indent, detect_shape,
};
pub use detect::{join_for_save, split_lines};
pub use diff::{DiffLayout, DiffModel, DiffSource, DiffView};
pub use document::{
    Change, Document, EditKind, Follower, MERGE_WINDOW, Millis, SavePoint, TextChange, end_after,
};
pub use error::EditError;
pub use fold::{FoldRange, FoldRanges, FoldState};
pub use language::{
    detect_language, grammar_languages, is_markdown, language_for_name, line_comment_for,
    lsp_language_id,
};
pub use layout::{Decorations, LineDecoration, Rows, VisualLayout, WrapOptions};
pub use position::{Pos, Range, Selection};
pub use rope::{Replaced, Rope};
pub use snippet::SnippetSession;
pub use text_edits::{
    TextEdit, apply_text_edits, last_first, map_position, store_body, text_changes,
};
pub use trail::{Trail, trail_of};
