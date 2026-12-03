//! Vi on a pane (Lohe L3d-3 d5; Axiomata-OS `fileapp/viSurface.ts`): the core's [`ViMachine`] takes the keys while
//! the pane's options say Vi, edits the document itself and answers with effects. The pane carries out what is its
//! own — scrolling, folds, `:set wrap`/`nu`, the language server's `gd K gri grr gra ]d` — and hands the rest to the
//! host ([`ViKeyOutcome::host`]): saving, quitting, reloading, renaming, another file. What every pane shares
//! (registers, marks of files, the last search) is the host's [`ViShared`], lent with each key.

use crate::commands::CommandContext;
use crate::document::Millis;
use crate::error::EditError;
use crate::fold::FoldRange;
use crate::layout::GutterMode;
use crate::position::{Pos, Range};
use crate::vi::{
    Clipboard, FoldAction, LocationKind as ViLocation, Region, ScrollTo, SetOption, SetValue,
    ViContext, ViEffect, ViEnv, ViKey, ViMachine, ViMode, ViShared, parse_keys,
};

use super::findbar::range_marks;
use super::{Bytes, OpenFile, Pane, rows_px, whole_rows};
use crate::lsp::LocationKind;
use crate::surface::{
    CursorShape, Effect, FoldKey, Frame, KeyInput, MarkKind, TextInput, ViKeyDecision, typed,
    vi_key_for,
};

/// What the host lends Vi with every key.
pub struct ViHost<'a> {
    /// What every Vi pane shares.
    pub shared: &'a mut ViShared,
    /// The system clipboard behind `"+` and `"*`; `None` keeps those registers to themselves.
    pub clipboard: Option<&'a mut dyn Clipboard>,
    /// The file's name, for `"%`.
    pub file_name: &'a str,
    /// The host's key for the file, for the file marks `A`–`Z`.
    pub file_key: Option<&'a str>,
}

impl std::fmt::Debug for ViHost<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ViHost")
            .field("file_name", &self.file_name)
            .field("file_key", &self.file_key)
            .finish_non_exhaustive()
    }
}

/// What a key did in Vi.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ViKeyOutcome {
    /// Whether the key was the editor's: one not taken goes on (a character to the text input).
    pub taken: bool,
    /// A Mac effect the key keeps in Vi (save, open, the find bar, paste).
    pub effect: Option<Effect>,
    /// What only the host can do.
    pub host: Vec<ViEffect>,
}

impl Pane {
    /// Vi's mode, while the pane is in Vi.
    #[must_use]
    pub fn vi_mode(&self) -> Option<ViMode> {
        self.vi.as_ref().map(ViMachine::mode)
    }

    /// Whether what is typed is text (Insert, Replace, the command line): then an input method may compose. In
    /// Normal and Visual mode a dead key is a command and must arrive as its character at once.
    #[must_use]
    pub fn vi_composes(&self) -> bool {
        self.vi
            .as_ref()
            .is_none_or(|vi| vi.mode().is_inserting() || vi.in_command_line())
    }

    /// Starts or ends the machine as the options say.
    pub(super) fn vi_ready(&mut self, file: &mut OpenFile) {
        match (self.options.vi, self.vi.is_some()) {
            (true, false) => {
                self.enter(file);
                self.vi = Some(ViMachine::new(&mut file.doc));
                self.leave(file);
            }
            (false, true) => {
                if let Some(vi) = self.vi.take() {
                    self.enter(file);
                    vi.close(&mut file.doc);
                    self.leave(file);
                }
            }
            _ => {}
        }
    }

    /// A key press in Vi.
    ///
    /// # Errors
    /// As [`Pane::run`], for a language server menu's completion.
    pub fn vi_key(
        &mut self,
        file: &mut OpenFile,
        input: &KeyInput,
        host: &mut ViHost<'_>,
        now: Millis,
    ) -> Result<ViKeyOutcome, EditError> {
        self.lsp_input();
        self.vi_ready(file);
        let Some(vi) = &self.vi else {
            return Ok(ViKeyOutcome::default());
        };
        let (mode, cmdline) = (vi.mode(), vi.in_command_line());
        // A language server's menu takes its keys first (a completion in Insert mode, the actions, the places).
        if self.lsp_menu_open()
            && let Some(outcome) = self.lsp_key(file, input, now)?
        {
            return Ok(ViKeyOutcome {
                taken: outcome != super::KeyOutcome::Ignored,
                ..ViKeyOutcome::default()
            });
        }
        let keys = match vi_key_for(input, mode, cmdline) {
            None | Some(ViKeyDecision::Text) => return Ok(ViKeyOutcome::default()),
            Some(ViKeyDecision::Effect(effect)) => {
                return Ok(ViKeyOutcome {
                    taken: true,
                    effect: Some(effect),
                    host: Vec::new(),
                });
            }
            Some(ViKeyDecision::Key(key)) => vec![key],
            Some(ViKeyDecision::Keys(notation)) => parse_keys(notation),
        };
        let host = self.vi_feed(file, host, keys, now);
        Ok(ViKeyOutcome {
            taken: true,
            effect: None,
            host,
        })
    }

    /// Text typed in Vi: text in Insert mode and on the command line, commands key by key otherwise. Returns what
    /// only the host can do.
    pub fn vi_text(
        &mut self,
        file: &mut OpenFile,
        input: &TextInput,
        host: &mut ViHost<'_>,
        now: Millis,
    ) -> Vec<ViEffect> {
        self.lsp_input();
        self.vi_ready(file);
        let text = input.text.as_str();
        if text.is_empty() || self.vi.is_none() || self.lsp_narrow(text) {
            return Vec::new();
        }
        let inserting = self.vi_mode().is_some_and(ViMode::is_inserting);
        let in_cmdline = self.vi.as_ref().is_some_and(ViMachine::in_command_line);
        // An input method's piece of the line (an accent held on a letter) is replaced in Insert mode: the piece is
        // chosen, then the text goes in as an editing command the machine records for `.`.
        let replace = input
            .replace
            .as_ref()
            .filter(|_| inserting && !in_cmdline && self.ime_base.0 == self.sel.head.line);
        let keys = if let Some(bytes) = replace {
            self.enter(file);
            let line = self.sel.head.line;
            let len = file.doc.rope().line(line).map_or(0, str::len);
            let base = self.ime_base.1;
            let (start, end) = ((bytes.start + base).min(len), (bytes.end + base).min(len));
            let piece = crate::position::Selection {
                anchor: Pos::new(line, start.min(end)),
                head: Pos::new(line, end.max(start)),
            };
            file.doc.set_selections(piece, &[], false);
            self.leave(file);
            vec![ViKey::Command(typed(text.to_owned()))]
        } else if self.vi_composes() {
            // Text where text is typed (Insert, Replace, the command line).
            vec![ViKey::Text(text.to_owned())]
        } else {
            // Elsewhere each character is a command.
            text.chars().map(ViKey::Char).collect()
        };
        let out = self.vi_feed(file, host, keys, now);
        // Typing in Insert mode is what the completion and signature answer; an input method's piece is not.
        if inserting && replace.is_none() && file.lsp.is_some() {
            self.lsp.typed.push_str(text);
        }
        out
    }

    /// A paste (⌘V) in Insert mode or on the command line goes in as typed, so `.` repeats it and the command line
    /// gets it. `None`: not Vi's to take — the host pastes as without Vi (Normal mode has `"+P`).
    pub fn vi_paste(
        &mut self,
        file: &mut OpenFile,
        text: &str,
        host: &mut ViHost<'_>,
        now: Millis,
    ) -> Option<Vec<ViEffect>> {
        self.vi_ready(file);
        let vi = self.vi.as_ref()?;
        if !(vi.mode().is_inserting() || vi.in_command_line()) {
            return None;
        }
        Some(self.vi_feed(file, host, vec![ViKey::Text(text.to_owned())], now))
    }

    /// Feeds `keys` to the machine and carries out what is the pane's; returns the rest.
    fn vi_feed(
        &mut self,
        file: &mut OpenFile,
        host: &mut ViHost<'_>,
        keys: Vec<ViKey>,
        now: Millis,
    ) -> Vec<ViEffect> {
        self.enter(file);
        let page_rows = self.metrics.map_or(1, |m| m.rows.max(1));
        let shown = self.metrics.map_or(1, |m| m.rows.max(1));
        let closed: Vec<FoldRange> = self.folds.closed(&mut file.doc).to_vec();
        let first_row = whole_rows(self.scroll, self.row_height());
        let tab_size = self.options.tab_size;
        let read_only = file.doc.is_read_only();
        let mut effects = Vec::new();
        {
            let rows = self
                .layout
                .current_for(&mut file.doc, &mut self.folds, &self.cursors);
            let total = rows.total_rows();
            let top = rows.row_slice(first_row.min(total - 1)).line;
            let bottom = rows.row_slice((first_row + shown - 1).min(total - 1)).line;
            let mut env = ViEnv {
                ctx: ViContext {
                    cmd: CommandContext {
                        tab_size,
                        layout: &rows,
                        page_rows,
                        comment_prefix: file.comment_prefix,
                        now,
                    },
                    viewport_top: top,
                    viewport_bottom: bottom,
                    folds: Some(&closed),
                },
                shared: &mut *host.shared,
                clipboard: match &mut host.clipboard {
                    Some(c) => Some(&mut **c),
                    None => None,
                },
                syntax: file.highlighter.as_mut(),
                read_only,
                file_name: host.file_name,
                file_key: host.file_key,
            };
            if let Some(vi) = &mut self.vi {
                for key in keys {
                    effects.extend(vi.feed(&mut file.doc, &mut env, key).effects);
                }
            }
        }
        self.leave(file);
        self.reveal_cursor(file);
        effects
            .into_iter()
            .filter_map(|effect| self.vi_effect(file, effect))
            .collect()
    }

    /// Carries out an effect of the pane's own; hands back one for the host.
    fn vi_effect(&mut self, file: &mut OpenFile, effect: ViEffect) -> Option<ViEffect> {
        let at = self.sel.head;
        match effect {
            ViEffect::Bell => {}
            ViEffect::Scroll { line, to } => self.vi_scroll(file, line, to),
            ViEffect::ScrollLines { delta } => {
                #[allow(clippy::cast_precision_loss, reason = "a few hundred lines")]
                let dy = delta as f32 * self.row_height();
                self.scroll_by(file, dy);
            }
            ViEffect::Fold(action) => {
                let key = match action {
                    FoldAction::Close => FoldKey::Fold,
                    FoldAction::Open => FoldKey::Unfold,
                    FoldAction::Toggle => {
                        if self.folds.closed_at(&mut file.doc, at.line).is_some() {
                            FoldKey::Unfold
                        } else {
                            FoldKey::Fold
                        }
                    }
                    FoldAction::CloseAll => FoldKey::FoldAll,
                    FoldAction::OpenAll => FoldKey::UnfoldAll,
                };
                self.fold_key(file, key);
            }
            ViEffect::Set { option, value } => return self.vi_set(option, value),
            ViEffect::Definition => self.ask_locations(LocationKind::Definition, at),
            ViEffect::Hover => self.hover_at_cursor(),
            ViEffect::Locations(kind) => self.ask_locations(
                match kind {
                    ViLocation::Implementation => LocationKind::Implementation,
                    ViLocation::TypeDefinition => LocationKind::TypeDefinition,
                    ViLocation::References => LocationKind::References,
                },
                at,
            ),
            ViEffect::Problem { forward } => self.go_to_problem(file, forward),
            ViEffect::CodeAction { range } => self.ask_actions(file, range),
            ViEffect::Format => self.ask_format(file),
            other => return Some(other),
        }
        None
    }

    /// `zt zz zb`: `line` at the top, the middle or the bottom of the view.
    fn vi_scroll(&mut self, file: &mut OpenFile, line: usize, to: ScrollTo) {
        let shown = self.metrics.map_or(1, |m| m.rows.max(1));
        let row = {
            let rows = self
                .layout
                .current_for(&mut file.doc, &mut self.folds, &self.cursors);
            rows.cursor_cell(Pos::new(line, 0)).row
        };
        let top = match to {
            ScrollTo::Top => row,
            ScrollTo::Center => row.saturating_sub(shown / 2),
            ScrollTo::Bottom => row.saturating_sub(shown.saturating_sub(1)),
        };
        self.scroll = rows_px(top, self.row_height());
        self.clamp_scroll(file);
    }

    /// `:set` of what the pane draws: wrapping and line numbers; anything else is the host's.
    fn vi_set(&mut self, option: SetOption, value: SetValue) -> Option<ViEffect> {
        let turn = |now: bool| match value {
            SetValue::On => true,
            SetValue::Off => false,
            SetValue::Toggle => !now,
        };
        let mut options = self.options;
        match option {
            SetOption::Wrap => options.wrap = turn(options.wrap),
            // `number` and `relativenumber` are two switches (Axiomata's `viOptions.ts`): numbers alone are Absolute,
            // relative ones alone Relative, both Hybrid, neither Off.
            SetOption::Number | SetOption::RelativeNumber => {
                let number = matches!(options.gutter, GutterMode::Absolute | GutterMode::Hybrid);
                let relative = matches!(options.gutter, GutterMode::Relative | GutterMode::Hybrid);
                let (number, relative) = if option == SetOption::Number {
                    (turn(number), relative)
                } else {
                    (number, turn(relative))
                };
                options.gutter = match (number, relative) {
                    (false, false) => GutterMode::Off,
                    (true, false) => GutterMode::Absolute,
                    (false, true) => GutterMode::Relative,
                    (true, true) => GutterMode::Hybrid,
                };
            }
            other @ SetOption::List => {
                return Some(ViEffect::Set {
                    option: other,
                    value,
                });
            }
        }
        self.set_options(options);
        None
    }

    /// A click or a drag in Vi: the machine follows where the cursor went (a drag selects in Visual mode).
    pub(super) fn vi_follow_mouse(&mut self, file: &mut OpenFile) {
        // Taken before the machine may start: a new machine sets a cursor of its own.
        let sel = self.sel;
        self.vi_ready(file);
        if self.vi.is_none() {
            return;
        }
        self.enter(file);
        if let Some(vi) = &mut self.vi {
            if sel.anchor == sel.head {
                vi.place_cursor(&mut file.doc, sel.head);
            } else {
                // A mouse selection ends after its last character, a Visual one on it.
                let rope = file.doc.rope();
                let (anchor, head) = if sel.anchor < sel.head {
                    (sel.anchor, char_before(rope, sel.head))
                } else {
                    (char_before(rope, sel.anchor), sel.head)
                };
                vi.select_visual(&mut file.doc, anchor, head);
            }
        }
        self.leave(file);
    }

    /// The cursor's shape, the Visual region and the mode for the frame.
    pub(super) fn vi_decorate(
        &mut self,
        file: &mut OpenFile,
        frame: &mut Frame,
        shown: &std::ops::RangeInclusive<usize>,
        window: &Bytes<usize>,
    ) {
        let Some(vi) = &self.vi else {
            return;
        };
        let shape = match vi.cursor_shape() {
            crate::vi::CursorShape::Block => CursorShape::Block,
            crate::vi::CursorShape::Bar => CursorShape::Bar,
            crate::vi::CursorShape::Underline => CursorShape::Underline,
        };
        for cursor in &mut frame.cursors {
            cursor.shape = shape;
        }
        frame.vi = Some(vi.status());
        let tab_size = self.options.tab_size;
        let Some(region) = vi.visual_region(&file.doc, tab_size) else {
            return;
        };
        let ranges: Vec<Range> = match region {
            Region::Char { start, end } => vec![Range::new(start, end)],
            Region::Line { first, last } => vec![Range::new(
                Pos::new(first, 0),
                Pos::new(last, file.doc.rope().line(last).map_or(0, str::len)),
            )],
            Region::Block {
                first,
                last,
                left,
                right,
            } => (first..=last)
                .map(|line| {
                    let text = file.doc.rope().line(line).unwrap_or_default();
                    let (s, e) = crate::vi::regions::block_cols(text, left, right, tab_size);
                    Range::new(Pos::new(line, s), Pos::new(line, e.max(s)))
                })
                .collect(),
        };
        let rows = self
            .layout
            .current_for(&mut file.doc, &mut self.folds, &self.cursors);
        frame.marks.retain(|m| m.kind != MarkKind::Selection);
        frame.marks.extend(range_marks(
            rows,
            ranges,
            shown.clone(),
            window,
            MarkKind::Selection,
        ));
    }

    /// Vi's search on the rows shown — what a search being typed would find, and the last search's matches while
    /// `hlsearch` is on — as the find bar's marks. The host lends what the panes share.
    pub fn vi_search_marks(&mut self, file: &mut OpenFile, shared: &ViShared, frame: &mut Frame) {
        if self.vi.is_none() || frame.rows.is_empty() {
            return;
        }
        let window = self.window();
        let Some(vi) = &mut self.vi else {
            return;
        };
        let first = frame.first_row;
        let shown = first..=first + frame.rows.len() - 1;
        let rows = self
            .layout
            .current_for(&mut file.doc, &mut self.folds, &self.cursors);
        let (first_line, last_line) = (
            rows.row_slice(*shown.start()).line,
            rows.row_slice(*shown.end()).line,
        );
        let found = vi.search_highlights(&file.doc, shared, first_line, last_line);
        let matches = found.matches.iter().flat_map(|(line, cols)| {
            cols.iter()
                .map(move |c| Range::new(Pos::new(*line, c.start), Pos::new(*line, c.end)))
        });
        let mut marks = range_marks(rows, matches, shown.clone(), &window, MarkKind::Match);
        if let Some(current) = found.current {
            marks.extend(range_marks(
                rows,
                [current],
                shown,
                &window,
                MarkKind::MatchCurrent,
            ));
        }
        // Under the selection and the cursor.
        marks.append(&mut frame.marks);
        frame.marks = marks;
    }
}

/// The place of the character before `p`: on its line, else the last of the line before (a triple click's selection
/// ends at the next line's start).
fn char_before(rope: &crate::rope::Rope, p: Pos) -> Pos {
    if p.col > 0 {
        let line = rope.line(p.line).unwrap_or_default();
        return Pos::new(
            p.line,
            crate::text::prev_grapheme(line, p.col.min(line.len())),
        );
    }
    match p.line.checked_sub(1) {
        Some(above) => {
            let line = rope.line(above).unwrap_or_default();
            Pos::new(above, crate::text::prev_grapheme(line, line.len()))
        }
        None => p,
    }
}

#[cfg(test)]
#[path = "pane_vi_tests.rs"]
mod tests;
