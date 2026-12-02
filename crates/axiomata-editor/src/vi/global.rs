//! `:g` and `:v` (Axiomata-OS `editor/vi/global.ts`): which lines a pattern marks, and keeping track of them while the
//! command run on each one moves the lines below it — Vim marks the lines first and then visits them, so a `:g/x/d`
//! that deletes one line does not skip the next.

use crate::document::TextChange;
use crate::rope::Rope;
use crate::search::{Pattern, SearchError, all_matches, line_matches};

use super::ex::LineRange;
use super::scan::line;

/// The lines of `range` on which `pattern` matches (starts a match) — or, with `invert`, on which it does not.
///
/// # Errors
/// [`SearchError::TooExpensive`] when the engine gave up.
pub fn marked_lines(
    rope: &Rope,
    pattern: &Pattern,
    range: LineRange,
    invert: bool,
) -> Result<Vec<usize>, SearchError> {
    let mut hit = vec![false; range.last + 1 - range.first];
    if pattern.spans_lines() {
        // A match across lines marks the line it starts on.
        for span in all_matches(rope.text(), pattern, usize::MAX)?.spans {
            let l = rope.pos_at(span.start).line;
            if (range.first..=range.last).contains(&l) {
                hit[l - range.first] = true;
            }
        }
    } else {
        for l in range.first..=range.last {
            hit[l - range.first] = !line_matches(line(rope, l), pattern, 1)?.is_empty();
        }
    }
    Ok((range.first..=range.last)
        .filter(|l| hit[l - range.first] != invert)
        .collect())
}

/// Line numbers that follow the text's changes: a change above moves them, a change that removes their line drops
/// them (`None`).
///
/// The lines stay in order, so a change finds the anchors it touches by binary search and moves all those below it at
/// once — a running sum over a Fenwick tree — instead of one by one: `:g/x/d` over half of 100 000 lines would be
/// quadratic otherwise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineAnchors {
    /// Each anchor's line before any change.
    base: Vec<i64>,
    /// Whether its line is still there.
    alive: Vec<bool>,
    /// Fenwick tree of the shifts: an anchor's line is `base` plus the sum of the shifts up to it.
    tree: Vec<i64>,
}

impl LineAnchors {
    /// Anchors on `lines`, which are in order.
    #[must_use]
    pub fn new(lines: &[usize]) -> Self {
        Self {
            base: lines
                .iter()
                .map(|&l| i64::try_from(l).unwrap_or(i64::MAX))
                .collect(),
            alive: vec![true; lines.len()],
            tree: vec![0; lines.len() + 1],
        }
    }

    /// The shift of anchor `i`: the sum of the tree up to it.
    fn shift(&self, i: usize) -> i64 {
        let mut sum = 0;
        let mut k = i + 1;
        while k > 0 {
            sum += self.tree[k];
            k &= k - 1;
        }
        sum
    }

    /// Adds `delta` to the shift of every anchor from `i` on.
    fn add_from(&mut self, i: usize, delta: i64) {
        let mut k = i + 1;
        while k < self.tree.len() {
            self.tree[k] += delta;
            k += k.isolate_lowest_one();
        }
    }

    /// Anchor `i`'s line, dead or alive.
    fn line_of(&self, i: usize) -> i64 {
        self.base[i] + self.shift(i)
    }

    /// Moves anchor `i` alone to `line`.
    fn set(&mut self, i: usize, line: i64) {
        let delta = line - self.line_of(i);
        self.add_from(i, delta);
        if i + 1 < self.base.len() {
            self.add_from(i + 1, -delta);
        }
    }

    /// The first anchor whose line is at least `line`.
    fn first_at_or_after(&self, line: i64) -> usize {
        let (mut lo, mut hi) = (0, self.base.len());
        while lo < hi {
            let mid = usize::midpoint(lo, hi);
            if self.line_of(mid) < line {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }

    /// Where anchor `i` is now, `None` if its line is gone.
    #[must_use]
    pub fn at(&self, i: usize) -> Option<usize> {
        if !*self.alive.get(i)? {
            return None;
        }
        usize::try_from(self.line_of(i)).ok()
    }

    /// How many anchors there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.base.len()
    }

    /// Whether there are none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.base.is_empty()
    }

    /// Moves every anchor for one replacement of `[start, old_end)` by text that ends at `new_end`:
    ///
    /// * a line above it stays, a line below it moves by the lines gained or lost;
    /// * a line strictly inside it is gone;
    /// * the line it ends on survives (joined onto `new_end`'s line) only if none of it was taken — the replacement
    ///   ends at its very start;
    /// * the line it starts on survives, unless the replacement took all of it from column 0 through its line break
    ///   and put nothing back (`:d`).
    pub fn change(&mut self, c: &TextChange) {
        let line = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
        let (start, old_end, new_end) = (
            line(c.start.line),
            line(c.old_end.line),
            line(c.new_end.line),
        );
        let first = self.first_at_or_after(start);
        let past = self.first_at_or_after(old_end + 1);
        let spans = old_end > start;
        let emptied = spans && c.start.col == 0 && new_end == start && c.new_end.col == 0;
        // The anchors on the changed lines, one by one; a gone one keeps a place in order, on the change's start.
        for i in first..past {
            let l = self.line_of(i);
            let (keep, to) = if l == start {
                (!(emptied && l != old_end), start)
            } else if l == old_end {
                (c.old_end.col == 0, new_end)
            } else {
                (false, start)
            };
            self.alive[i] &= keep;
            self.set(i, if keep { to } else { start });
        }
        // Everything below moves by the lines gained or lost, all at once.
        if past < self.base.len() && new_end != old_end {
            self.add_from(past, new_end - old_end);
        }
    }
}
