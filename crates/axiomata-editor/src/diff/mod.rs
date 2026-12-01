//! Differences and the diff view (Axiomata-OS `editor/diff/`; `docs/plans/rust-core.md` S2, D1–D13).
//!
//! * [`diff`] — Myers' line diff over any lists, used by the editing core as much as by the view (`myers`).
//! * [`Hunk`]s — the unit a diff comes in, from git or from [`hunks_from_texts`] (`hunks`).
//! * [`word_changes`] — which words inside a changed line changed (`words`).
//! * [`DiffModel`] — one file's diff as rows: hunks, folded gaps that unfold in steps, unified and split (`model`).
//! * [`DiffPane`]s — the rows as read-only documents with their decorations (`pane`).
//! * [`DiffView`] — one open diff: the model, its layout, its panes, their shared folds, and where the cursor goes
//!   (`view`).
//!
//! Nothing here is a sentence: notes, fold labels and buttons are codes ([`crate::layout::Label`],
//! [`crate::layout::LineAction`]) the surface puts into words (D3).

mod highlight;
mod hunks;
mod model;
mod myers;
mod pane;
mod view;
mod words;

pub use highlight::{DiffSides, diff_spans};
pub use hunks::{
    DEFAULT_CONTEXT, DiffLine, Hunk, HunkRange, LineKind, hunks_from_texts, parse_hunk_header,
};
pub use model::{
    DiffModel, DiffSource, FoldRow, LineRow, RowKind, SplitRow, TextAt, UNFOLD_STEP, UnifiedRow,
    side_rope,
};
pub use myers::{DEFAULT_MAX_COST, DiffKind, DiffOp, diff, diff_bounded};
pub use pane::{
    DiffPane, HunkHeaders, LineSource, Origin, Side, StageButton, split_panes, unified_pane,
};
pub use view::{DiffLayout, DiffView, HunkRequest};
pub use words::{MAX_WORD_DIFF_LINE, WordChanges, tokenize, word_changes};

#[cfg(test)]
mod tests;
