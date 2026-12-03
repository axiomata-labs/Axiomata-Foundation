//! An open file and the panes that show it (Lohe `lohe.md` L3d-1, L3d-9).
//!
//! An [`OpenFile`] holds the one [`Document`] of a file in the process and its syntax tree. A [`Pane`] is one look at
//! it with its own cursors, folds, wrapping and scrolling: two panes on one file show the same text, and what is typed
//! in one stands in the other at once.
//!
//! The document has one selection of its own, which its commands and undo history work with. The pane that acts
//! puts its cursors into the document first ([`Pane::enter`]) and takes them back after; the others follow the
//! document's changes and move their cursors along. Putting cursors in seals the typing step, so it happens only
//! when another pane acted last — typing in one pane still merges into one undo step.

use std::ops::{Range as Bytes, RangeInclusive};

use crate::commands::{self, ClipboardText, Command, CommandContext};
use crate::document::{Document, Follower, Millis};
use crate::error::EditError;
use crate::fold::FoldState;
use crate::layout::{GutterMode, Rows, VisualLayout, WrapOptions, gutter_digits, line_label};
use crate::multicursor::map_pos;
use crate::position::{Pos, Range, Selection};
use crate::syntax::paint::LineSpanList;
use crate::syntax::{Highlighter, SpanOptions};
use crate::text::{display_column, grapheme_count, word_at};
use crate::{Indent, detect_language, line_comment_for};

use super::frame::{
    CursorShape, CursorStatus, Frame, FrameCursor, FrameMark, FrameRow, ImeContext, MarkKind,
    row_stretches,
};
use super::keys::{Effect, KeyAction, KeyInput, key_action, typed};

/// One file open in the process: its document, shared by every pane on it.
pub struct OpenFile {
    doc: Document,
    highlighter: Option<Highlighter>,
    comment_prefix: Option<&'static str>,
    /// The pane whose cursors the document holds now.
    active: Option<u64>,
    next_pane: u64,
}

impl std::fmt::Debug for OpenFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenFile")
            .field("revision", &self.doc.revision())
            .field(
                "language",
                &self.highlighter.as_ref().map(Highlighter::language),
            )
            .field("active", &self.active)
            .finish_non_exhaustive()
    }
}

impl OpenFile {
    /// The file `name` (a path or a file name: its extension and name pick the language) with `text`;
    /// `indent_fallback` serves when the text shows no indentation of its own.
    #[must_use]
    pub fn new(name: &str, text: &str, indent_fallback: Indent) -> Self {
        let mut doc = Document::new(text, indent_fallback);
        let first_line = doc.rope().line(0).unwrap_or_default().to_owned();
        let highlighter = detect_language(name, &first_line)
            .and_then(|language| Highlighter::follow(language, &mut doc));
        Self {
            doc,
            highlighter,
            comment_prefix: line_comment_for(name),
            active: None,
            next_pane: 0,
        }
    }

    /// The document.
    #[must_use]
    pub fn document(&self) -> &Document {
        &self.doc
    }

    /// The document to change outside a pane's commands: marking it saved, making it read-only, an edit of its own
    /// (a formatter's changes). Every pane reads what changed before it acts or draws again — the document no longer
    /// holds any pane's cursors.
    pub fn document_mut(&mut self) -> &mut Document {
        self.active = None;
        &mut self.doc
    }

    /// The language it is coloured in, `None` for plain text.
    #[must_use]
    pub fn language(&self) -> Option<&'static str> {
        self.highlighter.as_ref().map(Highlighter::language)
    }

    /// The file's text replaced by a new one from disk, as one undoable step; every pane's cursors follow.
    ///
    /// # Errors
    /// As [`Document::replace_all`].
    pub fn reload(&mut self, text: &str, now: Millis) -> Result<(), EditError> {
        self.doc.replace_all(text, now)?;
        self.active = None;
        Ok(())
    }

    /// A new pane on the file, its cursor at the start.
    pub fn open_pane(&mut self, options: PaneOptions) -> Pane {
        let id = self.next_pane;
        self.next_pane += 1;
        Pane {
            id,
            sel: Selection::cursor(Pos::new(0, 0)),
            extra: Vec::new(),
            goal: None,
            extra_goals: Vec::new(),
            follower: Some(self.doc.follow()),
            folds: FoldState::following(&mut self.doc),
            layout: VisualLayout::new(options.wrap_options(0)),
            options,
            metrics: None,
            scroll: 0.0,
            drag: None,
        }
    }

    /// Closes `pane`: the document stops keeping its changes for it.
    pub fn close_pane(&mut self, mut pane: Pane) {
        if let Some(follower) = pane.follower.take() {
            self.doc.unfollow(follower);
        }
        pane.folds.stop_following(&mut self.doc);
        if self.active == Some(pane.id) {
            self.active = None;
        }
    }

    /// Closes the file, giving back the syntax tree's bookmark. Close its panes first.
    #[must_use = "the document holds the text, which may be unsaved"]
    pub fn close(mut self) -> Document {
        if let Some(highlighter) = self.highlighter.take() {
            highlighter.close(&mut self.doc);
        }
        self.doc
    }
}

/// How a pane lays its file out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PaneOptions {
    /// Long lines wrap at the pane's width.
    pub wrap: bool,
    /// The width a tab is drawn with.
    pub tab_size: usize,
    /// How the gutter numbers lines.
    pub gutter: GutterMode,
    /// Bracket pairs coloured by depth.
    pub brackets: bool,
    /// How the cursor is drawn.
    pub cursor: CursorShape,
}

impl Default for PaneOptions {
    fn default() -> Self {
        Self {
            wrap: false,
            tab_size: 4,
            gutter: GutterMode::Absolute,
            brackets: true,
            cursor: CursorShape::Bar,
        }
    }
}

impl PaneOptions {
    fn wrap_options(self, cells: usize) -> WrapOptions {
        WrapOptions {
            wrap: self.wrap,
            width: cells,
            tab_size: self.tab_size,
        }
    }
}

/// How large a pane is on screen, as its surface measured it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    /// Rows that fit whole: a page.
    pub rows: usize,
    /// The most rows partly seen at once while scrolled by part of a row: what a frame holds.
    pub shown: usize,
    /// Cells across the text (the gutter not counted): where wrapping breaks.
    pub cells: usize,
    /// One cell's width, px.
    pub cell_width: f32,
    /// One row's height, px.
    pub row_height: f32,
}

/// What a mouse did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MouseKind {
    /// A button went down.
    Down,
    /// Moved while held — also repeated while held outside the pane.
    Drag,
    /// The button came up.
    Up,
    /// Moved without a button.
    Move,
}

/// A mouse event at a place in the pane, in its rows and cells.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mouse {
    /// What happened.
    pub kind: MouseKind,
    /// Absolute row (past the end means the last).
    pub row: usize,
    /// Cells from the text's left edge, with the fraction; negative left of it.
    pub cell: f32,
    /// 1, 2 or 3 for a single, double or triple click.
    pub clicks: u8,
    /// ⇧ held: the selection grows to here.
    pub shift: bool,
}

/// What a selection made by dragging grows by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unit {
    Char,
    Word,
    Line,
}

/// A drag in progress: its unit and what the press first chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Drag {
    unit: Unit,
    origin: Range,
}

/// Typed text, or what an input method finished.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextInput {
    /// The text.
    pub text: String,
    /// What it replaces: bytes of [`ImeContext::text`] (the main cursor's line), when the input method replaces a
    /// piece of it; otherwise the selection.
    pub replace: Option<Bytes<usize>>,
}

/// What a key did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOutcome {
    /// Not the editor's key: let it reach the text input.
    Ignored,
    /// Done; the pane wants a new frame.
    Done,
    /// The host carries it out.
    Effect(Effect),
}

/// One look at an [`OpenFile`]. Give it back with [`OpenFile::close_pane`].
#[derive(Debug)]
pub struct Pane {
    id: u64,
    sel: Selection,
    extra: Vec<Selection>,
    goal: Option<usize>,
    extra_goals: Vec<Option<usize>>,
    follower: Option<Follower>,
    folds: FoldState,
    layout: VisualLayout,
    options: PaneOptions,
    metrics: Option<Metrics>,
    /// How far the text is scrolled down, px.
    scroll: f32,
    drag: Option<Drag>,
}

impl Pane {
    /// The main selection.
    #[must_use]
    pub fn selection(&self) -> Selection {
        self.sel
    }

    /// Every selection, the main one first.
    #[must_use]
    pub fn selections(&self) -> Vec<Selection> {
        std::iter::once(self.sel)
            .chain(self.extra.iter().copied())
            .collect()
    }

    /// The options in force.
    #[must_use]
    pub fn options(&self) -> PaneOptions {
        self.options
    }

    /// How far the text is scrolled, px.
    #[must_use]
    pub fn scroll(&self) -> f32 {
        self.scroll
    }

    /// New options; wrapping and tabs take effect at the next frame.
    pub fn set_options(&mut self, options: PaneOptions) {
        self.options = options;
        let cells = self.metrics.map_or(0, |m| m.cells);
        self.layout.set_options(options.wrap_options(cells));
    }

    /// The surface's new size or font.
    pub fn resize(&mut self, file: &mut OpenFile, metrics: Metrics) {
        self.metrics = Some(metrics);
        self.layout
            .set_options(self.options.wrap_options(metrics.cells));
        self.catch_up(file);
        self.clamp_scroll(file);
    }

    /// Reads what other panes and reloads changed, moving this pane's cursors along; the document holds this
    /// pane's cursors afterwards.
    fn enter(&mut self, file: &mut OpenFile) {
        self.catch_up(file);
        if file.active != Some(self.id) {
            file.doc.set_selections(self.sel, &self.extra, false);
            file.doc.set_goal_column(self.goal);
            file.doc.set_extra_goals(self.extra_goals.clone());
            file.active = Some(self.id);
        }
    }

    /// Takes the cursors back from the document after acting.
    fn leave(&mut self, file: &mut OpenFile) {
        self.sel = file.doc.selection();
        self.extra = file.doc.extra().to_vec();
        self.goal = file.doc.goal_column();
        self.extra_goals = file.doc.extra_goals().to_vec();
        // This pane's own changes are in its cursors already.
        if let Some(follower) = &self.follower {
            file.doc.changes_since(follower);
        }
    }

    /// Moves the cursors along the changes made since this pane last looked, unless the document holds them.
    fn catch_up(&mut self, file: &mut OpenFile) {
        let Some(follower) = &self.follower else {
            return;
        };
        let changes = file.doc.changes_since(follower);
        if file.active == Some(self.id) || changes.is_empty() {
            return;
        }
        let rope = file.doc.rope();
        let clamp = |p: Pos| {
            let line = p.line.min(rope.line_count() - 1);
            let len = rope.line(line).map_or(0, str::len);
            Pos::new(line, p.col.min(len))
        };
        let along = |mut p: Pos| {
            for change in &changes {
                p = map_pos(p, change);
            }
            clamp(p)
        };
        let moved = |sel: Selection| Selection {
            anchor: along(sel.anchor),
            head: along(sel.head),
        };
        self.sel = moved(self.sel);
        for sel in &mut self.extra {
            *sel = moved(*sel);
        }
    }

    /// Runs `command` on the document with this pane's cursors and keeps the main cursor in view.
    ///
    /// # Errors
    /// As [`commands::run`]: a read-only document refuses an edit.
    pub fn run(
        &mut self,
        file: &mut OpenFile,
        command: &Command,
        now: Millis,
    ) -> Result<(), EditError> {
        self.enter(file);
        let page_rows = self.metrics.map_or(1, |m| m.rows.max(1));
        let result = {
            let rows = self.layout.current(&mut file.doc, &mut self.folds);
            let ctx = CommandContext {
                tab_size: self.options.tab_size,
                layout: &rows,
                page_rows,
                comment_prefix: file.comment_prefix,
                now,
            };
            commands::run(&mut file.doc, command, &ctx)
        };
        self.leave(file);
        self.reveal_cursor(file);
        result
    }

    /// A key press: a command runs here, an effect goes back to the host.
    ///
    /// # Errors
    /// As [`Pane::run`].
    pub fn key(
        &mut self,
        file: &mut OpenFile,
        input: &KeyInput,
        now: Millis,
    ) -> Result<KeyOutcome, EditError> {
        match key_action(input) {
            None => Ok(KeyOutcome::Ignored),
            Some(KeyAction::Effect(effect)) => Ok(KeyOutcome::Effect(effect)),
            Some(KeyAction::Command(command)) => {
                self.run(file, &command, now)?;
                Ok(KeyOutcome::Done)
            }
        }
    }

    /// Typed text or an input method's result, in place of the selection or of the piece it names.
    ///
    /// # Errors
    /// As [`Pane::run`].
    pub fn type_text(
        &mut self,
        file: &mut OpenFile,
        input: &TextInput,
        now: Millis,
    ) -> Result<(), EditError> {
        if let Some(bytes) = &input.replace {
            self.enter(file);
            let line = self.sel.head.line;
            let len = file.doc.rope().line(line).map_or(0, str::len);
            let (start, end) = (bytes.start.min(len), bytes.end.min(len));
            let piece = Selection {
                anchor: Pos::new(line, start.min(end)),
                head: Pos::new(line, end.max(start)),
            };
            // A step of its own: undo takes the accent back to the letter it replaced. Continuing the typing step here
            // would rewrite the selection an older step restores, when the step on top is not this typing.
            file.doc.set_selections(piece, &[], false);
            self.leave(file);
        }
        self.run(file, &typed(input.text.clone()), now)
    }

    /// The selection for the clipboard (⌘C): without one, the whole line.
    ///
    /// # Errors
    /// Only when a cursor stands on a line the text does not have.
    pub fn copy(&mut self, file: &mut OpenFile) -> Result<ClipboardText, EditError> {
        self.enter(file);
        commands::copy_text(&file.doc)
    }

    /// ⌘X: the selection (or the line) taken out, for the clipboard.
    ///
    /// # Errors
    /// As [`Pane::run`].
    pub fn cut(&mut self, file: &mut OpenFile, now: Millis) -> Result<ClipboardText, EditError> {
        self.with_context(file, now, commands::cut)
    }

    /// ⌘V: `clip` in place of the selection.
    ///
    /// # Errors
    /// As [`Pane::run`].
    pub fn paste(
        &mut self,
        file: &mut OpenFile,
        clip: &ClipboardText,
        now: Millis,
    ) -> Result<(), EditError> {
        self.with_context(file, now, |doc, ctx| commands::paste(doc, clip, ctx))
    }

    fn with_context<T>(
        &mut self,
        file: &mut OpenFile,
        now: Millis,
        act: impl FnOnce(&mut Document, &CommandContext<'_>) -> Result<T, EditError>,
    ) -> Result<T, EditError> {
        self.enter(file);
        let page_rows = self.metrics.map_or(1, |m| m.rows.max(1));
        let result = {
            let rows = self.layout.current(&mut file.doc, &mut self.folds);
            let ctx = CommandContext {
                tab_size: self.options.tab_size,
                layout: &rows,
                page_rows,
                comment_prefix: file.comment_prefix,
                now,
            };
            act(&mut file.doc, &ctx)
        };
        self.leave(file);
        self.reveal_cursor(file);
        result
    }

    /// A mouse event: a press places the cursor (⇧ grows the selection; a double click takes the word, a triple
    /// the line), a drag grows by what the press took, past the top or bottom it scrolls.
    pub fn mouse(&mut self, file: &mut OpenFile, mouse: Mouse) {
        if matches!(mouse.kind, MouseKind::Move) {
            return;
        }
        if mouse.kind == MouseKind::Up {
            self.drag = None;
            return;
        }
        self.enter(file);
        let at = {
            let rows = self.layout.current(&mut file.doc, &mut self.folds);
            pos_at(rows, mouse.row, mouse.cell)
        };
        let line_len = |doc: &Document, line: usize| doc.rope().line(line).map_or(0, str::len);
        let unit_around = |doc: &Document, unit: Unit, p: Pos| match unit {
            Unit::Char => Range::new(p, p),
            Unit::Word => {
                let line = doc.rope().line(p.line).unwrap_or_default();
                let word = word_at(line, p.col);
                Range::new(Pos::new(p.line, word.start), Pos::new(p.line, word.end))
            }
            Unit::Line => {
                let last = doc.rope().line_count() - 1;
                let end = if p.line < last {
                    Pos::new(p.line + 1, 0)
                } else {
                    Pos::new(p.line, line_len(doc, p.line))
                };
                Range::new(Pos::new(p.line, 0), end)
            }
        };
        match mouse.kind {
            MouseKind::Down => {
                let unit = match mouse.clicks {
                    0 | 1 => Unit::Char,
                    2 => Unit::Word,
                    _ => Unit::Line,
                };
                let sel = if mouse.shift && unit == Unit::Char {
                    Selection {
                        anchor: self.sel.anchor,
                        head: at,
                    }
                } else {
                    let r = unit_around(&file.doc, unit, at);
                    Selection {
                        anchor: r.start,
                        head: r.end,
                    }
                };
                let origin = if mouse.shift && unit == Unit::Char {
                    Range::new(self.sel.anchor, self.sel.anchor)
                } else {
                    Range::new(sel.anchor, sel.head)
                };
                self.drag = Some(Drag { unit, origin });
                file.doc.set_selection(sel, false);
            }
            MouseKind::Drag => {
                let Some(drag) = self.drag else {
                    return;
                };
                let here = unit_around(&file.doc, drag.unit, at);
                let sel = if here.start < drag.origin.start {
                    Selection {
                        anchor: drag.origin.end,
                        head: here.start,
                    }
                } else {
                    Selection {
                        anchor: drag.origin.start,
                        head: here.end.max(drag.origin.end),
                    }
                };
                file.doc.set_selection(sel, false);
            }
            MouseKind::Up | MouseKind::Move => {}
        }
        self.leave(file);
        if mouse.kind == MouseKind::Drag {
            self.reveal_row(mouse.row);
            self.clamp_scroll(file);
        }
    }

    /// Scrolls by `dy` px (down is positive).
    pub fn scroll_by(&mut self, file: &mut OpenFile, dy: f32) {
        self.scroll += dy;
        self.clamp_scroll(file);
    }

    /// Scrolls so `row` (with its fraction) is at the top: the scroll bar.
    pub fn scroll_to_row(&mut self, file: &mut OpenFile, row: f32) {
        self.scroll = row * self.row_height();
        self.clamp_scroll(file);
    }

    fn row_height(&self) -> f32 {
        self.metrics.map_or(1.0, |m| m.row_height.max(1.0))
    }

    /// The scroll kept between the top and the last row standing at the top.
    fn clamp_scroll(&mut self, file: &mut OpenFile) {
        let total = self
            .layout
            .current(&mut file.doc, &mut self.folds)
            .total_rows();
        let max = rows_px(total.saturating_sub(1), self.row_height());
        self.scroll = self.scroll.clamp(0.0, max);
    }

    /// Scrolls just enough to show `row` whole.
    fn reveal_row(&mut self, row: usize) {
        let Some(m) = self.metrics else {
            return;
        };
        let height = m.row_height.max(1.0);
        let top = rows_px(row, height);
        let bottom = rows_px(row + 1, height);
        let view = rows_px(m.rows.max(1), height);
        if top < self.scroll {
            self.scroll = top;
        } else if bottom > self.scroll + view {
            self.scroll = bottom - view;
        }
    }

    fn reveal_cursor(&mut self, file: &mut OpenFile) {
        let row = self
            .layout
            .current(&mut file.doc, &mut self.folds)
            .cursor_cell(self.sel.head)
            .row;
        self.reveal_row(row);
        self.clamp_scroll(file);
    }

    /// The picture of the pane as it is now.
    pub fn frame(&mut self, file: &mut OpenFile) -> Frame {
        self.catch_up(file);
        // Another pane may have shortened the text since this one scrolled.
        self.clamp_scroll(file);
        let height = self.row_height();
        let shown = self.metrics.map_or(0, |m| m.shown);
        let first_row = whole_rows(self.scroll, height);
        let offset = self.scroll - rows_px(first_row, height);
        let head = self.sel.head;
        let selections = self.selections();
        let options = self.options;
        let rows = self.layout.current(&mut file.doc, &mut self.folds);
        let total_rows = rows.total_rows();
        let first_row = first_row.min(total_rows - 1);
        let last_row = (first_row + shown).min(total_rows).saturating_sub(1);
        let spans = match (&mut file.highlighter, shown) {
            (Some(highlighter), 1..) => {
                highlighter.update(&mut file.doc);
                let first_line = rows.row_slice(first_row).line;
                let last_line = rows.row_slice(last_row).line;
                highlighter
                    .spans(
                        first_line,
                        last_line,
                        SpanOptions {
                            brackets: options.brackets,
                        },
                    )
                    .lines
            }
            _ => Vec::new(),
        };
        let digits = gutter_digits(rows.line_count(), options.gutter);
        let frame_rows = if shown == 0 {
            Vec::new()
        } else {
            let folds = &mut self.folds;
            let doc = &mut file.doc;
            frame_rows(
                rows,
                first_row..=last_row,
                &spans,
                options,
                head.line,
                |line| folds.hidden_between(doc, line, head.line),
            )
        };
        let visible = |row: usize| shown > 0 && (first_row..=last_row).contains(&row);
        let cursors = selections
            .iter()
            .map(|sel| rows.cursor_cell(sel.head))
            .filter(|cell| visible(cell.row))
            .map(|cell| FrameCursor {
                row: cell.row,
                cell: cell.cell,
                shape: options.cursor,
            })
            .collect();
        let marks = if shown == 0 {
            Vec::new()
        } else {
            selections
                .iter()
                .filter(|sel| !sel.is_cursor())
                .flat_map(|sel| rows.selection_runs(sel.range(), first_row, last_row))
                .map(|run| FrameMark {
                    run,
                    kind: MarkKind::Selection,
                })
                .collect()
        };
        let line_text = rows.line_text(head.line);
        let ime = Some(ImeContext {
            text: line_text.to_owned(),
            selection: ime_selection(self.sel, line_text.len()),
        });
        let status = CursorStatus {
            line: head.line + 1,
            column: display_column(line_text, head.col, options.tab_size) + 1,
            selected: selections
                .iter()
                .map(|sel| selected_chars(rows, sel.range()))
                .sum(),
        };
        Frame {
            first_row,
            offset,
            total_rows,
            rows: frame_rows,
            gutter_cells: digits,
            cursors,
            marks,
            ime,
            status,
        }
    }
}

/// The rows `shown` as the surface draws them: their text in stretches coloured by `spans`, a line's first row with
/// its gutter label (`hidden` tells how many folded lines lie between a line and the cursor's), the cursor's line
/// marked current.
fn frame_rows(
    rows: Rows<'_>,
    shown: RangeInclusive<usize>,
    spans: &LineSpanList,
    options: PaneOptions,
    cursor_line: usize,
    mut hidden: impl FnMut(usize) -> usize,
) -> Vec<FrameRow> {
    shown
        .map(|row| {
            let slice = rows.row_slice(row);
            let line_spans = spans
                .iter()
                .find(|(line, _)| *line == slice.line)
                .map_or(&[][..], |(_, spans)| spans.as_slice());
            let gutter = (slice.sub == 0 && options.gutter != GutterMode::Off)
                .then(|| line_label(slice.line, cursor_line, options.gutter, hidden(slice.line)));
            FrameRow {
                stretches: row_stretches(
                    rows.line_text(slice.line),
                    slice.start,
                    slice.end,
                    slice.indent,
                    options.tab_size,
                    line_spans,
                ),
                gutter,
                current: slice.line == cursor_line,
            }
        })
        .collect()
}

/// The position at the nearest cell boundary of `cell` on `row`, both clamped into the text.
fn pos_at(rows: Rows<'_>, row: usize, cell: f32) -> Pos {
    let row = row.min(rows.total_rows() - 1);
    rows.pos_at_cell(row, whole_cells(cell.round()))
}

/// The main selection on its cursor's line, for an input method: a selection over several lines is the cursor.
fn ime_selection(sel: Selection, line_len: usize) -> Bytes<usize> {
    if sel.anchor.line == sel.head.line {
        let r = sel.range();
        r.start.col.min(line_len)..r.end.col.min(line_len)
    } else {
        let at = sel.head.col.min(line_len);
        at..at
    }
}

/// Characters (graphemes) in `r`, a line break counting one.
fn selected_chars(rows: Rows<'_>, r: Range) -> usize {
    if r.start == r.end {
        return 0;
    }
    (r.start.line..=r.end.line)
        .map(|line| {
            let text = rows.line_text(line);
            let from = if line == r.start.line { r.start.col } else { 0 };
            let to = if line == r.end.line {
                r.end.col
            } else {
                text.len()
            };
            let breaks = usize::from(line < r.end.line);
            text.get(from.min(to)..to).map_or(0, grapheme_count) + breaks
        })
        .sum()
}

/// `n` rows as pixels. Exact up to 2²⁴ rows.
#[allow(clippy::cast_precision_loss, reason = "row counts stay far below 2^24")]
fn rows_px(n: usize, height: f32) -> f32 {
    n as f32 * height
}

/// The rows wholly above `px`.
fn whole_rows(px: f32, height: f32) -> usize {
    whole_cells(px / height)
}

/// The whole number `v` reaches down to, never below 0.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped at 0 first; rows and cells from pixels stay far below usize::MAX"
)]
fn whole_cells(v: f32) -> usize {
    v.floor().max(0.0) as usize
}

#[cfg(test)]
#[path = "pane_tests.rs"]
mod tests;
