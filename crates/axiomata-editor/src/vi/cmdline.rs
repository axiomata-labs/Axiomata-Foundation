//! The command line of `:`, `/` and `?` (Axiomata-OS `editor/vi/cmdline.ts`): one line of text with its own cursor,
//! edited by keys the machine hands it.
//!
//! * Typing inserts; `<BS>` on an empty line leaves, as in Vim.
//! * `<Left>` `<Right>` `<Home>` `<End>` move; `<C-w>` and `<C-u>` delete the word and everything before the cursor;
//!   ⌥⌫/⌘⌫ and ⌘←/⌘→ from the Mac map do the same.
//! * `<Up>`/`<Down>` walk the history, keeping only entries that begin with what was typed; `<Tab>`/`<S-Tab>` cycle
//!   the completions the owner gives.
//! * `<C-r>{register}` inserts a register's text (the machine resolves it).
//!
//! The line reports back what happened; running it is the machine's. The cursor is a byte offset and steps by
//! graphemes.

use crate::commands::{BackUnit, Command, Motion};
use crate::text::{is_word_char, next_grapheme, prev_grapheme};

use super::keys::{Special, ViKey};

/// Which command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CmdlineKind {
    /// `:`, an Ex command.
    Ex,
    /// `/`, a search forward.
    Forward,
    /// `?`, a search backward.
    Backward,
}

impl CmdlineKind {
    /// The character that opens it.
    #[must_use]
    pub fn prompt(self) -> char {
        match self {
            Self::Ex => ':',
            Self::Forward => '/',
            Self::Backward => '?',
        }
    }
}

/// What a key did to the line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CmdlineResult {
    /// The line changed (or the cursor moved).
    Edited,
    /// `<CR>`: run this text.
    Submit(String),
    /// Esc, or `<BS>` on an empty line.
    Cancel,
    /// `<C-r>` then this register name: the machine inserts its text with [`CommandLine::insert`].
    Register(char),
}

/// Completions for what was typed so far.
pub type Completer = fn(&str) -> Vec<String>;

fn no_completions(_: &str) -> Vec<String> {
    Vec::new()
}

/// One command line.
#[derive(Debug, Clone)]
pub struct CommandLine {
    /// Which line.
    pub kind: CmdlineKind,
    /// What is typed.
    pub text: String,
    /// The cursor, a byte offset into `text`.
    pub cursor: usize,
    /// The history, oldest first, as it was when the line opened.
    history: Vec<String>,
    history_at: Option<usize>,
    history_prefix: String,
    complete: Completer,
    completions: Option<Vec<String>>,
    completion_at: Option<usize>,
    completion_base: String,
    awaiting_register: bool,
}

impl CommandLine {
    /// A line of `kind` holding `initial`, its history oldest first, and what completes it.
    #[must_use]
    pub fn new(
        kind: CmdlineKind,
        initial: &str,
        history: Vec<String>,
        complete: Option<Completer>,
    ) -> Self {
        Self {
            kind,
            text: initial.to_owned(),
            cursor: initial.len(),
            history,
            history_at: None,
            history_prefix: String::new(),
            complete: complete.unwrap_or(no_completions),
            completions: None,
            completion_at: None,
            completion_base: String::new(),
            awaiting_register: false,
        }
    }

    /// Whether `<C-r>` is waiting for its register name (the pill shows `"`).
    #[must_use]
    pub fn pending_register(&self) -> bool {
        self.awaiting_register
    }

    /// Inserts `text` at the cursor; a line break cannot be part of one command line and becomes a space.
    pub fn insert(&mut self, text: &str) {
        let clean = text.replace("\r\n", " ").replace('\n', " ");
        self.text.insert_str(self.cursor, &clean);
        self.cursor += clean.len();
        self.reset_walks();
    }

    /// One key: edits the line, or says it was submitted, cancelled or wants a register.
    pub fn key(&mut self, key: &ViKey) -> CmdlineResult {
        if self.awaiting_register {
            self.awaiting_register = false;
            return key
                .char()
                .map_or(CmdlineResult::Edited, CmdlineResult::Register);
        }
        let special = match key {
            ViKey::Char(ch) => {
                self.insert(&ch.to_string());
                return CmdlineResult::Edited;
            }
            ViKey::Text(text) => {
                self.insert(text);
                return CmdlineResult::Edited;
            }
            ViKey::Command(cmd) => {
                self.mac_command(cmd);
                return CmdlineResult::Edited;
            }
            ViKey::Special(special) => *special,
        };
        match special {
            Special::Cr => return CmdlineResult::Submit(self.text.clone()),
            Special::Esc | Special::Ctrl('[' | 'c') => return CmdlineResult::Cancel,
            Special::Bs if self.text.is_empty() => return CmdlineResult::Cancel,
            Special::Bs => self.delete_back_to(prev_grapheme(&self.text, self.cursor)),
            Special::Del => {
                let end = next_grapheme(&self.text, self.cursor);
                self.text.replace_range(self.cursor..end, "");
                self.reset_walks();
            }
            Special::Left => self.cursor = prev_grapheme(&self.text, self.cursor),
            Special::Right => self.cursor = next_grapheme(&self.text, self.cursor),
            Special::Home | Special::Ctrl('b') => self.cursor = 0,
            Special::End | Special::Ctrl('e') => self.cursor = self.text.len(),
            Special::Ctrl('w') => self.delete_back_to(word_start_before(&self.text, self.cursor)),
            Special::Ctrl('u') => self.delete_back_to(0),
            Special::Ctrl('r') => self.awaiting_register = true,
            Special::Up => self.walk_history(true),
            Special::Down => self.walk_history(false),
            Special::Tab => self.cycle_completion(true),
            Special::ShiftTab => self.cycle_completion(false),
            // Any other special key does nothing here.
            _ => {}
        }
        CmdlineResult::Edited
    }

    fn mac_command(&mut self, cmd: &Command) {
        match cmd {
            Command::Insert { text, .. } => self.insert(text),
            Command::DeleteBackward(unit) => {
                let to = match unit {
                    BackUnit::Line => 0,
                    BackUnit::Word => word_start_before(&self.text, self.cursor),
                    BackUnit::Char => prev_grapheme(&self.text, self.cursor),
                };
                self.delete_back_to(to);
            }
            Command::Move { motion, .. } => {
                self.cursor = match motion {
                    Motion::LineStart | Motion::DocStart => 0,
                    Motion::LineEnd | Motion::DocEnd => self.text.len(),
                    Motion::CharLeft => prev_grapheme(&self.text, self.cursor),
                    Motion::CharRight => next_grapheme(&self.text, self.cursor),
                    Motion::WordLeft => word_start_before(&self.text, self.cursor),
                    Motion::WordRight => word_end_after(&self.text, self.cursor),
                    _ => self.cursor,
                };
            }
            _ => {}
        }
    }

    fn delete_back_to(&mut self, from: usize) {
        if from >= self.cursor {
            return;
        }
        self.text.replace_range(from..self.cursor, "");
        self.cursor = from;
        self.reset_walks();
    }

    fn reset_walks(&mut self) {
        self.history_at = None;
        self.completions = None;
    }

    /// `<Up>` (`back`) goes back in time, `<Down>` forward, among entries starting with the typed prefix.
    fn walk_history(&mut self, back: bool) {
        if self.history_at.is_none() {
            self.history_prefix.clone_from(&self.text);
        }
        let mut at = self.history_at;
        loop {
            at = if back {
                Some(at.map_or(0, |a| a + 1))
            } else {
                match at {
                    Some(a) if a > 0 => Some(a - 1),
                    _ => None,
                }
            };
            let Some(index) = at else {
                // Past the newest entry: back to what was typed.
                self.history_at = None;
                let prefix = self.history_prefix.clone();
                self.set_text(&prefix);
                return;
            };
            if index >= self.history.len() {
                return;
            }
            let entry = self.history[self.history.len() - 1 - index].clone();
            if entry.starts_with(&self.history_prefix) {
                self.history_at = Some(index);
                self.set_text(&entry);
                return;
            }
        }
    }

    fn cycle_completion(&mut self, forward: bool) {
        if self.completions.is_none() {
            self.completion_base.clone_from(&self.text);
            self.completions = Some((self.complete)(&self.text));
            self.completion_at = None;
        }
        let n = self.completions.as_ref().map_or(0, Vec::len);
        if n == 0 {
            return;
        }
        // One step past either end shows what was typed again.
        self.completion_at = match (self.completion_at, forward) {
            (None, true) => Some(0),
            (Some(at), true) => (at + 1 < n).then_some(at + 1),
            (None, false) => Some(n - 1),
            (Some(at), false) => at.checked_sub(1),
        };
        let text = match self.completion_at {
            Some(at) => self.completions.as_ref().map_or_default(|c| c[at].clone()),
            None => self.completion_base.clone(),
        };
        self.set_text(&text);
    }

    fn set_text(&mut self, text: &str) {
        text.clone_into(&mut self.text);
        self.cursor = text.len();
    }
}

/// Where `<C-w>` deletes back to: blanks, then one word or one other character.
fn word_start_before(text: &str, at: usize) -> usize {
    let before = text[..at].trim_end_matches(char::is_whitespace);
    let mut i = before.len();
    match before.chars().next_back() {
        Some(last) if is_word_char(last) => {
            for (index, ch) in before.char_indices().rev() {
                if !is_word_char(ch) {
                    break;
                }
                i = index;
            }
        }
        Some(last) => i -= last.len_utf8(),
        None => {}
    }
    i
}

fn word_end_after(text: &str, at: usize) -> usize {
    let mut chars = text[at..]
        .char_indices()
        .skip_while(|(_, c)| !is_word_char(*c));
    let mut end = text.len();
    for (index, ch) in chars.by_ref() {
        if !is_word_char(ch) {
            end = at + index;
            break;
        }
    }
    end
}
