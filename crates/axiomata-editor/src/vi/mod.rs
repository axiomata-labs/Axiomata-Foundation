//! Vi (Axiomata-OS `editor/vi/` and the Vi logic of `fileapp/`, `docs/plans/rust-core.md` E4 step 8, W1–W8): the
//! machine ([`ViMachine`]) that turns keys into edits, cursor moves and effects for one document, and what it is made
//! of — keys ([`keys`]), the command grammar ([`parse`]), motions ([`motions`]), text objects ([`textobjects`]),
//! operators ([`ops`]) on [`regions`], registers ([`registers`]) with the Mac clipboard behind a trait, marks and the
//! jump list ([`marks`]), Insert and Replace mode; and around it the state every editor shares ([`ViShared`]), what of
//! it lasts across restarts ([`persist`]), `:set` ([`options`]) and the scroll geometry ([`scroll`]).
//!
//! The machine takes its context with every key and answers with effects (W3); the clipboard answers at once (W2), so
//! nothing waits. Columns are bytes and steps are graphemes, as everywhere in the editor.

pub mod cmdline;
mod cmdmode;
pub mod confirm;
pub mod ex;
pub mod global;
mod insert;
pub mod keys;
mod machine;
pub mod marks;
pub mod message;
pub mod motions;
pub mod ops;
pub mod options;
pub mod parse;
pub mod persist;
pub mod regions;
pub mod registers;
pub mod scan;
pub mod scroll;
pub mod shared;
pub mod substitute;
pub mod textobjects;

#[cfg(test)]
mod tests;

pub use cmdline::{CmdlineKind, CommandLine};
pub use cmdmode::{CmdlineStatus, SearchHighlights};
pub use ex::{ExCommand, LineRange, complete_ex, ex_command_names, parse_ex};
pub use keys::{Special, ViKey, keys_to_text, parse_keys};
pub use machine::{
    CursorShape, FoldAction, LocationKind, MAX_PUT_BYTES, MAX_REPLAYED_KEYS, ViEffect, ViEnv,
    ViMachine, ViMode, ViOutput, ViStatus,
};
pub use motions::{FoldLookup, ViContext};
pub use options::{SetOption, SetValue, ViOptions, apply_set};
pub use regions::{Region, VisualMode, VisualSize};
pub use registers::{Clipboard, RegisterContent, RegisterKind, Registers};
pub use scroll::{ScrollTo, ScrollView, scroll_top_for, visible_lines};
pub use shared::{FileMark, History, SearchMemory, SearchState, ViShared};
pub use textobjects::ObjectRange;
