//! A diff's rows as documents a read-only editor surface can draw (Axiomata-OS `editor/diff/view.ts`;
//! `docs/plans/git-layer.md` H3, H12): the text of each row, its decoration (colour, gutter, word marks, buttons), and
//! where each line comes from — for the colours of its side and for "open the file at this line".
//!
//! Rows without text of their own (a fold, a note, a hunk's header, the blank opposite a line the other side lacks)
//! are empty lines in the document; their decoration carries what is drawn there.

use super::model::{DiffModel, LineRow, RowKind, SplitRow, UnifiedRow};
use crate::detect::{Indent, IndentKind};
use crate::document::Document;
use crate::layout::{
    DecorKind, Decorations, FoldAction, Gutter, HunkAction, Label, LineAction, LineDecoration,
    LineMark, MarkKind, Note, Sign,
};

/// Which side of the diff a line is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Side {
    /// The base.
    Old,
    /// The change.
    New,
}

/// Where a document line's text comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LineSource {
    /// The side.
    pub side: Side,
    /// The zero-based line on that side.
    pub line: usize,
}

/// What a pane's document line shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Origin {
    /// A line of the file: its index on each side (`None` on a side it is not on). The same line has the same
    /// origin in every layout, so a cursor can stay on it when the panes are built again.
    Line {
        /// Its index on the base side.
        old: Option<usize>,
        /// Its index on the changed side.
        new: Option<usize>,
    },
    /// The fold of gap `.0`.
    Fold(usize),
    /// Hunk `.0`'s header row.
    HunkHead(usize),
    /// A remark.
    Note,
    /// The blank opposite a line the other side lacks.
    Blank,
}

/// The git panel's button on a hunk, beside or instead of Discard (#48).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StageButton {
    /// Stage a hunk of the working tree's diff.
    Stage,
    /// Unstage a hunk of the staged diff.
    Unstage,
}

/// A header row above each hunk (H6): git's `@@ … @@` line and its buttons. Only for diffs that can be acted on — an
/// agent's or the git panel's, not the file app's "Compare" (which may still show the headers without buttons).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct HunkHeaders {
    /// A button to take the hunk back.
    pub discard: bool,
    /// The git panel's Stage or Unstage.
    pub stage: Option<StageButton>,
}

/// Whether a pane is the only one, or which side of a split view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaneKind {
    Unified,
    Left,
    Right,
}

/// One column of a diff as a read-only document with its decorations.
#[derive(Debug, Clone)]
pub struct DiffPane {
    kind: PaneKind,
    document: Document,
    decorations: Vec<LineDecoration>,
    digits: usize,
    gutter_cells: usize,
    origins: Vec<Origin>,
    hunk_starts: Vec<usize>,
    hunk_of: Vec<Option<usize>>,
}

impl DiffPane {
    /// The pane's text, read-only.
    #[must_use]
    pub fn document(&self) -> &Document {
        &self.document
    }

    pub(crate) fn document_mut(&mut self) -> &mut Document {
        &mut self.document
    }

    /// How many lines the pane has.
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.origins.len()
    }

    /// What document line `line` shows.
    #[must_use]
    pub fn origin(&self, line: usize) -> Option<Origin> {
        self.origins.get(line).copied()
    }

    /// Where document line `line`'s text comes from; `None` for a fold, note, header or blank row.
    #[must_use]
    pub fn source(&self, line: usize) -> Option<LineSource> {
        match self.origin(line)? {
            Origin::Line { old, new } => match (self.kind, old, new) {
                (PaneKind::Left, Some(line), _) | (PaneKind::Unified, Some(line), None) => {
                    Some(LineSource {
                        side: Side::Old,
                        line,
                    })
                }
                (PaneKind::Right | PaneKind::Unified, _, Some(line)) => Some(LineSource {
                    side: Side::New,
                    line,
                }),
                _ => None,
            },
            _ => None,
        }
    }

    /// The first document line of each hunk, in order (H9: ⌥↓/⌥↑) — its header row, when there is one.
    #[must_use]
    pub fn hunk_starts(&self) -> &[usize] {
        &self.hunk_starts
    }

    /// The hunk document line `line` belongs to (H9: ⌘⌫ takes back the one under the cursor).
    #[must_use]
    pub fn hunk_of(&self, line: usize) -> Option<usize> {
        self.hunk_of.get(line).copied().flatten()
    }

    /// The first document line showing `origin`.
    #[must_use]
    pub fn line_of(&self, origin: Origin) -> Option<usize> {
        self.origins.iter().position(|&o| o == origin)
    }

    /// The line of the changed side to open for document line `line` (H5, H9: ⏎): the line itself when it shows the
    /// changed side; for anything else, the changed side's next line (where a removed text used to be), else the one
    /// after the last before it; `None` when the pane shows no changed side at all (a deleted file, a split view's
    /// left side).
    #[must_use]
    pub fn changed_line_near(&self, line: usize) -> Option<usize> {
        let new_at = |i: usize| match self.source(i) {
            Some(LineSource {
                side: Side::New,
                line,
            }) => Some(line),
            _ => None,
        };
        if let Some(at) = new_at(line) {
            return Some(at);
        }
        let after = (line.saturating_add(1)..self.origins.len()).find_map(new_at);
        after.or_else(|| {
            (0..line.min(self.origins.len()))
                .rev()
                .find_map(new_at)
                .map(|l| l.saturating_add(1))
        })
    }
}

impl Decorations for DiffPane {
    fn gutter_cells(&self) -> usize {
        self.gutter_cells
    }

    fn number_digits(&self) -> usize {
        self.digits
    }

    fn line(&self, line: usize) -> Option<&LineDecoration> {
        self.decorations.get(line)
    }
}

/// The widest line number any row shows, in digits (at least two).
fn number_digits<'a>(rows: impl Iterator<Item = &'a LineRow>) -> usize {
    let max = rows
        .flat_map(|r| [r.old_line, r.new_line])
        .flatten()
        .map(|l| l.saturating_add(1))
        .max()
        .unwrap_or(0);
    max.to_string().len().max(2)
}

const fn sign_of(kind: RowKind) -> Sign {
    match kind {
        RowKind::Context => Sign::Context,
        RowKind::Add => Sign::Add,
        RowKind::Remove => Sign::Remove,
    }
}

const fn decor_of(kind: RowKind) -> DecorKind {
    match kind {
        RowKind::Context => DecorKind::Context,
        RowKind::Add => DecorKind::Add,
        RowKind::Remove => DecorKind::Remove,
    }
}

fn word_marks(row: &LineRow) -> Vec<LineMark> {
    let kind = match row.kind {
        RowKind::Context => return Vec::new(),
        RowKind::Add => MarkKind::AddWord,
        RowKind::Remove => MarkKind::RemoveWord,
    };
    row.words
        .iter()
        .map(|w| LineMark {
            range: w.clone(),
            kind,
        })
        .collect()
}

fn fold_decoration(
    gap: usize,
    hidden: usize,
    label: &str,
    actions: &[FoldAction],
) -> LineDecoration {
    LineDecoration {
        kind: DecorKind::Fold,
        gutter: Some(Gutter::Fold),
        marks: Vec::new(),
        label: Some(Label::Unchanged {
            hidden,
            context: label.to_owned(),
        }),
        actions: actions
            .iter()
            .map(|&action| LineAction::Fold { gap, action })
            .collect(),
    }
}

fn note_decoration(note: Note) -> LineDecoration {
    LineDecoration {
        label: Some(Label::Note(note)),
        ..LineDecoration::plain(DecorKind::Note)
    }
}

/// Collects rows into a pane: text, decorations, origins, hunk starts.
struct PaneBuilder<'a> {
    model: &'a DiffModel,
    kind: PaneKind,
    headers: Option<HunkHeaders>,
    text: String,
    decorations: Vec<LineDecoration>,
    origins: Vec<Origin>,
    hunk_starts: Vec<usize>,
    hunk_of: Vec<Option<usize>>,
    last_hunk: Option<usize>,
}

impl<'a> PaneBuilder<'a> {
    fn new(model: &'a DiffModel, kind: PaneKind, headers: Option<HunkHeaders>) -> Self {
        let rows = model.unified().len();
        Self {
            model,
            kind,
            headers,
            text: String::new(),
            decorations: Vec::with_capacity(rows),
            origins: Vec::with_capacity(rows),
            hunk_starts: Vec::new(),
            hunk_of: Vec::with_capacity(rows),
            last_hunk: None,
        }
    }

    /// A header row first when `hunk` starts here and headers are asked for.
    fn push(
        &mut self,
        text: &str,
        decoration: LineDecoration,
        origin: Origin,
        hunk: Option<usize>,
    ) {
        if let Some(h) = hunk
            && self.last_hunk != Some(h)
        {
            self.hunk_starts.push(self.origins.len());
            self.last_hunk = Some(h);
            if let Some(headers) = self.headers {
                let decoration = self.hunk_decoration(h, headers);
                self.row("", decoration, Origin::HunkHead(h), Some(h));
            }
        }
        self.row(text, decoration, origin, hunk);
    }

    /// The hunk's header row; its buttons only on the change's side, so a split view shows each once.
    fn hunk_decoration(&self, hunk: usize, headers: HunkHeaders) -> LineDecoration {
        let mut actions = Vec::new();
        if self.kind != PaneKind::Left {
            match headers.stage {
                Some(StageButton::Stage) => actions.push(HunkAction::Stage),
                Some(StageButton::Unstage) => actions.push(HunkAction::Unstage),
                None => {}
            }
            if headers.discard {
                actions.push(HunkAction::Discard);
            }
        }
        let header = self
            .model
            .source()
            .hunks
            .get(hunk)
            .map_or("", |h| h.header.as_str());
        LineDecoration {
            kind: DecorKind::HunkHead,
            gutter: Some(Gutter::HunkHead),
            marks: Vec::new(),
            label: Some(Label::HunkHeader(header.to_owned())),
            actions: actions
                .into_iter()
                .map(|action| LineAction::Hunk { hunk, action })
                .collect(),
        }
    }

    fn row(&mut self, text: &str, decoration: LineDecoration, origin: Origin, hunk: Option<usize>) {
        if !self.origins.is_empty() {
            self.text.push('\n');
        }
        // A line break inside a row's text (a carriage return of an old Mac file in git's output, or a caller's own
        // hunk) would split the row in the document and shift every row after it; a space keeps the row and its
        // byte offsets.
        self.text.extend(
            text.chars()
                .map(|c| if c == '\r' || c == '\n' { ' ' } else { c }),
        );
        self.decorations.push(decoration);
        self.origins.push(origin);
        self.hunk_of.push(hunk);
    }

    /// A line row, counted towards `hunk` (a split pair counts both sides towards the same one).
    fn line(&mut self, row: &LineRow, hunk: Option<usize>) {
        let gutter = match self.kind {
            PaneKind::Unified => Gutter::Both {
                old: row.old_line,
                new: row.new_line,
                sign: sign_of(row.kind),
            },
            PaneKind::Left => Gutter::One {
                line: row.old_line,
                sign: sign_of(row.kind),
            },
            PaneKind::Right => Gutter::One {
                line: row.new_line,
                sign: sign_of(row.kind),
            },
        };
        let origin = Origin::Line {
            old: row.old_line,
            new: row.new_line,
        };
        let decoration = LineDecoration {
            kind: decor_of(row.kind),
            gutter: Some(gutter),
            marks: word_marks(row),
            label: None,
            actions: Vec::new(),
        };
        let text = self.model.text(row.text);
        self.push(text, decoration, origin, hunk);
    }

    fn build(self, digits: usize, gutter_cells: usize) -> DiffPane {
        // The extra line break keeps a trailing empty row: a document drops the line break a file ends with.
        let mut text = self.text;
        text.push('\n');
        let mut document = Document::new(
            &text,
            Indent {
                kind: IndentKind::Spaces,
                size: 4,
            },
        );
        document.set_read_only(true);
        DiffPane {
            kind: self.kind,
            document,
            decorations: self.decorations,
            digits,
            gutter_cells,
            origins: self.origins,
            hunk_starts: self.hunk_starts,
            hunk_of: self.hunk_of,
        }
    }
}

/// The unified layout (H1): both line numbers and the sign in the gutter.
#[must_use]
pub fn unified_pane(model: &DiffModel, headers: Option<HunkHeaders>) -> DiffPane {
    let rows = model.unified();
    let digits = number_digits(rows.iter().filter_map(|r| match r {
        UnifiedRow::Line(l) => Some(l),
        _ => None,
    }));
    let mut pane = PaneBuilder::new(model, PaneKind::Unified, headers);
    for row in rows {
        match row {
            UnifiedRow::Fold(f) => {
                pane.push(
                    "",
                    fold_decoration(f.gap, f.hidden, &f.label, &f.actions),
                    Origin::Fold(f.gap),
                    None,
                );
            }
            UnifiedRow::Note(n) => pane.push("", note_decoration(*n), Origin::Note, None),
            UnifiedRow::Line(l) => pane.line(l, l.hunk),
        }
    }
    // Two numbers, two spaces, a sign — and the surface's one cell of margin each side.
    pane.build(digits, 2 * digits + 3 + 2)
}

/// The split layout (H12): the base's lines left, the change's right, row for row.
#[must_use]
pub fn split_panes(model: &DiffModel, headers: Option<HunkHeaders>) -> (DiffPane, DiffPane) {
    let rows = model.unified();
    let line_at = |i: Option<usize>| match i.and_then(|i| rows.get(i)) {
        Some(UnifiedRow::Line(l)) => Some(l),
        _ => None,
    };
    let split = model.split();
    let digits = number_digits(
        split
            .iter()
            .flat_map(|r| match *r {
                SplitRow::Pair { left, right } => [line_at(left), line_at(right)],
                SplitRow::Across(_) => [None, None],
            })
            .flatten(),
    );
    // Both sides get the header rows, so they stay row for row; the buttons once, on the change's side.
    let mut left = PaneBuilder::new(model, PaneKind::Left, headers);
    let mut right = PaneBuilder::new(model, PaneKind::Right, headers);
    for row in split {
        match *row {
            SplitRow::Pair { left: l, right: r } => {
                let (l, r) = (line_at(l), line_at(r));
                // Both sides count the pair towards the same hunk, so their starts line up.
                let hunk = l.and_then(|l| l.hunk).or_else(|| r.and_then(|r| r.hunk));
                for (pane, row) in [(&mut left, l), (&mut right, r)] {
                    match row {
                        Some(row) => pane.line(row, hunk),
                        None => pane.push(
                            "",
                            LineDecoration::plain(DecorKind::Blank),
                            Origin::Blank,
                            hunk,
                        ),
                    }
                }
            }
            SplitRow::Across(i) => {
                let (decoration, origin) = match &rows[i] {
                    UnifiedRow::Fold(f) => (
                        fold_decoration(f.gap, f.hidden, &f.label, &f.actions),
                        Origin::Fold(f.gap),
                    ),
                    UnifiedRow::Note(n) => (note_decoration(*n), Origin::Note),
                    UnifiedRow::Line(_) => continue,
                };
                left.push("", decoration.clone(), origin, None);
                right.push("", decoration, origin, None);
            }
        }
    }
    let cells = digits + 2 + 2;
    (left.build(digits, cells), right.build(digits, cells))
}
