//! `.`, macros, marks and jumps (Axiomata-OS `editor/vi/machine.ts`, the "repeat, macros, marks, jumps" part).

use crate::position::Pos;

use super::super::keys::{ViKey, keys_to_text, parse_keys};
use super::super::regions::{VisualSize, head_for_size};
use super::super::registers::{RegisterContent, RegisterKind};
use super::super::shared::FileMark;
use super::{MAX_REPLAYED_KEYS, Recording, Run, ViEffect, ViMachine, ViMode};

impl ViMachine {
    /// `.`: the last change's keys again, with `count` in place of its own if one is typed.
    pub(super) fn repeat_change(&mut self, run: &mut Run<'_, '_>, count: Option<usize>) {
        let Some(change) = self.last_change.clone() else {
            run.bell();
            return;
        };
        let mut keys = Vec::new();
        if let Some(register) = change.register {
            keys.push(ViKey::Char('"'));
            keys.push(ViKey::Char(register));
        }
        if let Some(n) = count.or(change.count) {
            keys.extend(n.to_string().chars().map(ViKey::Char));
        }
        keys.extend(change.plain);
        keys.extend(change.insert);
        if let Some(size) = change.visual {
            self.select_like(run, size);
        }
        self.replay(keys);
    }

    /// Selects, from the cursor, a region of the size a Visual change had (for `.`).
    fn select_like(&mut self, run: &mut Run<'_, '_>, size: VisualSize) {
        let at = Self::cursor(run);
        self.visual_anchor = at;
        self.mode = ViMode::Visual(size.mode);
        let head = head_for_size(run.doc.rope(), at, size, run.tab_size());
        self.set_cursor_raw(run, head);
    }

    pub(super) fn toggle_recording(&mut self, run: &mut Run<'_, '_>, register: Option<char>) {
        if let Some(recording) = self.recording.take() {
            // Without the closing `q`.
            let keys = &recording.keys[..recording.keys.len().saturating_sub(1)];
            let content = RegisterContent::new(keys_to_text(keys), RegisterKind::Char);
            run.env.shared.registers.set(recording.register, content);
            return;
        }
        match register.filter(|r| r.is_ascii_alphanumeric() || *r == '"') {
            Some(register) => {
                self.recording = Some(Recording {
                    register,
                    keys: Vec::new(),
                });
            }
            None => run.bell(),
        }
    }

    pub(super) fn run_macro(&mut self, run: &mut Run<'_, '_>, register: char, count: usize) {
        let name = if register == '@' {
            run.env.shared.last_macro
        } else {
            Some(register)
        };
        let Some(name) = name else {
            run.bell();
            return;
        };
        if name == ':' {
            run.env.shared.last_macro = Some(':');
            self.repeat_ex(run, count);
            return;
        }
        let Some(content) = run.register(name) else {
            run.bell();
            return;
        };
        run.env.shared.last_macro = Some(name);
        let keys = parse_keys(&content.text);
        if keys.len().saturating_mul(count) > MAX_REPLAYED_KEYS {
            run.bell();
            return;
        }
        let mut all = Vec::with_capacity(keys.len() * count);
        for _ in 0..count {
            all.extend(keys.iter().cloned());
        }
        self.replay(all);
    }

    pub(super) fn set_mark(&mut self, run: &mut Run<'_, '_>, name: char, at: Pos) {
        if name.is_ascii_lowercase() || "'`[]<>".contains(name) {
            self.marks(run.doc).set(name, at);
            return;
        }
        if name.is_ascii_uppercase()
            && let Some(file) = run.env.file_key
        {
            let mark = FileMark {
                file: file.to_owned(),
                at,
            };
            run.env.shared.file_marks.insert(name, mark);
            return;
        }
        run.bell();
    }

    pub(super) fn jump_older(&mut self, run: &mut Run<'_, '_>, n: usize) {
        let here = Self::cursor(run);
        match self.marks(run.doc).older(n, here) {
            Some(target) => self.set_cursor(run, target, false),
            None => run.effect(ViEffect::JumpOut { forward: false }),
        }
    }

    pub(super) fn jump_newer(&mut self, run: &mut Run<'_, '_>, n: usize) {
        match self.marks(run.doc).newer(n) {
            Some(target) => self.set_cursor(run, target, false),
            None => run.effect(ViEffect::JumpOut { forward: true }),
        }
    }
}
