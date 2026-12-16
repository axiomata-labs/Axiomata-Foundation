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

use std::collections::HashMap;
use std::ops::{Range as Bytes, RangeInclusive};
use std::time::Duration;

use crate::commands::{self, ClipboardText, Command, CommandContext};
use crate::document::{Document, Follower, Millis};
use crate::error::EditError;
use crate::fold::{FoldRange, FoldRanges, FoldState, NEAR_SCAN_LINES, indent_ranges_around};
use crate::layout::{
    GlideStrength, GutterMode, MAX_STICKY, MinimapInput, Point, Rows, Run, VisualLayout,
    WrapOptions, gutter_digits, indent_guides, line_label, minimap_layout, on_slider,
    scroll_for_click, scroll_for_slider, sticky_at,
};
use crate::lsp::LocationKind;
use crate::multicursor::map_pos;
use crate::position::{Pos, Range, Selection, floor_char_boundary};
use crate::syntax::paint::LineSpanList;
use crate::syntax::{Highlighter, SpanOptions};
use crate::text::{display_column, grapheme_count, word_at};
use crate::{Indent, detect_language, is_markdown, line_comment_for};

use super::decor::{
    Glide, MinimapInk, minimap_frame, minimap_ink, minimap_input, row_guides, sticky_candidates,
};
use super::frame::MinimapFrame;
use super::frame::{
    CursorShape, CursorStatus, FoldMark, Frame, FrameCursor, FrameMark, FrameRow, ImeContext,
    MarkKind, row_stretches,
};
use super::keys::{Effect, FoldKey, KeyAction, KeyInput, fold_key_action, key_action, typed};
use super::syntax_thread::{SyntaxThread, SyntaxWaker};

/// What the folds of a very long text were found to be near the lines asked about (L3d-11: each is a scan).
#[derive(Debug, Default)]
struct FoldMemo {
    /// The revision and tree they were found for.
    made_for: (u64, u64),
    /// The fold starting at a line, or none.
    starts: HashMap<usize, Option<FoldRange>>,
    /// The folds holding a line, innermost first.
    around: HashMap<usize, Vec<FoldRange>>,
}

/// One file open in the process: its document, shared by every pane on it.
pub struct OpenFile {
    doc: Document,
    highlighter: Option<Highlighter>,
    /// The parse on a thread of its own, and its bookmark in the document's changes (L3d-11).
    syntax: Option<(SyntaxThread, Follower)>,
    /// Where the text can fold: indentation, Markdown headings, the syntax tree's blocks (d2).
    ranges: FoldRanges,
    /// Counts the syntax trees put in: colours worked out before a new one are stale.
    colours: u64,
    /// Folds a very long text was scanned for, by line: kept for one revision and tree.
    fold_memo: FoldMemo,
    /// The trail of the last reload by an agent, numbered so each pane takes it in once (d3).
    trail: Option<findbar::FileTrail>,
    trail_count: u64,
    /// The language server this file is open on: its name there, its problems (d4).
    lsp: Option<language::FileLsp>,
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

/// The most cells the view keeps between the cursor and the pane's left or right edge when it scrolls to show it.
const REVEAL_ROOM: usize = 4;

/// How wide a tab counts when the text's indentation is read for folds: the editors' common width.
const FOLD_TAB: usize = 4;

/// The longest a parse is waited for when a caller asks to wait ([`OpenFile::settle_syntax`]).
const SETTLE_LIMIT: Duration = Duration::from_secs(10);

impl OpenFile {
    /// The file `name` (a path or a file name: its extension and name pick the language) with `text`;
    /// `indent_fallback` serves when the text shows no indentation of its own. Its syntax is parsed on a thread of
    /// its own: until the first tree is there, the text shows uncoloured.
    #[must_use]
    pub fn new(name: &str, text: &str, indent_fallback: Indent) -> Self {
        let mut doc = Document::new(text, indent_fallback);
        let first_line = doc.rope().line(0).unwrap_or_default().to_owned();
        let language = detect_language(name, &first_line);
        let mut highlighter = language.and_then(|language| Highlighter::follow(language, &mut doc));
        // Without a thread (none could be started) the highlighter parses on reading, as before.
        let syntax = highlighter.as_mut().and_then(|highlighter| {
            let thread =
                SyntaxThread::start(highlighter.language(), doc.rope().clone(), doc.revision())?;
            highlighter.parse_elsewhere();
            Some((thread, doc.follow()))
        });
        Self {
            doc,
            highlighter,
            syntax,
            ranges: FoldRanges::new(FOLD_TAB, is_markdown(name)),
            colours: 0,
            fold_memo: FoldMemo::default(),
            trail: None,
            trail_count: 0,
            lsp: None,
            comment_prefix: line_comment_for(name),
            active: None,
            next_pane: 0,
        }
    }

    /// Wakes `waker` (on the parse thread) whenever a new syntax tree is ready: the host then draws its panes again.
    pub fn set_syntax_waker(&self, waker: SyntaxWaker) {
        if let Some((thread, _)) = &self.syntax {
            thread.set_waker(waker);
        }
    }

    /// Whether a parse is on its way: the colours of what was typed last are still the old tree's.
    #[must_use]
    pub fn syntax_busy(&self) -> bool {
        self.syntax
            .as_ref()
            .is_some_and(|(thread, _)| thread.busy())
    }

    /// Waits until the syntax tree fits the text as it is (at most ten seconds): for tests and measurements, never a
    /// window.
    pub fn settle_syntax(&mut self) {
        let started = std::time::Instant::now();
        self.sync_syntax(Duration::ZERO);
        while self.syntax_busy() && started.elapsed() < SETTLE_LIMIT {
            self.sync_syntax(Duration::from_millis(50));
        }
    }

    /// Takes a tree the parse thread finished, if any, without waiting: whether one came — then the panes on the file
    /// are worth drawing again. A host calls it while [`OpenFile::syntax_busy`], each frame or when woken.
    pub fn poll_syntax(&mut self) -> bool {
        self.sync_syntax(Duration::ZERO)
    }

    /// Sends the parse thread what changed and takes a tree it finished, if any; waits up to `wait` for one. Whether a
    /// tree came.
    fn sync_syntax(&mut self, wait: Duration) -> bool {
        let (Some((thread, follower)), Some(highlighter)) =
            (&mut self.syntax, &mut self.highlighter)
        else {
            return false;
        };
        // The pane's own tree follows the text first, so a tree that comes now replaces one at the same revision.
        highlighter.update(&mut self.doc);
        let changes = self.doc.changes_since(follower);
        thread.send(self.doc.revision(), self.doc.rope().clone(), changes);
        let Some(fresh) = thread.take(wait) else {
            return false;
        };
        highlighter.install(fresh.tree);
        self.colours += 1;
        // The blocks of the new tree fold too (worked out on the thread); before the first, indentation alone.
        self.ranges.set_block_ranges(fresh.folds);
        true
    }

    /// Whether the text is so long that folds are looked for near the lines asked about, not worked out for all of
    /// it on every change (`FoldRanges::is_local`).
    fn folds_are_local(&self) -> bool {
        FoldRanges::is_local(&self.doc)
    }

    /// The fold that starts at `line`, if any.
    pub(crate) fn fold_at(&mut self, line: usize) -> Option<FoldRange> {
        if !self.folds_are_local() {
            return self.ranges.at(&self.doc, line);
        }
        // Found from the line by scanning: kept until the text or its tree changes, so a glide's frames cost nothing.
        self.fresh_fold_memo();
        if let Some(found) = self.fold_memo.starts.get(&line) {
            return *found;
        }
        let found = self.ranges.near(&self.doc, line);
        self.fold_memo.starts.insert(line, found);
        found
    }

    /// The folds that hold `line` (as header or hidden line), innermost first.
    pub(crate) fn folds_around(&mut self, line: usize) -> Vec<FoldRange> {
        if !self.folds_are_local() {
            return self.ranges.around(&self.doc, line);
        }
        self.fresh_fold_memo();
        if let Some(found) = self.fold_memo.around.get(&line) {
            return found.clone();
        }
        let found = indent_ranges_around(self.doc.rope(), line, FOLD_TAB, NEAR_SCAN_LINES);
        self.fold_memo.around.insert(line, found.clone());
        found
    }

    /// Forgets what was found for an older text or tree.
    fn fresh_fold_memo(&mut self) {
        let now = (self.doc.revision(), self.colours);
        if self.fold_memo.made_for != now {
            self.fold_memo = FoldMemo {
                made_for: now,
                ..FoldMemo::default()
            };
        }
    }

    /// Every fold of the text, in order of their start.
    pub(crate) fn all_folds(&mut self) -> Vec<FoldRange> {
        self.ranges.all(&self.doc)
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
            cursors: vec![Selection::cursor(Pos::new(0, 0))],
            goal: None,
            extra_goals: Vec::new(),
            follower: Some(self.doc.follow()),
            folds: FoldState::following(&mut self.doc),
            layout: VisualLayout::new(options.wrap_options(0)),
            options,
            metrics: None,
            scroll: 0.0,
            scroll_x: 0.0,
            widest: 0,
            ime_base: (0, 0),
            drag: None,
            glide: Glide::default(),
            glide_from: None,
            sticky_lines: Vec::new(),
            sticky_height: 0.0,
            minimap_grab: None,
            minimap_ink: None,
            find: crate::search::FindModel::new(),
            find_message: None,
            snippet: None,
            trail: None,
            // A trail from before this pane was opened is not shown in it.
            trail_seen: self.trail_count,
            lsp: language::LspPane::default(),
            vi: None,
        }
    }

    /// Closes `pane`: the document stops keeping its changes for it.
    pub fn close_pane(&mut self, mut pane: Pane) {
        if let Some(follower) = pane.follower.take() {
            self.doc.unfollow(follower);
        }
        pane.folds.stop_following(&mut self.doc);
        if let Some(vi) = pane.vi.take() {
            vi.close(&mut self.doc);
        }
        if let Some(session) = pane.snippet.take() {
            session.end(&mut self.doc);
        }
        let _ = pane.find.hide(&mut self.doc);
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
        // The thread ends with its sender, once it is done with what it parses.
        if let Some((_, follower)) = self.syntax.take() {
            self.doc.unfollow(follower);
        }
        self.doc
    }
}

/// How a pane lays its file out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the editor settings' own switches, one each"
)]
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
    /// The gutter has a column for fold marks.
    pub folding: bool,
    /// The headers of the blocks around the top line stay pinned above the text.
    pub sticky: bool,
    /// Guides at every indentation level.
    pub guides: bool,
    /// The minimap beside the text.
    pub minimap: bool,
    /// How the cursor glides to a new place; `None` jumps (off, or reduced motion).
    pub glide: Option<GlideStrength>,
    /// The worst problem's message after its line's text (d4).
    pub inline_problems: bool,
    /// Vi takes the keys ([`Pane::vi_key`]).
    pub vi: bool,
}

impl Default for PaneOptions {
    fn default() -> Self {
        Self {
            wrap: false,
            tab_size: 4,
            gutter: GutterMode::Absolute,
            brackets: true,
            cursor: CursorShape::Bar,
            folding: true,
            sticky: false,
            guides: false,
            minimap: false,
            glide: None,
            inline_problems: false,
            vi: false,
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
    /// The minimap's height, px; 0 without one.
    pub minimap_height: f32,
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
    /// ⌥ held: a click adds a cursor there, or takes away the one there (d3).
    pub alt: bool,
    /// ⌘ held (Ctrl off the Mac): a click goes to the definition, a move over a symbol shows it as a link (d4).
    pub primary: bool,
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
    /// `sel` and `extra` in one list: the cursors whose folds open when the rows are laid out (L3d-9).
    cursors: Vec<Selection>,
    goal: Option<usize>,
    extra_goals: Vec<Option<usize>>,
    follower: Option<Follower>,
    folds: FoldState,
    layout: VisualLayout,
    options: PaneOptions,
    metrics: Option<Metrics>,
    /// How far the text is scrolled down, px.
    scroll: f32,
    /// How far it is scrolled to the right, px; the frame moves by whole cells.
    scroll_x: f32,
    /// The widest row of the last frame, in cells: how far scrolling to the right goes.
    widest: usize,
    /// The line the input method's piece came from in the last frame, and where in it the piece began.
    ime_base: (usize, usize),
    drag: Option<Drag>,
    /// The cursor's glide (d2).
    glide: Glide,
    /// Where in the text the cursor was when the glide was last aimed.
    glide_from: Option<Pos>,
    /// The header lines pinned in the last frame, and how much of the view they cover, px.
    sticky_lines: Vec<usize>,
    sticky_height: f32,
    /// Where on the minimap's slider a drag holds it, px from its top; `None` while nothing is dragged there.
    minimap_grab: Option<f32>,
    /// The minimap's ink of the last frame and what it was worked out for.
    minimap_ink: Option<(decorate::MinimapKey, MinimapInk)>,
    /// The find bar's model, and what its last action had to tell (d3).
    find: crate::search::FindModel,
    find_message: Option<crate::search::FindMessage>,
    /// The snippet whose tab stops ⇥ walks.
    snippet: Option<crate::snippet::SnippetSession>,
    /// An agent's trail glowing, and the last one taken in.
    trail: Option<findbar::TrailGlow>,
    trail_seen: u64,
    /// The language server's menus, cards and requests of this pane (d4).
    lsp: language::LspPane,
    /// Vi, while the options say so (d5).
    vi: Option<crate::vi::ViMachine>,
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
        self.cursors = self.selections();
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
        self.cursors = self.selections();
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
            let rows = self
                .layout
                .current_for(&mut file.doc, &mut self.folds, &self.cursors);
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
        // A snippet's walk ends once the cursor left its stops; Esc ends it anyway.
        self.check_snippet(file, *command == Command::SingleCursor);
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
        self.lsp_input();
        // An open menu or card takes its keys first: ⇥ takes a completion before it walks a snippet.
        if let Some(outcome) = self.lsp_key(file, input, now)? {
            return Ok(outcome);
        }
        if self.snippet_key(file, input) {
            return Ok(KeyOutcome::Done);
        }
        if let Some(fold) = fold_key_action(input) {
            self.fold_key(file, fold);
            return Ok(KeyOutcome::Done);
        }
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
        self.lsp_input();
        // While the code actions' menu is open, what is typed narrows it.
        if self.lsp_narrow(&input.text) {
            return Ok(());
        }
        // A piece of another line than the one the last frame gave the input method: its places mean nothing here.
        let replace = input
            .replace
            .as_ref()
            .filter(|_| self.ime_base.0 == self.sel.head.line);
        if let Some(bytes) = replace {
            self.enter(file);
            let line = self.sel.head.line;
            let len = file.doc.rope().line(line).map_or(0, str::len);
            // The input method counts in the piece of the line the last frame gave it.
            let base = self.ime_base.1;
            let (start, end) = ((bytes.start + base).min(len), (bytes.end + base).min(len));
            let piece = Selection {
                anchor: Pos::new(line, start.min(end)),
                head: Pos::new(line, end.max(start)),
            };
            // A step of its own: undo takes the accent back to the letter it replaced. Continuing the typing step here
            // would rewrite the selection an older step restores, when the step on top is not this typing.
            file.doc.set_selections(piece, &[], false);
            self.leave(file);
        }
        self.run(file, &typed(input.text.clone()), now)?;
        // The menus decide at the next pump, where the server's trigger characters are known.
        // Only with a server, and not for an input method's piece: the menus answer typing.
        if file.lsp.is_some() && input.replace.is_none() {
            self.lsp.typed.push_str(&input.text);
        }
        Ok(())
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
            let rows = self
                .layout
                .current_for(&mut file.doc, &mut self.folds, &self.cursors);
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
        if mouse.kind == MouseKind::Up {
            self.drag = None;
            return;
        }
        if mouse.kind == MouseKind::Move {
            self.pointer_over(file, mouse);
            return;
        }
        // The surface counts cells from what it shows; the text may be scrolled to the right.
        let scrolled = rows_px(self.window().start, 1.0);
        self.lsp_input();
        self.enter(file);
        let at = {
            let rows = self
                .layout
                .current_for(&mut file.doc, &mut self.folds, &self.cursors);
            pos_at(rows, mouse.row, mouse.cell + scrolled)
        };
        if mouse.kind == MouseKind::Down && mouse.primary && !mouse.alt && mouse.clicks <= 1 {
            // ⌘-click: the cursor goes there and the definition is asked for.
            self.drag = None;
            file.doc.set_selection(Selection::cursor(at), false);
            self.leave(file);
            self.vi_follow_mouse(file);
            self.ask_locations(LocationKind::Definition, at);
            return;
        }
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
            MouseKind::Down if mouse.alt && mouse.clicks <= 1 => {
                // One cursor more, or one fewer; no drag follows.
                self.drag = None;
                Self::toggle_cursor_at(file, at);
            }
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
        self.vi_follow_mouse(file);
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

    /// Scrolls to the right by `dx` px (left is negative), as far as the widest row shown lets it; not while lines
    /// wrap.
    pub fn scroll_x_by(&mut self, dx: f32) {
        self.scroll_x += dx;
        self.clamp_scroll_x();
    }

    /// How far the text is scrolled to the right, in cells.
    #[must_use]
    pub fn scroll_x(&self) -> usize {
        whole_cells(self.scroll_x / self.cell_width())
    }

    fn cell_width(&self) -> f32 {
        self.metrics.map_or(1.0, |m| m.cell_width.max(1.0))
    }

    /// The cells of a row the frame shows: from the scrolled-to cell, as many as fit and one more.
    fn window(&self) -> Bytes<usize> {
        let start = if self.options.wrap {
            0
        } else {
            self.scroll_x()
        };
        let cells = self.metrics.map_or(0, |m| m.cells);
        start..start + cells + 1
    }

    /// The scroll to the right kept between none and the widest row ending at the pane's right edge, with the room
    /// [`Pane::reveal_cell`] keeps beside a cursor at its end; none at all while everything fits, or lines wrap.
    fn clamp_scroll_x(&mut self) {
        let cells = self.metrics.map_or(0, |m| m.cells);
        let reach = self.widest + 1;
        let max = if self.options.wrap || reach <= cells {
            0.0
        } else {
            rows_px(
                reach + (cells / 4).min(REVEAL_ROOM) - cells,
                self.cell_width(),
            )
        };
        self.scroll_x = self.scroll_x.clamp(0.0, max);
    }

    /// Measures the `shown` rows from `first_row` and keeps the scroll to the right within them: text that shrank,
    /// or shorter lines scrolled to, never leave the pane looking at nothing. Nothing to do while lines wrap.
    fn fit_scroll_x(&mut self, file: &mut OpenFile, first_row: usize, shown: usize) {
        if self.options.wrap || shown == 0 {
            return;
        }
        let tab_size = self.options.tab_size;
        let rows = self
            .layout
            .current_for(&mut file.doc, &mut self.folds, &self.cursors);
        let total = rows.total_rows();
        let first = first_row.min(total - 1);
        let last = (first + shown).min(total).saturating_sub(1);
        self.widest = (first..=last)
            .map(|row| row_width(rows, row, tab_size))
            .max()
            .unwrap_or(0);
        self.clamp_scroll_x();
    }

    /// Scrolls to the right or left just enough to show `cell` with a little room beside it.
    fn reveal_cell(&mut self, cell: usize) {
        let Some(m) = self.metrics else {
            return;
        };
        if self.options.wrap || m.cells == 0 {
            return;
        }
        let room = (m.cells / 4).min(REVEAL_ROOM);
        let first = self.scroll_x();
        if cell < first + room {
            self.scroll_x = rows_px(cell.saturating_sub(room), self.cell_width());
        } else if cell + room >= first + m.cells {
            self.scroll_x = rows_px(cell + room + 1 - m.cells, self.cell_width());
        }
        self.widest = self.widest.max(cell + 1);
    }

    /// Scrolls so `row` (with its fraction) is at the top: the scroll bar.
    pub fn scroll_to_row(&mut self, file: &mut OpenFile, row: f32) {
        self.scroll = row * self.row_height();
        self.clamp_scroll(file);
    }

    /// Puts the cursor at the start of `line` (from 0, clamped into the text) and scrolls it to a third of the way
    /// down the view: a jump from a list of matches, a diagnostic, a line given on opening.
    pub fn go_to_line(&mut self, file: &mut OpenFile, line: usize) {
        self.go_to(file, Pos::new(line, 0));
    }

    /// Puts the cursor at `at`, clamped into the text, and scrolls its line as [`Pane::go_to_line`] does: a place a
    /// language server named in another file.
    pub fn go_to(&mut self, file: &mut OpenFile, at: Pos) {
        self.enter(file);
        let rope = file.doc.rope();
        let line = at.line.min(rope.line_count() - 1);
        let start = rope.offset_at(Pos::new(line, 0)).unwrap_or_default();
        let length = rope.line(line).map_or(0, str::len);
        let at = rope.pos_at(start + at.col.min(length));
        file.doc.set_selection(Selection::cursor(at), false);
        self.leave(file);
        let row = self
            .layout
            .current_for(&mut file.doc, &mut self.folds, &self.cursors)
            .cursor_cell(self.sel.head)
            .row;
        // A third down, and at least below the headers that may stick above it.
        let third = self.metrics.map_or(0, |m| {
            (m.rows / 3).max(MAX_STICKY.min(m.rows.saturating_sub(1)))
        });
        self.scroll = rows_px(row.saturating_sub(third), self.row_height());
        self.clamp_scroll(file);
    }

    fn row_height(&self) -> f32 {
        self.metrics.map_or(1.0, |m| m.row_height.max(1.0))
    }

    /// The scroll kept between the top and the last row standing at the top.
    fn clamp_scroll(&mut self, file: &mut OpenFile) {
        let total = self
            .layout
            .current_for(&mut file.doc, &mut self.folds, &self.cursors)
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
        // Above the headers pinned over the text counts as out of view too.
        if top < self.scroll + self.sticky_height {
            self.scroll = (top - self.sticky_height).max(0.0);
        } else if bottom > self.scroll + view {
            self.scroll = bottom - view;
        }
    }

    fn reveal_cursor(&mut self, file: &mut OpenFile) {
        let at = self
            .layout
            .current_for(&mut file.doc, &mut self.folds, &self.cursors)
            .cursor_cell(self.sel.head);
        self.reveal_row(at.row);
        self.reveal_cell(at.cell);
        self.clamp_scroll(file);
    }

    /// The picture of the pane as it is now.
    pub fn frame(&mut self, file: &mut OpenFile) -> Frame {
        // Vi starts, or ends (closing an Insert session's undo group), as soon as the options say so.
        self.vi_ready(file);
        self.catch_up(file);
        // A tree the parse thread finished since the last frame (L3d-11); never waited for.
        file.sync_syntax(Duration::ZERO);
        // Another pane may have shortened the text since this one scrolled.
        self.clamp_scroll(file);
        let height = self.row_height();
        let shown = self.metrics.map_or(0, |m| m.shown);
        let first_row = whole_rows(self.scroll, height);
        let offset = self.scroll - rows_px(first_row, height);
        let head = self.sel.head;
        let selections = self.selections();
        let options = self.options;
        self.fit_scroll_x(file, first_row, shown);
        let window = self.window();
        let rows = self
            .layout
            .current_for(&mut file.doc, &mut self.folds, &self.cursors);
        let total_rows = rows.total_rows();
        let first_row = first_row.min(total_rows - 1);
        let last_row = (first_row + shown).min(total_rows).saturating_sub(1);
        let spans = match (&mut file.highlighter, shown) {
            (Some(highlighter), 1..) => visible_spans(
                highlighter,
                rows,
                rows.row_slice(first_row).line..=rows.row_slice(last_row).line,
                options.brackets,
            ),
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
                window.clone(),
                |line| folds.hidden_between(doc, line, head.line),
            )
        };
        let visible = |row: usize| shown > 0 && (first_row..=last_row).contains(&row);
        let cursors = selections
            .iter()
            .map(|sel| rows.cursor_cell(sel.head))
            .filter(|cell| visible(cell.row) && window.contains(&cell.cell))
            .map(|cell| FrameCursor {
                row: cell.row,
                cell: cell.cell - window.start,
                shape: options.cursor,
            })
            .collect();
        let marks = if shown == 0 {
            Vec::new()
        } else {
            selection_marks(rows, &selections, first_row..=last_row, &window)
        };
        let line_text = rows.line_text(head.line);
        let (ime, ime_base) = ime_context(line_text, self.sel);
        self.ime_base = (head.line, ime_base);
        let ime = Some(ime);
        let status = CursorStatus {
            line: head.line + 1,
            column: display_column(line_text, head.col, options.tab_size) + 1,
            selected: selections
                .iter()
                .map(|sel| selected_chars(rows, sel.range()))
                .sum(),
            changed_by: None,
            problems: None,
            lsp_note: self.lsp.note.clone(),
        };
        let mut frame = Frame {
            first_row,
            offset,
            total_rows,
            rows: frame_rows,
            gutter_cells: digits,
            cursors,
            marks,
            ime,
            status,
            folding: options.folding,
            ..Frame::default()
        };
        self.decorate(file, &mut frame, &window);
        frame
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
    window: Bytes<usize>,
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
                    window.clone(),
                ),
                gutter,
                current: slice.line == cursor_line,
                ..FrameRow::default()
            }
        })
        .collect()
}

/// The selected runs of `selections` on the rows `shown`, cut to the cells `window` and counted from its left edge.
fn selection_marks(
    rows: Rows<'_>,
    selections: &[Selection],
    shown: RangeInclusive<usize>,
    window: &Bytes<usize>,
) -> Vec<FrameMark> {
    selections
        .iter()
        .filter(|sel| !sel.is_cursor())
        .flat_map(|sel| rows.selection_runs(sel.range(), *shown.start(), *shown.end()))
        .filter_map(|run| {
            let (from, to) = (run.from.max(window.start), run.to.min(window.end));
            (from < to).then(|| FrameMark {
                run: Run {
                    row: run.row,
                    from: from - window.start,
                    to: to - window.start,
                },
                kind: MarkKind::Selection,
            })
        })
        .collect()
}

/// Lines longer than this, in bytes, are drawn uncoloured: colouring one costs more than a frame (L3d-11), as other
/// editors stop there too.
pub const LONG_LINE: usize = 20_000;

/// The colours of `lines`, leaving out every line longer than [`LONG_LINE`].
fn visible_spans(
    highlighter: &mut Highlighter,
    rows: Rows<'_>,
    lines: RangeInclusive<usize>,
    brackets: bool,
) -> LineSpanList {
    let options = SpanOptions { brackets };
    let mut out = Vec::new();
    let mut from = None;
    let last = *lines.end();
    for line in lines {
        if rows.line_text(line).len() > LONG_LINE {
            if let Some(start) = from.take() {
                out.extend(highlighter.spans(start, line - 1, options).lines);
            }
        } else if from.is_none() {
            from = Some(line);
        }
    }
    if let Some(start) = from {
        out.extend(highlighter.spans(start, last, options).lines);
    }
    out
}

/// How many cells row `row` takes, its indent included.
fn row_width(rows: Rows<'_>, row: usize, tab_size: usize) -> usize {
    let slice = rows.row_slice(row);
    let text = rows.line_text(slice.line);
    slice.indent + display_column(text, slice.end, tab_size)
        - display_column(text, slice.start, tab_size)
}

/// How much of the cursor's line an input method sees on each side of the selection, in bytes: enough for any
/// composition, and a line of megabytes is not copied each frame.
const IME_REACH: usize = 512;

/// The input method's piece of `line` around `sel`, and where it begins in the line.
fn ime_context(line: &str, sel: Selection) -> (ImeContext, usize) {
    let selected = ime_selection(sel, line.len());
    // The piece begins at a multiple of the reach, so typing does not move it: an input method may keep places in it
    // from one keystroke to the next.
    let from = floor_char_boundary(
        line,
        selected.start.saturating_sub(IME_REACH) / IME_REACH * IME_REACH,
    );
    let mut to = (selected.end + IME_REACH).min(line.len());
    while !line.is_char_boundary(to) {
        to += 1;
    }
    let context = ImeContext {
        text: line[from..to].to_owned(),
        selection: selected.start - from..selected.end - from,
    };
    (context, from)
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

#[path = "pane_decor.rs"]
mod decorate;
pub use decorate::GutterHit;

pub use language::{HOVER_GRACE_MS, HOVER_MS, LspDo, RESOLVE_WAIT_MS};

pub use modal::{ViHost, ViKeyOutcome};

#[path = "pane_vi.rs"]
mod modal;

#[path = "pane_lsp.rs"]
mod language;

#[path = "pane_find.rs"]
mod findbar;
pub use findbar::{FindView, TRAIL_MS};

#[cfg(test)]
#[path = "pane_tests.rs"]
mod tests;
