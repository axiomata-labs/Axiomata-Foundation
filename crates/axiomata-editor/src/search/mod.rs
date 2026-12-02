//! Search (Axiomata-OS `editor/search/` and the search of `editor/vi/search.ts`, `docs/plans/rust-core.md` E4 step 7,
//! Z1–Z9): the pattern language the find bar and Vi share ([`pattern`]), replacement templates ([`replace`]), every
//! match of a pattern in a text ([`matches`](mod@matches)), moving between matches and the marks of the lines on screen ([`jump`]),
//! and the find bar's model ([`FindModel`]).
//!
//! No worker and no time limit: the regex engine is `fancy-regex` (Z2), which runs a pattern without backreferences or
//! lookaround in time proportional to the text and gives up on one that backtracks too much
//! ([`SearchError::TooExpensive`]). A search is a plain function of a text snapshot and a pattern, so a host may run
//! it on another thread ([`SearchJob`]). Offsets and columns are bytes, as everywhere in the editor.

pub mod jump;
pub mod matches;
mod model;
pub mod pattern;
pub mod replace;

#[cfg(test)]
mod tests;

pub use jump::{
    Jump, LineMarks, MAX_PER_LINE, find_match, jump_to, match_around, matches_in, matches_on_lines,
};
pub use matches::{AllMatches, MAX_REPORTED, MatchSpan, SearchError, all_matches, line_matches};
pub use model::{
    FindError, FindMessage, FindMode, FindModel, FindOutcome, FindStatus, Highlights,
    MAX_FIND_CURSORS, SearchJob, SearchResult,
};
pub use pattern::{
    CaseMode, FindOptions, Pattern, PatternError, compile_find, compile_pattern, escape_pattern,
    find_pattern, from_vi_pattern, vi_pattern_for, word_pattern,
};
pub use replace::{Groups, expand_replacement, preserve_case};
