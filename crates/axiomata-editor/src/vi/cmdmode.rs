//! The command line at work (Axiomata-OS `editor/vi/cmdmode.ts`): `/` and `?` with incsearch, `n N * #`, `gn`,
//! hlsearch, and the `:` commands.
//!
//! The line lives inside the machine, not the view: its keys go through the same queue as every other key, so a macro
//! that runs `:s/a/b/<CR>` and a `.` that repeats `d/foo<CR>` replay it exactly. Searching is synchronous (Z3): no
//! pattern waits for a verdict, and a loop (`:g`, a ranged `:normal`, `3@:`) runs straight through.

use crate::document::{Change, Document, EditKind};
use crate::position::{Pos, Range, Selection};
use crate::rope::Rope;
use crate::search::{
    CaseMode, Jump, LineMarks, MAX_PER_LINE, Pattern, SearchError, all_matches, compile_pattern,
    find_match, jump_to, match_around, matches_in, matches_on_lines, word_pattern,
};
use crate::text::is_word_char;

use super::cmdline::{CmdlineKind, CmdlineResult, CommandLine};
use super::confirm::{ConfirmEnd, ConfirmSubstitute};
use super::ex::{ExCommand, ExContext, LineRange, complete_ex, parse_ex};
use super::global::{LineAnchors, marked_lines};
use super::keys::{Special, ViKey, parse_keys};
use super::machine::{Run, ViEffect, ViMachine};
use super::message::ViMessage;
use super::motions::MotionResult;
use super::parse::{Body, Parsed, Target};
use super::registers::{RegisterContent, RegisterKind, Store};
use super::scan::{first_non_blank, line, next_pos, prev_pos};
use super::shared::{History, SearchState};
use super::substitute::{
    SubstituteSpec, Substitution, compile_spec, parse_substitute, substitute_lines,
    substitute_spanning,
};

/// More changed lines than this, and `:s` says how many substitutions it made.
const REPORT_LINES: usize = 2;

/// The command line as the pill shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmdlineStatus {
    /// Which line.
    pub kind: CmdlineKind,
    /// What is typed.
    pub text: String,
    /// The cursor, a byte offset into `text`.
    pub cursor: usize,
    /// `<C-r>` is waiting for a register name.
    pub register: bool,
}

/// hlsearch and incsearch for the lines on screen.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchHighlights {
    /// Every match on those lines, in byte columns.
    pub matches: LineMarks,
    /// The match a search being typed would go to, or the one `:s///c` asks about.
    pub current: Option<Range>,
}

/// A `:g` running: a nested `:g` is refused, and each line's error stays quiet unless every line failed.
#[derive(Debug, Clone, Default)]
struct GlobalRun {
    errors: usize,
    last: Option<ViMessage>,
}

/// What incsearch's match was worked out for, and the match.
type PreviewKey = ((String, u64, Pos, usize, bool), Option<Range>);

/// The command line's state in one machine.
#[derive(Debug, Clone, Default)]
pub(crate) struct CommandMode {
    line: Option<CommandLine>,
    /// The command a `/` or `?` belongs to (`d/`), run once the pattern is typed.
    waiting: Option<Parsed>,
    /// Where the cursor was when a search line opened: incsearch searches from here.
    origin: Pos,
    /// The last pattern compiled, kept while the same one is asked for again (every redraw asks).
    compiled: Option<(String, Option<Pattern>)>,
    /// `:s///c` asking at each match: every key answers it.
    confirm: Option<ConfirmSubstitute>,
    global: Option<GlobalRun>,
    /// Inside `:normal`: another one does nothing.
    in_normal: bool,
    /// Inside a loop over lines (`:g`, a ranged `:normal`): its undo step is the loop's.
    pub(crate) looping: usize,
    /// incsearch's match, for one pattern, text revision, place, count and direction.
    preview_cache: Option<PreviewKey>,
    /// hlsearch's matches, for one pattern, text revision and window.
    highlight_cache: Option<((String, u64, usize, usize), LineMarks)>,
}

impl CommandMode {
    /// Whether the line is open, or `:s///c` is asking: every key goes here.
    pub(crate) fn is_active(&self) -> bool {
        self.line.is_some() || self.confirm.is_some()
    }

    /// `pattern` compiled with smartcase, kept while it is asked for again.
    fn pattern(&mut self, pattern: &str) -> Option<Pattern> {
        if self.compiled.as_ref().is_none_or(|(p, _)| p != pattern) {
            let compiled = compile_pattern(pattern, CaseMode::Smart).ok();
            self.compiled = Some((pattern.to_owned(), compiled));
        }
        self.compiled.as_ref().and_then(|(_, c)| c.clone())
    }
}

/// `cmd` with its search target replaced by "the last search" (`n`), and the pattern in its keys for `.`.
fn resolved(cmd: &Parsed, pattern: &str) -> Parsed {
    let body = match cmd.body {
        Body::Motion { .. } => Body::Motion {
            name: "n",
            ch: None,
        },
        Body::Operator { op, ch, .. } => Body::Operator {
            op,
            target: Target::Motion {
                name: "n",
                ch: None,
            },
            ch,
        },
        other @ Body::Command { .. } => other,
    };
    let mut plain = cmd.plain.clone();
    plain.push(ViKey::Text(pattern.to_owned()));
    plain.push(ViKey::Special(Special::Cr));
    Parsed {
        body,
        plain,
        ..cmd.clone()
    }
}

/// The `count`-th match of `pattern` from `from` in `rope`.
fn find(
    rope: &Rope,
    pattern: &Pattern,
    from: Pos,
    backward: bool,
    count: usize,
) -> Result<Option<Jump>, SearchError> {
    if pattern.spans_lines() {
        let all = all_matches(rope.text(), pattern, usize::MAX)?;
        return Ok(jump_to(rope, &all.spans, from, backward, count));
    }
    find_match(rope, pattern, from, backward, count)
}

/// The word `*` searches for: under the cursor, else the next one on the line; its byte span.
fn word_around(text: &str, col: usize) -> Option<(usize, usize)> {
    let at = text
        .get(col..)?
        .char_indices()
        .find(|(_, c)| is_word_char(*c))
        .map(|(i, _)| col + i)?;
    let start = text[..at]
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_word_char(*c))
        .last()
        .map_or(at, |(i, _)| i);
    let end = text[at..]
        .char_indices()
        .find(|(_, c)| !is_word_char(*c))
        .map_or(text.len(), |(i, _)| at + i);
    Some((start, end))
}

impl ViMachine {
    // ------------------------------------------------------------------ status

    /// Whether the command line (`:`, `/`, `?`) is open — or `:s///c` asking: typed text goes there.
    #[must_use]
    pub fn in_command_line(&self) -> bool {
        self.cmd.is_active()
    }

    /// The command line for the pill, `None` while it is closed.
    #[must_use]
    pub fn cmdline_status(&self) -> Option<CmdlineStatus> {
        self.cmd.line.as_ref().map(|line| CmdlineStatus {
            kind: line.kind,
            text: line.text.clone(),
            cursor: line.cursor,
            register: line.pending_register(),
        })
    }

    /// hlsearch and incsearch matches on lines `first..=last`, for drawing; `shared` is where the last search is.
    pub fn search_highlights(
        &mut self,
        doc: &Document,
        shared: &super::shared::ViShared,
        first: usize,
        last: usize,
    ) -> SearchHighlights {
        let typing = self
            .cmd
            .line
            .as_ref()
            .filter(|l| l.kind != CmdlineKind::Ex && !l.text.is_empty())
            .map(|l| l.text.clone());
        let pattern = typing.or_else(|| {
            shared
                .search
                .last
                .as_ref()
                .filter(|_| shared.search.highlight)
                .map(|s| s.pattern.clone())
        });
        let current = self.reveal_match(doc);
        let Some(pattern) = pattern.and_then(|p| self.cmd.pattern(&p)) else {
            return SearchHighlights {
                matches: LineMarks::new(),
                current,
            };
        };
        // Asked for at every redraw: worked out once per pattern, text and window.
        let key = (pattern.key().to_owned(), doc.revision(), first, last);
        if let Some((cached, matches)) = &self.cmd.highlight_cache
            && *cached == key
        {
            return SearchHighlights {
                matches: matches.clone(),
                current,
            };
        }
        let rope = doc.rope();
        let matches = if pattern.spans_lines() {
            window_matches(rope, &pattern, first, last)
        } else {
            matches_in(rope, &pattern, first, last, MAX_PER_LINE).unwrap_or_default()
        };
        self.cmd.highlight_cache = Some((key, matches.clone()));
        SearchHighlights { matches, current }
    }

    /// Where the view should look: the match `:s///c` asks about, the incsearch match, else `None` (the cursor).
    pub fn reveal_target(&mut self, doc: &Document) -> Option<Pos> {
        self.reveal_match(doc).map(|r| r.start)
    }

    fn reveal_match(&mut self, doc: &Document) -> Option<Range> {
        if let Some(current) = self
            .cmd
            .confirm
            .as_ref()
            .and_then(ConfirmSubstitute::current)
        {
            return Some(current);
        }
        self.preview(doc)
    }

    /// incsearch's match for the pattern being typed.
    fn preview(&mut self, doc: &Document) -> Option<Range> {
        let line = self
            .cmd
            .line
            .as_ref()
            .filter(|l| l.kind != CmdlineKind::Ex && !l.text.is_empty())?;
        let backward = line.kind == CmdlineKind::Backward;
        let text = line.text.clone();
        let count = self.cmd.waiting.as_ref().and_then(|w| w.count).unwrap_or(1);
        let origin = self.cmd.origin;
        let pattern = self.cmd.pattern(&text)?;
        // Asked for at every redraw: worked out once per pattern, text and place.
        let key = (text, doc.revision(), origin, count, backward);
        if let Some((cached, range)) = &self.cmd.preview_cache
            && *cached == key
        {
            return *range;
        }
        let range = find(doc.rope(), &pattern, origin, backward, count)
            .ok()
            .flatten()
            .map(|j| j.range);
        self.cmd.preview_cache = Some((key, range));
        range
    }

    // ------------------------------------------------------------------ the line

    /// Opens the line for `:`, `/` or `?`; `waiting` is the command a search belongs to (`d/`).
    pub(in crate::vi) fn open_cmdline(
        &mut self,
        run: &mut Run<'_, '_>,
        kind: CmdlineKind,
        initial: &str,
        waiting: Option<Parsed>,
    ) {
        let memory = &run.env.shared.search;
        let (history, complete) = match kind {
            CmdlineKind::Ex => (
                memory.history(History::Command).to_vec(),
                Some(complete_ex as fn(&str) -> Vec<String>),
            ),
            _ => (memory.history(History::Search).to_vec(), None),
        };
        self.cmd.line = Some(CommandLine::new(kind, initial, history, complete));
        self.cmd.waiting = waiting;
        self.cmd.origin = Self::cursor(run);
    }

    /// A key while the line is open, or while `:s///c` asks.
    pub(in crate::vi) fn cmdline_key(&mut self, run: &mut Run<'_, '_>, key: &ViKey) {
        if let Some(confirm) = &mut self.cmd.confirm {
            let now = run.env.ctx.cmd.now;
            let end = confirm.key(run.doc, key, now);
            if let Some(end) = end {
                self.cmd.confirm = None;
                self.confirm_ended(run, end);
            } else {
                let question = self.cmd.confirm.as_ref().map(|c| c.question(run.doc));
                self.message = question;
            }
            return;
        }
        let Some(line) = &mut self.cmd.line else {
            return;
        };
        match line.key(key) {
            CmdlineResult::Edited => {}
            CmdlineResult::Register(name) => {
                let text = run.register(name).map_or_default(|c| c.text);
                if let Some(line) = &mut self.cmd.line {
                    line.insert(&text);
                }
            }
            CmdlineResult::Cancel => {
                self.cmd.line = None;
                self.cmd.waiting = None;
                self.after_command(run);
            }
            CmdlineResult::Submit(text) => {
                let kind = line.kind;
                self.cmd.line = None;
                if kind == CmdlineKind::Ex {
                    self.submit_ex(run, &text);
                } else {
                    self.submit_search(run, kind == CmdlineKind::Backward, &text);
                }
            }
        }
    }

    /// An error for the status bar, with the bell — inside `:g` only counted, unless every line fails.
    pub(in crate::vi) fn error(&mut self, run: &mut Run<'_, '_>, message: ViMessage) {
        if let Some(global) = &mut self.cmd.global {
            global.errors += 1;
            global.last = Some(message);
            return;
        }
        self.message = Some(message);
        run.bell();
    }

    // ------------------------------------------------------------------ search

    fn submit_search(&mut self, run: &mut Run<'_, '_>, backward: bool, typed: &str) {
        let waiting = self.cmd.waiting.take();
        let pattern = if typed.is_empty() {
            run.env
                .shared
                .search
                .last
                .as_ref()
                .map(|s| s.pattern.clone())
        } else {
            Some(typed.to_owned())
        };
        let Some(pattern) = pattern else {
            self.error(run, ViMessage::NoPreviousRegex);
            self.after_command(run);
            return;
        };
        if let Err(e) = compile_pattern(&pattern, CaseMode::Smart) {
            self.error(run, ViMessage::PatternError(e.message().to_owned()));
            self.after_command(run);
            return;
        }
        let memory = &mut run.env.shared.search;
        memory.remember(History::Search, typed);
        memory.last = Some(SearchState {
            pattern: pattern.clone(),
            backward,
        });
        memory.highlight = true;
        match waiting {
            Some(cmd) => self.execute(run, &resolved(&cmd, &pattern)),
            None => self.after_command(run),
        }
    }

    /// `n` (`reverse` false) and `N`, as a motion an operator can use too.
    pub(in crate::vi) fn search_motion(
        &mut self,
        run: &mut Run<'_, '_>,
        reverse: bool,
        count: Option<usize>,
        from: Pos,
    ) -> Option<MotionResult> {
        let Some(last) = run.env.shared.search.last.clone() else {
            self.error(run, ViMessage::NoPreviousRegex);
            return None;
        };
        let Some(pattern) = self.cmd.pattern(&last.pattern) else {
            self.error(run, ViMessage::PatternNotFound(last.pattern));
            return None;
        };
        let backward = last.backward != reverse;
        run.env.shared.search.highlight = true;
        let found = match find(
            run.doc.rope(),
            &pattern,
            from,
            backward,
            count.unwrap_or(1).max(1),
        ) {
            Ok(found) => found,
            Err(SearchError::TooExpensive) => {
                self.error(run, ViMessage::PatternTooExpensive(last.pattern));
                return None;
            }
        };
        let Some(found) = found else {
            self.error(run, ViMessage::PatternNotFound(last.pattern));
            return None;
        };
        if found.wrapped {
            self.message = Some(ViMessage::SearchWrapped { backward });
        }
        Some(MotionResult {
            pos: found.range.start,
            linewise: false,
            inclusive: false,
            jump: true,
            goal: None,
            first_non_blank: false,
        })
    }

    /// `gn` / `gN`: the last search's match under the cursor, else the next one after it (before it, backward).
    pub(in crate::vi) fn match_at(
        &mut self,
        run: &mut Run<'_, '_>,
        from: Pos,
        backward: bool,
    ) -> Option<Range> {
        let Some(last) = run.env.shared.search.last.clone() else {
            self.error(run, ViMessage::NoPreviousRegex);
            return None;
        };
        let Some(pattern) = self.cmd.pattern(&last.pattern) else {
            self.error(run, ViMessage::PatternNotFound(last.pattern));
            return None;
        };
        run.env.shared.search.highlight = true;
        let rope = run.doc.rope();
        let spans = if let Ok(all) = all_matches(rope.text(), &pattern, usize::MAX) {
            all.spans
        } else {
            self.error(run, ViMessage::PatternTooExpensive(last.pattern));
            return None;
        };
        let found = match_around(rope, &spans, from)
            .or_else(|| jump_to(rope, &spans, from, backward, 1).map(|j| j.range));
        if found.is_none() {
            self.error(run, ViMessage::PatternNotFound(last.pattern));
        }
        found
    }

    /// `*` and `#`: the word under (or after) the cursor, as a whole word.
    pub(in crate::vi) fn star_motion(
        &mut self,
        run: &mut Run<'_, '_>,
        backward: bool,
        count: Option<usize>,
        from: Pos,
    ) -> Option<MotionResult> {
        let text = line(run.doc.rope(), from.line).to_owned();
        let Some((start, end)) = word_around(&text, from.col) else {
            self.error(run, ViMessage::NoStringUnderCursor);
            return None;
        };
        let pattern = word_pattern(&text[start..end]);
        let memory = &mut run.env.shared.search;
        memory.remember(History::Search, &pattern);
        memory.last = Some(SearchState { pattern, backward });
        self.search_motion(run, false, count, Pos::new(from.line, start))
    }

    /// `gn` / `gN` as a command: Visual over the last search's match under the cursor, else the next (previous) one;
    /// in Visual mode already, the selection is stretched to take in that match.
    pub(in crate::vi) fn select_match(&mut self, run: &mut Run<'_, '_>, backward: bool) {
        let cursor = Self::cursor(run);
        // Stretching an existing selection looks from just past its head.
        let step = if backward {
            prev_pos(run.doc.rope(), cursor)
        } else {
            next_pos(run.doc.rope(), cursor)
        };
        let from = if self.is_visual() {
            step.unwrap_or(cursor)
        } else {
            cursor
        };
        let Some(m) = self.match_at(run, from, backward) else {
            return;
        };
        // Visual is inclusive: the selection ends on the match's last character.
        let rope = run.doc.rope();
        let last = if m.end <= m.start {
            m.start
        } else if m.end.col > 0 {
            Pos::new(
                m.end.line,
                crate::text::prev_grapheme(line(rope, m.end.line), m.end.col),
            )
        } else {
            prev_pos(rope, m.end).unwrap_or(m.start)
        };
        if !self.is_visual() {
            // Clamped like the cursor: an empty match past a line's end is not a place Normal mode can be.
            self.visual_anchor =
                super::scan::clamp_normal(rope, if backward { last } else { m.start });
            self.mode = super::machine::ViMode::Visual(super::regions::VisualMode::Char);
            self.block_to_end = false;
        }
        self.set_cursor(run, if backward { m.start } else { last }, true);
    }

    // ------------------------------------------------------------------ ex

    fn submit_ex(&mut self, run: &mut Run<'_, '_>, text: &str) {
        run.env.shared.search.remember(History::Command, text);
        self.run_ex(run, text);
        self.after_command(run);
    }

    /// `@:` (`count` times): the last `:` line again.
    pub(in crate::vi) fn repeat_ex(&mut self, run: &mut Run<'_, '_>, count: usize) {
        let Some(last) = run.env.shared.search.last_ex.clone() else {
            self.error(run, ViMessage::NoPreviousCommand);
            return;
        };
        for _ in 0..count {
            self.run_ex(run, &last);
        }
    }

    /// `&`: the last `:s` on the cursor's line, without its flags.
    pub(in crate::vi) fn repeat_substitute(&mut self, run: &mut Run<'_, '_>) {
        let l = Self::cursor(run).line;
        let spec = parse_substitute("", run.env.shared.search.substitute.as_ref());
        self.run_substitute(run, LineRange { first: l, last: l }, spec);
    }

    fn run_ex(&mut self, run: &mut Run<'_, '_>, text: &str) {
        run.env.shared.search.last_ex = Some(text.to_owned());
        self.execute_ex(run, text);
    }

    /// One `:` command, as typed or as `:g` runs it on a line.
    fn execute_ex(&mut self, run: &mut Run<'_, '_>, text: &str) {
        let cursor_line = Self::cursor(run).line;
        let line_count = run.doc.rope().line_count();
        let marks = self.marks(run.doc).clone();
        let mark = |name: char| marks.get(name).map(|p| p.line.min(line_count - 1));
        let ctx = ExContext {
            line: cursor_line,
            line_count,
            mark: &mark,
        };
        let cmd = match parse_ex(text, &ctx) {
            Ok(cmd) => cmd,
            Err(Some(message)) => {
                self.error(run, message);
                return;
            }
            Err(None) => return,
        };
        let read_only = run.env.read_only;
        let refuse = |this: &mut Self, run: &mut Run<'_, '_>, effect: ViEffect| {
            if read_only {
                this.error(run, ViMessage::NotInReadOnly);
            } else {
                run.effect(effect);
            }
        };
        match cmd {
            ExCommand::Write {
                quit,
                only_if_changed,
            } => {
                if read_only {
                    self.error(run, ViMessage::ReadOnlyWrite);
                } else if !quit {
                    run.effect(ViEffect::Save);
                } else if only_if_changed && !run.doc.dirty() {
                    run.effect(ViEffect::Quit { force: false });
                } else {
                    run.effect(ViEffect::SaveQuit);
                }
            }
            ExCommand::Quit { force } => {
                if read_only {
                    self.error(run, ViMessage::NotInReadOnly);
                } else if !force && run.doc.dirty() {
                    self.error(run, ViMessage::NoWriteSinceChange);
                } else {
                    run.effect(ViEffect::Quit { force });
                }
            }
            ExCommand::Reload => refuse(self, run, ViEffect::Reload),
            ExCommand::Format => refuse(self, run, ViEffect::Format),
            ExCommand::Rename(name) => refuse(self, run, ViEffect::Rename { name: Some(name) }),
            ExCommand::Action => refuse(self, run, ViEffect::CodeAction { range: None }),
            ExCommand::Set { option, value } => refuse(self, run, ViEffect::Set { option, value }),
            ExCommand::Goto(l) => {
                let from = Self::cursor(run);
                self.marks(run.doc).push_jump(from);
                let col = first_non_blank(run.doc.rope(), l);
                self.set_cursor(run, Pos::new(l, col), false);
            }
            ExCommand::Substitute { range, args } => {
                let spec = parse_substitute(&args, run.env.shared.search.substitute.as_ref());
                self.run_substitute(run, range, spec);
            }
            ExCommand::RepeatSubstitute { range, keep_flags } => {
                let last = run.env.shared.search.substitute.clone();
                let spec = if keep_flags {
                    last.ok_or(ViMessage::NoPreviousRegex)
                } else {
                    parse_substitute("", last.as_ref())
                };
                self.run_substitute(run, range, spec);
            }
            ExCommand::NoHighlight => run.env.shared.search.highlight = false,
            ExCommand::Delete { range, register } => self.delete_lines(run, range, register),
            ExCommand::Normal { range, keys } => self.run_normal_range(run, range, &keys),
            ExCommand::Global {
                range,
                pattern,
                invert,
                command,
            } => self.run_global(run, range, &pattern, invert, &command),
        }
    }

    /// `:d`: the lines into a register (as `dd` does), the cursor to the line that took their place.
    fn delete_lines(&mut self, run: &mut Run<'_, '_>, lines: LineRange, register: Option<char>) {
        if run.env.read_only {
            self.error(run, ViMessage::NotModifiable);
            return;
        }
        let rope = run.doc.rope();
        let mut text = rope.lines(lines.first, lines.last).join("\n");
        text.push('\n');
        let last = rope.line_count() - 1;
        let r = if lines.last < last {
            Range::new(Pos::new(lines.first, 0), Pos::new(lines.last + 1, 0))
        } else if lines.first > 0 {
            Range::new(
                Pos::new(lines.first - 1, line(rope, lines.first - 1).len()),
                rope.end(),
            )
        } else {
            Range::new(Pos::new(0, 0), rope.end())
        };
        run.store(
            register,
            RegisterContent::new(text, RegisterKind::Line),
            Store::Delete,
        );
        let cursor = Self::cursor(run);
        let change = Change {
            range: r,
            text: String::new(),
        };
        let now = run.env.ctx.cmd.now;
        if run
            .doc
            .edit(&[change], Selection::cursor(cursor), EditKind::Other, now)
            .is_err()
        {
            run.bell();
            return;
        }
        let l = lines.first.min(run.doc.rope().line_count() - 1);
        let col = first_non_blank(run.doc.rope(), l);
        self.set_cursor(run, Pos::new(l, col), false);
    }

    /// `:normal`: the keys on the cursor's line, or on each line of the range.
    fn run_normal_range(&mut self, run: &mut Run<'_, '_>, lines: Option<LineRange>, keys: &str) {
        match lines {
            None => self.run_normal(run, keys),
            Some(lines) => {
                let all: Vec<usize> = (lines.first..=lines.last).collect();
                self.each_line(run, &all, &mut |this, run| this.run_normal(run, keys));
            }
        }
    }

    /// `:normal`: `keys` straight through the machine, now, from the cursor — not queued, not recorded. Whatever they
    /// leave open (Insert mode, a half-typed command, the command line) is ended as Vim does.
    fn run_normal(&mut self, run: &mut Run<'_, '_>, keys: &str) {
        if self.cmd.in_normal {
            return;
        }
        self.cmd.in_normal = true;
        // A queue of its own: what is still queued outside (the rest of a macro running `:normal`) waits until the
        // keys here are done, and is not typed into them.
        let outer = self.take_queue();
        // A failure among these keys ends `:normal`, not a macro or `.` running it.
        let stopping = run.stop_replay;
        for key in parse_keys(keys) {
            self.step(run, key);
            // `.` and macros inside the keys run here, in order, not after `:normal` ended.
            self.drain_replay(run);
        }
        if self.cmd.is_active() {
            self.step(run, ViKey::Special(Special::Esc));
        }
        if self.mode.is_inserting() {
            self.step(run, ViKey::Special(Special::Esc));
        }
        if self.is_visual() {
            self.leave_visual(run);
        }
        self.pending.clear();
        self.cmd.in_normal = false;
        self.restore_queue(outer);
        run.stop_replay = stopping;
    }

    /// `:g` / `:v`: marks the lines first, then runs `command` on each one still there, as one undo step. A line the
    /// command finds nothing on stays quiet; only when every line failed is the last error shown.
    fn run_global(
        &mut self,
        run: &mut Run<'_, '_>,
        lines: LineRange,
        typed: &str,
        invert: bool,
        command: &str,
    ) {
        if self.cmd.global.is_some() {
            self.error(run, ViMessage::GlobalRecursive);
            return;
        }
        let memory = &run.env.shared.search;
        let pattern = if typed.is_empty() {
            memory.last.as_ref().map(|s| s.pattern.clone())
        } else {
            Some(typed.to_owned())
        };
        let Some(pattern) = pattern else {
            self.error(run, ViMessage::NoPreviousRegex);
            return;
        };
        let compiled = match compile_pattern(&pattern, CaseMode::Smart) {
            Ok(compiled) => compiled,
            Err(e) => {
                self.error(run, ViMessage::PatternError(e.message().to_owned()));
                return;
            }
        };
        let backward = memory.last.as_ref().is_some_and(|s| s.backward);
        let memory = &mut run.env.shared.search;
        memory.last = Some(SearchState {
            pattern: pattern.clone(),
            backward,
        });
        memory.highlight = true;
        let Ok(marked) = marked_lines(run.doc.rope(), &compiled, lines, invert) else {
            self.error(run, ViMessage::PatternTooExpensive(pattern));
            return;
        };
        if marked.is_empty() {
            self.error(run, ViMessage::PatternNotFound(pattern));
            return;
        }
        self.cmd.global = Some(GlobalRun::default());
        self.each_line(run, &marked, &mut |this, run| this.execute_ex(run, command));
        let outcome = self.cmd.global.take().unwrap_or_default();
        if outcome.errors == marked.len()
            && let Some(last) = outcome.last
        {
            self.error(run, last);
        }
    }

    /// Runs `work` with the cursor on each of `lines` still there, following the lines as `work` edits them.
    fn each_line(
        &mut self,
        run: &mut Run<'_, '_>,
        lines: &[usize],
        work: &mut dyn FnMut(&mut Self, &mut Run<'_, '_>),
    ) {
        let mut anchors = LineAnchors::new(lines);
        let follower = run.doc.follow();
        let grouped = !run.doc.in_undo_group();
        if grouped {
            run.doc.begin_undo_group(None);
        }
        // The loop owns the undo step: what each line runs joins it instead of closing it.
        self.cmd.looping += 1;
        for i in 0..anchors.len() {
            for change in run.doc.changes_since(&follower) {
                anchors.change(&change);
            }
            let Some(l) = anchors.at(i).filter(|l| *l < run.doc.rope().line_count()) else {
                continue;
            };
            self.set_cursor(run, Pos::new(l, 0), false);
            work(self, run);
        }
        self.cmd.looping -= 1;
        run.doc.unfollow(follower);
        if grouped && run.doc.in_undo_group() {
            run.doc.end_undo_group();
        }
    }

    fn run_substitute(
        &mut self,
        run: &mut Run<'_, '_>,
        range: LineRange,
        parsed: Result<SubstituteSpec, ViMessage>,
    ) {
        let parsed = match parsed {
            Ok(parsed) => parsed,
            Err(message) => {
                self.error(run, message);
                return;
            }
        };
        if run.env.read_only {
            self.error(run, ViMessage::NotModifiable);
            return;
        }
        let memory = &run.env.shared.search;
        let pattern = Some(parsed.pattern.clone())
            .filter(|p| !p.is_empty())
            .or_else(|| memory.last.as_ref().map(|s| s.pattern.clone()))
            .or_else(|| memory.substitute.as_ref().map(|s| s.pattern.clone()))
            .filter(|p| !p.is_empty());
        let Some(pattern) = pattern else {
            self.error(run, ViMessage::NoPreviousRegex);
            return;
        };
        let spec = SubstituteSpec {
            pattern: pattern.clone(),
            ..parsed
        };
        let compiled = match compile_spec(&spec) {
            Ok(compiled) => compiled,
            Err(message) => {
                self.error(run, message);
                return;
            }
        };
        // The pattern is the last search now (`n` finds it), whether or not it matched.
        let memory = &mut run.env.shared.search;
        let backward = memory.last.as_ref().is_some_and(|s| s.backward);
        memory.last = Some(SearchState { pattern, backward });
        memory.highlight = true;
        memory.substitute = Some(spec.clone());
        let previous = memory.replacement.clone();
        if spec.confirm {
            if self.cmd.global.is_some() {
                self.error(run, ViMessage::ConfirmInGlobal);
                return;
            }
            run.env
                .shared
                .search
                .replacement
                .clone_from(&spec.replacement);
            let mut session = ConfirmSubstitute::start(run.doc, range, spec, compiled, previous);
            if session.done() {
                let end = session.finish_unasked(run.doc);
                self.confirm_ended(run, end);
            } else {
                self.message = Some(session.question(run.doc));
                self.cmd.confirm = Some(session);
            }
            return;
        }
        let now = run.env.ctx.cmd.now;
        if compiled.spans_lines() {
            match substitute_spanning(run.doc.rope(), range, &spec, &previous) {
                Ok(spanning) => {
                    run.env
                        .shared
                        .search
                        .replacement
                        .clone_from(&spec.replacement);
                    let cursor = Self::cursor(run);
                    let change = Change {
                        range: spanning.range,
                        text: spanning.text,
                    };
                    if run
                        .doc
                        .edit(&[change], Selection::cursor(cursor), EditKind::Other, now)
                        .is_err()
                    {
                        run.bell();
                        return;
                    }
                    let col = first_non_blank(run.doc.rope(), spanning.last_line);
                    self.set_cursor(run, Pos::new(spanning.last_line, col), false);
                }
                Err(message) => self.error(run, message),
            }
            return;
        }
        match substitute_lines(run.doc.rope(), range, &spec, &previous) {
            Ok(result) => {
                run.env
                    .shared
                    .search
                    .replacement
                    .clone_from(&spec.replacement);
                self.apply_substitution(run, &result);
            }
            Err(message) => self.error(run, message),
        }
    }

    /// Writes a successful `:s`'s changed lines and moves the cursor to the last one made.
    fn apply_substitution(&mut self, run: &mut Run<'_, '_>, result: &Substitution) {
        let rope = run.doc.rope();
        let changes: Vec<Change> = result
            .lines
            .iter()
            .map(|(l, text)| Change {
                range: Range::new(Pos::new(*l, 0), Pos::new(*l, line(rope, *l).len())),
                text: text.clone(),
            })
            .collect();
        // Line breaks put in push the last changed line down; the cursor goes to the last line made.
        let shift: usize = result
            .lines
            .iter()
            .filter(|(l, _)| *l <= result.last_line)
            .map(|(_, text)| text.matches('\n').count())
            .sum();
        let target = result.last_line + shift;
        let cursor = Self::cursor(run);
        let now = run.env.ctx.cmd.now;
        if run
            .doc
            .edit(&changes, Selection::cursor(cursor), EditKind::Other, now)
            .is_err()
        {
            run.bell();
            return;
        }
        let target = target.min(run.doc.rope().line_count() - 1);
        let col = first_non_blank(run.doc.rope(), target);
        self.set_cursor(run, Pos::new(target, col), false);
        if result.lines.len() > REPORT_LINES {
            self.message = Some(ViMessage::SubstitutionsOnLines {
                count: result.count,
                lines: result.lines.len(),
            });
        }
    }

    /// A `:s///c` round ended: the cursor to the last replacement, and what it did.
    fn confirm_ended(&mut self, run: &mut Run<'_, '_>, end: ConfirmEnd) {
        if let Some(cursor) = end.cursor {
            self.set_cursor(run, cursor, false);
        }
        match end.message {
            Some(message) if message.is_error() => self.error(run, message),
            message => self.message = message,
        }
        self.after_command(run);
    }
}

/// A line-spanning pattern's matches for lines `first..=last`, looked for in those lines' text only, so a redraw costs
/// the window, not the file. A match reaching in from outside the window is not shown.
fn window_matches(rope: &Rope, pattern: &Pattern, first: usize, last: usize) -> LineMarks {
    let bottom = last.min(rope.line_count() - 1);
    if first > bottom {
        return LineMarks::new();
    }
    let start = rope.offset_at(Pos::new(first, 0)).unwrap_or(0);
    let text = rope.lines(first, bottom).join("\n");
    let Ok(found) = all_matches(&text, pattern, 10_000) else {
        return LineMarks::new();
    };
    let spans: Vec<_> = found
        .spans
        .iter()
        .map(|s| crate::search::MatchSpan::new(s.start + start, s.end + start))
        .collect();
    matches_on_lines(rope, &spans, first, bottom, MAX_PER_LINE)
}
