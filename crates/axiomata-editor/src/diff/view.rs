//! One open diff (`docs/plans/rust-core.md` D10–D13; Axiomata-OS `fileapp/DiffPanes.svelte`, its logic): the model
//! with what of it is unfolded, the layout, the panes built from them, and the one fold state both panes of a split
//! view share — their rows are paired, so a fold hides the same rows on each side.
//!
//! The panes are built again only here, whenever unfolding, "whole file" or the layout changed them, and the cursor
//! is carried over by what it was on (D10): the same line of the file, or — on a fold just opened — the first line it
//! showed. A new diff (⌘R) is a new view. The keys stay with the surface; it calls what they mean.

use super::model::{DiffModel, DiffSource};
use super::pane::{DiffPane, HunkHeaders, Origin, split_panes, unified_pane};
use crate::document::Document;
use crate::fold::FoldState;
use crate::layout::{HunkAction, LineAction};
use crate::multicursor::Dir;
use crate::position::{Pos, Selection};

/// One column (removed above added) or two (base left, change right) — H1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiffLayout {
    /// One column.
    Unified,
    /// Two columns, row for row.
    Split,
}

/// A hunk's button, clicked: what the owner's git should do (D12) — the editor does not run git.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HunkRequest {
    /// The hunk, counted from the top.
    pub hunk: usize,
    /// What to do with it.
    pub action: HunkAction,
}

/// Where the cursor was before the panes were built again.
struct CursorAt {
    origin: Option<Origin>,
    line: usize,
    col: usize,
    /// When it sat on a fold: that gap's hidden lines then.
    gap_hidden: Option<(usize, std::ops::Range<usize>)>,
}

/// One open diff, its panes and their shared folds.
#[derive(Debug)]
pub struct DiffView {
    model: DiffModel,
    layout: DiffLayout,
    headers: Option<HunkHeaders>,
    panes: Vec<DiffPane>,
    folds: FoldState,
    active: usize,
    revision: u64,
}

fn build(model: &DiffModel, layout: DiffLayout, headers: Option<HunkHeaders>) -> Vec<DiffPane> {
    match layout {
        DiffLayout::Unified => vec![unified_pane(model, headers)],
        DiffLayout::Split => {
            let (left, right) = split_panes(model, headers);
            vec![left, right]
        }
    }
}

impl DiffView {
    /// The view of `source` in `layout`, every gap folded, with a header row above each hunk when `headers` is set;
    /// the cursor on the first change.
    #[must_use]
    pub fn new(source: DiffSource, layout: DiffLayout, headers: Option<HunkHeaders>) -> Self {
        let model = DiffModel::new(source);
        let panes = build(&model, layout, headers);
        let mut view = Self {
            model,
            layout,
            headers,
            panes,
            folds: FoldState::fixed(),
            active: 0,
            revision: 0,
        };
        if let Some(&first) = view.panes[0].hunk_starts().first() {
            view.put_cursor(first, 0);
        }
        view
    }

    /// Grows whenever the panes are built anew (unfolding, "whole file", the layout): what a surface redraws by. A
    /// layout kept across it lays out again by itself — the shared folds start a new generation with the panes.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The diff's rows and what of them is unfolded.
    #[must_use]
    pub fn model(&self) -> &DiffModel {
        &self.model
    }

    /// One column or two.
    #[must_use]
    pub fn layout(&self) -> DiffLayout {
        self.layout
    }

    /// Shows the diff in `layout` (⇧⌘D), the cursor staying on its line.
    pub fn set_layout(&mut self, layout: DiffLayout) {
        if layout == self.layout {
            return;
        }
        let at = self.cursor_at();
        self.layout = layout;
        self.rebuild(&at);
    }

    /// "Whole file" (H11) on or off, the cursor staying on its line — or, on a fold, on the first line it hid.
    pub fn set_whole_file(&mut self, on: bool) {
        let at = self.cursor_at();
        if self.model.set_whole_file(on) {
            self.rebuild(&at);
        }
    }

    /// A button on a line, clicked. A fold's opens it here; a hunk's comes back as the request for the owner's git.
    pub fn click(&mut self, action: LineAction) -> Option<HunkRequest> {
        match action {
            LineAction::Hunk { hunk, action } => Some(HunkRequest { hunk, action }),
            LineAction::Fold { gap, action } => {
                let at = self.cursor_at();
                if self.model.unfold(gap, action) {
                    self.rebuild(&at);
                }
                None
            }
        }
    }

    /// The panes: one, or the base's and the change's.
    #[must_use]
    pub fn panes(&self) -> &[DiffPane] {
        &self.panes
    }

    /// Pane `index`'s document — for moving and selecting; its text is read-only — and the folds both panes share,
    /// for the surface's layout of it (D13).
    pub fn pane_mut(&mut self, index: usize) -> Option<(&mut Document, &mut FoldState)> {
        let pane = self.panes.get_mut(index)?;
        Some((pane.document_mut(), &mut self.folds))
    }

    /// The pane the cursor was last in — where ⌥↓, ⌘⌫ and ⏎ act.
    #[must_use]
    pub fn active(&self) -> usize {
        self.active
    }

    /// Makes pane `index` the active one (it took the focus); ignored past the panes.
    pub fn set_active(&mut self, index: usize) {
        if index < self.panes.len() {
            self.active = index;
        }
    }

    /// The cursor's line in the active pane.
    #[must_use]
    pub fn cursor_line(&self) -> usize {
        self.panes[self.active].document().selection().head.line
    }

    /// Moves to the next or previous hunk from the cursor (H9: ⌥↓/⌥↑); the other side of a split view keeps its
    /// cursor on the same row. Whether there was one to go to.
    pub fn step_hunk(&mut self, dir: Dir) -> bool {
        let line = self.cursor_line();
        let starts = self.panes[self.active].hunk_starts();
        let target = match dir {
            Dir::Down => starts.iter().find(|&&s| s > line),
            Dir::Up => starts.iter().rev().find(|&&s| s < line),
        };
        let Some(&target) = target else {
            return false;
        };
        self.put_cursor(target, 0);
        true
    }

    /// The hunk under the cursor (H9: ⌘⌫ takes it back).
    #[must_use]
    pub fn hunk_at_cursor(&self) -> Option<usize> {
        self.panes[self.active].hunk_of(self.cursor_line())
    }

    /// The changed file's line to open for the cursor (H5, H9: ⏎). In a split view the row is read on the change's
    /// side whichever pane the cursor is in — the rows are paired, and the base's side names no changed line.
    #[must_use]
    pub fn changed_line_at_cursor(&self) -> Option<usize> {
        let line = self.cursor_line();
        self.panes.last()?.changed_line_near(line)
    }

    /// The cursor on `line` in the active pane, and the other pane's on the same row.
    fn put_cursor(&mut self, line: usize, col: usize) {
        for pane in &mut self.panes {
            let doc = pane.document_mut();
            doc.set_selection(Selection::cursor(Pos::new(line, col)), false);
        }
    }

    fn cursor_at(&self) -> CursorAt {
        let pane = &self.panes[self.active];
        let head = pane.document().selection().head;
        // A blank opposite a line the other side lacks stands for that line: its row partner.
        let origin = match pane.origin(head.line) {
            Some(Origin::Blank) if self.panes.len() == 2 => {
                self.panes[1 - self.active].origin(head.line)
            }
            origin => origin,
        };
        let gap_hidden = match origin {
            Some(Origin::Fold(gap)) => self.model.hidden_of(gap).map(|r| (gap, r)),
            _ => None,
        };
        CursorAt {
            origin,
            line: head.line,
            col: head.col,
            gap_hidden,
        }
    }

    /// Builds the panes again and puts the cursor back on what it was on (D10).
    fn rebuild(&mut self, at: &CursorAt) {
        self.panes = build(&self.model, self.layout, self.headers);
        self.folds = FoldState::fixed_after(&self.folds);
        self.revision += 1;
        self.active = self.active.min(self.panes.len() - 1);
        let (pane, line, col) = self.carried(at);
        self.active = pane;
        self.put_cursor(line, col);
    }

    /// The pane and line the cursor goes to, and its column: the same origin in the active pane or another; on a
    /// fold that opened, the first line it showed; failing all, the same line number.
    fn carried(&self, at: &CursorAt) -> (usize, usize, usize) {
        let mut wanted = at.origin;
        let mut col = at.col;
        if let Some((gap, before)) = &at.gap_hidden
            && let Some(after) = self.model.hidden_of(*gap)
            && after != *before
        {
            // Lines opened above what is still hidden came from the top, else from the bottom.
            let first = if after.start > before.start || after.is_empty() {
                before.start
            } else {
                after.end
            };
            if let Some((old, new)) = self.model.gap_line(*gap, first) {
                wanted = Some(Origin::Line {
                    old: Some(old),
                    new: Some(new),
                });
                col = 0;
            }
        }
        let order =
            std::iter::once(self.active).chain((0..self.panes.len()).filter(|&i| i != self.active));
        if let Some(origin) = wanted
            && origin != Origin::Note
            && origin != Origin::Blank
        {
            for pane in order {
                if let Some(line) = self.panes[pane].line_of(origin) {
                    return (pane, line, col);
                }
            }
            // A line folded away again ("whole file" off): the fold that hides it.
            if let Origin::Line {
                old: Some(old),
                new: Some(new),
            } = origin
                && let Some(gap) = self.model.gap_at(old, new)
                && let Some(line) = self.panes[self.active].line_of(Origin::Fold(gap))
            {
                return (self.active, line, 0);
            }
        }
        let last = self.panes[self.active].line_count().saturating_sub(1);
        (self.active, at.line.min(last), col)
    }
}
