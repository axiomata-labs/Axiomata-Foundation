//! Insert and Replace mode (Axiomata-OS `editor/vi/insert.ts`): the normal key map's typing commands, plus Vi's
//! `<C-o>` (one Normal command, then back), `<C-r>{register}`, `<C-w>`/`<C-u>`, and Replace's `<BS>` that restores what
//! it overwrote.
//!
//! A session remembers the keys typed (for a count's repeat, `.` and `".`), and — for Visual-block `I`/`A`/`c` — the
//! rectangle to copy them onto once Esc ends it. One session is one undo step, including a count's repeat and the
//! block copy.

use crate::commands::{BackUnit, Command, ForwardUnit, Motion, run as run_command};
use crate::document::{Change, EditKind};
use crate::position::{Pos, Range, Selection};
use crate::text::{display_column, is_word_char, next_grapheme, prev_grapheme};

use super::keys::{Special, ViKey};
use super::machine::{MAX_PUT_BYTES, Run, ViMachine, ViMode};
use super::ops::shift_lines;
use super::regions::block_cols;
use super::scan::{first_non_blank, line};

/// Visual-block `I`/`A`/`c`: the rectangle to copy the session's typing onto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BlockInsertPlan {
    pub first: usize,
    pub last: usize,
    /// The display column; `None` after `$`: every line's end.
    pub column: Option<usize>,
    pub append: bool,
}

/// An Insert session: where it began and what was typed, for counts, `.`, `".` and blocks.
#[derive(Debug, Clone)]
pub(crate) struct InsertSession {
    count: usize,
    keys: Vec<ViKey>,
    replace: bool,
    /// An arrow key moved the cursor: counts and block copies no longer apply (as in Vim).
    broken: bool,
    pub block: Option<BlockInsertPlan>,
    /// The characters Replace mode overwrote, for `<BS>`.
    replaced: Vec<Option<String>>,
}

/// Arrow keys in Insert mode, as the normal key map's motions.
fn insert_arrow(key: &ViKey) -> Option<Motion> {
    let ViKey::Special(special) = key else {
        return None;
    };
    Some(match special {
        Special::Left => Motion::CharLeft,
        Special::Right => Motion::CharRight,
        Special::Up => Motion::Up,
        Special::Down => Motion::Down,
        Special::Home => Motion::LineStart,
        Special::End => Motion::LineEnd,
        _ => return None,
    })
}

/// The text typed in a session, as `".` holds it.
pub(crate) fn inserted_text(keys: &[ViKey]) -> String {
    let mut text = String::new();
    for key in keys {
        match key {
            ViKey::Text(t) => text.push_str(t),
            ViKey::Char(ch) => text.push(*ch),
            ViKey::Special(Special::Cr) => text.push('\n'),
            ViKey::Special(Special::Bs) => {
                text.pop();
            }
            ViKey::Special(_) | ViKey::Command(_) => {}
        }
    }
    text
}

impl ViMachine {
    /// Starts a session at `at` — Insert, or Replace when `replace` is set.
    pub(in crate::vi) fn enter_insert(
        &mut self,
        run: &mut Run<'_, '_>,
        at: Pos,
        count: usize,
        replace: bool,
    ) {
        if run.env.read_only {
            run.bell();
            return;
        }
        // The change that started the session may have opened the group already (`c`, `o`).
        if !run.doc.in_undo_group() {
            run.doc.begin_undo_group(None);
        }
        // A session started by Ctrl-o's one command (`<C-o>cw`) is the way back to Insert already.
        self.one_shot = false;
        self.mode = if replace {
            ViMode::Replace
        } else {
            ViMode::Insert
        };
        self.insert = Some(InsertSession {
            count,
            keys: Vec::new(),
            replace,
            broken: false,
            block: None,
            replaced: Vec::new(),
        });
        run.doc.set_selection(Selection::cursor(at), false);
        self.marks(run.doc).set('^', at);
    }

    /// Visual-block `I`/`A`/`c`: what the just-started session types goes onto this rectangle too.
    pub(in crate::vi) fn set_insert_block(&mut self, block: BlockInsertPlan) {
        if let Some(session) = &mut self.insert {
            session.block = Some(block);
        }
    }

    /// `3o`: the new line's own `<CR>` repeats along with what is typed after it.
    pub(in crate::vi) fn prepend_insert_key(&mut self, key: ViKey) {
        if let Some(session) = &mut self.insert {
            session.keys.insert(0, key);
        }
    }

    /// The cursor moved inside the session by something other than a key it saw: what was typed no longer repeats as
    /// one text, so `.` and a count drop it — as after an arrow key.
    pub(in crate::vi) fn break_repeat(&mut self) {
        if let Some(session) = &mut self.insert {
            session.broken = true;
            session.keys.clear();
        }
    }

    /// The cursor was put elsewhere from outside the session (a mouse click): what was typed no longer repeats, and
    /// what comes next is an undo step of its own.
    pub(in crate::vi) fn moved_from_outside(&mut self, doc: &mut crate::document::Document) {
        if self.insert.is_none() {
            return;
        }
        self.break_repeat();
        if doc.in_undo_group() {
            doc.end_undo_group();
        }
        doc.begin_undo_group(None);
    }

    /// One key, while a session is running.
    pub(in crate::vi) fn insert_key(&mut self, run: &mut Run<'_, '_>, key: &ViKey) {
        if self.ctrl_r {
            self.ctrl_r = false;
            if let Some(name) = key.char() {
                let content = run.register(name);
                let text = content.map_or_default(|c| c.text);
                if !text.is_empty() {
                    self.type_text(run, &text);
                }
                if let Some(session) = &mut self.insert {
                    session.keys.push(ViKey::Text(text));
                }
            }
            return;
        }
        if key.is_escape() {
            self.leave_insert(run);
            return;
        }
        if key.is(Special::Ctrl('r')) {
            self.ctrl_r = true;
            return;
        }
        if key.is(Special::Ctrl('o')) {
            self.one_shot = true;
            self.finish_insert(run, false);
            return;
        }
        if Self::insert_move(run, key) {
            self.break_repeat();
            return;
        }
        // A taken completion repeats (`.`) as its text at the cursor — not its import a second time.
        let recorded = match key {
            ViKey::Command(Command::Complete(edit)) => {
                let mut edit = edit.clone();
                edit.extra.clear();
                ViKey::Command(Command::Complete(edit))
            }
            other => other.clone(),
        };
        if let Some(session) = &mut self.insert {
            session.keys.push(recorded);
        }
        self.apply_insert_key(run, key);
    }

    /// Arrow keys and Mac cursor commands: they move, and break repetition (as in Vim).
    fn insert_move(run: &mut Run<'_, '_>, key: &ViKey) -> bool {
        let command = match (insert_arrow(key), key) {
            (Some(motion), _) => Command::Move {
                motion,
                extend: false,
            },
            (None, ViKey::Command(cmd @ Command::Move { .. })) => cmd.clone(),
            _ => return false,
        };
        let ctx = run.env.ctx.cmd;
        let _ = run_command(run.doc, &command, &ctx);
        // A cursor move inside a session starts a new undo step, as in Vim.
        if run.doc.in_undo_group() {
            run.doc.end_undo_group();
        }
        run.doc.begin_undo_group(None);
        true
    }

    fn run(run: &mut Run<'_, '_>, command: &Command) {
        let ctx = run.env.ctx.cmd;
        if run_command(run.doc, command, &ctx).is_err() {
            run.bell();
        }
    }

    fn apply_insert_key(&mut self, run: &mut Run<'_, '_>, key: &ViKey) {
        let replace = self.insert.as_ref().is_some_and(|s| s.replace);
        match key {
            ViKey::Text(text) => self.type_text(run, text),
            ViKey::Command(command) => Self::run(run, command),
            ViKey::Char(ch) => self.type_text(run, &ch.to_string()),
            ViKey::Special(Special::Cr) if replace => self.type_text(run, "\n"),
            ViKey::Special(Special::Cr) => Self::run(run, &Command::Newline),
            ViKey::Special(Special::Bs) if replace => self.replace_backspace(run),
            ViKey::Special(Special::Bs) => Self::run(run, &Command::DeleteBackward(BackUnit::Char)),
            ViKey::Special(Special::Del) => {
                Self::run(run, &Command::DeleteForward(ForwardUnit::Char));
            }
            ViKey::Special(Special::Tab) => Self::run(run, &Command::Indent),
            ViKey::Special(Special::ShiftTab | Special::Ctrl('d')) => {
                Self::shift_current_line(run, true);
            }
            ViKey::Special(Special::Ctrl('t')) => Self::shift_current_line(run, false),
            ViKey::Special(Special::Ctrl('w')) => Self::delete_word_before(run),
            ViKey::Special(Special::Ctrl('u')) => Self::delete_line_before(run),
            ViKey::Special(_) => {}
        }
    }

    /// Typed text: inserted in Insert mode, written over the line in Replace mode.
    fn type_text(&mut self, run: &mut Run<'_, '_>, text: &str) {
        let Some(session) = &mut self.insert else {
            return;
        };
        if !session.replace {
            Self::run(
                run,
                &Command::Insert {
                    text: text.to_owned(),
                    kind: EditKind::Typing,
                },
            );
            return;
        }
        for ch in text.chars() {
            let at = run.doc.selection().head;
            let current = line(run.doc.rope(), at.line);
            if ch == '\n' || at.col >= current.len() {
                session.replaced.push(None);
                Self::run(
                    run,
                    &Command::Insert {
                        text: ch.to_string(),
                        kind: EditKind::Typing,
                    },
                );
            } else {
                let end = next_grapheme(current, at.col);
                session.replaced.push(Some(current[at.col..end].to_owned()));
                let change = Change {
                    range: Range::new(at, Pos::new(at.line, end)),
                    text: ch.to_string(),
                };
                let after = Selection::cursor(Pos::new(at.line, at.col + ch.len_utf8()));
                let now = run.env.ctx.cmd.now;
                if run
                    .doc
                    .edit(&[change], after, EditKind::Typing, now)
                    .is_err()
                {
                    run.bell();
                }
            }
        }
    }

    /// `<BS>` in Replace mode: the overwritten character comes back.
    fn replace_backspace(&mut self, run: &mut Run<'_, '_>) {
        let at = run.doc.selection().head;
        let original = self.insert.as_mut().and_then(|s| s.replaced.pop());
        let current = line(run.doc.rope(), at.line);
        let Some(original) = original.filter(|_| at.col > 0) else {
            if at.col > 0 {
                let back = Pos::new(at.line, prev_grapheme(current, at.col));
                self.set_cursor(run, back, false);
            }
            return;
        };
        let back = Pos::new(at.line, prev_grapheme(current, at.col));
        let change = Change {
            range: Range::new(back, at),
            text: original.unwrap_or_default(),
        };
        let now = run.env.ctx.cmd.now;
        if run
            .doc
            .edit(&[change], Selection::cursor(back), EditKind::Typing, now)
            .is_err()
        {
            run.bell();
        }
    }

    fn shift_current_line(run: &mut Run<'_, '_>, outdent: bool) {
        let at = run.doc.selection().head;
        let before = line(run.doc.rope(), at.line).len();
        let ctx = run.env.ctx.cmd;
        if shift_lines(run.doc, at.line, at.line, outdent, 1, &ctx).is_err() {
            run.bell();
            return;
        }
        let after = line(run.doc.rope(), at.line).len();
        let col = (at.col + after).saturating_sub(before);
        run.doc
            .set_selection(Selection::cursor(Pos::new(at.line, col)), false);
    }

    /// Ctrl-w: back over blanks, then over one word (or run of punctuation); at a line's start, the break.
    fn delete_word_before(run: &mut Run<'_, '_>) {
        let at = run.doc.selection().head;
        if at.col == 0 {
            Self::run(run, &Command::DeleteBackward(BackUnit::Char));
            return;
        }
        let current = line(run.doc.rope(), at.line);
        let before = &current[..at.col];
        let trimmed = before.trim_end_matches([' ', '\t']);
        let mut col = trimmed.len();
        if let Some(last) = trimmed.chars().next_back() {
            let word = is_word_char(last);
            col = trimmed
                .char_indices()
                .rev()
                .take_while(|&(_, c)| c != ' ' && c != '\t' && is_word_char(c) == word)
                .last()
                .map_or(col, |(i, _)| i);
        }
        let change = Change {
            range: Range::new(Pos::new(at.line, col), at),
            text: String::new(),
        };
        let now = run.env.ctx.cmd.now;
        let after = Selection::cursor(Pos::new(at.line, col));
        if run
            .doc
            .edit(&[change], after, EditKind::Deleting, now)
            .is_err()
        {
            run.bell();
        }
    }

    /// Ctrl-u: back to the indentation (or the line's start, when already there).
    fn delete_line_before(run: &mut Run<'_, '_>) {
        let at = run.doc.selection().head;
        let indent = first_non_blank(run.doc.rope(), at.line);
        let col = if at.col > indent { indent } else { 0 };
        if col == at.col {
            return;
        }
        let change = Change {
            range: Range::new(Pos::new(at.line, col), at),
            text: String::new(),
        };
        let now = run.env.ctx.cmd.now;
        let after = Selection::cursor(Pos::new(at.line, col));
        if run
            .doc
            .edit(&[change], after, EditKind::Deleting, now)
            .is_err()
        {
            run.bell();
        }
    }

    /// Esc: a count's repeat and a block copy are applied, then the session ends.
    fn leave_insert(&mut self, run: &mut Run<'_, '_>) {
        if let Some(session) = self.insert.clone()
            && !session.broken
            // A count that would type more than any put may make is not repeated.
            && inserted_text(&session.keys).len().saturating_mul(session.count) <= MAX_PUT_BYTES
        {
            for _ in 1..session.count {
                for key in &session.keys {
                    self.apply_insert_key(run, key);
                }
            }
            if let Some(block) = session.block {
                Self::copy_block(run, block, &session.keys);
            }
        }
        self.finish_insert(run, true);
    }

    /// Ends the session — for good (Esc, `to_normal`) or for one command (Ctrl-o).
    pub(in crate::vi) fn finish_insert(&mut self, run: &mut Run<'_, '_>, to_normal: bool) {
        let Some(session) = self.insert.take() else {
            return;
        };
        run.env.shared.last_inserted = inserted_text(&session.keys);
        let at = run.doc.selection().head;
        self.marks(run.doc).set('^', at);
        if let Some(change) = &mut self.change_in_progress {
            change.insert = session.keys;
            change.insert.push(ViKey::Special(Special::Esc));
        }
        if to_normal {
            self.finish_change(run);
        }
        self.mode = ViMode::Normal;
        // Whether for good (Esc) or for one command (Ctrl-o), what was typed so far is one undo step; the one command
        // and what follows it are steps of their own.
        if run.doc.in_undo_group() {
            run.doc.end_undo_group();
        }
        let current = line(run.doc.rope(), at.line);
        let target = if to_normal && at.col > 0 {
            Pos::new(at.line, prev_grapheme(current, at.col))
        } else {
            at
        };
        self.set_cursor(run, target, false);
    }

    /// Visual-block `I`/`A`/`c`: what was typed on the first line goes to the others too.
    fn copy_block(run: &mut Run<'_, '_>, block: BlockInsertPlan, keys: &[ViKey]) {
        let text = inserted_text(keys);
        if text.is_empty() || text.contains('\n') {
            return;
        }
        let tab = run.env.ctx.cmd.tab_size;
        let rope = run.doc.rope();
        let mut changes = Vec::new();
        for l in (block.first + 1..=block.last).rev() {
            let current = line(rope, l);
            let width = display_column(current, current.len(), tab);
            if !block.append && block.column.is_some_and(|c| width < c) {
                continue;
            }
            let (pad, col) = match (block.append, block.column) {
                (true, None) => (String::new(), current.len()),
                (true, Some(column)) => (
                    " ".repeat(column.saturating_sub(width)),
                    block_cols(current, column, Some(column), tab).0,
                ),
                (false, column) => {
                    let column = column.unwrap_or(0);
                    (
                        String::new(),
                        block_cols(current, column, Some(column), tab).0,
                    )
                }
            };
            let at = Pos::new(l, col.min(current.len()));
            changes.push(Change {
                range: Range::at(at),
                text: pad + &text,
            });
        }
        if changes.is_empty() {
            return;
        }
        let sel = run.doc.selection();
        let now = run.env.ctx.cmd.now;
        if run.doc.edit(&changes, sel, EditKind::Other, now).is_err() {
            run.bell();
        }
    }
}
