//! Operators: the region an operator covers from the cursor, and what it does to it (Axiomata-OS
//! `editor/vi/machine.ts`, the "operators" part).

use crate::document::{Change, EditKind};
use crate::position::{Pos, Range, Selection};
use crate::syntax::SyntaxObjectName;
use crate::text::leading_whitespace;

use super::super::insert::BlockInsertPlan;
use super::super::motions::{MotionResult, MotionSpec, resolve};
use super::super::ops::{
    CaseChange, case_region, comment_lines, delete_region, region_content, reindent_lines,
    shift_lines, surround_region,
};
use super::super::parse::Target;
use super::super::regions::{Region, block_cols, region_lines, region_start};
use super::super::registers::Store;
use super::super::scan::{first_non_blank, line, next_pos};
use super::super::textobjects::{ObjectRange, is_classic_object, text_object};
use super::{Run, ViMachine};

impl ViMachine {
    /// The region an operator covers from the cursor with `target`, or `None` if it cannot.
    fn region_for(
        &mut self,
        run: &mut Run<'_, '_>,
        op: &str,
        target: Target,
        count: Option<usize>,
    ) -> Option<Region> {
        let from = Self::cursor(run);
        let rope = run.doc.rope();
        match target {
            Target::Line => {
                let last = (rope.line_count() - 1).min(from.line + count.unwrap_or(1).max(1) - 1);
                // `yss` surrounds the line's text, not the line (vim-surround).
                if op == "ys" {
                    let start = Pos::new(from.line, first_non_blank(rope, from.line));
                    return Some(Region::Char {
                        start,
                        end: Pos::new(last, line(rope, last).len()),
                    });
                }
                Some(Region::Line {
                    first: from.line,
                    last,
                })
            }
            Target::Match { backward } => {
                let m = self.match_at(run, from, backward)?;
                Some(Region::Char {
                    start: m.start,
                    end: m.end,
                })
            }
            Target::Object { inner, name } => {
                let obj = Self::object_at(run, from, name, inner, count.unwrap_or(1))?;
                Some(if obj.linewise {
                    Region::Line {
                        first: obj.start.line,
                        last: obj.end.line,
                    }
                } else {
                    Region::Char {
                        start: obj.start,
                        end: obj.end,
                    }
                })
            }
            Target::Motion { name, ch } => {
                // `cw` on a word changes to its end, like `ce` (Vim's special case).
                let mut spec = MotionSpec { name, ch };
                if op == "c" && matches!(name, "w" | "W") {
                    let under = line(rope, from.line)
                        .get(from.col..)
                        .and_then(|r| r.chars().next());
                    if under.is_some_and(|c| c != ' ' && c != '\t') {
                        spec = MotionSpec {
                            name: if name == "w" { "e" } else { "E" },
                            ch: None,
                        };
                    }
                }
                let r = self.run_motion(run, spec, count, from)?;
                if r.jump {
                    self.marks(run.doc).push_jump(from);
                }
                Some(Self::motion_region(run, from, &r, spec.name))
            }
        }
    }

    /// A motion's result as a region, with Vim's rules for exclusive motions that end a line.
    fn motion_region(run: &Run<'_, '_>, from: Pos, r: &MotionResult, name: &str) -> Region {
        let rope = run.doc.rope();
        let to = resolve(rope, r);
        if r.linewise {
            return Region::Line {
                first: from.line.min(to.line),
                last: from.line.max(to.line),
            };
        }
        let start = from.min(to);
        let mut end = from.max(to);
        if r.inclusive {
            end = next_pos(rope, end).unwrap_or(end);
        }
        // `dw` on a line's last word stops at the line's end, not the next word.
        if matches!(name, "w" | "W") && end.line > start.line {
            end = Pos::new(end.line - 1, line(rope, end.line - 1).len()).max(start);
        }
        if !r.inclusive && end.col == 0 && end.line > start.line {
            // An exclusive motion ending at a line's start ends the line before; starting at or before the first
            // non-blank, it takes whole lines.
            if start.col <= first_non_blank(rope, start.line) {
                return Region::Line {
                    first: start.line,
                    last: end.line - 1,
                };
            }
            end = Pos::new(end.line - 1, line(rope, end.line - 1).len());
        }
        Region::Char { start, end }
    }

    /// A text object at `at`: the classic ones here, the tree-sitter ones from the document's syntax tree.
    pub(in crate::vi) fn object_at(
        run: &mut Run<'_, '_>,
        at: Pos,
        name: char,
        inner: bool,
        count: usize,
    ) -> Option<ObjectRange> {
        if is_classic_object(name) {
            return text_object(run.doc.rope(), at, name, inner, count);
        }
        let object = SyntaxObjectName::from_letter(name)?;
        let highlighter = run.env.syntax.as_deref_mut()?;
        highlighter.update(run.doc);
        let found = highlighter.object(at, object, inner, count)?;
        Some(ObjectRange {
            start: found.start,
            end: found.end,
            linewise: found.linewise,
        })
    }

    pub(in crate::vi) fn operator_on_target(
        &mut self,
        run: &mut Run<'_, '_>,
        op: &str,
        target: Target,
        count: Option<usize>,
        register: Option<char>,
        ch: Option<char>,
    ) {
        let Some(region) = self.region_for(run, op, target, count) else {
            self.change_in_progress = None;
            run.bell();
            return;
        };
        let levels = if target == Target::Line {
            1
        } else {
            count.unwrap_or(1)
        };
        self.apply_operator(run, op, region, register, levels, ch);
    }

    /// A linewise region grown to whole closed folds at both ends: `dd` on a fold's header takes the fold, `yj` over
    /// one yanks all of it.
    pub(in crate::vi) fn with_folds(run: &Run<'_, '_>, region: Region) -> Region {
        let (Region::Line { first, last }, Some(folds)) = (region, run.env.ctx.folds) else {
            return region;
        };
        Region::Line {
            first: folds.closed_around(first).map_or(first, |f| f.start),
            last: folds.closed_around(last).map_or(last, |f| f.end),
        }
    }

    /// Applies operator `op` to `region`. `levels` is how far `>`/`<` shift.
    pub(in crate::vi) fn apply_operator(
        &mut self,
        run: &mut Run<'_, '_>,
        op: &str,
        at: Region,
        register: Option<char>,
        levels: usize,
        ch: Option<char>,
    ) {
        let region = Self::with_folds(run, at);
        self.set_change_marks(run, &region);
        let (first, last) = region_lines(&region);
        let tab = run.tab_size();
        let ctx = run.env.ctx.cmd;
        let result: Result<(), crate::EditError> = match op {
            "y" => {
                let content = region_content(run.doc.rope(), &region, tab);
                run.store(register, content, Store::Yank);
                // Yanking lines keeps the column; the cursor goes up only if they began above it.
                let cursor = Self::cursor(run);
                if let Region::Line { first, .. } = region {
                    if cursor.line > first {
                        let at = Self::same_column(run, cursor, first);
                        self.set_cursor(run, at, false);
                    }
                } else {
                    let start = region_start(run.doc.rope(), &region, tab);
                    self.set_cursor(run, start, false);
                }
                Ok(())
            }
            "d" => {
                let content = region_content(run.doc.rope(), &region, tab);
                run.store(register, content, Store::Delete);
                delete_region(run.doc, &region, &ctx).map(|at| self.set_cursor(run, at, false))
            }
            "c" => {
                self.change(run, region, register);
                Ok(())
            }
            ">" | "<" => shift_lines(run.doc, first, last, op == "<", levels, &ctx)
                .map(|()| self.reset_cursor(run)),
            "=" => reindent_lines(run.doc, first, last, &ctx).map(|()| self.reset_cursor(run)),
            "g~" | "gu" | "gU" => {
                let how = match op {
                    "g~" => CaseChange::Toggle,
                    "gu" => CaseChange::Lower,
                    _ => CaseChange::Upper,
                };
                case_region(run.doc, &region, how, &ctx).map(|at| self.set_cursor(run, at, false))
            }
            "gc" => comment_lines(run.doc, first, last, &ctx).map(|()| self.reset_cursor(run)),
            "ys" => match ch {
                Some(ch) => surround_region(run.doc, &region, ch, &ctx)
                    .map(|at| self.set_cursor(run, at, false)),
                None => Ok(()),
            },
            _ => Ok(()),
        };
        if result.is_err() {
            run.bell();
        }
    }

    /// The cursor where it is, clamped and with the goal column forgotten.
    pub(in crate::vi) fn reset_cursor(&mut self, run: &mut Run<'_, '_>) {
        let at = Self::cursor(run);
        self.set_cursor(run, at, false);
    }

    /// `c`: the region goes (into the register) and Insert mode begins where it was.
    pub(in crate::vi) fn change(
        &mut self,
        run: &mut Run<'_, '_>,
        at: Region,
        register: Option<char>,
    ) {
        let region = Self::with_folds(run, at);
        let tab = run.tab_size();
        let ctx = run.env.ctx.cmd;
        let content = region_content(run.doc.rope(), &region, tab);
        run.store(register, content, Store::Delete);
        match region {
            Region::Line { first, last } => {
                let rope = run.doc.rope();
                let indent = leading_whitespace(line(rope, first)).to_owned();
                let r = Range::new(Pos::new(first, 0), Pos::new(last, line(rope, last).len()));
                let at = Pos::new(first, indent.len());
                let change = Change {
                    range: r,
                    text: indent,
                };
                if run
                    .doc
                    .edit(&[change], Selection::cursor(at), EditKind::Other, ctx.now)
                    .is_err()
                {
                    run.bell();
                    return;
                }
                self.enter_insert(run, at, 1, false);
            }
            Region::Block {
                first,
                last,
                left,
                right,
            } => {
                let Ok(at) = delete_region(run.doc, &region, &ctx) else {
                    run.bell();
                    return;
                };
                let start = Pos::new(
                    first,
                    block_cols(line(run.doc.rope(), first), left, right, tab).0,
                );
                self.enter_insert(run, if start.col >= at.col { start } else { at }, 1, false);
                self.set_insert_block(BlockInsertPlan {
                    first,
                    last,
                    column: Some(left),
                    append: false,
                });
            }
            Region::Char { start, end } => {
                let change = Change {
                    range: Range::new(start, end),
                    text: String::new(),
                };
                if run
                    .doc
                    .edit(
                        &[change],
                        Selection::cursor(start),
                        EditKind::Other,
                        ctx.now,
                    )
                    .is_err()
                {
                    run.bell();
                    return;
                }
                self.enter_insert(run, start, 1, false);
            }
        }
    }

    /// `[` and `]`: the last changed or yanked text.
    fn set_change_marks(&mut self, run: &mut Run<'_, '_>, region: &Region) {
        let (start, end) = match *region {
            Region::Char { start, end } => (start, end),
            Region::Line { first, last } | Region::Block { first, last, .. } => (
                Pos::new(first, 0),
                Pos::new(last, line(run.doc.rope(), last).len()),
            ),
        };
        let marks = self.marks(run.doc);
        marks.set('[', start);
        marks.set(']', end);
    }
}
