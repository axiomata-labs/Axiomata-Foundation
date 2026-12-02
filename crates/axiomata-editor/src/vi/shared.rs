//! What every document's Vi machine shares (Axiomata-OS `editor/vi/machine.ts` `ViShared`, `fileapp/viShared.ts`):
//! one set of registers, the last `f`/`t`, the file marks, the last macro and the last search, substitution and
//! command lines — `yy` in the file app and `p` in an IDE pane meet in the same `"`.
//!
//! The host keeps one and hands it to every machine with each key ([`super::ViEnv::shared`]); what lasts across
//! restarts is [`super::persist`]'s.

use std::collections::BTreeMap;

use crate::position::Pos;

use super::motions::FindState;
use super::registers::Registers;

/// How many entries each history keeps.
pub const HISTORY_SIZE: usize = 100;

/// The last search: what `n` and `N` repeat, `:s//…/` reuses and hlsearch shows.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SearchState {
    /// The pattern as typed.
    pub pattern: String,
    /// `?` searched backwards; `n` keeps that direction, `N` turns it.
    pub backward: bool,
}

/// The histories of the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum History {
    /// `:` lines.
    Command,
    /// `/` and `?` patterns.
    Search,
}

/// The searches and command lines every editor shares.
#[derive(Debug, Clone)]
pub struct SearchMemory {
    /// The last search.
    pub last: Option<SearchState>,
    /// hlsearch: on after every search, off after `:noh` until the next one.
    pub highlight: bool,
    /// The last replacement, for `~` in the next one.
    pub replacement: String,
    /// The last `:` line run, for `@:` and `":`.
    pub last_ex: Option<String>,
    /// The last `:s`, for `:s`, `&` and `:&&`.
    pub substitute: Option<super::substitute::SubstituteSpec>,
    command_history: Vec<String>,
    search_history: Vec<String>,
}

impl Default for SearchMemory {
    fn default() -> Self {
        Self {
            last: None,
            highlight: true,
            replacement: String::new(),
            last_ex: None,
            substitute: None,
            command_history: Vec::new(),
            search_history: Vec::new(),
        }
    }
}

impl SearchMemory {
    /// A history, oldest first.
    #[must_use]
    pub fn history(&self, which: History) -> &[String] {
        match which {
            History::Command => &self.command_history,
            History::Search => &self.search_history,
        }
    }

    /// Puts `text` last in a history (moving it there if it was already in), dropping the oldest past the cap.
    pub fn remember(&mut self, which: History, text: &str) {
        if text.is_empty() {
            return;
        }
        let list = match which {
            History::Command => &mut self.command_history,
            History::Search => &mut self.search_history,
        };
        list.retain(|entry| entry != text);
        list.push(text.to_owned());
        if list.len() > HISTORY_SIZE {
            list.remove(0);
        }
    }
}

/// A file mark (`A`–`Z`): a place in some file, named by the host's key for it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FileMark {
    /// The host's key for the file (a root id and path). Untrusted once read back from `editor-vi.json`: opening it
    /// is the host's, only through `axiomata-files` (see [`super::ViEffect::FileMark`]).
    pub file: String,
    /// Where in it.
    pub at: Pos,
}

/// The Vi state every editor shares.
#[derive(Debug, Clone, Default)]
pub struct ViShared {
    /// The registers.
    pub registers: Registers,
    /// What `;` and `,` repeat.
    pub last_find: Option<FindState>,
    /// The file marks `A`–`Z`.
    pub file_marks: BTreeMap<char, FileMark>,
    /// The register `@@` runs again.
    pub last_macro: Option<char>,
    /// The last search and the command-line histories.
    pub search: SearchMemory,
    /// `".`: the text the last Insert session typed.
    pub last_inserted: String,
}

impl ViShared {
    /// Shared state whose unnamed register is the Mac clipboard when `share_clipboard` is set.
    #[must_use]
    pub fn new(share_clipboard: bool) -> Self {
        Self {
            registers: Registers::new(share_clipboard),
            ..Self::default()
        }
    }
}
