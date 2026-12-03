//! The document as rows on screen (Axiomata-OS `editor/visual.ts`, ED1, F6; `docs/plans/rust-core.md` L3, L7, L10):
//! which line a row belongs to and back, for scrolling, clicks and the [`RowLayout`] the commands walk ↑/↓ with.
//!
//! Wrapping a line is pure ([`wrap_line`]), so results are kept by the line's text: after a keystroke only the edited
//! line is wrapped again, the other fifty thousand are lookups. The rows per line (a prefix sum) are built anew
//! whenever the text, the folds or the options changed — linear, measured in `examples/bench.rs` (L3).
//!
//! Folded lines have no rows at all: the fold's header keeps its own, and the row after it belongs to the first line
//! past the fold.
//!
//! The rows are only to be had through [`VisualLayout::current`], which lays out again first, so a stale layout never
//! reaches a command or the drawing (L7). [`Rows`] holds the text it was laid out for — a cheap snapshot of the rope
//! — so everything it says about a row is about that same text.

use std::collections::HashMap;
use std::sync::Arc;

use super::wrap::{WrappedLine, wrap_line};
use crate::commands::RowLayout;
use crate::document::Document;
use crate::fold::{FoldState, HiddenLines};
use crate::multicursor::{Dir, all_selections};
use crate::position::Selection;
use crate::rope::Rope;

/// The narrowest a wrapping row may be: below it, a pane too small to read still wraps a word per row.
const MIN_WRAP_WIDTH: usize = 8;
/// Wrapped texts kept beyond twice the line count before the ones no line has any more are dropped.
const PRUNE_SLACK: usize = 1024;

/// How a view lays its lines out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WrapOptions {
    /// Whether long lines wrap.
    pub wrap: bool,
    /// Cells per row when wrapping (at least 8 are taken).
    pub width: usize,
    /// How many columns a tab takes.
    pub tab_size: usize,
}

/// What the rows were last built for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BuiltFor {
    revision: u64,
    folds: u64,
}

/// The rows of one document in one view. One layout per document and fold state, always asked with the same two: it
/// tells their versions apart by counters (the revision, the folds' generation), not which document or state it is
/// given — two panes of a split diff each have their own layout.
#[derive(Debug)]
pub struct VisualLayout {
    options: WrapOptions,
    /// Wrapped lines by their text; what no line has any more is dropped once it outgrows the text.
    cache: HashMap<Box<str>, Arc<WrappedLine>>,
    /// Each line wrapped, while wrapping is on; empty otherwise.
    lines: Vec<Arc<WrappedLine>>,
    /// Address and length of each line of `rope` that `lines` holds, to find the lines an edit left alone.
    ids: Vec<(usize, usize)>,
    /// `offsets[i]` is the first row of line `i`; one extra entry at the end, the total.
    offsets: Vec<usize>,
    hidden: Vec<HiddenLines>,
    rope: Rope,
    single: WrappedLine,
    built: Option<BuiltFor>,
}

impl VisualLayout {
    /// A layout with `options`; it lays out on the first [`VisualLayout::current`].
    #[must_use]
    pub fn new(options: WrapOptions) -> Self {
        Self {
            options,
            cache: HashMap::new(),
            lines: Vec::new(),
            ids: Vec::new(),
            offsets: vec![0, 1],
            hidden: Vec::new(),
            rope: Rope::new(""),
            single: WrappedLine::single_row(),
            built: None,
        }
    }

    /// The options in force.
    #[must_use]
    pub fn options(&self) -> WrapOptions {
        self.options
    }

    /// New options, applied at the next [`VisualLayout::current`]; the kept rows survive unless wrapping itself
    /// changed.
    pub fn set_options(&mut self, options: WrapOptions) {
        if options != self.options {
            self.cache.clear();
            self.lines.clear();
            self.ids.clear();
            self.options = options;
            self.built = None;
        }
    }

    /// The rows of `doc` as it is now, with `folds` hidden. First every fold that hides a cursor opens (a search
    /// match, an undo, a jump: L10) and `folds` reads the document's changes; then whatever changed is laid out
    /// again.
    pub fn current(&mut self, doc: &mut Document, folds: &mut FoldState) -> Rows<'_> {
        let cursors = all_selections(doc);
        self.current_for(doc, folds, &cursors)
    }

    /// As [`VisualLayout::current`], but the folds that open are those hiding `cursors` — a view's own, where several
    /// views share one document and it holds another view's cursors just now (Lohe L3d-9).
    pub fn current_for(
        &mut self,
        doc: &mut Document,
        folds: &mut FoldState,
        cursors: &[Selection],
    ) -> Rows<'_> {
        folds.catch_up(doc);
        for sel in cursors {
            folds.reveal(doc, sel.head.line);
        }
        let now = BuiltFor {
            revision: doc.revision(),
            folds: folds.generation(),
        };
        if self.built != Some(now) {
            self.hidden.clear();
            self.hidden.extend_from_slice(folds.hidden(doc));
            self.build(doc.rope());
            self.built = Some(now);
        }
        Rows { layout: self }
    }

    fn build(&mut self, rope: &Rope) {
        // The text last laid out stays alive until the end: its lines' addresses are compared below.
        let last_rope = std::mem::replace(&mut self.rope, rope.clone());
        let texts = rope.lines(0, rope.line_count() - 1);
        if self.options.wrap {
            self.wrap_lines(&texts);
        } else {
            self.lines.clear();
            self.ids.clear();
        }
        drop(last_rope);
        self.offsets.clear();
        self.offsets.push(0);
        let mut next = 0;
        let mut total = 0;
        for line in 0..texts.len() {
            while self.hidden.get(next).is_some_and(|s| s.to < line) {
                next += 1;
            }
            let folded = self.hidden.get(next).is_some_and(|s| s.from <= line);
            if !folded {
                total += self.lines.get(line).map_or(1, |w| w.starts.len());
            }
            self.offsets.push(total);
        }
    }

    /// Wraps `texts` into `lines`, again only where the text changed since the last build.
    ///
    /// A rope shares every node an edit did not touch with the version before (R4), so an unchanged line lies at the
    /// same address with the same length — and while both versions are alive, no other line can lie there. The lines
    /// alike from the front and from the back keep their wrapping; only the stretch between is looked up by its text.
    fn wrap_lines(&mut self, texts: &[&str]) {
        let width = self.options.width.max(MIN_WRAP_WIDTH);
        let tab_size = self.options.tab_size;
        let ids: Vec<(usize, usize)> = texts.iter().map(|t| (t.as_ptr().addr(), t.len())).collect();
        // Edits leave the wrapped texts of lines that are gone behind. Once there are twice as many as lines, what the
        // text still has moves into a fresh map — every line looked up — and the rest is dropped.
        let prune = self.cache.len() > 2 * texts.len() + PRUNE_SLACK;
        let (same_front, same_back) = if prune {
            (0, 0)
        } else {
            let front = ids
                .iter()
                .zip(&self.ids)
                .take_while(|(a, b)| a == b)
                .count();
            let most = ids.len().min(self.ids.len()) - front;
            let back = ids
                .iter()
                .rev()
                .zip(self.ids.iter().rev())
                .take(most)
                .take_while(|(a, b)| a == b)
                .count();
            (front, back)
        };
        let mut old = if prune {
            std::mem::take(&mut self.cache)
        } else {
            HashMap::new()
        };
        let changed = &texts[same_front..texts.len() - same_back];
        let wrapped: Vec<Arc<WrappedLine>> = changed
            .iter()
            .map(|text| {
                if let Some(hit) = self.cache.get(*text) {
                    return Arc::clone(hit);
                }
                let (key, hit) = old.remove_entry(*text).unwrap_or_else(|| {
                    ((*text).into(), Arc::new(wrap_line(text, width, tab_size)))
                });
                self.cache.insert(key, Arc::clone(&hit));
                hit
            })
            .collect();
        let old_end = self.lines.len() - same_back;
        self.lines.splice(same_front..old_end, wrapped);
        self.ids = ids;
    }
}

/// Which line a row shows, and which of its rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RowAt {
    /// The line.
    pub line: usize,
    /// The row within the line (0 for its first).
    pub sub: usize,
}

/// The rows of a document as [`VisualLayout::current`] laid them out — a [`RowLayout`] for the commands.
#[derive(Debug, Clone, Copy)]
pub struct Rows<'a> {
    layout: &'a VisualLayout,
}

impl<'a> Rows<'a> {
    /// The text these rows are of.
    #[must_use]
    pub fn rope(&self) -> &'a Rope {
        &self.layout.rope
    }

    /// The text of `line` (empty past the end).
    #[must_use]
    pub fn line_text(&self, line: usize) -> &'a str {
        self.layout.rope.line(line).unwrap_or_default()
    }

    /// How many lines the text has.
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.layout.offsets.len() - 1
    }

    /// The options the rows were laid out with.
    #[must_use]
    pub fn options(&self) -> WrapOptions {
        self.layout.options
    }

    /// How many rows there are: never 0, the first line is always shown.
    #[must_use]
    pub fn total_rows(&self) -> usize {
        self.layout.offsets.last().copied().unwrap_or(0)
    }

    /// The first row of `line`; for the line count itself (one past the end) the total.
    #[must_use]
    pub fn first_row(&self, line: usize) -> usize {
        let offsets = &self.layout.offsets;
        offsets[line.min(offsets.len() - 1)]
    }

    /// How many rows `line` has: none for a line a fold hides ([`Rows::wrapped`] still says one).
    #[must_use]
    pub fn row_count(&self, line: usize) -> usize {
        self.first_row(line.saturating_add(1)) - self.first_row(line)
    }

    /// `line` wrapped (one row while wrapping is off, and past the end).
    #[must_use]
    pub fn wrapped(&self, line: usize) -> &'a WrappedLine {
        self.layout
            .lines
            .get(line)
            .map_or(&self.layout.single, |w| w)
    }

    /// The hidden lines.
    #[must_use]
    pub fn hidden(&self) -> &'a [HiddenLines] {
        &self.layout.hidden
    }

    /// The line and its row that row `row` shows (clamped into the text). Folded lines share their offset with the
    /// line after them, so the search — which takes the last line starting at or before the row — never lands on one.
    #[must_use]
    pub fn line_at(&self, row: usize) -> RowAt {
        let target = row.min(self.total_rows().saturating_sub(1));
        let offsets = &self.layout.offsets[..self.line_count()];
        let line = offsets.partition_point(|start| *start <= target).max(1) - 1;
        RowAt {
            line,
            sub: target - offsets[line],
        }
    }
}

impl RowLayout for Rows<'_> {
    fn row_starts(&self, line: usize) -> Vec<usize> {
        self.wrapped(line).starts.clone()
    }

    fn visible_line(&self, line: usize, dir: Dir) -> Option<usize> {
        crate::fold::state::visible_line(self.hidden(), line, dir, self.line_count())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{CommandContext, Motion, run};
    use crate::document::{Change, EditKind, Millis};
    use crate::fold::FoldRange;
    use crate::position::{Pos, Range, Selection};
    use crate::testing::{FOUR, ctx, doc_from, show};

    const WRAP8: WrapOptions = WrapOptions {
        wrap: true,
        width: 8,
        tab_size: 4,
    };
    const NO_WRAP: WrapOptions = WrapOptions {
        wrap: false,
        width: 80,
        tab_size: 4,
    };

    fn at(line: usize, sub: usize) -> RowAt {
        RowAt { line, sub }
    }

    fn doc(text: &str) -> Document {
        Document::new(text, FOUR)
    }

    fn insert(d: &mut Document, line: usize, col: usize, text: &str) {
        d.edit(
            &[Change {
                range: Range::at(Pos::new(line, col)),
                text: text.into(),
            }],
            d.selection(),
            EditKind::Other,
            Millis(0),
        )
        .unwrap();
    }

    fn moved(d: &mut Document, layout: &mut VisualLayout, folds: &mut FoldState, motion: Motion) {
        let rows = layout.current(d, folds);
        let ctx = CommandContext {
            layout: &rows,
            ..ctx()
        };
        run(
            d,
            &crate::Command::Move {
                motion,
                extend: false,
            },
            &ctx,
        )
        .unwrap();
    }

    #[test]
    fn maps_rows_to_lines_and_back_with_and_without_wrapping() {
        let mut d = doc("aaaa bbbb cccc\nx\nyyyy zzzz");
        let mut folds = FoldState::fixed();
        let mut layout = VisualLayout::new(WRAP8);
        let rows = layout.current(&mut d, &mut folds);
        assert_eq!(rows.total_rows(), 3 + 1 + 2);
        assert_eq!(rows.first_row(2), 4);
        assert_eq!(rows.line_at(0), at(0, 0));
        assert_eq!(rows.line_at(2), at(0, 2));
        assert_eq!(rows.line_at(3), at(1, 0));
        assert_eq!(rows.line_at(5), at(2, 1));
        assert_eq!(rows.line_at(99), at(2, 1));

        layout.set_options(WrapOptions {
            wrap: false,
            ..WRAP8
        });
        let rows = layout.current(&mut d, &mut folds);
        assert_eq!(rows.total_rows(), 3);
        assert_eq!(rows.row_starts(0), [0]);
    }

    #[test]
    fn follows_an_edit_by_itself() {
        let mut d = doc_from("aaaa bbbb cccc|");
        let mut folds = FoldState::fixed();
        let mut layout = VisualLayout::new(WRAP8);
        assert_eq!(layout.current(&mut d, &mut folds).total_rows(), 3);
        run(&mut d, &crate::Command::insert(" dddd"), &ctx()).unwrap();
        assert_eq!(layout.current(&mut d, &mut folds).total_rows(), 4);
    }

    #[test]
    fn drives_down_through_wrapped_rows_as_the_commands_row_layout() {
        let mut d = doc_from("aa|aa bbbb cccc");
        let mut folds = FoldState::fixed();
        let mut layout = VisualLayout::new(WRAP8);
        moved(&mut d, &mut layout, &mut folds, Motion::Down);
        assert_eq!(show(&d), "aaaa bb|bb cccc");
    }

    #[test]
    fn keeps_only_the_wrapped_texts_the_document_still_has() {
        let mut d = doc("aaaa bbbb cccc\naaaa bbbb cccc\nx");
        let mut folds = FoldState::fixed();
        let mut layout = VisualLayout::new(WRAP8);
        let _ = layout.current(&mut d, &mut folds);
        assert_eq!(layout.cache.len(), 2);
        let most = 2 * 3 + PRUNE_SLACK + 1;
        let mut pruned = false;
        for i in 0..most + 10 {
            insert(&mut d, 2, 0, &(i % 10).to_string());
            let _ = layout.current(&mut d, &mut folds);
            assert!(layout.cache.len() <= most);
            pruned |= layout.cache.len() == 2;
        }
        // Grown past twice the lines, it was cut back to the two texts the document has.
        assert!(pruned);
    }

    proptest! {
        #[test]
        fn rows_laid_out_again_after_edits_are_the_rows_of_a_fresh_layout(
            lines in proptest::collection::vec("[ab ]{0,20}", 1..30),
            fold in (0usize..30, 1usize..6),
            edits in proptest::collection::vec(
                (0usize..30, 0usize..20, 0usize..3, 0usize..20, "[ab\n]{0,12}", 0u8..4),
                1..8,
            ),
        ) {
            let mut d = doc(&lines.join("\n"));
            let mut folds = FoldState::following(&mut d);
            if fold.0 + fold.1 < d.rope().line_count() {
                folds.close(&mut d, FoldRange::new(fold.0, fold.0 + fold.1));
            }
            let mut kept = VisualLayout::new(WRAP8);
            let _ = kept.current(&mut d, &mut folds);
            for (line, col, more_lines, end_col, text, step) in edits {
                // A replacement (an insertion, a deletion, lines joined), now and then undone or redone.
                match step {
                    0 => { let _ = d.undo().unwrap(); }
                    1 => { let _ = d.redo().unwrap(); }
                    _ => {
                        let start = d.rope().clamp(Pos::new(line, col));
                        let end = d.rope().clamp(Pos::new(start.line + more_lines, end_col));
                        let end = if end < start { start } else { end };
                        let range = Range::new(start, end);
                        d.edit(&[Change { range, text }], d.selection(), EditKind::Other, Millis(0)).unwrap();
                    }
                }
                let mut fresh = VisualLayout::new(WRAP8);
                let fresh = fresh.current(&mut d, &mut folds);
                let again = kept.current(&mut d, &mut folds);
                prop_assert_eq!(again.total_rows(), fresh.total_rows());
                for l in 0..=d.rope().line_count() {
                    prop_assert_eq!(again.wrapped(l), fresh.wrapped(l), "line {}", l);
                    prop_assert_eq!(again.first_row(l), fresh.first_row(l), "line {}", l);
                }
            }
            folds.stop_following(&mut d);
        }
    }

    #[test]
    fn looks_up_only_the_lines_an_edit_changed() {
        let lines: Vec<String> = (0..300)
            .map(|i| format!("line {i} wraps at eight"))
            .collect();
        let mut d = doc(&lines.join("\n"));
        let mut folds = FoldState::fixed();
        let mut layout = VisualLayout::new(WRAP8);
        let _ = layout.current(&mut d, &mut folds);
        // Forgotten, the texts would all be wrapped again if every line were looked up.
        layout.cache.clear();
        insert(&mut d, 150, 0, "x");
        let rows = layout.current(&mut d, &mut folds);
        assert_eq!(
            rows.wrapped(150),
            &wrap_line("xline 150 wraps at eight", 8, 4)
        );
        assert_eq!(layout.cache.len(), 1);
    }

    #[test]
    fn answers_lines_and_cells_far_past_the_text_without_overflowing() {
        let mut d = doc("  aaa bbb ccc\nx");
        let mut folds = FoldState::fixed();
        folds.close(&mut d, FoldRange::new(0, usize::MAX));
        let mut layout = VisualLayout::new(WRAP8);
        let rows = layout.current(&mut d, &mut folds);
        assert_eq!(rows.row_count(usize::MAX), 0);
        assert_eq!(rows.first_row(usize::MAX), rows.total_rows());
        assert_eq!(rows.visible_line(1, Dir::Down), None);
        let last = rows.total_rows() - 1;
        assert_eq!(rows.pos_at_cell(last, usize::MAX), Pos::new(0, 13));
        let far = Range::new(Pos::new(0, 0), Pos::new(usize::MAX, usize::MAX));
        let _ = rows.selection_runs(far, 0, usize::MAX);
        let _ = folds.hidden_between(&mut d, 0, usize::MAX);
    }

    #[test]
    fn gives_folded_lines_no_rows_and_never_maps_a_row_to_one() {
        let mut d = doc("l0\nl1\nl2\nl3\nl4\nl5");
        let mut folds = FoldState::fixed();
        folds.close(&mut d, FoldRange::new(1, 3));
        let mut layout = VisualLayout::new(NO_WRAP);
        let rows = layout.current(&mut d, &mut folds);
        // Six lines, two of them folded away.
        assert_eq!(rows.total_rows(), 4);
        assert_eq!(rows.line_at(1), at(1, 0));
        assert_eq!(rows.line_at(2), at(4, 0));
        assert_eq!(rows.first_row(4), 2);
        assert_eq!(rows.row_count(2), 0);
        assert_eq!(rows.visible_line(2, Dir::Down), Some(4));
    }

    #[test]
    fn keeps_a_fold_that_reaches_the_end_of_the_text_off_the_last_row() {
        let mut d = doc("a\nb\nc");
        let mut folds = FoldState::fixed();
        folds.close(&mut d, FoldRange::new(0, 2));
        let mut layout = VisualLayout::new(NO_WRAP);
        let rows = layout.current(&mut d, &mut folds);
        assert_eq!(rows.total_rows(), 1);
        assert_eq!(rows.line_at(5), at(0, 0));
    }

    #[test]
    fn follows_the_folds_as_the_text_changes() {
        let lines: Vec<String> = (0..10).map(|i| format!("line {i}")).collect();
        let mut d = doc(&lines.join("\n"));
        let mut layout = VisualLayout::new(NO_WRAP);
        let mut folds = FoldState::following(&mut d);
        folds.close(&mut d, FoldRange::new(3, 6));
        assert_eq!(layout.current(&mut d, &mut folds).total_rows(), 7);
        insert(&mut d, 5, 0, "a\nb\n");
        let rows = layout.current(&mut d, &mut folds);
        assert_eq!(rows.total_rows(), 7);
        assert_eq!(rows.line_at(4), at(9, 0));
        folds.stop_following(&mut d);
    }

    #[test]
    fn opens_a_fold_that_hides_a_cursor() {
        let lines: Vec<String> = (0..10).map(|i| format!("line {i}")).collect();
        let mut d = doc(&lines.join("\n"));
        let mut folds = FoldState::fixed();
        folds.close(&mut d, FoldRange::new(1, 3));
        folds.close(&mut d, FoldRange::new(5, 8));
        let mut layout = VisualLayout::new(NO_WRAP);
        assert_eq!(layout.current(&mut d, &mut folds).total_rows(), 10 - 2 - 3);
        // A search match inside the second fold, an extra cursor on the first one's header.
        d.set_selections(
            Selection::cursor(Pos::new(7, 2)),
            &[Selection::cursor(Pos::new(1, 0))],
            false,
        );
        let rows = layout.current(&mut d, &mut folds);
        assert_eq!(rows.total_rows(), 10 - 2);
        assert_eq!(folds.closed(&mut d), [FoldRange::new(1, 3)]);
    }

    #[test]
    fn keeps_a_wrapped_headers_own_rows_and_none_of_the_hidden_lines() {
        let text = [
            "aaaa bbbb cccc",
            "aaaa bbbb cccc",
            "aaaa bbbb cccc",
            "x",
            "aaaa bbbb cccc",
        ]
        .join("\n");
        let mut d = doc(&text);
        let mut folds = FoldState::fixed();
        let mut layout = VisualLayout::new(WRAP8);
        assert_eq!(
            layout.current(&mut d, &mut folds).total_rows(),
            3 + 3 + 3 + 1 + 3
        );
        folds.close(&mut d, FoldRange::new(0, 2));
        let rows = layout.current(&mut d, &mut folds);
        assert_eq!(rows.total_rows(), 3 + 1 + 3);
        assert_eq!(rows.line_at(2), at(0, 2));
        assert_eq!(rows.line_at(3), at(3, 0));
        assert_eq!(rows.line_at(5), at(4, 1));
        assert_eq!(rows.first_row(3), 3);
        assert_eq!(rows.first_row(4), 4);
        // Rows of a wrapped header are still asked for line by line.
        assert_eq!(rows.row_starts(0), [0, 5, 10]);

        folds.open_all(&mut d);
        folds.close(&mut d, FoldRange::new(1, 3));
        assert_eq!(layout.current(&mut d, &mut folds).total_rows(), 3 + 3 + 3);
        layout.set_options(NO_WRAP);
        let rows = layout.current(&mut d, &mut folds);
        assert_eq!(rows.total_rows(), 3);
        assert_eq!(rows.line_at(2), at(4, 0));
        folds.open_all(&mut d);
        let rows = layout.current(&mut d, &mut folds);
        assert_eq!(rows.total_rows(), 5);
        assert_eq!(rows.visible_line(2, Dir::Down), Some(2));
    }

    /// A document with a fold, laid out without wrapping, and a way to move in it.
    fn folded(
        marked: &str,
        fold: FoldRange,
        options: WrapOptions,
    ) -> (Document, VisualLayout, FoldState) {
        let mut d = doc_from(marked);
        let mut folds = FoldState::following(&mut d);
        folds.close(&mut d, fold);
        (d, VisualLayout::new(options), folds)
    }

    #[test]
    fn up_and_down_step_over_a_fold_as_over_one_line() {
        let (mut d, mut l, mut f) = folded("a|a\nbb\ncc\ndd\nee", FoldRange::new(1, 3), NO_WRAP);
        moved(&mut d, &mut l, &mut f, Motion::Down);
        assert_eq!(show(&d), "aa\nb|b\ncc\ndd\nee");
        moved(&mut d, &mut l, &mut f, Motion::Down);
        assert_eq!(show(&d), "aa\nbb\ncc\ndd\ne|e");
        moved(&mut d, &mut l, &mut f, Motion::Up);
        assert_eq!(show(&d), "aa\nb|b\ncc\ndd\nee");
        f.stop_following(&mut d);
    }

    #[test]
    fn right_at_a_folded_headers_end_goes_past_the_fold_and_left_comes_back() {
        for (right, left) in [
            (Motion::CharRight, Motion::CharLeft),
            (Motion::WordRight, Motion::WordLeft),
        ] {
            let (mut d, mut l, mut f) = folded("aa\nbb|\ncc\ndd", FoldRange::new(1, 2), NO_WRAP);
            moved(&mut d, &mut l, &mut f, right);
            assert_eq!(show(&d), "aa\nbb\ncc\n|dd");
            moved(&mut d, &mut l, &mut f, left);
            assert_eq!(show(&d), "aa\nbb|\ncc\ndd");
            f.stop_following(&mut d);
        }
    }

    #[test]
    fn right_at_a_folded_header_that_ends_the_text_stays_put() {
        let (mut d, mut l, mut f) = folded("aa\nbb|\ncc", FoldRange::new(1, 2), NO_WRAP);
        moved(&mut d, &mut l, &mut f, Motion::CharRight);
        assert_eq!(show(&d), "aa\nbb|\ncc");
        f.stop_following(&mut d);
    }

    #[test]
    fn up_on_the_first_row_under_a_fold_at_the_top_lands_on_the_header() {
        let (mut d, mut l, mut f) = folded("aa\nbb\ncc\n|dd", FoldRange::new(0, 2), NO_WRAP);
        moved(&mut d, &mut l, &mut f, Motion::Up);
        assert_eq!(show(&d), "|aa\nbb\ncc\ndd");
        f.stop_following(&mut d);
    }

    #[test]
    fn down_on_the_last_row_and_doc_end_stop_at_the_header_of_a_fold_that_ends_the_text() {
        let (mut d, mut l, mut f) = folded("a|a\nbb\ncc", FoldRange::new(0, 2), NO_WRAP);
        moved(&mut d, &mut l, &mut f, Motion::Down);
        assert_eq!(show(&d), "aa|\nbb\ncc");
        d.set_selection(Selection::cursor(Pos::new(0, 0)), false);
        moved(&mut d, &mut l, &mut f, Motion::DocEnd);
        assert_eq!(show(&d), "aa|\nbb\ncc");
        f.stop_following(&mut d);
    }

    #[test]
    fn up_from_under_a_fold_lands_on_the_last_row_of_a_wrapped_header_keeping_the_column() {
        let text = ["aaaa bbbb cccc", "hidden", "hidden", "xx|xxxx"].join("\n");
        let (mut d, mut l, mut f) = folded(&text, FoldRange::new(0, 2), WRAP8);
        moved(&mut d, &mut l, &mut f, Motion::Up);
        assert_eq!(
            show(&d),
            ["aaaa bbbb cc|cc", "hidden", "hidden", "xxxxxx"].join("\n")
        );
        moved(&mut d, &mut l, &mut f, Motion::Down);
        assert_eq!(show(&d), text);
        f.stop_following(&mut d);
    }

    #[test]
    fn down_from_the_last_row_of_a_wrapped_header_goes_past_the_fold() {
        let text = ["aaaa bbbb c|ccc", "hidden", "hidden", "xxxxxx"].join("\n");
        let (mut d, mut l, mut f) = folded(&text, FoldRange::new(0, 2), WRAP8);
        moved(&mut d, &mut l, &mut f, Motion::Down);
        assert_eq!(
            show(&d),
            ["aaaa bbbb cccc", "hidden", "hidden", "x|xxxxx"].join("\n")
        );
        f.stop_following(&mut d);
    }

    use proptest::prelude::*;

    proptest! {
        #[test]
        fn line_to_row_to_line_gives_the_same_place_across_wraps_and_folds(
            lines in proptest::collection::vec("[ab \t日é]{0,24}", 1..10),
            folds in proptest::collection::vec((0usize..10, 1usize..5), 0..3),
            width in 1usize..20,
            wrap in any::<bool>(),
        ) {
            let mut d = doc(&lines.join("\n"));
            let mut f = FoldState::fixed();
            // A last empty line is the final line break, not a line of the document.
            let lines: Vec<String> = d.rope().lines(0, usize::MAX).into_iter().map(str::to_owned).collect();
            for (start, length) in folds {
                if start + length < lines.len() {
                    f.close(&mut d, FoldRange::new(start, start + length));
                }
            }
            let mut layout = VisualLayout::new(WrapOptions { wrap, width, tab_size: 4 });
            let rows = layout.current(&mut d, &mut f);
            for row in 0..rows.total_rows() {
                let at = rows.line_at(row);
                prop_assert_eq!(rows.first_row(at.line) + at.sub, row);
                prop_assert!(at.sub < rows.row_count(at.line));
            }
            for (line, text) in lines.iter().enumerate() {
                if rows.row_count(line) == 0 {
                    prop_assert!(f.hidden_at(&mut d, line).is_some());
                    continue;
                }
                let cols = text.char_indices().map(|(at, _)| at).chain([text.len()]);
                for col in cols {
                    let p = Pos::new(line, col);
                    let cell = rows.cursor_cell(p);
                    prop_assert_eq!(rows.line_at(cell.row).line, line);
                    prop_assert_eq!(rows.pos_at_cell(cell.row, cell.cell), p, "{:?} at {:?}", text, cell);
                }
            }
        }
    }
}
