//! Marks and the jump list of one document (Axiomata-OS `editor/vi/marks.ts`).
//!
//! * Marks `a`–`z` are set with `m`; the machine keeps its own too: `'` (before the last jump), `.` (the last change),
//!   `^` (where Insert mode ended), `[`/`]` (the last changed or yanked text), `<`/`>` (the last Visual selection).
//! * The jump list holds the places a jump (`G`, `%`, `'a`, a search …) left; Ctrl-o walks back along it, Ctrl-i
//!   forward again.
//! * Both follow the text: lines added or removed above a mark move it, so it stays on its line (a mark inside
//!   removed lines lands where they began).

use std::collections::HashMap;

use crate::document::TextChange;
use crate::position::Pos;

/// One document's marks and jump list.
#[derive(Debug, Clone, Default)]
pub struct Marks {
    named: HashMap<char, Pos>,
    jumps: Vec<Pos>,
    /// Where Ctrl-o/Ctrl-i are in `jumps`; `jumps.len()` means "at the newest".
    index: usize,
}

/// `` ` `` and `'` name the same mark.
fn key(name: char) -> char {
    if name == '`' { '\'' } else { name }
}

impl Marks {
    /// Mark `name`, if set.
    #[must_use]
    pub fn get(&self, name: char) -> Option<Pos> {
        self.named.get(&key(name)).copied()
    }

    /// Sets mark `name` at `at`.
    pub fn set(&mut self, name: char, at: Pos) {
        self.named.insert(key(name), at);
    }

    /// Before a jump: remember where it started (and make that the `''` mark).
    pub fn push_jump(&mut self, from: Pos) {
        self.set('\'', from);
        self.jumps.truncate(self.index);
        self.jumps.retain(|p| p.line != from.line);
        self.jumps.push(from);
        self.index = self.jumps.len();
    }

    /// Ctrl-o: `n` places back, starting from `here`; `None` if there are not that many.
    pub fn older(&mut self, n: usize, here: Pos) -> Option<Pos> {
        if self.index == self.jumps.len() {
            if self.jumps.last() != Some(&here) {
                self.jumps.push(here);
            }
            self.index = self.jumps.len() - 1;
        }
        let target = self.index.checked_sub(n)?;
        self.index = target;
        Some(self.jumps[target])
    }

    /// Ctrl-i: `n` places forward again; `None` past the newest.
    pub fn newer(&mut self, n: usize) -> Option<Pos> {
        let target = self.index + n;
        let at = *self.jumps.get(target)?;
        self.index = target;
        Some(at)
    }

    /// Moves marks and jumps with lines added or removed above them.
    pub fn follow(&mut self, change: &TextChange) {
        if change.new_end.line == change.old_end.line {
            return;
        }
        let shift = |p: Pos| {
            if p.line > change.old_end.line {
                Pos::new(p.line + change.new_end.line - change.old_end.line, p.col)
            } else if p.line > change.start.line {
                Pos::new(change.start.line, 0)
            } else {
                p
            }
        };
        for p in self.named.values_mut() {
            *p = shift(*p);
        }
        for p in &mut self.jumps {
            *p = shift(*p);
        }
    }
}
