//! Which ranges are folded in one view of a document (Axiomata-OS `editor/fold/state.ts`, ED5, T7, T18;
//! `docs/plans/rust-core.md` L6), and what that hides.
//!
//! * **Closed folds are plain line ranges**, kept apart from where the text *could* fold ([`super::FoldRanges`]):
//!   once closed, a fold stays as it was even while the grammar reads the text around it anew.
//! * **They follow the text** through a bookmark of their own (`rust-core.md` S3): every call first reads the
//!   changes since the last one. Lines added or taken away above a fold move it, edits among its hidden lines stretch
//!   or shrink it, and an edit that reaches across its header or its last line opens it — the fold no longer
//!   describes what is there. Typing on the header line keeps it.
//! * **Nested folds keep their own state**: opening an outer fold shows an inner one still closed, as in Vim and
//!   VS Code.
//! * **Hidden lines are never where a cursor is**: the layout opens whatever hides one ([`FoldState::reveal`], called
//!   by [`crate::layout::VisualLayout::current`]).
//!
//! A state made with [`FoldState::fixed`] follows nothing: the two panes of a split diff share one, and their texts
//! do not change. Every call still takes the document it is asked about; a fixed state only reads its line count.

use super::{FoldRange, HiddenLines};
use crate::document::{Document, Follower, TextChange};
use crate::multicursor::Dir;

/// The closed folds of one view (see the module header).
#[derive(Debug, Default)]
pub struct FoldState {
    /// Closed folds, sorted by start line; never two with the same start.
    list: Vec<FoldRange>,
    /// What `list` hides, as disjoint stretches in order.
    hidden: Vec<HiddenLines>,
    /// Grows with every change of what is folded — not with the text shifting it.
    version: u64,
    /// Grows with every change of `list` at all, shifts included: what the layout redraws by.
    generation: u64,
    follower: Option<Follower>,
}

impl FoldState {
    /// A state that follows no text: for a split diff's two panes, whose texts do not change.
    #[must_use]
    pub fn fixed() -> Self {
        Self::default()
    }

    /// A fixed state for panes built anew in place of `previous`'s (a diff view's rebuild): nothing closed, and a
    /// generation past `previous`'s. The new panes' documents start at revision 0 again, so without it a layout kept
    /// across the rebuild would take its old rows for current.
    pub(crate) fn fixed_after(previous: &Self) -> Self {
        Self {
            version: previous.version.saturating_add(1),
            generation: previous.generation.saturating_add(1),
            ..Self::default()
        }
    }

    /// A state that follows `doc`'s changes. Give its bookmark back with [`FoldState::stop_following`]: until then
    /// the document keeps every change for it.
    #[must_use = "a following state keeps every change of the document until `stop_following`"]
    pub fn following(doc: &mut Document) -> Self {
        Self {
            follower: Some(doc.follow()),
            ..Self::default()
        }
    }

    /// Reads the last changes, then follows the text no more: the folds stay where they are from now on.
    pub fn stop_following(&mut self, doc: &mut Document) {
        self.catch_up(doc);
        if let Some(follower) = self.follower.take() {
            doc.unfollow(follower);
        }
    }

    /// The closed folds, by start line.
    pub fn closed(&mut self, doc: &mut Document) -> &[FoldRange] {
        self.catch_up(doc);
        &self.list
    }

    /// Grows with every change of what is folded (not with the text shifting a fold).
    pub fn version(&mut self, doc: &mut Document) -> u64 {
        self.catch_up(doc);
        self.version
    }

    /// The closed fold whose header is `line`.
    pub fn closed_at(&mut self, doc: &mut Document, line: usize) -> Option<FoldRange> {
        self.catch_up(doc);
        self.closed_header(line)
    }

    /// The outermost closed fold `line` is the header or a hidden line of — what Vi's `zo`/`zc` act on.
    pub fn closed_around(&mut self, doc: &mut Document, line: usize) -> Option<FoldRange> {
        self.catch_up(doc);
        // Every hidden stretch begins right under a shown header (nested folds are merged into it).
        if let Some(h) = self.stretch_at(line) {
            return Some(FoldRange::new(h.from - 1, h.to));
        }
        self.closed_header(line)?;
        let under = self.stretch_at(line + 1)?;
        Some(FoldRange::new(line, under.to))
    }

    /// Closes `range`, replacing a closed fold with the same header; a range of one line is no fold.
    pub fn close(&mut self, doc: &mut Document, range: FoldRange) {
        self.catch_up(doc);
        if range.end <= range.start {
            return;
        }
        self.list.retain(|r| r.start != range.start);
        let at = self.list.partition_point(|r| r.start < range.start);
        self.list.insert(at, range);
        self.touched();
    }

    /// Opens the fold whose header is `line`; whether there was one.
    pub fn open(&mut self, doc: &mut Document, line: usize) -> bool {
        self.catch_up(doc);
        let before = self.list.len();
        self.list.retain(|r| r.start != line);
        let opened = self.list.len() != before;
        if opened {
            self.touched();
        }
        opened
    }

    /// Closes every range in `ranges` (fold all), keeping the folds already closed.
    pub fn close_all(&mut self, doc: &mut Document, ranges: &[FoldRange]) {
        self.catch_up(doc);
        for r in ranges.iter().filter(|r| r.end > r.start) {
            match self.list.binary_search_by_key(&r.start, |c| c.start) {
                Ok(at) => self.list[at] = *r,
                Err(at) => self.list.insert(at, *r),
            }
        }
        self.touched();
    }

    /// Opens every fold.
    pub fn open_all(&mut self, doc: &mut Document) {
        self.catch_up(doc);
        if !self.list.is_empty() {
            self.list.clear();
            self.touched();
        }
    }

    /// Opens every fold that hides `line` (not one whose header it is); whether anything opened.
    pub fn reveal(&mut self, doc: &mut Document, line: usize) -> bool {
        self.catch_up(doc);
        let before = self.list.len();
        self.list.retain(|r| !(r.start < line && line <= r.end));
        let opened = self.list.len() != before;
        if opened {
            self.touched();
        }
        opened
    }

    /// The hidden lines as disjoint stretches, in order (touching ones merged).
    pub fn hidden(&mut self, doc: &mut Document) -> &[HiddenLines] {
        self.catch_up(doc);
        &self.hidden
    }

    /// The hidden stretch `line` is in, or `None` if it is shown.
    pub fn hidden_at(&mut self, doc: &mut Document, line: usize) -> Option<HiddenLines> {
        self.catch_up(doc);
        self.stretch_at(line)
    }

    /// How many lines between `a` and `b` (either order, both shown) are folded away — what a relative line
    /// number leaves out.
    pub fn hidden_between(&mut self, doc: &mut Document, a: usize, b: usize) -> usize {
        self.catch_up(doc);
        hidden_between(&self.hidden, a, b)
    }

    /// The nearest shown line at `line` or past it in `dir`: a hidden line going up is its fold's header; going down
    /// the line after the fold — `None` when the fold reaches the end of the text.
    pub fn visible_line(&mut self, doc: &mut Document, line: usize, dir: Dir) -> Option<usize> {
        self.catch_up(doc);
        visible_line(&self.hidden, line, dir, doc.rope().line_count())
    }

    /// The closed folds as `(start, end)` pairs, to keep across restarts.
    pub fn serialize(&mut self, doc: &mut Document) -> Vec<(usize, usize)> {
        self.catch_up(doc);
        self.list.iter().map(|r| (r.start, r.end)).collect()
    }

    /// Closed folds from [`FoldState::serialize`] in place of the current ones, dropping any that no longer fit the
    /// text and a second one with the same header.
    pub fn restore(&mut self, doc: &mut Document, saved: &[(usize, usize)]) {
        self.catch_up(doc);
        let line_count = doc.rope().line_count();
        self.list.clear();
        for &(start, end) in saved {
            if start < end && end < line_count && !self.list.iter().any(|r| r.start == start) {
                self.list.push(FoldRange::new(start, end));
            }
        }
        self.list.sort();
        self.touched();
    }

    /// Grows with every change of the closed folds, shifts included (the layout's cue to lay out again).
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// Reads the changes since the last call.
    pub(crate) fn catch_up(&mut self, doc: &mut Document) {
        let Some(follower) = &self.follower else {
            return;
        };
        for change in doc.changes_since(follower) {
            self.follow(&change);
        }
    }

    fn closed_header(&self, line: usize) -> Option<FoldRange> {
        self.list
            .binary_search_by_key(&line, |r| r.start)
            .ok()
            .map(|at| self.list[at])
    }

    fn stretch_at(&self, line: usize) -> Option<HiddenLines> {
        stretch_at(&self.hidden, line)
    }

    /// Moves, stretches or opens folds after one replacement of the text.
    fn follow(&mut self, change: &TextChange) {
        let delta = change.new_end.line.cast_signed() - change.old_end.line.cast_signed();
        let first = change.start.line;
        let last = change.old_end.line;
        // Whole lines put in or taken out right above a header (`O`, `dd` on the line before).
        let whole_lines = change.old_end.col == 0 && change.new_end.col == 0;
        let shift = |n: usize| n.saturating_add_signed(delta);
        let mut opened = false;
        let mut next = Vec::with_capacity(self.list.len());
        for r in &self.list {
            let on_header = first == r.start && last == r.start && delta == 0;
            let inside = first > r.start && last <= r.end && shift(r.end) > r.start;
            if first > r.end || on_header {
                next.push(*r);
            } else if last < r.start || (last == r.start && whole_lines) {
                next.push(FoldRange::new(shift(r.start), shift(r.end)));
            } else if inside {
                next.push(FoldRange::new(r.start, shift(r.end)));
            } else {
                opened = true;
            }
        }
        // Shifting keeps the order; a header shifted onto another's line keeps the first.
        next.dedup_by_key(|r| r.start);
        if next != self.list {
            self.list = next;
            self.hidden = stretches(&self.list);
            self.generation += 1;
        }
        if opened {
            self.version += 1;
        }
    }

    fn touched(&mut self) {
        self.hidden = stretches(&self.list);
        self.version += 1;
        self.generation += 1;
    }
}

/// What `list` (sorted by start) hides, as disjoint stretches in order; touching ones merged.
fn stretches(list: &[FoldRange]) -> Vec<HiddenLines> {
    let mut out: Vec<HiddenLines> = Vec::new();
    for r in list {
        match out.last_mut() {
            Some(prev) if r.start <= prev.to => prev.to = prev.to.max(r.end),
            _ => out.push(HiddenLines {
                from: r.start + 1,
                to: r.end,
            }),
        }
    }
    out
}

/// The stretch of `hidden` that `line` is in.
pub(crate) fn stretch_at(hidden: &[HiddenLines], line: usize) -> Option<HiddenLines> {
    let at = hidden.partition_point(|s| s.to < line);
    hidden.get(at).filter(|s| s.from <= line).copied()
}

/// How many lines between `a` and `b` (either order) `hidden` leaves out.
pub(crate) fn hidden_between(hidden: &[HiddenLines], a: usize, b: usize) -> usize {
    let (lo, hi) = (a.min(b), a.max(b));
    hidden
        .iter()
        .take_while(|s| s.from <= hi)
        .map(|s| {
            s.to.min(hi)
                .saturating_add(1)
                .saturating_sub(s.from.max(lo))
        })
        .sum()
}

/// The nearest shown line at `line` or past it in `dir`, in a text of `line_count` lines.
pub(crate) fn visible_line(
    hidden: &[HiddenLines],
    line: usize,
    dir: Dir,
    line_count: usize,
) -> Option<usize> {
    let Some(s) = stretch_at(hidden, line) else {
        return Some(line);
    };
    match dir {
        Dir::Up => Some(s.from - 1),
        Dir::Down => Some(s.to.saturating_add(1)).filter(|after| *after < line_count),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Change, EditKind, Millis};
    use crate::position::{Pos, Range};
    use crate::testing::FOUR;

    fn r(start: usize, end: usize) -> FoldRange {
        FoldRange::new(start, end)
    }

    fn h(from: usize, to: usize) -> HiddenLines {
        HiddenLines { from, to }
    }

    /// `n` numbered lines.
    fn lines(n: usize) -> Document {
        let text: Vec<String> = (0..n).map(|i| format!("line {i}")).collect();
        Document::new(&text.join("\n"), FOUR)
    }

    fn edit(doc: &mut Document, from: (usize, usize), to: (usize, usize), text: &str) {
        let range = Range::new(Pos::new(from.0, from.1), Pos::new(to.0, to.1));
        doc.edit(
            &[Change {
                range,
                text: text.into(),
            }],
            doc.selection(),
            EditKind::Other,
            Millis(0),
        )
        .unwrap();
    }

    #[test]
    fn hides_the_lines_under_each_closed_fold_nested_ones_merged_into_their_outer() {
        let mut d = lines(10);
        let mut f = FoldState::fixed();
        f.close(&mut d, r(1, 3));
        f.close(&mut d, r(2, 3));
        f.close(&mut d, r(6, 8));
        assert_eq!(f.hidden(&mut d), [h(2, 3), h(7, 8)]);
        assert_eq!(f.hidden_at(&mut d, 3), Some(h(2, 3)));
        assert_eq!(f.hidden_at(&mut d, 4), None);
    }

    #[test]
    fn names_the_outermost_closed_fold_a_line_belongs_to() {
        let mut d = lines(10);
        let mut f = FoldState::fixed();
        f.close(&mut d, r(1, 5));
        f.close(&mut d, r(2, 3));
        assert_eq!(f.closed_around(&mut d, 3), Some(r(1, 5)));
        assert_eq!(f.closed_around(&mut d, 1), Some(r(1, 5)));
        assert_eq!(f.closed_around(&mut d, 6), None);
        // Opening the outer one shows the inner still closed.
        f.open(&mut d, 1);
        assert_eq!(f.closed_around(&mut d, 3), Some(r(2, 3)));
    }

    #[test]
    fn finds_the_nearest_shown_line_either_way() {
        let mut d = lines(10);
        let mut f = FoldState::fixed();
        f.close(&mut d, r(2, 4));
        assert_eq!(f.visible_line(&mut d, 3, Dir::Up), Some(2));
        assert_eq!(f.visible_line(&mut d, 3, Dir::Down), Some(5));
        assert_eq!(f.visible_line(&mut lines(5), 3, Dir::Down), None);
        assert_eq!(f.visible_line(&mut d, 7, Dir::Down), Some(7));
    }

    #[test]
    fn counts_the_folded_lines_between_two_lines() {
        let mut d = lines(11);
        let mut f = FoldState::fixed();
        f.close(&mut d, r(2, 4));
        f.close(&mut d, r(6, 9));
        assert_eq!(f.hidden_between(&mut d, 0, 5), 2);
        assert_eq!(f.hidden_between(&mut d, 10, 1), 5);
    }

    #[test]
    fn reveal_opens_every_fold_that_hides_a_line_not_one_whose_header_it_is() {
        let mut d = lines(10);
        let mut f = FoldState::fixed();
        f.close(&mut d, r(1, 5));
        f.close(&mut d, r(2, 3));
        assert!(!f.reveal(&mut d, 1));
        assert!(f.reveal(&mut d, 3));
        assert_eq!(f.closed(&mut d), []);
    }

    #[test]
    fn serializes_and_restores_only_what_fits_the_text() {
        let mut d = lines(10);
        let mut f = FoldState::fixed();
        f.close(&mut d, r(1, 3));
        let saved = f.serialize(&mut d);
        assert_eq!(saved, [(1, 3)]);
        let mut back = FoldState::fixed();
        // TS also dropped `["x", 1]`, `[-1, 2]`, `[1.5, 3]` and pairs of three: Rust's types cannot hold them.
        back.restore(&mut d, &[(1, 3), (4, 20), (5, 5), (1, 2)]);
        assert_eq!(back.closed(&mut d), [r(1, 3)]);
        back.restore(&mut d, &[(3, 5), (2, 4)]);
        assert_eq!(back.closed(&mut d), [r(2, 4), r(3, 5)]);
    }

    fn folded() -> (Document, FoldState) {
        let mut d = lines(10);
        let mut f = FoldState::following(&mut d);
        f.close(&mut d, r(3, 6));
        (d, f)
    }

    #[test]
    fn moves_with_lines_added_or_taken_away_above_it() {
        let (mut d, mut f) = folded();
        edit(&mut d, (0, 0), (0, 0), "new\n");
        assert_eq!(f.closed(&mut d), [r(4, 7)]);
        // Right above the header: a whole line out (the line before, with its break).
        edit(&mut d, (3, 0), (4, 0), "");
        assert_eq!(f.closed(&mut d), [r(3, 6)]);
    }

    #[test]
    fn stays_through_typing_on_its_header_line_and_edits_below_it() {
        let (mut d, mut f) = folded();
        edit(&mut d, (3, 2), (3, 2), "xx");
        edit(&mut d, (8, 0), (9, 0), "");
        assert_eq!(f.closed(&mut d), [r(3, 6)]);
    }

    #[test]
    fn stretches_and_shrinks_with_edits_among_its_hidden_lines() {
        let (mut d, mut f) = folded();
        edit(&mut d, (5, 0), (5, 0), "a\nb\n");
        assert_eq!(f.closed(&mut d), [r(3, 8)]);
        edit(&mut d, (4, 0), (7, 0), "");
        assert_eq!(f.closed(&mut d), [r(3, 5)]);
    }

    #[test]
    fn opens_when_an_edit_reaches_across_its_header_or_its_last_line() {
        let (mut d, mut f) = folded();
        edit(&mut d, (3, 6), (3, 6), "\n");
        assert_eq!(f.closed(&mut d), []);
        f.close(&mut d, r(3, 6));
        edit(&mut d, (6, 2), (7, 2), "");
        assert_eq!(f.closed(&mut d), []);
    }

    #[test]
    fn goes_with_the_lines_when_they_are_deleted_whole() {
        let (mut d, mut f) = folded();
        edit(&mut d, (3, 0), (7, 0), "");
        assert_eq!(f.closed(&mut d), []);
    }

    #[test]
    fn ignores_a_fold_of_one_line_and_bumps_its_version_only_when_what_is_folded_changes() {
        let mut d = lines(10);
        let mut f = FoldState::fixed();
        let v0 = f.version(&mut d);
        f.close(&mut d, r(2, 2));
        assert_eq!(f.closed(&mut d), []);
        assert_eq!(f.version(&mut d), v0);
        f.open_all(&mut d);
        assert_eq!(f.version(&mut d), v0);
        assert!(!f.open(&mut d, 4));
        assert_eq!(f.version(&mut d), v0);
        f.close(&mut d, r(2, 4));
        assert_eq!(f.version(&mut d), v0 + 1);
    }

    #[test]
    fn replaces_a_closed_fold_with_the_same_header_on_close() {
        let mut d = lines(10);
        let mut f = FoldState::fixed();
        f.close(&mut d, r(2, 4));
        f.close(&mut d, r(2, 7));
        assert_eq!(f.closed(&mut d), [r(2, 7)]);
    }

    #[test]
    fn close_all_keeps_folds_already_closed_adds_new_ones_in_order_and_skips_one_line_ranges() {
        let mut d = lines(10);
        let mut f = FoldState::fixed();
        f.close(&mut d, r(5, 6));
        f.close_all(&mut d, &[r(8, 9), r(1, 3), r(4, 4)]);
        assert_eq!(f.closed(&mut d), [r(1, 3), r(5, 6), r(8, 9)]);
    }

    #[test]
    fn keeps_two_folds_side_by_side_apart_the_second_header_stays_shown() {
        let mut d = lines(10);
        let mut f = FoldState::fixed();
        f.close(&mut d, r(1, 3));
        f.close(&mut d, r(4, 6));
        assert_eq!(f.hidden(&mut d), [h(2, 3), h(5, 6)]);
        assert_eq!(f.hidden_at(&mut d, 4), None);
        assert_eq!(f.closed_around(&mut d, 3), Some(r(1, 3)));
        assert_eq!(f.closed_around(&mut d, 4), Some(r(4, 6)));
        assert_eq!(f.hidden_between(&mut d, 0, 7), 4);
    }

    #[test]
    fn an_inner_fold_that_reaches_past_its_outer_one_widens_what_the_outer_hides() {
        let mut d = lines(10);
        let mut f = FoldState::fixed();
        f.close(&mut d, r(1, 4));
        f.close(&mut d, r(3, 8));
        assert_eq!(f.hidden(&mut d), [h(2, 8)]);
        assert_eq!(f.closed_around(&mut d, 7), Some(r(1, 8)));
    }

    #[test]
    fn reveal_of_a_line_in_the_outer_fold_only_keeps_an_inner_fold_that_does_not_hide_it() {
        let mut d = lines(10);
        let mut f = FoldState::fixed();
        f.close(&mut d, r(1, 8));
        f.close(&mut d, r(3, 5));
        assert!(f.reveal(&mut d, 7));
        assert_eq!(f.closed(&mut d), [r(3, 5)]);
        assert_eq!(f.hidden_at(&mut d, 4), Some(h(4, 5)));
        assert_eq!(f.hidden_at(&mut d, 7), None);
        // A line nested in both opens both.
        f.close(&mut d, r(1, 8));
        assert!(f.reveal(&mut d, 4));
        assert_eq!(f.closed(&mut d), []);
    }

    #[test]
    fn finds_shown_lines_at_the_edges_of_the_text() {
        let mut d = lines(10);
        let mut f = FoldState::fixed();
        f.close(&mut d, r(0, 9));
        // The header on line 0 is shown; everything under it, to the last line, is not.
        assert_eq!(f.visible_line(&mut d, 0, Dir::Down), Some(0));
        assert_eq!(f.visible_line(&mut d, 0, Dir::Up), Some(0));
        assert_eq!(f.visible_line(&mut d, 9, Dir::Up), Some(0));
        assert_eq!(f.visible_line(&mut d, 9, Dir::Down), None);
        assert_eq!(f.visible_line(&mut d, 1, Dir::Down), None);
        // One line more, and going down lands on it.
        assert_eq!(f.visible_line(&mut lines(11), 1, Dir::Down), Some(10));
    }

    #[test]
    fn closed_around_is_none_on_a_header_whose_fold_is_open_and_on_lines_outside_any_fold() {
        let mut d = lines(10);
        let mut f = FoldState::fixed();
        f.close(&mut d, r(2, 4));
        f.open(&mut d, 2);
        assert_eq!(f.closed_around(&mut d, 2), None);
        assert_eq!(f.closed_around(&mut d, 3), None);
    }

    #[test]
    fn stops_following_the_text_and_gives_its_bookmark_back() {
        let (mut d, mut f) = folded();
        edit(&mut d, (0, 0), (0, 0), "new\n");
        f.stop_following(&mut d);
        // What happened before is still read, what happens after is not.
        assert_eq!(f.closed(&mut d), [r(4, 7)]);
        edit(&mut d, (0, 0), (0, 0), "new\n");
        assert_eq!(f.closed(&mut d), [r(4, 7)]);
    }

    #[test]
    fn moves_back_when_the_edit_that_moved_it_is_undone_and_again_on_redo() {
        let (mut d, mut f) = folded();
        edit(&mut d, (1, 0), (1, 0), "x\ny\n");
        assert_eq!(f.closed(&mut d), [r(5, 8)]);
        d.undo().unwrap();
        assert_eq!(f.closed(&mut d), [r(3, 6)]);
        d.redo().unwrap();
        assert_eq!(f.closed(&mut d), [r(5, 8)]);
    }

    #[test]
    fn shrinks_back_when_a_stretch_among_its_hidden_lines_is_undone() {
        let (mut d, mut f) = folded();
        edit(&mut d, (5, 0), (5, 0), "a\nb\n");
        assert_eq!(f.closed(&mut d), [r(3, 8)]);
        d.undo().unwrap();
        assert_eq!(f.closed(&mut d), [r(3, 6)]);
    }

    #[test]
    fn moves_down_with_whole_lines_put_in_at_its_headers_first_column() {
        let (mut d, mut f) = folded();
        edit(&mut d, (3, 0), (3, 0), "above\n");
        assert_eq!(f.closed(&mut d), [r(4, 7)]);
        assert_eq!(d.rope().line(4).unwrap(), "line 3");
    }

    #[test]
    fn opens_when_its_header_line_is_deleted_whole() {
        let (mut d, mut f) = folded();
        let before = f.version(&mut d);
        edit(&mut d, (3, 0), (4, 0), "");
        assert_eq!(f.closed(&mut d), []);
        assert_eq!(f.version(&mut d), before + 1);
    }

    #[test]
    fn does_not_bump_its_version_when_the_text_only_shifts_it() {
        let (mut d, mut f) = folded();
        let before = f.version(&mut d);
        let generation = f.generation();
        edit(&mut d, (0, 0), (0, 0), "new\n");
        assert_eq!(f.version(&mut d), before);
        // The layout still lays out again.
        assert_eq!(f.generation(), generation + 1);
    }

    #[test]
    fn stays_through_an_edit_within_its_last_hidden_line() {
        let (mut d, mut f) = folded();
        edit(&mut d, (6, 0), (6, 4), "LINE");
        assert_eq!(f.closed(&mut d), [r(3, 6)]);
    }

    #[test]
    fn opens_when_its_hidden_lines_are_all_taken_away() {
        let (mut d, mut f) = folded();
        edit(&mut d, (4, 0), (7, 0), "");
        assert_eq!(f.closed(&mut d), []);
    }

    #[test]
    fn stretches_nested_folds_together_and_moves_a_later_one() {
        let mut d = lines(10);
        let mut f = FoldState::following(&mut d);
        f.close(&mut d, r(1, 6));
        f.close(&mut d, r(2, 4));
        f.close(&mut d, r(7, 9));
        edit(&mut d, (3, 0), (3, 0), "x\n");
        assert_eq!(f.closed(&mut d), [r(1, 7), r(2, 5), r(8, 10)]);
    }

    #[test]
    fn keeps_the_outer_fold_when_an_edit_opens_only_the_inner_one() {
        let mut d = lines(10);
        let mut f = FoldState::following(&mut d);
        f.close(&mut d, r(1, 6));
        f.close(&mut d, r(2, 4));
        // Joins the inner fold's last line with the line after it: across its end, inside the outer.
        edit(&mut d, (4, 6), (5, 0), "");
        assert_eq!(f.closed(&mut d), [r(1, 5)]);
    }

    #[test]
    fn two_views_of_one_document_fold_apart() {
        let mut d = lines(10);
        let mut a = FoldState::following(&mut d);
        let mut b = FoldState::following(&mut d);
        a.close(&mut d, r(3, 6));
        edit(&mut d, (0, 0), (0, 0), "new\n");
        assert_eq!(a.closed(&mut d), [r(4, 7)]);
        assert_eq!(b.closed(&mut d), []);
        a.stop_following(&mut d);
        b.stop_following(&mut d);
    }

    /// Lines, folds as `(start, length)`, an edit's start `(line, column)` and span `(lines, columns)`, its text.
    type Case = (
        Vec<String>,
        Vec<(usize, usize)>,
        (usize, usize),
        (usize, usize),
        String,
    );

    /// A text of lines, folds closed where they fit, and one edit from a start over a span (both clamped into the
    /// text) replaced by a text.
    fn case() -> impl Strategy<Value = Case> {
        (
            proptest::collection::vec("[ab ]{0,6}", 3..14),
            proptest::collection::vec((0usize..14, 1usize..6), 0..4),
            (0usize..14, 0usize..8),
            (0usize..4, 0usize..8),
            "[ab\n]{0,4}",
        )
    }

    use proptest::prelude::*;

    proptest! {
        #[test]
        fn folds_follow_an_edit_so_that_undo_and_redo_bring_them_back(
            (lines, folds, from, span, text) in case(),
        ) {
            let mut d = Document::new(&lines.join("\n"), FOUR);
            let mut f = FoldState::following(&mut d);
            // A last empty line is the final line break, not a line of the document.
            let lines: Vec<String> = d.rope().lines(0, usize::MAX).into_iter().map(str::to_owned).collect();
            let count = lines.len();
            for (start, length) in folds {
                if start + length < count {
                    f.close(&mut d, r(start, start + length));
                }
            }
            let before = f.closed(&mut d).to_vec();
            let version = f.version(&mut d);
            let line_len = |l: usize| lines[l].len();
            let start = Pos::new(from.0.min(count - 1), 0);
            let start = Pos::new(start.line, from.1.min(line_len(start.line)));
            let end_line = (start.line + span.0).min(count - 1);
            let end_col = if end_line == start.line {
                (start.col + span.1).min(line_len(end_line))
            } else {
                span.1.min(line_len(end_line))
            };
            let range = Range::new(start, Pos::new(end_line, end_col));
            d.edit(&[Change { range, text }], d.selection(), EditKind::Other, Millis(0)).unwrap();
            let after = f.closed(&mut d).to_vec();
            let line_count = d.rope().line_count();
            for (i, fold) in after.iter().enumerate() {
                prop_assert!(fold.start < fold.end && fold.end < line_count, "{fold:?} in {line_count} lines");
                prop_assert!(i == 0 || after[i - 1].start < fold.start, "not sorted: {after:?}");
            }
            if f.version(&mut d) == version && d.can_undo() {
                // Nothing opened: the folds only moved, and moving back is the same rule run the other way.
                d.undo().unwrap();
                prop_assert_eq!(f.closed(&mut d), &before[..]);
                d.redo().unwrap();
                prop_assert_eq!(f.closed(&mut d), &after[..]);
            }
            f.stop_following(&mut d);
        }
    }
}
