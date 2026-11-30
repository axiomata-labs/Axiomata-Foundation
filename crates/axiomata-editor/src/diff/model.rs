//! One file's diff as rows to draw (Axiomata-OS `editor/diff/model.ts`; `docs/plans/git-layer.md` H1, H2, H4, H11):
//! the hunks, the unchanged stretches between them folded away, and each stretch unfoldable in steps when the whole
//! text of a side is known.
//!
//! * **The hunks decide what changed** — git's, or [`super::hunks_from_texts`]' — never a second diff over the full
//!   texts: the view must agree with `+n −m`, and a hunk shown is exactly the hunk a discard takes back (H6).
//! * **The full texts only fill the gaps** between hunks (unchanged, so either side will do) and tell how long the
//!   file is after the last hunk.
//! * **Two layouts from one model**: unified (one column, removed above added) and split (base left, change right,
//!   blank rows where a side has nothing).
//! * **Rows copy no text** (D5): a row says where its text is — a hunk's line, or a line of a side's [`Rope`] — and
//!   [`DiffModel::text`] reads it there.
//!
//! Row line numbers are zero-based indices into their side.

use std::ops::Range;
use std::sync::OnceLock;

use super::hunks::{Hunk, HunkRange, LineKind, parse_hunk_header};
use super::words::word_changes;
use crate::layout::{FoldAction, Note};
use crate::rope::Rope;

/// What a diff is made from.
#[derive(Debug, Clone, Default)]
pub struct DiffSource {
    /// The hunks, in order.
    pub hunks: Vec<Hunk>,
    /// The whole base side, when known (H2); `None` for a file the base lacks, or when only the hunks are known.
    pub old: Option<Rope>,
    /// The whole changed side, when known; `None` for a deleted file, or when only the hunks are known.
    pub new: Option<Rope>,
    /// The diff was cut off: nothing is claimed about the file after the last hunk.
    pub truncated: bool,
}

/// The sides of a text as the diff counts lines: split on line breaks, without the empty line after a final one.
#[must_use]
pub fn side_rope(text: &str) -> Rope {
    let body = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .or_else(|| text.strip_suffix('\r'))
        .unwrap_or(text);
    Rope::new(body)
}

impl DiffSource {
    /// The diff between two whole texts (H7, the file app's "Compare": the file on disk against the editor's text),
    /// with git's three lines of context. Every line of each rope counts — make them with [`side_rope`], or a text
    /// ending in a line break counts an empty line after it.
    #[must_use]
    pub fn compare(old: &Rope, new: &Rope) -> Self {
        let a = old.lines(0, old.line_count() - 1);
        let b = new.lines(0, new.line_count() - 1);
        Self {
            hunks: super::hunks_from_texts(&a, &b, super::DEFAULT_CONTEXT),
            old: Some(old.clone()),
            new: Some(new.clone()),
            truncated: false,
        }
    }
}

/// How a line row changes the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RowKind {
    /// Unchanged.
    Context,
    /// Added.
    Add,
    /// Removed.
    Remove,
}

/// Where a row's text is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextAt {
    /// Line `line` of hunk `hunk` (both indices into [`DiffSource::hunks`]).
    Hunk {
        /// The hunk.
        hunk: usize,
        /// The line in it.
        line: usize,
    },
    /// A line of the base side.
    Old(usize),
    /// A line of the changed side.
    New(usize),
}

/// A line of the file, changed or not.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LineRow {
    /// How it changes the file.
    pub kind: RowKind,
    /// Its index on the base side; `None` for an added line.
    pub old_line: Option<usize>,
    /// Its index on the changed side; `None` for a removed line.
    pub new_line: Option<usize>,
    /// Where its text is.
    pub text: TextAt,
    /// The changed words (H4), byte ranges in its text; empty when the line is not marked word by word.
    pub words: Vec<Range<usize>>,
    /// The hunk it belongs to; `None` for context unfolded from a gap.
    pub hunk: Option<usize>,
}

/// Unchanged lines folded away.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FoldRow {
    /// The gap, counted from the top.
    pub gap: usize,
    /// How many lines it hides.
    pub hidden: usize,
    /// The enclosing function or heading git names in the next hunk's header.
    pub label: String,
    /// What unfolding can do here; empty when the text of the gap is not known.
    pub actions: Vec<FoldAction>,
}

/// One row of the unified layout.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum UnifiedRow {
    /// A line.
    Line(LineRow),
    /// Folded lines.
    Fold(FoldRow),
    /// A remark between lines.
    Note(Note),
}

/// One row of the split layout, as indices into [`DiffModel::unified`] — the same rows, paired, nothing copied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SplitRow {
    /// The base's line left, the change's right; `None` is a blank opposite a line the other side lacks.
    Pair {
        /// The unified row shown on the left.
        left: Option<usize>,
        /// The unified row shown on the right.
        right: Option<usize>,
    },
    /// A fold or a note, across both sides.
    Across(usize),
}

/// Lines unfolded per click (H11).
pub const UNFOLD_STEP: usize = 20;

/// Change blocks with more line pairs than this are not marked word by word.
const MAX_WORD_PAIRS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Position {
    Leading,
    Middle,
    Trailing,
}

#[derive(Debug, Clone)]
struct Gap {
    /// Index of the gap's first line on each side.
    old_first: usize,
    new_first: usize,
    count: usize,
    /// Lines shown from the top (below the hunk before) and the bottom (above the hunk after).
    top: usize,
    bottom: usize,
    label: String,
    position: Position,
}

impl Gap {
    fn hidden(&self) -> usize {
        self.count
            .saturating_sub(self.top)
            .saturating_sub(self.bottom)
    }
}

#[derive(Debug, Clone, Copy)]
enum Segment {
    Gap(usize),
    Hunk(usize),
}

/// A hunk's range from its header, or failing that from its own line numbers.
fn range_of(hunk: &Hunk) -> HunkRange {
    if let Some(parsed) = parse_hunk_header(&hunk.header) {
        return parsed;
    }
    let olds: Vec<usize> = hunk
        .lines
        .iter()
        .filter(|l| l.kind != LineKind::Add)
        .filter_map(|l| l.old_line)
        .collect();
    let news: Vec<usize> = hunk
        .lines
        .iter()
        .filter(|l| l.kind != LineKind::Remove)
        .filter_map(|l| l.new_line)
        .collect();
    HunkRange {
        old_start: olds.first().copied().unwrap_or(0),
        old_count: olds.len(),
        new_start: news.first().copied().unwrap_or(0),
        new_count: news.len(),
        context: String::new(),
    }
}

/// The last one-based line a side's range covers (the line before it, when empty).
fn range_end(start: usize, count: usize) -> usize {
    if count == 0 {
        start
    } else {
        start.saturating_add(count - 1)
    }
}

/// One file's diff, with what of its gaps is unfolded.
#[derive(Debug)]
pub struct DiffModel {
    source: DiffSource,
    gaps: Vec<Gap>,
    segments: Vec<Segment>,
    hunk_rows: Vec<Vec<UnifiedRow>>,
    whole_file: bool,
    revision: u64,
    unified: Vec<UnifiedRow>,
    split: OnceLock<Vec<SplitRow>>,
}

impl DiffModel {
    /// The model of `source`, every gap folded.
    #[must_use]
    pub fn new(source: DiffSource) -> Self {
        let mut gaps = Vec::new();
        let mut segments = Vec::new();
        let (mut old_end, mut new_end) = (0, 0);
        for (index, hunk) in source.hunks.iter().enumerate() {
            let r = range_of(hunk);
            let new_first = if r.new_count == 0 {
                r.new_start.saturating_add(1)
            } else {
                r.new_start
            };
            let old_first = if r.old_count == 0 {
                r.old_start.saturating_add(1)
            } else {
                r.old_start
            };
            // A header says where the hunk starts; where a side's text is known, the gap cannot run past it — a stale
            // or garbled header must not make "whole file" build billions of rows.
            let known = |rope: &Option<Rope>, end: usize| {
                rope.as_ref()
                    .map_or(usize::MAX, |r| r.line_count().saturating_sub(end))
            };
            let count = new_first
                .saturating_sub(1)
                .saturating_sub(new_end)
                .min(old_first.saturating_sub(1).saturating_sub(old_end))
                .min(known(&source.new, new_end))
                .min(known(&source.old, old_end));
            if count > 0 {
                let position = if index == 0 {
                    Position::Leading
                } else {
                    Position::Middle
                };
                segments.push(Segment::Gap(gaps.len()));
                gaps.push(Gap {
                    old_first: old_end,
                    new_first: new_end,
                    count,
                    top: 0,
                    bottom: 0,
                    label: r.context,
                    position,
                });
            }
            segments.push(Segment::Hunk(index));
            old_end = range_end(r.old_start, r.old_count);
            new_end = range_end(r.new_start, r.new_count);
        }
        let trailing = match (&source.new, &source.old) {
            (Some(new), _) => new.line_count().saturating_sub(new_end),
            (None, Some(old)) => old.line_count().saturating_sub(old_end),
            (None, None) => 0,
        };
        if !source.truncated && trailing > 0 && !source.hunks.is_empty() {
            segments.push(Segment::Gap(gaps.len()));
            gaps.push(Gap {
                old_first: old_end,
                new_first: new_end,
                count: trailing,
                top: 0,
                bottom: 0,
                label: String::new(),
                position: Position::Trailing,
            });
        }
        let hunk_rows = (0..source.hunks.len())
            .map(|i| hunk_rows(&source, i))
            .collect();
        let mut model = Self {
            source,
            gaps,
            segments,
            hunk_rows,
            whole_file: false,
            revision: 0,
            unified: Vec::new(),
            split: OnceLock::new(),
        };
        model.rebuild();
        model
    }

    /// What the model was made from.
    #[must_use]
    pub fn source(&self) -> &DiffSource {
        &self.source
    }

    /// Grows with every change of the rows: what a view rebuilds its panes by.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Whether the text of the unchanged lines is known, so gaps can unfold.
    #[must_use]
    pub fn can_unfold(&self) -> bool {
        self.source.new.is_some() || self.source.old.is_some()
    }

    /// How many hunks the diff has.
    #[must_use]
    pub fn hunk_count(&self) -> usize {
        self.source.hunks.len()
    }

    /// The text of a row, without a line break; empty for a place the source does not have.
    #[must_use]
    pub fn text(&self, at: TextAt) -> &str {
        match at {
            TextAt::Hunk { hunk, line } => self
                .source
                .hunks
                .get(hunk)
                .and_then(|h| h.lines.get(line))
                .map_or("", |l| l.text.strip_suffix('\r').unwrap_or(&l.text)),
            TextAt::Old(line) => self
                .source
                .old
                .as_ref()
                .and_then(|r| r.line(line).ok())
                .unwrap_or(""),
            TextAt::New(line) => self
                .source
                .new
                .as_ref()
                .and_then(|r| r.line(line).ok())
                .unwrap_or(""),
        }
    }

    /// Unfolds part of gap `gap` (H11): `Down` below the hunk before, `Up` above the hunk after, or `All`. Whether
    /// anything changed.
    pub fn unfold(&mut self, gap: usize, action: FoldAction) -> bool {
        if !self.can_unfold() || self.whole_file {
            return false;
        }
        let Some(g) = self.gaps.get_mut(gap) else {
            return false;
        };
        let hidden = g.hidden();
        if hidden == 0 {
            return false;
        }
        match action {
            FoldAction::All => g.top = g.count - g.bottom.min(g.count),
            FoldAction::Down => g.top += UNFOLD_STEP.min(hidden),
            FoldAction::Up => g.bottom += UNFOLD_STEP.min(hidden),
        }
        self.rebuild();
        true
    }

    /// "Whole file" (H11): every gap unfolded, or all folded back. Whether anything changed.
    pub fn set_whole_file(&mut self, on: bool) -> bool {
        let whole = on && self.can_unfold();
        let folded_back = !on && self.gaps.iter().any(|g| g.top > 0 || g.bottom > 0);
        if whole == self.whole_file && !folded_back {
            return false;
        }
        self.whole_file = whole;
        if !on {
            for g in &mut self.gaps {
                g.top = 0;
                g.bottom = 0;
            }
        }
        self.rebuild();
        true
    }

    /// Whether every gap is shown.
    #[must_use]
    pub fn is_whole_file(&self) -> bool {
        self.whole_file
    }

    /// The rows of the unified layout (H1).
    #[must_use]
    pub fn unified(&self) -> &[UnifiedRow] {
        &self.unified
    }

    /// The rows of the split layout (H1, H12): the unified rows, paired side by side.
    #[must_use]
    pub fn split(&self) -> &[SplitRow] {
        self.split.get_or_init(|| split_rows(&self.unified))
    }

    /// Gap `gap`'s line `i` as its index on the base side and on the changed side, in that order.
    pub(crate) fn gap_line(&self, gap: usize, i: usize) -> Option<(usize, usize)> {
        let g = self.gaps.get(gap)?;
        (i < g.count).then(|| (g.old_first + i, g.new_first + i))
    }

    /// The gap whose unchanged lines include base line `old` and changed line `new`.
    pub(crate) fn gap_at(&self, old: usize, new: usize) -> Option<usize> {
        self.gaps.iter().position(|g| {
            let i = old.checked_sub(g.old_first);
            i.is_some_and(|i| i < g.count) && i == new.checked_sub(g.new_first)
        })
    }

    /// Gap `gap`'s hidden lines, as indices into the gap: `[top, count - bottom)`.
    pub(crate) fn hidden_of(&self, gap: usize) -> Option<Range<usize>> {
        let g = self.gaps.get(gap)?;
        let (top, bottom) = self.shown(g);
        Some(top..g.count - bottom)
    }

    /// How many lines of `g` are shown from its top and from its bottom.
    fn shown(&self, g: &Gap) -> (usize, usize) {
        let top = if self.whole_file {
            g.count
        } else {
            g.top.min(g.count)
        };
        let bottom = if self.whole_file {
            0
        } else {
            g.bottom.min(g.count - top)
        };
        (top, bottom)
    }

    fn rebuild(&mut self) {
        let mut rows = Vec::new();
        for seg in &self.segments {
            match *seg {
                Segment::Hunk(h) => rows.extend(self.hunk_rows[h].iter().cloned()),
                Segment::Gap(g) => self.gap_rows(g, &mut rows),
            }
        }
        if self.source.truncated {
            rows.push(UnifiedRow::Note(Note::CutOff));
        }
        self.unified = rows;
        self.split = OnceLock::new();
        self.revision += 1;
    }

    fn gap_rows(&self, index: usize, rows: &mut Vec<UnifiedRow>) {
        let g = &self.gaps[index];
        let (top, bottom) = self.shown(g);
        let hidden = g.count - top - bottom;
        rows.extend((0..top).map(|i| UnifiedRow::Line(self.gap_line_row(g, i))));
        if hidden > 0 {
            rows.push(UnifiedRow::Fold(FoldRow {
                gap: index,
                hidden,
                label: g.label.clone(),
                actions: self.fold_actions(g, hidden),
            }));
        }
        rows.extend((g.count - bottom..g.count).map(|i| UnifiedRow::Line(self.gap_line_row(g, i))));
    }

    fn fold_actions(&self, g: &Gap, hidden: usize) -> Vec<FoldAction> {
        use FoldAction::{All, Down, Up};
        if !self.can_unfold() {
            return Vec::new();
        }
        if hidden <= UNFOLD_STEP {
            return vec![All];
        }
        match g.position {
            Position::Leading => vec![Up, All],
            Position::Trailing => vec![Down, All],
            Position::Middle => vec![Down, Up, All],
        }
    }

    fn gap_line_row(&self, g: &Gap, i: usize) -> LineRow {
        let old_line = g.old_first + i;
        let new_line = g.new_first + i;
        let has =
            |rope: &Option<Rope>, line: usize| rope.as_ref().is_some_and(|r| line < r.line_count());
        let text = if has(&self.source.new, new_line) || !has(&self.source.old, old_line) {
            TextAt::New(new_line)
        } else {
            TextAt::Old(old_line)
        };
        LineRow {
            kind: RowKind::Context,
            old_line: Some(old_line),
            new_line: Some(new_line),
            text,
            words: Vec::new(),
            hunk: None,
        }
    }
}

/// Hunk `index`'s rows, with word marks on its change blocks and notes for missing newlines.
fn hunk_rows(source: &DiffSource, index: usize) -> Vec<UnifiedRow> {
    let hunk = &source.hunks[index];
    let mut rows: Vec<UnifiedRow> = hunk
        .lines
        .iter()
        .enumerate()
        .map(|(line, l)| {
            let kind = match l.kind {
                LineKind::NoNewline => return UnifiedRow::Note(Note::NoNewline),
                LineKind::Context => RowKind::Context,
                LineKind::Add => RowKind::Add,
                LineKind::Remove => RowKind::Remove,
            };
            UnifiedRow::Line(LineRow {
                kind,
                old_line: l.old_line.map(|n| n.saturating_sub(1)),
                new_line: l.new_line.map(|n| n.saturating_sub(1)),
                text: TextAt::Hunk { hunk: index, line },
                words: Vec::new(),
                hunk: Some(index),
            })
        })
        .collect();
    mark_words(hunk, &mut rows);
    rows
}

/// A run of change lines: its removed lines, then its added ones (as row indices), notes set aside.
struct ChangeBlock {
    removed: Vec<usize>,
    added: Vec<usize>,
    notes: Vec<usize>,
    /// The index just past the block — where the caller resumes.
    end: usize,
}

/// Collects one change block from `start`: its removed lines, then the added lines that replace them (a second run
/// of removed lines starts a new block), skipping over any notes in between. Shared by the split layout and the word
/// marks, which each pair the two sides of a block for a purpose of their own.
fn change_block(rows: &[UnifiedRow], start: usize) -> ChangeBlock {
    let mut block = ChangeBlock {
        removed: Vec::new(),
        added: Vec::new(),
        notes: Vec::new(),
        end: start,
    };
    for (j, row) in rows.iter().enumerate().skip(start) {
        block.end = j;
        match row {
            UnifiedRow::Note(_) => block.notes.push(j),
            UnifiedRow::Line(l) if l.kind == RowKind::Remove && block.added.is_empty() => {
                block.removed.push(j);
            }
            UnifiedRow::Line(l) if l.kind == RowKind::Add => block.added.push(j),
            _ => return block,
        }
        block.end = j + 1;
    }
    block
}

fn line_text<'a>(hunk: &'a Hunk, row: &UnifiedRow) -> &'a str {
    match row {
        UnifiedRow::Line(LineRow {
            text: TextAt::Hunk { line, .. },
            ..
        }) => hunk
            .lines
            .get(*line)
            .map_or("", |l| l.text.strip_suffix('\r').unwrap_or(&l.text)),
        _ => "",
    }
}

/// Pairs each change block's removed lines with its added ones and marks their changed words (H4).
fn mark_words(hunk: &Hunk, rows: &mut [UnifiedRow]) {
    let mut i = 0;
    while i < rows.len() {
        let block = change_block(rows, i);
        let pairs = block.removed.len().min(block.added.len());
        if pairs > 0 && pairs <= MAX_WORD_PAIRS {
            for k in 0..pairs {
                let (r, a) = (block.removed[k], block.added[k]);
                let Some(changes) =
                    word_changes(line_text(hunk, &rows[r]), line_text(hunk, &rows[a]))
                else {
                    continue;
                };
                if let UnifiedRow::Line(l) = &mut rows[r] {
                    l.words = changes.old;
                }
                if let UnifiedRow::Line(l) = &mut rows[a] {
                    l.words = changes.new;
                }
            }
        }
        i = if block.end == i { i + 1 } else { block.end };
    }
}

/// The unified rows paired for the split layout: context on both sides, a change block's removed lines beside its
/// added ones, and a note found inside a block after its pairs — the block the word marks pair across.
fn split_rows(rows: &[UnifiedRow]) -> Vec<SplitRow> {
    let mut out = Vec::with_capacity(rows.len());
    let mut i = 0;
    while i < rows.len() {
        match &rows[i] {
            UnifiedRow::Line(l) if l.kind == RowKind::Context => {
                out.push(SplitRow::Pair {
                    left: Some(i),
                    right: Some(i),
                });
                i += 1;
            }
            UnifiedRow::Line(_) => {
                let block = change_block(rows, i);
                for k in 0..block.removed.len().max(block.added.len()) {
                    out.push(SplitRow::Pair {
                        left: block.removed.get(k).copied(),
                        right: block.added.get(k).copied(),
                    });
                }
                out.extend(block.notes.iter().map(|&n| SplitRow::Across(n)));
                i = block.end.max(i + 1);
            }
            UnifiedRow::Fold(_) | UnifiedRow::Note(_) => {
                out.push(SplitRow::Across(i));
                i += 1;
            }
        }
    }
    out
}
