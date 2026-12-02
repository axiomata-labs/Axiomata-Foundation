//! The Vi machine (Axiomata-OS `editor/vi/machine.ts`, `rust-core.md` W1–W3): keys in, edits, cursor moves and effects
//! out — for one open document.
//!
//! * **Modes**: Normal, Insert, Replace, Visual (characters, lines, block).
//! * **Commands** are parsed from the keys typed so far ([`super::parse`]) and run once whole. A change — an operator,
//!   `x`, `p`, `o` … — is one undo step, including the Insert session it may start (`cw` + typing + Esc).
//! * **`.`** replays the last change's keys (with a new count if one is typed); a Visual change replays on as many
//!   characters/lines from the cursor.
//! * **Macros** are keys in a register (`q`/`@`), in Vim's notation.
//! * **Context in, outcome out** (W3): every key comes with the document and a [`ViEnv`] — the screen, the folds,
//!   the clipboard, the shared registers — and [`ViMachine::feed`] answers with the [`ViEffect`]s the surface carries
//!   out. The clipboard answers at once (W2), so nothing waits.
//!
//! Marks follow the text through a bookmark in the document's changes ([`crate::Follower`]), read before every use;
//! [`ViMachine::close`] gives it back.

mod normal;
mod operators;
mod repeat;
mod visual;

use std::collections::VecDeque;

use crate::document::{Document, Follower};
use crate::position::{Pos, Range, Selection};
use crate::syntax::Highlighter;

use super::cmdline::CmdlineKind;
use super::cmdmode::{CmdlineStatus, CommandMode};
use super::insert::InsertSession;
use super::keys::{ViKey, keys_to_text, parse_keys};
use super::marks::Marks;
use super::message::ViMessage;
use super::motions::{
    MotionResult, MotionSpec, MotionState, ViContext, is_linewise_motion, landing, motion,
};
use super::options::{SetOption, SetValue};
use super::parse::{Body, ParseMode, ParseResult, Parsed, Target, parse};
use super::regions::{Region, VisualMode, VisualSize, visual_region};
use super::registers::{Clipboard, ReadOnly, RegisterContent, Store};
use super::scan::clamp_normal;
use super::scroll::ScrollTo;
use super::shared::ViShared;

/// The machine's modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ViMode {
    /// Normal mode.
    #[default]
    Normal,
    /// Insert mode.
    Insert,
    /// Replace mode (`R`).
    Replace,
    /// A Visual mode.
    Visual(VisualMode),
}

impl ViMode {
    /// Whether an Insert or Replace session is running.
    #[must_use]
    pub fn is_inserting(self) -> bool {
        matches!(self, Self::Insert | Self::Replace)
    }
}

/// The cursor's shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CursorShape {
    /// Normal and Visual modes.
    Block,
    /// Insert mode.
    Bar,
    /// Replace mode.
    Underline,
}

/// What a `z` fold command asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FoldAction {
    /// `zc`.
    Close,
    /// `zo`.
    Open,
    /// `za`.
    Toggle,
    /// `zM`.
    CloseAll,
    /// `zR`.
    OpenAll,
}

/// The language server's places `gri`, `grt` and `grr` ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LocationKind {
    /// `gri`: implementations.
    Implementation,
    /// `grt`: the type's definition.
    TypeDefinition,
    /// `grr`: uses.
    References,
}

/// What the machine asks the surface (or its owner) to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViEffect {
    /// Ring the bell: a key that does nothing here.
    Bell,
    /// `zt zz zb` and friends: put `line` at the top, centre or bottom of the view.
    Scroll {
        /// The line.
        line: usize,
        /// Where.
        to: ScrollTo,
    },
    /// Scroll the view by lines (Ctrl-e/y/d/u/f/b).
    ScrollLines {
        /// Lines down (positive) or up.
        delta: isize,
    },
    /// `:w`.
    Save,
    /// `:q`, `:q!`.
    Quit {
        /// Without saving.
        force: bool,
    },
    /// `:wq`, `:x`, `ZZ`.
    SaveQuit,
    /// `:e!`: the file as it is on disk, dropping the changes.
    Reload,
    /// `:format`: the surface formats the file.
    Format,
    /// `grn` (no name: the surface asks for one) or `:rename {name}`.
    Rename {
        /// The new name, if typed.
        name: Option<String>,
    },
    /// `gra` and `:action`: code actions at the cursor, or for the Visual selection.
    CodeAction {
        /// The selection, if any.
        range: Option<Range>,
    },
    /// `:set wrap`, `:set nu` … — the surface's own options, for this editor only.
    Set {
        /// Which.
        option: SetOption,
        /// On, off or the other way.
        value: SetValue,
    },
    /// `]c`/`[c` in a diff: the next or previous hunk.
    Hunk {
        /// Forward.
        forward: bool,
    },
    /// `]d`/`[d`: the next or previous problem a language server reported.
    Problem {
        /// Forward.
        forward: bool,
    },
    /// `gd`: the definition of the symbol under the cursor.
    Definition,
    /// `K`: hover information.
    Hover,
    /// `gri` / `grt` / `grr`.
    Locations(LocationKind),
    /// `gf`: the file whose name is under the cursor. The name is the document's text — untrusted (an absolute
    /// path, `..`, `~`, a URL): the host resolves it against a root and opens it only through `axiomata-files`.
    OpenFile,
    /// A file mark (`'A`) that belongs to another file — from a plain motion on a surface with a file of its own,
    /// never a read-only one. Key and place come from `editor-vi.json`, a file anyone could edit: the host parses
    /// the key into its root and path itself (never joins it into a path; an unknown root is no match), opens the
    /// file only through `axiomata-files`, clamps `at` into it, and deals with unsaved changes before it switches.
    /// Replayed keys (`.`, a macro) stop at this effect.
    FileMark {
        /// The host's key for the file.
        file: String,
        /// Where in it.
        at: Pos,
    },
    /// `<C-o>`/`<C-i>` with nothing further in this document's jump list: the surface may go on along a history
    /// across files; one without rings the bell.
    JumpOut {
        /// Ctrl-i (forward) rather than Ctrl-o.
        forward: bool,
    },
    /// `zc zo za zR zM`: folds are the surface's.
    Fold(FoldAction),
}

/// What a key needs besides the document (W3).
pub struct ViEnv<'a> {
    /// The screen, the folds and the normal key map's context.
    pub ctx: ViContext<'a>,
    /// What every machine shares.
    pub shared: &'a mut ViShared,
    /// The Mac clipboard; `None` keeps the clipboard registers to themselves.
    pub clipboard: Option<&'a mut dyn Clipboard>,
    /// The document's syntax tree, for `if af ic ac ia aa`.
    pub syntax: Option<&'a mut Highlighter>,
    /// A diff or other read-only surface: moving, selecting and yanking only.
    pub read_only: bool,
    /// For `"%`.
    pub file_name: &'a str,
    /// For the file marks `A`–`Z`.
    pub file_key: Option<&'a str>,
}

impl std::fmt::Debug for ViEnv<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ViEnv")
            .field("ctx", &self.ctx)
            .field("read_only", &self.read_only)
            .field("file_name", &self.file_name)
            .field("file_key", &self.file_key)
            .finish_non_exhaustive()
    }
}

impl ViEffect {
    /// Whether the effect ends what `.` or a macro replays: a failure, or the surface leaving or reloading the file.
    fn ends_replay(&self) -> bool {
        matches!(
            self,
            Self::Bell
                | Self::FileMark { .. }
                | Self::OpenFile
                | Self::Quit { .. }
                | Self::SaveQuit
                | Self::Reload
        )
    }
}

/// Most replayed keys (`.`, macros) one typed key may run: a macro that calls itself stops here.
pub const MAX_REPLAYED_KEYS: usize = 1_000_000;

/// The most text a put (`p` with a count) or a repeated insert may make, in bytes.
pub const MAX_PUT_BYTES: usize = 64 * 1024 * 1024;

/// What one feed did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[must_use = "the effects are for the surface to carry out"]
pub struct ViOutput {
    /// The effects, in order.
    pub effects: Vec<ViEffect>,
}

/// What the mode pill shows: the mode, a half-typed command, a recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViStatus {
    /// The mode.
    pub mode: ViMode,
    /// The keys of a command not yet whole, in Vim's notation.
    pub pending: String,
    /// The register a macro is being recorded into.
    pub recording: Option<char>,
    /// The command line, while it is open.
    pub cmdline: Option<CmdlineStatus>,
    /// The last message, shown until the next key.
    pub message: Option<ViMessage>,
}

/// One feed's working set: the document, the environment and the effects gathered so far.
pub(in crate::vi) struct Run<'r, 'e> {
    pub(in crate::vi) doc: &'r mut Document,
    pub(in crate::vi) env: &'r mut ViEnv<'e>,
    pub(in crate::vi) effects: Vec<ViEffect>,
    /// An effect since the replayed key began ends what `.` or a macro replays.
    pub(in crate::vi) stop_replay: bool,
}

impl Run<'_, '_> {
    pub(in crate::vi) fn bell(&mut self) {
        self.effect(ViEffect::Bell);
    }

    pub(in crate::vi) fn effect(&mut self, effect: ViEffect) {
        self.stop_replay |= effect.ends_replay();
        self.effects.push(effect);
    }

    pub(in crate::vi) fn tab_size(&self) -> usize {
        self.env.ctx.cmd.tab_size
    }

    /// Register `name`'s content, the read-only ones and the clipboard included.
    pub(in crate::vi) fn register(&mut self, name: char) -> Option<RegisterContent> {
        let shared = &*self.env.shared;
        let read_only = ReadOnly {
            inserted: &shared.last_inserted,
            file_name: self.env.file_name,
            command: shared.search.last_ex.as_deref().unwrap_or(""),
            search: shared
                .search
                .last
                .as_ref()
                .map_or("", |s| s.pattern.as_str()),
        };
        shared.registers.get(
            name,
            self.env
                .clipboard
                .as_deref_mut()
                .map(|c| c as &mut dyn Clipboard),
            &read_only,
        )
    }

    /// Stores a yank or a delete.
    pub(in crate::vi) fn store(
        &mut self,
        name: Option<char>,
        content: RegisterContent,
        how: Store,
    ) {
        let clipboard = self
            .env
            .clipboard
            .as_deref_mut()
            .map(|c| c as &mut dyn Clipboard);
        self.env.shared.registers.put(name, content, how, clipboard);
    }
}

/// A key waiting in the queue, and whether it is replayed (`.`, a macro) rather than typed.
#[derive(Debug, Clone)]
pub(in crate::vi) struct Queued {
    key: ViKey,
    replay: bool,
}

/// The last change, as keys to replay (`.`).
#[derive(Debug, Clone, Default)]
pub(in crate::vi) struct Change {
    pub register: Option<char>,
    pub count: Option<usize>,
    pub plain: Vec<ViKey>,
    /// Keys typed in the Insert session the change started, ending with `<Esc>`.
    pub insert: Vec<ViKey>,
    /// For a Visual change: how much it covered.
    pub visual: Option<VisualSize>,
}

/// The last Visual selection, for `gv`.
#[derive(Debug, Clone, Copy)]
pub(in crate::vi) struct LastVisual {
    pub mode: VisualMode,
    pub anchor: Pos,
    pub head: Pos,
}

/// A macro being recorded.
#[derive(Debug, Clone)]
pub(in crate::vi) struct Recording {
    pub register: char,
    pub keys: Vec<ViKey>,
}

/// Commands that change the text — recorded for `.`, refused on a read-only surface.
const CHANGE_COMMANDS: &[&str] = &[
    "x", "X", "s", "S", "D", "C", "p", "P", "gp", "gP", "J", "gJ", "~", "r", "i", "a", "I", "A",
    "gi", "gI", "o", "O", "R", "<C-a>", "<C-x>", "cs", "ds",
];

/// The Vi machine of one document.
#[derive(Debug)]
pub struct ViMachine {
    pub(in crate::vi) mode: ViMode,
    pub(in crate::vi) pending: Vec<ViKey>,
    queue: VecDeque<Queued>,
    pub(in crate::vi) visual_anchor: Pos,
    /// Visual block after `$`: every line to its end.
    pub(in crate::vi) block_to_end: bool,
    pub(in crate::vi) last_visual: Option<LastVisual>,
    /// The display column `j`/`k` aim for.
    pub(in crate::vi) goal: Option<usize>,
    pub(in crate::vi) marks: Marks,
    follower: Option<Follower>,
    pub(in crate::vi) last_change: Option<Change>,
    /// The change being recorded while its Insert session runs.
    pub(in crate::vi) change_in_progress: Option<Change>,
    /// Ctrl-o in Insert mode: one Normal command, then back.
    pub(in crate::vi) one_shot: bool,
    pub(in crate::vi) recording: Option<Recording>,
    pub(in crate::vi) insert: Option<InsertSession>,
    /// `<C-r>` in Insert mode waits for a register name.
    pub(in crate::vi) ctrl_r: bool,
    /// The command line and `:s///c`.
    pub(in crate::vi) cmd: CommandMode,
    /// The last message (`E486: Pattern not found`), shown until the next key.
    pub(in crate::vi) message: Option<ViMessage>,
}

impl ViMachine {
    /// A machine for `doc`, in Normal mode with the cursor on a character.
    pub fn new(doc: &mut Document) -> Self {
        let at = clamp_normal(doc.rope(), doc.selection().head);
        doc.set_selection(Selection::cursor(at), false);
        Self {
            mode: ViMode::Normal,
            pending: Vec::new(),
            queue: VecDeque::new(),
            visual_anchor: Pos::default(),
            block_to_end: false,
            last_visual: None,
            goal: None,
            marks: Marks::default(),
            follower: Some(doc.follow()),
            last_change: None,
            change_in_progress: None,
            one_shot: false,
            recording: None,
            insert: None,
            ctrl_r: false,
            cmd: CommandMode::default(),
            message: None,
        }
    }

    /// Detaches from the document: the bookmark goes back, and an Insert session's open undo group is closed.
    pub fn close(mut self, doc: &mut Document) {
        if let Some(follower) = self.follower.take() {
            doc.unfollow(follower);
        }
        if doc.in_undo_group() {
            doc.end_undo_group();
        }
    }

    // ------------------------------------------------------------------ feeding

    /// One key, as typed.
    pub fn feed(&mut self, doc: &mut Document, env: &mut ViEnv<'_>, key: ViKey) -> ViOutput {
        self.queue.push_back(Queued { key, replay: false });
        let mut run = Run {
            doc,
            env,
            effects: Vec::new(),
            stop_replay: false,
        };
        self.drain(&mut run);
        ViOutput {
            effects: run.effects,
        }
    }

    /// Keys in Vim notation (tests, macros): `ciwfoo<Esc>`.
    pub fn feed_keys(
        &mut self,
        doc: &mut Document,
        env: &mut ViEnv<'_>,
        notation: &str,
    ) -> ViOutput {
        let mut out = ViOutput::default();
        for key in parse_keys(notation) {
            out.effects.extend(self.feed(doc, env, key).effects);
        }
        out
    }

    /// Puts `keys` first in the queue, as replayed keys.
    pub(in crate::vi) fn replay(&mut self, keys: Vec<ViKey>) {
        for key in keys.into_iter().rev() {
            self.queue.push_front(Queued { key, replay: true });
        }
    }

    fn drain(&mut self, run: &mut Run<'_, '_>) {
        let mut replayed = 0usize;
        while let Some(next) = self.queue.pop_front() {
            if next.replay {
                replayed += 1;
                if replayed > MAX_REPLAYED_KEYS {
                    // A macro that runs itself again and again: stopped, as a failure stops it in Vim.
                    self.drop_replay();
                    run.bell();
                    continue;
                }
            } else if let Some(recording) = &mut self.recording {
                recording.keys.push(next.key.clone());
            }
            run.stop_replay = false;
            self.step(run, next.key);
            // A failure, or a change of file, ends what `.` or a macro was replaying (Vim: an error aborts a
            // macro); keys typed after it stay.
            if next.replay && run.stop_replay {
                self.drop_replay();
            }
        }
    }

    /// The queue, left empty for keys run inside (`:normal`).
    pub(in crate::vi) fn take_queue(&mut self) -> VecDeque<Queued> {
        std::mem::take(&mut self.queue)
    }

    /// The queue `take_queue` took, back behind whatever is still queued.
    pub(in crate::vi) fn restore_queue(&mut self, outer: VecDeque<Queued>) {
        self.queue.extend(outer);
    }

    /// Throws away the replayed keys still queued.
    fn drop_replay(&mut self) {
        self.queue.retain(|queued| !queued.replay);
    }

    /// Runs the replayed keys at the front of the queue now (`:normal`'s `.` and `@q`), within the budget.
    pub(in crate::vi) fn drain_replay(&mut self, run: &mut Run<'_, '_>) {
        let mut replayed = 0usize;
        while self.queue.front().is_some_and(|q| q.replay) {
            let Some(next) = self.queue.pop_front() else {
                break;
            };
            replayed += 1;
            if replayed > MAX_REPLAYED_KEYS {
                self.drop_replay();
                run.bell();
                return;
            }
            run.stop_replay = false;
            self.step(run, next.key);
            if run.stop_replay {
                self.drop_replay();
            }
        }
    }

    pub(in crate::vi) fn step(&mut self, run: &mut Run<'_, '_>, key: ViKey) {
        self.message = None;
        if self.cmd.is_active() {
            self.cmdline_key(run, &key);
            return;
        }
        if self.mode.is_inserting() {
            self.insert_key(run, &key);
            return;
        }
        let is_escape = key.is_escape();
        self.pending.push(key);
        let mode = if self.is_visual() {
            ParseMode::Visual
        } else {
            ParseMode::Normal
        };
        match parse(&self.pending, mode, self.recording.is_some()) {
            ParseResult::Incomplete => {}
            ParseResult::Invalid => {
                self.pending.clear();
                if !is_escape {
                    run.bell();
                }
            }
            ParseResult::Done(cmd) => {
                self.pending.clear();
                self.execute(run, &cmd);
            }
        }
    }

    // ------------------------------------------------------------------ status

    /// The mode.
    #[must_use]
    pub fn mode(&self) -> ViMode {
        self.mode
    }

    /// Whether a Visual mode is on.
    #[must_use]
    pub fn is_visual(&self) -> bool {
        matches!(self.mode, ViMode::Visual(_))
    }

    /// The cursor's shape.
    #[must_use]
    pub fn cursor_shape(&self) -> CursorShape {
        match self.mode {
            ViMode::Insert => CursorShape::Bar,
            ViMode::Replace => CursorShape::Underline,
            _ => CursorShape::Block,
        }
    }

    /// What the mode pill shows.
    #[must_use]
    pub fn status(&self) -> ViStatus {
        ViStatus {
            mode: self.mode,
            pending: keys_to_text(&self.pending),
            recording: self.recording.as_ref().map(|r| r.register),
            cmdline: self.cmdline_status(),
            message: self.message.clone(),
        }
    }

    /// The Visual selection, for drawing; `None` outside Visual mode.
    #[must_use]
    pub fn visual_region(&self, doc: &Document, tab_size: usize) -> Option<Region> {
        let ViMode::Visual(mode) = self.mode else {
            return None;
        };
        Some(visual_region(
            doc.rope(),
            mode,
            self.visual_anchor,
            doc.selection().head,
            self.block_to_end,
            tab_size,
        ))
    }

    /// A click: the cursor goes to `at` (on a character in Normal mode), leaving Visual mode; a pending command is
    /// dropped. Insert mode stays Insert, but what was typed no longer repeats and the next typing is a step of its
    /// own, as after an arrow key.
    pub fn place_cursor(&mut self, doc: &mut Document, at: Pos) {
        self.pending.clear();
        if self.is_visual() {
            self.mode = ViMode::Normal;
        }
        if self.mode.is_inserting() {
            self.moved_from_outside(doc);
        }
        let at = if self.mode.is_inserting() {
            at
        } else {
            clamp_normal(doc.rope(), at)
        };
        doc.set_selection(Selection::cursor(at), true);
        self.goal = None;
    }

    /// The surface moved the cursor inside Insert mode itself (a snippet's ⇥): the Insert no longer repeats.
    pub fn insert_jumped(&mut self) {
        if self.mode.is_inserting() {
            self.break_repeat();
        }
    }

    /// A mouse drag from `anchor` to `head`: characterwise Visual mode over it.
    pub fn select_visual(&mut self, doc: &mut Document, anchor: Pos, head: Pos) {
        self.pending.clear();
        if self.mode.is_inserting() {
            return;
        }
        self.visual_anchor = clamp_normal(doc.rope(), anchor);
        if !self.is_visual() {
            self.mode = ViMode::Visual(VisualMode::Char);
        }
        let head = clamp_normal(doc.rope(), head);
        doc.set_selection(
            Selection {
                anchor: self.visual_anchor,
                head,
            },
            true,
        );
    }

    // ------------------------------------------------------------------ helpers

    /// The marks, moved with every change since they were last read.
    pub(in crate::vi) fn marks(&mut self, doc: &mut Document) -> &mut Marks {
        if let Some(follower) = &self.follower {
            for change in doc.changes_since(follower) {
                self.marks.follow(&change);
            }
        }
        &mut self.marks
    }

    pub(in crate::vi) fn cursor(run: &Run<'_, '_>) -> Pos {
        run.doc.selection().head
    }

    /// Puts the cursor at `p` (on a character outside Insert), keeping the Visual anchor; forgets the goal column
    /// unless `keep_goal`.
    pub(in crate::vi) fn set_cursor(&mut self, run: &mut Run<'_, '_>, p: Pos, keep_goal: bool) {
        let at = if self.mode.is_inserting() {
            p
        } else {
            clamp_normal(run.doc.rope(), p)
        };
        let sel = if self.is_visual() {
            Selection {
                anchor: self.visual_anchor,
                head: at,
            }
        } else {
            Selection::cursor(at)
        };
        run.doc.set_selection(sel, true);
        if !keep_goal {
            self.goal = None;
        }
    }

    fn is_change(cmd: &Parsed) -> bool {
        match cmd.body {
            Body::Operator { op, .. } => op != "y",
            Body::Command { name, .. } => CHANGE_COMMANDS.contains(&name),
            Body::Motion { .. } => false,
        }
    }

    /// Whether the command waits for a pattern typed on the command line (`/`, `?`, `d/`): the command line's.
    fn waits_for_search(cmd: &Parsed) -> Option<CmdlineKind> {
        match cmd.body {
            Body::Motion { name, .. }
            | Body::Operator {
                target: Target::Motion { name, .. },
                ..
            } => match name {
                "/" => Some(CmdlineKind::Forward),
                "?" => Some(CmdlineKind::Backward),
                _ => None,
            },
            Body::Operator { .. } | Body::Command { .. } => None,
        }
    }

    pub(in crate::vi) fn begin_change(
        &mut self,
        run: &mut Run<'_, '_>,
        cmd: &Parsed,
        visual: Option<VisualSize>,
    ) {
        self.change_in_progress = Some(Change {
            register: cmd.register,
            count: cmd.count,
            plain: cmd.plain.clone(),
            insert: Vec::new(),
            visual,
        });
        if !run.doc.in_undo_group() {
            run.doc.begin_undo_group(None);
        }
    }

    pub(in crate::vi) fn execute(&mut self, run: &mut Run<'_, '_>, cmd: &Parsed) {
        if let Some(kind) = Self::waits_for_search(cmd) {
            // `/`, `?`, `d/` …: the command runs once its pattern is typed.
            if Self::is_change(cmd) && run.env.read_only {
                run.bell();
                return;
            }
            self.open_cmdline(run, kind, "", Some(cmd.clone()));
            return;
        }
        if self.is_visual() {
            self.execute_visual(run, cmd);
            return;
        }
        let change = Self::is_change(cmd);
        if change && run.env.read_only {
            run.bell();
            return;
        }
        if change {
            self.begin_change(run, cmd, None);
        }
        self.execute_normal(run, cmd);
        // `:` opened the command line: Ctrl-o's way back to Insert waits until it closes.
        if self.cmd.is_active() {
            return;
        }
        if !self.mode.is_inserting() {
            if change {
                self.finish_change(run);
            }
            self.end_step(run.doc);
            self.after_command(run);
        }
    }

    /// After a Normal command done from Insert with Ctrl-o: back to Insert.
    /// A Visual mode started there (`<C-o>v`) comes back once it ends.
    pub(in crate::vi) fn after_command(&mut self, run: &mut Run<'_, '_>) {
        if !self.one_shot || self.mode.is_inserting() || self.is_visual() {
            return;
        }
        self.one_shot = false;
        let at = Self::cursor(run);
        self.enter_insert(run, at, 1, false);
    }

    pub(in crate::vi) fn finish_change(&mut self, run: &mut Run<'_, '_>) {
        let Some(change) = self.change_in_progress.take() else {
            return;
        };
        self.last_change = Some(change);
        let at = Self::cursor(run);
        self.marks(run.doc).set('.', at);
    }

    fn execute_normal(&mut self, run: &mut Run<'_, '_>, cmd: &Parsed) {
        match cmd.body {
            Body::Motion { name, ch } => self.move_by(run, MotionSpec { name, ch }, cmd.count),
            Body::Operator { op, target, ch } => {
                self.operator_on_target(run, op, target, cmd.count, cmd.register, ch);
            }
            Body::Command { name, ch, ch2 } => self.command(run, name, ch, ch2, cmd),
        }
    }

    /// A plain motion: the cursor moves (and a jump is remembered).
    pub(in crate::vi) fn move_by(
        &mut self,
        run: &mut Run<'_, '_>,
        spec: MotionSpec<'_>,
        count: Option<usize>,
    ) {
        if let Some(effect) = Self::file_mark_elsewhere(run, spec) {
            // A plain jump to a file mark in another file: the surface opens it.
            run.effect(effect);
            return;
        }
        let from = Self::cursor(run);
        let Some(r) = self.run_motion(run, spec, count, from) else {
            run.bell();
            return;
        };
        if r.jump {
            self.marks(run.doc).push_jump(from);
        }
        let at = landing(run.doc.rope(), &r);
        let goal = self.goal;
        self.set_cursor(run, at, true);
        self.goal = r.goal.or(if is_linewise_motion(spec.name) {
            goal
        } else {
            None
        });
    }

    pub(in crate::vi) fn run_motion(
        &mut self,
        run: &mut Run<'_, '_>,
        spec: MotionSpec<'_>,
        count: Option<usize>,
        from: Pos,
    ) -> Option<MotionResult> {
        match spec.name {
            "n" | "N" => return self.search_motion(run, spec.name == "N", count, from),
            "*" | "#" => return self.star_motion(run, spec.name == "#", count, from),
            _ => {}
        }
        if matches!(spec.name, "f" | "F" | "t" | "T")
            && let (Some(kind), Some(ch)) = (spec.name.chars().next(), spec.ch)
        {
            run.env.shared.last_find = Some(super::motions::FindState { kind, ch });
        }
        let marks = self.marks(run.doc).clone();
        let shared = &*run.env.shared;
        let file_key = run.env.file_key;
        let mark = |name: char| -> Option<Pos> {
            if name.is_ascii_uppercase() {
                let mark = shared.file_marks.get(&name)?;
                if Some(mark.file.as_str()) == file_key {
                    return Some(mark.at);
                }
                return None;
            }
            marks.get(name)
        };
        let state = MotionState {
            last_find: shared.last_find,
            mark: &mark,
            goal: self.goal,
        };
        let ctx = run.env.ctx;
        motion(run.doc, from, spec, count, &ctx, &state)
    }

    /// `'A` or `` `A `` for a file mark in another file, as an effect for the surface — not on a read-only surface,
    /// and only from a surface that has a file of its own.
    fn file_mark_elsewhere(run: &Run<'_, '_>, spec: MotionSpec<'_>) -> Option<ViEffect> {
        let ch = spec
            .ch
            .filter(|c| c.is_ascii_uppercase() && matches!(spec.name, "'" | "`"))?;
        let file_key = run.env.file_key?;
        let mark = run.env.shared.file_marks.get(&ch)?;
        (mark.file != file_key && !run.env.read_only).then(|| ViEffect::FileMark {
            file: mark.file.clone(),
            at: mark.at,
        })
    }
}

impl ViMachine {
    /// The place on line `target` at the display column `from` has on its own line — the column a person sees, not
    /// its bytes, which differ on lines of other characters.
    pub(in crate::vi) fn same_column(run: &Run<'_, '_>, from: Pos, target: usize) -> Pos {
        let rope = run.doc.rope();
        let tab = run.env.ctx.cmd.tab_size;
        let column = crate::text::display_column(super::scan::line(rope, from.line), from.col, tab);
        let col = crate::text::col_for_display_column(super::scan::line(rope, target), column, tab);
        Pos::new(target, col)
    }
}

impl ViMachine {
    /// Closes the undo step a command or an Insert session made — unless a loop over lines (`:g`, a ranged
    /// `:normal`) owns it, which makes everything it runs one step.
    pub(in crate::vi) fn end_step(&self, doc: &mut Document) {
        if self.cmd.looping == 0 && doc.in_undo_group() {
            doc.end_undo_group();
        }
    }

    /// Starts a new undo step inside an Insert session (an arrow key, a click) — not inside a loop's own step.
    pub(in crate::vi) fn restart_step(&self, doc: &mut Document) {
        if self.cmd.looping > 0 {
            return;
        }
        if doc.in_undo_group() {
            doc.end_undo_group();
        }
        doc.begin_undo_group(None);
    }
}
