//! Visual mode (Axiomata-OS `editor/vi/machine.ts`, the "visual" part): entering and leaving it, its operators and
//! commands, Visual put and Visual-block insert.

use crate::document::{Change, EditKind};
use crate::position::{Pos, Range, Selection};
use crate::text::display_column;

use super::super::cmdline::CmdlineKind;
use super::super::insert::BlockInsertPlan;
use super::super::motions::MotionSpec;
use super::super::ops::{
    CaseChange, PutOptions, case_region, delete_region, increment_number, join_lines, put_register,
    region_content, replace_region, surround_region,
};
use super::super::parse::{Body, Parsed};
use super::super::regions::{
    Region, VisualMode, block_cols, prev_char, region_end, region_lines, region_start,
    visual_region, visual_size, whole_lines,
};
use super::super::registers::{RegisterContent, RegisterKind, Store};
use super::super::scan::{clamp_normal, first_non_blank, line};
use super::{LastVisual, MAX_PUT_BYTES, Run, ViEffect, ViMachine, ViMode};

/// Visual commands that change the text (for `.` and read-only surfaces).
const VISUAL_WRITES: &[&str] = &[
    "x", "d", "X", "D", "s", "C", "S", "R", "J", "gJ", "u", "U", "~", "r", "p", "P", ">", "<", "=",
    "I", "A", "<C-a>", "<C-x>",
];

impl ViMachine {
    pub(super) fn enter_visual(&mut self, run: &mut Run<'_, '_>, mode: VisualMode) {
        if self.mode == ViMode::Visual(mode) {
            self.leave_visual(run);
            return;
        }
        if !self.is_visual() {
            self.visual_anchor = Self::cursor(run);
        }
        self.mode = ViMode::Visual(mode);
        self.block_to_end = false;
        let at = Self::cursor(run);
        self.set_cursor(run, at, true);
    }

    /// The Visual selection now (only meaningful in a Visual mode).
    fn current_visual_region(&self, run: &Run<'_, '_>) -> Region {
        let mode = match self.mode {
            ViMode::Visual(mode) => mode,
            _ => VisualMode::Char,
        };
        visual_region(
            run.doc.rope(),
            mode,
            self.visual_anchor,
            Self::cursor(run),
            self.block_to_end,
            run.tab_size(),
        )
    }

    pub(in crate::vi) fn leave_visual(&mut self, run: &mut Run<'_, '_>) {
        let region = self.current_visual_region(run);
        self.exit_visual_for(run, &region);
        self.reset_cursor(run);
    }

    pub(super) fn reselect(&mut self, run: &mut Run<'_, '_>) {
        let Some(last) = self.last_visual else {
            run.bell();
            return;
        };
        self.visual_anchor = clamp_normal(run.doc.rope(), last.anchor);
        self.mode = ViMode::Visual(last.mode);
        self.set_cursor(run, last.head, true);
    }

    pub(super) fn execute_visual(&mut self, run: &mut Run<'_, '_>, cmd: &Parsed) {
        if let Body::Motion { name, ch } = cmd.body {
            if name == "$" && self.mode == ViMode::Visual(VisualMode::Block) {
                self.block_to_end = true;
            }
            self.move_by(run, MotionSpec { name, ch }, cmd.count);
            return;
        }
        let writes = match cmd.body {
            Body::Operator { op, .. } => op != "y",
            Body::Command { name, .. } => VISUAL_WRITES.contains(&name),
            Body::Motion { .. } => false,
        };
        if writes && run.env.read_only {
            run.bell();
            return;
        }
        let region = self.current_visual_region(run);
        let ViMode::Visual(mode) = self.mode else {
            return;
        };
        if writes {
            self.begin_change(run, cmd, Some(visual_size(run.doc.rope(), mode, &region)));
        }
        let handled = match cmd.body {
            Body::Operator { op, .. } => self.visual_operator(run, op, region, cmd),
            Body::Command { name, ch, .. } => self.visual_command(run, name, ch, region, cmd),
            Body::Motion { .. } => false,
        };
        if !handled {
            self.change_in_progress = None;
            if !self.mode.is_inserting() {
                self.end_step(run.doc);
            }
            run.bell();
            return;
        }
        if !self.mode.is_inserting() {
            if writes {
                self.finish_change(run);
            }
            self.end_step(run.doc);
            // Visual mode entered with Ctrl-o from Insert: back to Insert once it ends.
            self.after_command(run);
        }
    }

    /// Leaves Visual mode for an action on `region`: `gv` and the marks `<`/`>` remember it.
    fn exit_visual_for(&mut self, run: &mut Run<'_, '_>, region: &Region) {
        if let ViMode::Visual(mode) = self.mode {
            self.last_visual = Some(LastVisual {
                mode,
                anchor: self.visual_anchor,
                head: Self::cursor(run),
            });
        }
        let start = region_start(run.doc.rope(), region, run.tab_size());
        let end = region_end(run.doc.rope(), region);
        let marks = self.marks(run.doc);
        marks.set('<', start);
        marks.set('>', end);
        self.mode = ViMode::Normal;
    }

    fn visual_operator(
        &mut self,
        run: &mut Run<'_, '_>,
        op: &str,
        region: Region,
        cmd: &Parsed,
    ) -> bool {
        self.exit_visual_for(run, &region);
        if op == "c" && matches!(region, Region::Block { .. }) {
            self.change(run, region, cmd.register);
            return true;
        }
        self.apply_operator(
            run,
            op,
            region,
            cmd.register,
            cmd.count.unwrap_or(1).max(1),
            None,
        );
        true
    }

    /// A Visual-mode command: tries each group in turn; `false` bells.
    fn visual_command(
        &mut self,
        run: &mut Run<'_, '_>,
        name: &str,
        ch: Option<char>,
        region: Region,
        cmd: &Parsed,
    ) -> bool {
        self.visual_mode_command(run, name)
            || self.visual_edit_command(run, name, ch, region, cmd)
            || self.visual_object_and_effect(run, name, ch, region, cmd)
    }

    /// Leaving Visual, switching its kind, swapping the anchor (`o`/`O`), and `gv` (a no-op here).
    fn visual_mode_command(&mut self, run: &mut Run<'_, '_>, name: &str) -> bool {
        match name {
            "<Esc>" | "<C-[>" | "<C-c>" => self.leave_visual(run),
            "v" => self.enter_visual(run, VisualMode::Char),
            "V" => self.enter_visual(run, VisualMode::Line),
            "<C-v>" => self.enter_visual(run, VisualMode::Block),
            "O" if self.mode == ViMode::Visual(VisualMode::Block) => {
                let a = self.visual_anchor;
                let h = Self::cursor(run);
                self.visual_anchor = Pos::new(a.line, h.col);
                self.set_cursor_raw(run, Pos::new(h.line, a.col));
            }
            "o" | "O" => {
                let head = Self::cursor(run);
                let anchor = self.visual_anchor;
                self.set_cursor_raw(run, anchor);
                self.visual_anchor = head;
                let at = Self::cursor(run);
                self.set_cursor_raw(run, at);
            }
            "gv" => {}
            "gn" | "gN" => self.select_match(run, name == "gN"),
            _ => return false,
        }
        true
    }

    /// Visual's edits: delete/change/replace/case/shift/put/increment, and surround (`S`).
    fn visual_edit_command(
        &mut self,
        run: &mut Run<'_, '_>,
        name: &str,
        ch: Option<char>,
        region: Region,
        cmd: &Parsed,
    ) -> bool {
        let reg = cmd.register;
        let whole = whole_lines(&region);
        let ctx = run.env.ctx.cmd;
        let to_end = |region: Region| match region {
            Region::Block {
                first, last, left, ..
            } => Region::Block {
                first,
                last,
                left,
                right: None,
            },
            other => other,
        };
        match name {
            "x" | "d" => return self.visual_operator(run, "d", region, cmd),
            "X" | "D" => {
                self.exit_visual_for(run, &region);
                let target = if name == "D" && matches!(region, Region::Block { .. }) {
                    to_end(region)
                } else {
                    whole
                };
                self.apply_operator(run, "d", target, reg, 1, None);
            }
            "Y" => {
                self.exit_visual_for(run, &region);
                self.apply_operator(run, "y", whole, reg, 1, None);
            }
            "s" => {
                self.exit_visual_for(run, &region);
                self.change(run, region, reg);
            }
            "C" | "R" => {
                self.exit_visual_for(run, &region);
                let target = if name == "C" && matches!(region, Region::Block { .. }) {
                    to_end(region)
                } else {
                    whole
                };
                self.change(run, target, reg);
            }
            "S" => {
                // Visual `S{char}` surrounds the selection (vim-surround).
                let Some(ch) = ch else { return false };
                self.exit_visual_for(run, &region);
                match surround_region(run.doc, &region, ch, &ctx) {
                    Ok(at) => self.set_cursor(run, at, false),
                    Err(_) => run.bell(),
                }
            }
            "J" | "gJ" => {
                self.exit_visual_for(run, &region);
                let (first, last) = region_lines(&region);
                let count = (last - first + 1).max(2);
                match join_lines(run.doc, first, count, name == "J", &ctx) {
                    Ok(at) => self.set_cursor(run, at, false),
                    Err(_) => run.bell(),
                }
            }
            "u" | "U" | "~" => {
                self.exit_visual_for(run, &region);
                let how = match name {
                    "u" => CaseChange::Lower,
                    "U" => CaseChange::Upper,
                    _ => CaseChange::Toggle,
                };
                match case_region(run.doc, &region, how, &ctx) {
                    Ok(at) => self.set_cursor(run, at, false),
                    Err(_) => run.bell(),
                }
            }
            "r" => {
                let Some(ch) = ch else { return false };
                self.exit_visual_for(run, &region);
                match replace_region(run.doc, &region, ch, &ctx) {
                    Ok(at) => self.set_cursor(run, at, false),
                    Err(_) => run.bell(),
                }
            }
            "p" | "P" => return self.visual_put(run, region, cmd, name == "p"),
            ">" | "<" | "=" => return self.visual_operator(run, name, region, cmd),
            "I" | "A" => return self.visual_insert(run, region, name == "A"),
            "<C-a>" | "<C-x>" => {
                self.exit_visual_for(run, &region);
                let (first, last) = region_lines(&region);
                let n = i64::try_from(cmd.count.unwrap_or(1).max(1)).unwrap_or(i64::MAX);
                let delta = if name == "<C-a>" { n } else { -n };
                for l in first..=last {
                    let _ = increment_number(run.doc, Pos::new(l, 0), delta, &ctx);
                }
                let col = first_non_blank(run.doc.rope(), first);
                self.set_cursor(run, Pos::new(first, col), false);
            }
            _ => return false,
        }
        true
    }

    /// Visual text objects (`vi`/`va`), the code actions of a selection, and scrolling.
    fn visual_object_and_effect(
        &mut self,
        run: &mut Run<'_, '_>,
        name: &str,
        ch: Option<char>,
        region: Region,
        cmd: &Parsed,
    ) -> bool {
        match name {
            "vi" | "va" => {
                let at = Self::cursor(run);
                let Some(obj) = ch.and_then(|ch| {
                    Self::object_at(run, at, ch, name == "vi", cmd.count.unwrap_or(1))
                }) else {
                    return false;
                };
                if obj.linewise && self.mode == ViMode::Visual(VisualMode::Char) {
                    self.mode = ViMode::Visual(VisualMode::Line);
                }
                self.visual_anchor = obj.start;
                // A linewise object's `end` is its last line's end — that line is in; a characterwise one's is
                // exclusive.
                let last = if obj.linewise {
                    Pos::new(obj.end.line, 0)
                } else if obj.end > obj.start {
                    prev_char(run.doc.rope(), obj.end)
                } else {
                    obj.start
                };
                self.set_cursor_raw(run, last);
                true
            }
            "gra" => {
                // As Neovim: the selection is the range; Visual ends, the cursor goes to its start.
                let start = region_start(run.doc.rope(), &region, run.tab_size());
                let end = region_end(run.doc.rope(), &region);
                self.exit_visual_for(run, &region);
                self.set_cursor(run, start, false);
                run.effect(ViEffect::CodeAction {
                    range: Some(Range::new(start, end)),
                });
                true
            }
            // The command line comes with step 8b.
            ":" => {
                self.exit_visual_for(run, &region);
                self.reset_cursor(run);
                self.open_cmdline(run, CmdlineKind::Ex, "'<,'>", None);
                true
            }
            // Scrolling only: jumps and paging keys of Normal mode are not Visual commands.
            "zt" | "zz" | "zb" => {
                let plain = Parsed {
                    count: None,
                    ..cmd.clone()
                };
                self.command_scroll_and_jump(run, name, &plain)
            }
            "<C-e>" | "<C-y>" | "<C-d>" | "<C-u>" | "<C-f>" | "<C-b>" => {
                self.command_scroll_and_jump(run, name, cmd)
            }
            _ => false,
        }
    }

    /// Visual `p`/`P`: the selection is replaced by the register. With `p` the replaced text goes to the unnamed
    /// register (so the next `p` pastes it); `P` leaves the registers alone. Lines are replaced by lines; characters
    /// pasted over lines go on a line of their own.
    fn visual_put(
        &mut self,
        run: &mut Run<'_, '_>,
        region: Region,
        cmd: &Parsed,
        swap: bool,
    ) -> bool {
        let Some(content) = run.register(cmd.register.unwrap_or('"')) else {
            return false;
        };
        self.exit_visual_for(run, &region);
        let ctx = run.env.ctx.cmd;
        let replaced = region_content(run.doc.rope(), &region, run.tab_size());
        let count = cmd.count.unwrap_or(1).max(1);
        if content.text.len().saturating_mul(count) > MAX_PUT_BYTES {
            run.bell();
            return true;
        }
        let last_line = run.doc.rope().line_count() - 1;
        if let Region::Line { first: 0, last } = region
            && last == last_line
        {
            // Every line replaced: the register's lines become the whole text, with no empty line left over.
            let body = content.text.strip_suffix('\n').unwrap_or(&content.text);
            let text = vec![body; count].join("\n");
            let change = Change {
                range: Range::new(Pos::new(0, 0), run.doc.rope().end()),
                text,
            };
            let start = Selection::cursor(Pos::new(0, 0));
            if run
                .doc
                .edit(&[change], start, EditKind::Other, ctx.now)
                .is_err()
            {
                run.bell();
                return true;
            }
            let col = first_non_blank(run.doc.rope(), 0);
            self.set_cursor(run, Pos::new(0, col), false);
            if swap {
                run.store(None, replaced, Store::Delete);
            }
            return true;
        }
        let Ok(at) = delete_region(run.doc, &region, &ctx) else {
            run.bell();
            return true;
        };
        let result = if let Region::Line { first, .. } = region {
            let lines = if content.kind == RegisterKind::Line {
                content
            } else {
                RegisterContent::new(format!("{}\n", content.text), RegisterKind::Line)
            };
            // The lines went from the end of the text: put after what is now the last line.
            let line_count = run.doc.rope().line_count();
            let at_end = first >= line_count;
            let target = Pos::new(first.min(line_count - 1), 0);
            let opts = PutOptions {
                after: at_end,
                count,
                cursor_after: false,
            };
            put_register(run.doc, target, &lines, opts, &ctx)
        } else {
            // At the region's start as it was — `delete_region` clamps its answer for Normal mode.
            let place = if let Region::Char { start, .. } = region {
                start
            } else {
                at
            };
            let opts = PutOptions {
                after: false,
                count,
                cursor_after: false,
            };
            put_register(run.doc, place, &content, opts, &ctx)
        };
        match result {
            Ok(to) => self.set_cursor(run, to, false),
            Err(_) => run.bell(),
        }
        if swap {
            run.store(None, replaced, Store::Delete);
        }
        true
    }

    /// Visual `I`/`A`: a block inserts on every line (on Esc); otherwise at the selection's start or end.
    fn visual_insert(&mut self, run: &mut Run<'_, '_>, region: Region, append: bool) -> bool {
        self.exit_visual_for(run, &region);
        let tab = run.tab_size();
        if let Region::Block {
            first,
            last,
            left,
            right,
        } = region
        {
            let column = if append {
                right.map(|r| r + 1)
            } else {
                Some(left)
            };
            let first_text = line(run.doc.rope(), first).to_owned();
            let width = display_column(&first_text, first_text.len(), tab);
            let at = match column {
                None => Pos::new(first, first_text.len()),
                Some(column) if append && width < column => {
                    let pad = " ".repeat(column - width);
                    let end = Pos::new(first, first_text.len());
                    let change = Change {
                        range: Range::at(end),
                        text: pad.clone(),
                    };
                    let now = run.env.ctx.cmd.now;
                    if run
                        .doc
                        .edit(&[change], Selection::cursor(end), EditKind::Other, now)
                        .is_err()
                    {
                        run.bell();
                        return true;
                    }
                    Pos::new(first, first_text.len() + pad.len())
                }
                Some(column) => {
                    Pos::new(first, block_cols(&first_text, column, Some(column), tab).0)
                }
            };
            self.enter_insert(run, at, 1, false);
            self.set_insert_block(BlockInsertPlan {
                first,
                last,
                column,
                append,
            });
            return true;
        }
        let rope = run.doc.rope();
        let at = if append {
            region_end(rope, &region)
        } else {
            region_start(rope, &region, tab)
        };
        let line_len = line(rope, at.line).len();
        let target = if !append {
            at
        } else if let Region::Char { .. } = region {
            Pos::new(at.line, line_len.min(at.col))
        } else {
            Pos::new(at.line, line_len)
        };
        self.enter_insert(run, target, 1, false);
        true
    }

    /// The Visual head at `p` (clamped for Normal mode), the anchor kept.
    pub(super) fn set_cursor_raw(&mut self, run: &mut Run<'_, '_>, p: Pos) {
        let head = clamp_normal(run.doc.rope(), p);
        run.doc.set_selection(
            Selection {
                anchor: self.visual_anchor,
                head,
            },
            true,
        );
    }
}
