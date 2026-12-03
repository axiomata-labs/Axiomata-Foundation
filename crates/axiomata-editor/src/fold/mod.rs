//! Folding (Axiomata-OS `editor/fold/`, ED5, T7, T18; `docs/plans/rust-core.md` L1, L5, L6, L8): where a text *can*
//! fold ([`FoldRanges`]: indentation, Markdown headings, and later the ranges a syntax tree gives), and which folds
//! are closed in one view ([`FoldState`]), following the text as it changes.
//!
//! Its own module beside [`crate::layout`], because more than the layout asks it: the commands step over a fold,
//! and Vi and the search will open and close them.

mod ranges;
pub(crate) mod state;

pub use ranges::{
    FoldRanges, LOCAL_LINES, NEAR_SCAN_LINES, heading_ranges, indent_range_at, indent_ranges,
    indent_ranges_around,
};
pub use state::FoldState;

/// A fold: line `start` stays visible, lines `start + 1` to `end` (inclusive) are hidden.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FoldRange {
    /// The header line, still shown while the fold is closed.
    pub start: usize,
    /// The last line the fold hides.
    pub end: usize,
}

impl FoldRange {
    /// The fold from header `start` to `end`.
    #[must_use]
    pub const fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }
}

/// A stretch of hidden lines, `from` to `to` inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HiddenLines {
    /// The first hidden line.
    pub from: usize,
    /// The last hidden line.
    pub to: usize,
}
