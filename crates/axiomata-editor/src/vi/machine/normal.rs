//! Normal-mode commands (Axiomata-OS `editor/vi/machine.ts`, the "commands", "scrolling" and "surround" parts): edits
//! of characters and lines, entering Insert, jumps and scrolling, `.`, Visual, macros and marks, and the effects the
//! surface carries out.

use crate::document::{Change, EditKind};
use crate::position::{Pos, Range, Selection};
use crate::text::{leading_whitespace, next_grapheme, prev_grapheme};

use super::super::cmdline::CmdlineKind;
use super::super::keys::{Special, ViKey};
use super::super::motions::shown;
use super::super::ops::{
    CaseChange, PutOptions, case_region, increment_number, join_lines, put_register, replace_chars,
    surround_pair,
};
use super::super::parse::Parsed;
use super::super::regions::{Region, VisualMode};
use super::super::registers::RegisterKind;
use super::super::scan::{clamp_normal, first_non_blank, line};
use super::super::scroll::ScrollTo;
use super::super::textobjects::text_object;
use super::{FoldAction, LocationKind, MAX_PUT_BYTES, Run, ViEffect, ViMachine};

/// Commands that enter Insert or Replace mode — writing ones a read-only surface refuses.
const INSERTING: &[&str] = &["i", "a", "I", "A", "gi", "gI", "o", "O", "R", "s", "S", "C"];

impl ViMachine {
    /// A Normal-mode command: tries each group in turn, and bells if none of them knows it.
    pub(super) fn command(
        &mut self,
        run: &mut Run<'_, '_>,
        name: &str,
        ch: Option<char>,
        ch2: Option<char>,
        cmd: &Parsed,
    ) {
        if run.env.read_only && INSERTING.contains(&name) {
            run.bell();
            return;
        }
        let handled = self.command_edit(run, name, ch, ch2, cmd)
            || self.command_insert_entry(run, name, cmd)
            || self.command_scroll_and_jump(run, name, cmd)
            || self.command_record_and_mark(run, name, ch, cmd)
            || Self::command_effect(run, name);
        if !handled {
            run.bell();
        }
    }

    /// Character/line edits, undo/redo, `~`, `r`, increment, and surround (`cs`/`ds`).
    #[allow(
        clippy::too_many_lines,
        reason = "one arm per command, as the command list reads"
    )]
    fn command_edit(
        &mut self,
        run: &mut Run<'_, '_>,
        name: &str,
        ch: Option<char>,
        ch2: Option<char>,
        cmd: &Parsed,
    ) -> bool {
        let n = cmd.count.unwrap_or(1).max(1);
        let reg = cmd.register;
        let at = Self::cursor(run);
        let ctx = run.env.ctx.cmd;
        let last_line = run.doc.rope().line_count() - 1;
        match name {
            "x" | "X" => {
                if line(run.doc.rope(), at.line).is_empty() {
                    run.bell();
                    return true;
                }
                let region = if name == "x" {
                    Self::chars_right(run, at, n)
                } else {
                    Self::chars_left(run, at, n)
                };
                match region {
                    Some(region) => self.apply_operator(run, "d", region, reg, 1, None),
                    None => run.bell(),
                }
            }
            "s" => {
                let region =
                    Self::chars_right(run, at, n).unwrap_or(Region::Char { start: at, end: at });
                self.change(run, region, reg);
            }
            "S" => {
                let region = Region::Line {
                    first: at.line,
                    last: last_line.min(at.line + n - 1),
                };
                self.change(run, region, reg);
            }
            "C" | "D" => {
                let last = last_line.min(at.line + n - 1);
                let region = Region::Char {
                    start: at,
                    end: Pos::new(last, line(run.doc.rope(), last).len()),
                };
                if name == "C" {
                    self.change(run, region, reg);
                } else {
                    self.apply_operator(run, "d", region, reg, 1, None);
                }
            }
            "Y" => {
                let region = Region::Line {
                    first: at.line,
                    last: last_line.min(at.line + n - 1),
                };
                self.apply_operator(run, "y", region, reg, 1, None);
            }
            "p" | "P" | "gp" | "gP" => {
                self.put(
                    run,
                    at,
                    reg,
                    n,
                    name == "p" || name == "gp",
                    name.starts_with('g'),
                );
            }
            "J" | "gJ" => {
                match join_lines(run.doc, at.line, cmd.count.unwrap_or(2), name == "J", &ctx) {
                    Ok(to) => self.set_cursor(run, to, false),
                    Err(_) => run.bell(),
                }
            }
            "~" => {
                let Some(region @ Region::Char { end, .. }) = Self::chars_right(run, at, n) else {
                    run.bell();
                    return true;
                };
                if case_region(run.doc, &region, CaseChange::Toggle, &ctx).is_err() {
                    run.bell();
                    return true;
                }
                let to = clamp_normal(run.doc.rope(), end);
                self.set_cursor(run, to, false);
            }
            "r" => match ch.map(|ch| replace_chars(run.doc, at, ch, n, &ctx)) {
                Some(Ok(true)) => self.reset_cursor(run),
                _ => run.bell(),
            },
            "u" => {
                for _ in 0..n {
                    if !run.doc.undo().unwrap_or(false) {
                        break;
                    }
                }
                self.reset_cursor(run);
            }
            "<C-r>" => {
                for _ in 0..n {
                    if !run.doc.redo().unwrap_or(false) {
                        break;
                    }
                }
                self.reset_cursor(run);
            }
            "<C-a>" | "<C-x>" => {
                let delta = i64::try_from(n).unwrap_or(i64::MAX);
                let delta = if name == "<C-a>" { delta } else { -delta };
                if !increment_number(run.doc, at, delta, &ctx).unwrap_or(false) {
                    run.bell();
                }
            }
            "cs" | "ds" => {
                self.surround_command(run, name == "cs", ch.unwrap_or(' '), ch2.unwrap_or(' '));
            }
            _ => return false,
        }
        true
    }

    /// Commands that start an Insert or Replace session.
    fn command_insert_entry(&mut self, run: &mut Run<'_, '_>, name: &str, cmd: &Parsed) -> bool {
        let n = cmd.count.unwrap_or(1).max(1);
        let at = Self::cursor(run);
        let rope = run.doc.rope();
        let current = line(rope, at.line);
        let target = match name {
            "i" => at,
            "a" if current.is_empty() => at,
            "a" => Pos::new(at.line, next_grapheme(current, at.col)),
            "I" => Pos::new(at.line, first_non_blank(rope, at.line)),
            "gI" => Pos::new(at.line, 0),
            "A" => Pos::new(at.line, current.len()),
            "gi" => self.marks(run.doc).get('^').unwrap_or(at),
            "o" | "O" => {
                self.open_line(run, at, name == "o", n);
                return true;
            }
            "R" => {
                self.enter_insert(run, at, n, true);
                return true;
            }
            _ => return false,
        };
        let target = run.doc.rope().clamp(target);
        self.enter_insert(run, target, n, false);
        true
    }

    /// Jumps (`<C-o>`/`<C-i>`) and scrolling (`z*`, `<C-e>`/`<C-y>`/`<C-d>`/`<C-u>`/`<C-f>`/`<C-b>`).
    pub(super) fn command_scroll_and_jump(
        &mut self,
        run: &mut Run<'_, '_>,
        name: &str,
        cmd: &Parsed,
    ) -> bool {
        let count = cmd.count;
        let n = count.unwrap_or(1).max(1);
        let signed = |down: bool| {
            let n = isize::try_from(n).unwrap_or(isize::MAX);
            if down { n } else { -n }
        };
        match name {
            "<C-o>" => self.jump_older(run, n),
            "<C-i>" | "<Tab>" => self.jump_newer(run, n),
            "zt" | "z<CR>" | "zz" | "z." | "zb" | "z-" => self.scroll_to(run, name, count),
            "<C-e>" | "<C-y>" => self.scroll_lines(run, signed(name == "<C-e>")),
            "<C-d>" | "<C-u>" => self.scroll_half(run, name == "<C-d>", count),
            "<C-f>" | "<C-b>" | "<PageDown>" | "<PageUp>" => {
                self.scroll_page(run, signed(name == "<C-f>" || name == "<PageDown>"));
            }
            _ => return false,
        }
        true
    }

    /// `.`, entering Visual, `gv`, macro recording/playback, and setting a mark.
    fn command_record_and_mark(
        &mut self,
        run: &mut Run<'_, '_>,
        name: &str,
        ch: Option<char>,
        cmd: &Parsed,
    ) -> bool {
        let n = cmd.count.unwrap_or(1).max(1);
        match name {
            "." => self.repeat_change(run, cmd.count),
            "v" => self.enter_visual(run, VisualMode::Char),
            "V" => self.enter_visual(run, VisualMode::Line),
            "<C-v>" => self.enter_visual(run, VisualMode::Block),
            "gv" => self.reselect(run),
            "q" => self.toggle_recording(run, ch),
            "@" => self.run_macro(run, ch.unwrap_or(' '), n),
            "m" => {
                let at = Self::cursor(run);
                self.set_mark(run, ch.unwrap_or(' '), at);
            }
            "gn" | "gN" => self.select_match(run, name == "gN"),
            ":" => {
                let initial = cmd
                    .count
                    .map_or_else(String::new, |n| format!(".,.+{}", n.saturating_sub(1)));
                self.open_cmdline(run, CmdlineKind::Ex, &initial, None);
            }
            "&" => self.repeat_substitute(run),
            _ => return false,
        }
        true
    }

    /// No-op escapes, file/diff effects (hunks, `gf`, quitting), and the folds.
    fn command_effect(run: &mut Run<'_, '_>, name: &str) -> bool {
        let effect = match name {
            "zc" => ViEffect::Fold(FoldAction::Close),
            "zo" => ViEffect::Fold(FoldAction::Open),
            "za" => ViEffect::Fold(FoldAction::Toggle),
            "zM" => ViEffect::Fold(FoldAction::CloseAll),
            "zR" => ViEffect::Fold(FoldAction::OpenAll),
            "<Esc>" | "<C-[>" | "<C-c>" => return true,
            "]c" | "[c" => ViEffect::Hunk {
                forward: name == "]c",
            },
            "]d" | "[d" => ViEffect::Problem {
                forward: name == "]d",
            },
            "gd" => ViEffect::Definition,
            "K" => ViEffect::Hover,
            "grn" => ViEffect::Rename { name: None },
            "gra" => ViEffect::CodeAction { range: None },
            "gri" => ViEffect::Locations(LocationKind::Implementation),
            "grt" => ViEffect::Locations(LocationKind::TypeDefinition),
            "grr" => ViEffect::Locations(LocationKind::References),
            "gf" => ViEffect::OpenFile,
            // A read-only view (a diff) is left the way it was opened, not with Vi's quit.
            "ZZ" | "ZQ" if run.env.read_only => return false,
            "ZZ" => ViEffect::SaveQuit,
            "ZQ" => ViEffect::Quit { force: true },
            _ => return false,
        };
        run.effect(effect);
        true
    }

    /// `count` characters from the cursor to the right (not past the line's end), as a region.
    fn chars_right(run: &Run<'_, '_>, at: Pos, count: usize) -> Option<Region> {
        let current = line(run.doc.rope(), at.line);
        if at.col >= current.len() {
            return None;
        }
        let mut end = at.col;
        for _ in 0..count {
            if end >= current.len() {
                break;
            }
            end = next_grapheme(current, end);
        }
        Some(Region::Char {
            start: at,
            end: Pos::new(at.line, end),
        })
    }

    fn chars_left(run: &Run<'_, '_>, at: Pos, count: usize) -> Option<Region> {
        if at.col == 0 {
            return None;
        }
        let current = line(run.doc.rope(), at.line);
        let mut start = at.col;
        for _ in 0..count {
            if start == 0 {
                break;
            }
            start = prev_grapheme(current, start);
        }
        Some(Region::Char {
            start: Pos::new(at.line, start),
            end: at,
        })
    }

    fn put(
        &mut self,
        run: &mut Run<'_, '_>,
        at: Pos,
        register: Option<char>,
        count: usize,
        after: bool,
        cursor_after: bool,
    ) {
        let Some(content) = run.register(register.unwrap_or('"')) else {
            run.bell();
            return;
        };
        if content.text.len().saturating_mul(count) > MAX_PUT_BYTES {
            run.bell();
            return;
        }
        // Lines put below a closed fold go after all of it, as in Vim.
        let from = if content.kind == RegisterKind::Line && after {
            Self::fold_end(run, at)
        } else {
            at
        };
        let ctx = run.env.ctx.cmd;
        let opts = PutOptions {
            after,
            count,
            cursor_after,
        };
        match put_register(run.doc, from, &content, opts, &ctx) {
            Ok(to) => self.set_cursor(run, to, false),
            Err(_) => run.bell(),
        }
    }

    /// `at` moved to the last line of the closed fold it is the header of (itself if none).
    pub(super) fn fold_end(run: &Run<'_, '_>, at: Pos) -> Pos {
        run.env
            .ctx
            .folds
            .and_then(|f| f.closed_around(at.line))
            .map_or(at, |f| Pos::new(f.end, 0))
    }

    /// `o`/`O`: a new line below/above with the current line's indentation, and Insert mode on it.
    fn open_line(&mut self, run: &mut Run<'_, '_>, at: Pos, below: bool, count: usize) {
        let rope = run.doc.rope();
        let indent = leading_whitespace(line(rope, at.line)).to_owned();
        let (change, target) = if below {
            // Below a closed fold means after all of it.
            let last = Self::fold_end(run, at).line;
            let target = Pos::new(last + 1, indent.len());
            // Put in at the next line's start where there is one: a fold ending on `last` then stays as it was.
            let change = if last + 1 < rope.line_count() {
                Change {
                    range: Range::at(Pos::new(last + 1, 0)),
                    text: format!("{indent}\n"),
                }
            } else {
                Change {
                    range: Range::at(Pos::new(last, line(rope, last).len())),
                    text: format!("\n{indent}"),
                }
            };
            (change, target)
        } else {
            let change = Change {
                range: Range::at(Pos::new(at.line, 0)),
                text: format!("{indent}\n"),
            };
            (change, Pos::new(at.line, indent.len()))
        };
        let now = run.env.ctx.cmd.now;
        if run
            .doc
            .edit(&[change], Selection::cursor(target), EditKind::Other, now)
            .is_err()
        {
            run.bell();
            return;
        }
        self.enter_insert(run, target, count, false);
        // `3o` repeats the new line with its text on Esc.
        if count > 1 {
            self.prepend_insert_key(ViKey::Special(Special::Cr));
        }
    }

    // ------------------------------------------------------------------ scrolling

    fn scroll_to(&mut self, run: &mut Run<'_, '_>, name: &str, count: Option<usize>) {
        let last = run.doc.rope().line_count() - 1;
        let target = count.map_or(Self::cursor(run).line, |c| last.min(c.max(1) - 1));
        let to = match name {
            "zt" | "z<CR>" => ScrollTo::Top,
            "zz" | "z." => ScrollTo::Center,
            _ => ScrollTo::Bottom,
        };
        if name.len() > 2 || name == "z." || name == "z-" {
            let col = first_non_blank(run.doc.rope(), target);
            self.set_cursor(run, Pos::new(target, col), false);
        } else if count.is_some() {
            let at = Self::same_column(run, Self::cursor(run), target);
            self.set_cursor(run, at, false);
        }
        run.effect(ViEffect::Scroll { line: target, to });
    }

    /// Ctrl-e / Ctrl-y: the view moves; the cursor only if it would leave the screen.
    pub(super) fn scroll_lines(&mut self, run: &mut Run<'_, '_>, delta: isize) {
        let ctx = run.env.ctx;
        run.effect(ViEffect::ScrollLines { delta });
        let last = run.doc.rope().line_count() - 1;
        let top = ctx.viewport_top.saturating_add_signed(delta);
        let bottom = last.min(ctx.viewport_bottom.saturating_add_signed(delta));
        let cursor = Self::cursor(run);
        let target = shown(&ctx, cursor.line.min(bottom).max(top));
        if target != cursor.line {
            let at = Self::same_column(run, cursor, target);
            self.set_cursor(run, at, true);
        }
    }

    /// Ctrl-d / Ctrl-u: half a screen, cursor and view together (a count sets how far).
    pub(super) fn scroll_half(&mut self, run: &mut Run<'_, '_>, down: bool, count: Option<usize>) {
        let ctx = run.env.ctx;
        let amount = count.unwrap_or_else(|| {
            ctx.viewport_bottom
                .saturating_sub(ctx.viewport_top)
                .div_ceil(2)
                .max(1)
        });
        let amount = isize::try_from(amount).unwrap_or(isize::MAX);
        self.move_lines_and_scroll(run, if down { amount } else { -amount });
    }

    pub(super) fn scroll_page(&mut self, run: &mut Run<'_, '_>, pages: isize) {
        let ctx = run.env.ctx;
        let page = ctx
            .viewport_bottom
            .saturating_sub(ctx.viewport_top)
            .saturating_sub(1)
            .max(1);
        let page = isize::try_from(page).unwrap_or(isize::MAX);
        self.move_lines_and_scroll(run, pages.saturating_mul(page));
    }

    fn move_lines_and_scroll(&mut self, run: &mut Run<'_, '_>, delta: isize) {
        let ctx = run.env.ctx;
        let last = run.doc.rope().line_count() - 1;
        let cursor = Self::cursor(run);
        // Into a closed fold: its header — paging must not open it.
        let target = shown(&ctx, cursor.line.saturating_add_signed(delta).min(last));
        if target == cursor.line {
            run.bell();
            return;
        }
        run.effect(ViEffect::ScrollLines { delta });
        let col = first_non_blank(run.doc.rope(), target);
        self.set_cursor(run, Pos::new(target, col), false);
    }

    // ------------------------------------------------------------------ surround

    /// `cs{old}{new}` / `ds{char}`: the nearest pair of `old` around the cursor, changed or removed.
    fn surround_command(&mut self, run: &mut Run<'_, '_>, change: bool, old: char, new: char) {
        let rope = run.doc.rope();
        let cursor = Self::cursor(run);
        let name = match old {
            'b' => '(',
            'B' => '{',
            'r' => '[',
            'a' => '<',
            other => other,
        };
        let inner = text_object(rope, cursor, name, true, 1);
        // A quote's `a"` takes blanks too, so around a quote is its inside plus one character each side.
        let outer = if matches!(name, '"' | '\'' | '`') {
            inner.and_then(|i| {
                Some(super::super::textobjects::ObjectRange {
                    start: Pos::new(i.start.line, i.start.col.checked_sub(1)?),
                    end: Pos::new(i.end.line, i.end.col + 1),
                    linewise: false,
                })
            })
        } else {
            text_object(rope, cursor, name, false, 1)
        };
        let (Some(inner), Some(outer)) = (inner, outer) else {
            run.bell();
            return;
        };
        if inner.linewise {
            run.bell();
            return;
        }
        // The brackets and quotes are single bytes.
        let open_end = Pos::new(outer.start.line, outer.start.col + 1);
        let close_start = Pos::new(outer.end.line, outer.end.col.saturating_sub(1));
        // `ds(` also takes the padding a `(` surround added; `ds)` only the brackets.
        let padded = "([{".contains(old);
        let byte_at = |p: Pos| line(rope, p.line).as_bytes().get(p.col).copied();
        let open_to = if padded && byte_at(open_end) == Some(b' ') {
            Pos::new(open_end.line, open_end.col + 1)
        } else {
            open_end
        };
        let close_from = if padded
            && close_start.col > 0
            && byte_at(Pos::new(close_start.line, close_start.col - 1)) == Some(b' ')
        {
            Pos::new(close_start.line, close_start.col - 1)
        } else {
            close_start
        };
        let (open, close) = if change {
            surround_pair(new)
        } else {
            (String::new(), String::new())
        };
        let changes = [
            Change {
                range: Range::new(close_from, outer.end),
                text: close,
            },
            Change {
                range: Range::new(outer.start, open_to),
                text: open,
            },
        ];
        let now = run.env.ctx.cmd.now;
        if run
            .doc
            .edit(
                &changes,
                Selection::cursor(outer.start),
                EditKind::Other,
                now,
            )
            .is_err()
        {
            run.bell();
            return;
        }
        self.set_cursor(run, outer.start, false);
    }
}
