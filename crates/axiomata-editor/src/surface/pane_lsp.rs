//! A pane's side of the language server (Lohe L3d-3 d4; Axiomata-OS ED6): the problems under the text and in the
//! gutter, what the pointer rests on, going to a definition, the completions, the call's signature and the code
//! actions. The client — one per server — and its transport stay the host's; the host opens a file on it
//! ([`OpenFile::lsp_attach`]), calls [`Pane::lsp`] after every event the pane took and whenever [`Pane::lsp_wake`]
//! says, and hands every event the client read to [`Pane::lsp_event`]. What only the host can do comes back as
//! [`LspDo`].

use std::ops::RangeInclusive;

use crate::commands::{Command, completion_targets};
use crate::document::{Change, Millis};
use crate::error::EditError;
use crate::layout::Rows;
use crate::lsp::{
    Answer, Asked, Capabilities, CodeActionItem, Diagnostic, DiagnosticSet, FileEdits, Location,
    LocationKind, LspClient, LspEvent, RequestId, Severity, WorkspaceEdit, action_tag, fixes_only,
    uri_path,
};
use crate::position::{Pos, Range, Selection};
use crate::snippet::SnippetSession;
use crate::surface::{
    ActionMenu, ActionRow, Caret, CompletionAsk, CompletionMenu, CompletionRow, Frame,
    HoverProblem, KeyInput, LspKey, LspNote, MarkKind, Popup, PopupBody, SignatureAsk,
    SignatureHint, SignatureLine, lsp_key_action,
};
use crate::text::word_at;

use super::findbar::range_marks;
use super::{Bytes, KeyOutcome, OpenFile, Pane};

/// How long the pointer rests on a symbol before what is known about it shows (Axiomata's `HOVER_DELAY_MS`).
pub const HOVER_MS: u64 = 350;

/// How long a card stays after the pointer left its symbol, so the pointer can reach it (to scroll it, or press "Fix…").
pub const HOVER_GRACE_MS: u64 = 400;

/// How many rows ⇞/⇟ move the light in a menu.
const MENU_PAGE: isize = 8;

/// What only the host can do.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum LspDo {
    /// Open the file of `Location` and go there: a place in another file.
    Open(Location),
    /// Apply these edits to other files (a rename's, an action's): the host's open files, or refuse.
    Edit(WorkspaceEdit),
}

/// The file's place on its server.
#[derive(Debug)]
pub(super) struct FileLsp {
    /// Its name there.
    uri: String,
    /// Its problems, as the client last read them.
    diagnostics: DiagnosticSet,
    /// What the server offers.
    caps: Capabilities,
}

impl OpenFile {
    /// Opens the file on `client` as `uri` (`language_id` as the protocol names its language). The client keeps the
    /// server in step from here on ([`Pane::lsp`]).
    pub fn lsp_attach(&mut self, client: &mut LspClient, uri: &str, language_id: &str) {
        client.open(uri, language_id, &mut self.doc);
        self.lsp = Some(FileLsp {
            uri: uri.to_owned(),
            diagnostics: client.diagnostics(uri).cloned().unwrap_or_default(),
            caps: client.capabilities().clone(),
        });
    }

    /// Closes the file on its server.
    pub fn lsp_detach(&mut self, client: &mut LspClient) {
        if let Some(lsp) = self.lsp.take() {
            client.close(&lsp.uri, &mut self.doc);
        }
    }

    /// The file was saved: its server hears it, and one that checks on save (rust-analyzer) renews its problems.
    pub fn lsp_saved(&mut self, client: &mut LspClient) {
        if let Some(lsp) = &self.lsp {
            client.saved(&lsp.uri, &mut self.doc);
        }
    }

    /// The file's name on its server, while it is open there.
    #[must_use]
    pub fn lsp_uri(&self) -> Option<&str> {
        self.lsp.as_ref().map(|l| l.uri.as_str())
    }

    /// Reads the file's problems and what the server offers again: after the client told of new diagnostics, that it
    /// is ready, or gone.
    pub fn lsp_refresh(&mut self, client: &LspClient) {
        if let Some(lsp) = &mut self.lsp {
            lsp.diagnostics = client.diagnostics(&lsp.uri).cloned().unwrap_or_default();
            lsp.caps = client.capabilities().clone();
        }
    }

    /// Whether `uri` names this file.
    fn is_this(&self, uri: &str) -> bool {
        self.lsp.as_ref().is_some_and(|l| {
            l.uri == uri || uri_path(&l.uri).is_some_and(|p| uri_path(uri).as_ref() == Some(&p))
        })
    }
}

/// A request to send at the next pump.
#[derive(Debug, Clone)]
enum Ask {
    Completion(CompletionAsk),
    Signature(SignatureAsk),
    Hover {
        at: Pos,
        keyboard: bool,
    },
    Locations(LocationKind, Pos),
    Actions {
        range: Range,
        anchor: Pos,
        fix: Option<Diagnostic>,
    },
    ResolveAction(CodeActionItem),
    ResolveCompletion,
    Format,
}

/// A request sent, waiting for its answer.
#[derive(Debug, Clone)]
enum Pending {
    Completion(CompletionAsk),
    /// The label of the completion being filled in.
    ResolveCompletion(String),
    Signature(SignatureAsk),
    Hover {
        at: Pos,
        keyboard: bool,
    },
    Locations(LocationKind),
    Actions {
        anchor: Pos,
        fix: bool,
    },
    ResolveAction,
    Format,
    Command,
}

/// What the pointer rests on.
#[derive(Debug, Clone, Copy)]
struct Pointer {
    at: Pos,
    /// Moved since the last pump: its resting time starts anew.
    moved: bool,
}

/// What is known at a place, shown on a card.
#[derive(Debug, Clone)]
struct HoverCard {
    at: Pos,
    problems: Vec<HoverProblem>,
    markdown: Option<String>,
    /// The problem "Fix…" asks code actions for.
    fix: Option<Diagnostic>,
    /// Asked for by a key: it stays while the cursor does.
    keyboard: bool,
}

/// The places a request found, listed.
#[derive(Debug, Clone)]
struct PlacesList {
    kind: LocationKind,
    items: Vec<Location>,
    selected: usize,
    at: Pos,
}

/// A pane's menus, cards and requests.
#[derive(Debug, Default)]
pub(super) struct LspPane {
    /// Text typed since the last pump: the menus decide on it there, where the server's trigger characters are known.
    pub(super) typed: String,
    completion: CompletionMenu,
    signature: SignatureHint,
    actions: ActionMenu,
    hover: Option<HoverCard>,
    places: Option<PlacesList>,
    queue: Vec<Ask>,
    pending: Vec<(RequestId, Pending)>,
    /// The main selection and the text's revision at the last pump: a move since narrows or closes the menus.
    seen: Option<(Selection, u64)>,
    pointer: Option<Pointer>,
    hover_due: Option<Millis>,
    /// Since when the pointer is off a card with "Fix…".
    leaving: Option<Millis>,
    leaving_now: bool,
    /// The pointer is on the card (and its key).
    on_card: bool,
    /// The symbol under the pointer while ⌘ is held.
    link: Option<Range>,
    pub(super) note: Option<LspNote>,
    /// A command of ours runs: its edits for this file are taken until then.
    command: Option<(RequestId, Millis)>,
    /// The completion taken waits for the server to fill it in (an auto-import's edits) until then.
    taking: Option<Millis>,
    /// The label of the lit completion the server filled in last.
    resolved: Option<String>,
    out: Vec<LspDo>,
}

/// How long a taken completion waits for the server to fill it in (Axiomata's `RESOLVE_LIMIT_MS`).
pub const RESOLVE_WAIT_MS: u64 = 400;

impl Pane {
    /// The main cursor as the menus read it.
    fn caret<'a>(&self, file: &'a OpenFile) -> Caret<'a> {
        Caret {
            sel: self.sel,
            several: !self.extra.is_empty(),
            line: file.doc.rope().line(self.sel.head.line).unwrap_or_default(),
        }
    }

    /// The owner did something: what the language server part had to say is said.
    pub(super) fn lsp_input(&mut self) {
        self.lsp.note = None;
        // A completion waiting to be filled in is not taken once the owner does something else.
        self.lsp.taking = None;
    }

    /// Forgets the requests of `kind` on their way: a menu closed must not open again when its answer comes.
    fn drop_pending(&mut self, kind: impl Fn(&Pending) -> bool) {
        self.lsp.pending.retain(|(_, p)| !kind(p));
    }

    /// Typed text while the code actions' menu is open narrows it; the list of places closes. Whether it was taken.
    pub(super) fn lsp_narrow(&mut self, text: &str) -> bool {
        self.lsp.places = None;
        if !self.lsp.actions.is_open() {
            return false;
        }
        for c in text.chars() {
            self.lsp.actions.narrow(Some(c));
        }
        true
    }

    /// Asks where the symbol at `at` is defined (implemented, used).
    pub(super) fn ask_locations(&mut self, kind: LocationKind, at: Pos) {
        self.lsp.queue.push(Ask::Locations(kind, at));
    }

    /// The pointer moved over the text without a button: where it is now, in the text.
    pub(super) fn pointer_over(&mut self, file: &mut OpenFile, mouse: super::Mouse) {
        self.catch_up(file);
        let scrolled = super::rows_px(self.window().start, 1.0);
        let rows = self
            .layout
            .current_for(&mut file.doc, &mut self.folds, &self.cursors);
        // Left of the text (the gutter) is no symbol to rest on.
        if mouse.cell < 0.0 {
            self.pointer_left();
            return;
        }
        let at = super::pos_at(rows, mouse.row, mouse.cell + scrolled);
        self.pointer_moved(file, at, mouse.primary);
    }

    /// The pointer moved to `at` over the text, ⌘ held or not.
    fn pointer_moved(&mut self, file: &OpenFile, at: Pos, primary: bool) {
        // Over the card or its key the text below still hears the pointer: that is no move over the text.
        if self.pointer_on_shown_card() {
            return;
        }
        let same = self.lsp.pointer.is_some_and(|p| p.at == at);
        // Back on the card's own symbol: it stays.
        if self.lsp.hover.as_ref().is_some_and(|card| card.at == at) {
            self.lsp.leaving = None;
            self.lsp.leaving_now = false;
        }
        if !same {
            self.lsp.pointer = Some(Pointer { at, moved: true });
            self.lsp.hover_due = None;
            // Every card waits a moment: the pointer may be on its way to it, to scroll it or press "Fix…".
            if self
                .lsp
                .hover
                .as_ref()
                .is_some_and(|card| !card.keyboard && card.at != at)
            {
                self.lsp.leaving_now = true;
            }
        }
        self.lsp.link = if primary && file.lsp.is_some() {
            let line = file.doc.rope().line(at.line).unwrap_or_default();
            let word = word_at(line, at.col);
            (word.start < word.end)
                .then(|| Range::new(Pos::new(at.line, word.start), Pos::new(at.line, word.end)))
        } else {
            None
        };
    }

    /// The pointer left the text: a card goes after a moment, unless the pointer reaches it.
    pub fn pointer_left(&mut self) {
        self.lsp.pointer = None;
        self.lsp.hover_due = None;
        self.lsp.link = None;
        // On the card the pointer has left the text: that is no leaving of the card (the two reports may come in
        // either order).
        if self.pointer_on_shown_card() {
            return;
        }
        if self.lsp.hover.as_ref().is_some_and(|card| !card.keyboard) {
            self.lsp.leaving_now = true;
        }
    }

    /// The pointer is on the card or its key (`true`), or left them: a card the pointer is on stays. The host tells
    /// it with one value for the card and its key together.
    pub fn pointer_on_card(&mut self, on: bool) {
        self.lsp.on_card = on && self.lsp.hover.is_some();
        if self.lsp.on_card {
            self.lsp.leaving = None;
            self.lsp.leaving_now = false;
        } else if self.lsp.hover.is_some() {
            self.lsp.leaving_now = true;
        }
    }

    /// Whether the pointer is on a card that shows: what the host last said holds only while that card is there (a
    /// card that goes is never told left by the view).
    fn pointer_on_shown_card(&mut self) -> bool {
        if self.lsp.hover.is_none() {
            self.lsp.on_card = false;
        }
        self.lsp.on_card
    }

    /// The card's "Fix…": the code actions for its problem.
    pub fn hover_fix(&mut self) {
        if let Some(card) = self.lsp.hover.take()
            && let Some(fix) = card.fix
        {
            self.lsp.queue.push(Ask::Actions {
                range: fix.range,
                anchor: fix.range.start,
                fix: Some(fix),
            });
        }
    }

    /// When the pane wants [`Pane::lsp`] called again though nothing happened: the pointer's resting time, a card's
    /// grace.
    #[must_use]
    pub fn lsp_wake(&self) -> Option<Millis> {
        let grace = self
            .lsp
            .leaving
            .map(|since| Millis(since.0 + HOVER_GRACE_MS));
        [self.lsp.hover_due, grace, self.lsp.taking]
            .into_iter()
            .flatten()
            .min()
    }

    /// A key while the language server's menus or cards are open, or one of its keys. `None`: not taken.
    pub(super) fn lsp_key(
        &mut self,
        file: &mut OpenFile,
        input: &KeyInput,
        now: Millis,
    ) -> Result<Option<KeyOutcome>, EditError> {
        let bare = !input.meta && !input.alt && !input.ctrl && !input.shift;
        if self.lsp.completion.is_open() {
            let mut moved = true;
            match input.key.as_str() {
                "ArrowDown" if bare => self.lsp.completion.move_by(1),
                "ArrowUp" if bare => self.lsp.completion.move_by(-1),
                "n" if input.ctrl && !input.meta => self.lsp.completion.move_by(1),
                "p" if input.ctrl && !input.meta => self.lsp.completion.move_by(-1),
                "PageDown" if bare => self.lsp.completion.move_by(MENU_PAGE),
                "PageUp" if bare => self.lsp.completion.move_by(-MENU_PAGE),
                "Enter" | "Tab" if bare => {
                    // Filled in first (an auto-import's edits), for a moment at most.
                    self.take_completion_soon(file, now)?;
                    moved = false;
                }
                "Escape" if bare => {
                    self.lsp.completion.close();
                    self.drop_pending(|p| {
                        matches!(p, Pending::Completion(_) | Pending::ResolveCompletion(_))
                    });
                    moved = false;
                }
                _ => return Ok(self.lsp_command_key(file, input)),
            }
            if moved {
                self.lsp.queue.push(Ask::ResolveCompletion);
            }
            return Ok(Some(KeyOutcome::Done));
        }
        if self.lsp.actions.is_open() {
            match input.key.as_str() {
                "ArrowDown" if bare => self.lsp.actions.move_by(1),
                "ArrowUp" if bare => self.lsp.actions.move_by(-1),
                "Backspace" if bare => self.lsp.actions.narrow(None),
                "Escape" if bare => self.lsp.actions.close(),
                "Enter" if bare => self.take_action(None),
                k if bare
                    && k.len() == 1
                    && ('1'..='9').contains(&k.chars().next().unwrap_or(' ')) =>
                {
                    self.take_action(k.parse().ok());
                }
                // Anything else is for the menu's text: typing narrows it (`lsp_narrow`).
                _ if !input.meta && !input.ctrl => return Ok(None),
                _ => self.lsp.actions.close(),
            }
            return Ok(Some(KeyOutcome::Done));
        }
        if let Some(places) = &mut self.lsp.places {
            let n = places.items.len().max(1);
            match input.key.as_str() {
                "ArrowDown" if bare => places.selected = (places.selected + 1) % n,
                "ArrowUp" if bare => places.selected = (places.selected + n - 1) % n,
                "Enter" if bare => {
                    let pick = places.selected;
                    self.pick_place(file, pick);
                }
                "Escape" if bare => self.lsp.places = None,
                _ => {
                    self.lsp.places = None;
                    return Ok(self.lsp_command_key(file, input));
                }
            }
            return Ok(Some(KeyOutcome::Done));
        }
        if input.key == "Escape" && bare {
            // Whatever is still on its way is not wanted any more, shown or not; the key goes on when nothing showed.
            self.drop_pending(|p| {
                matches!(
                    p,
                    Pending::Signature(_)
                        | Pending::Completion(_)
                        | Pending::ResolveCompletion(_)
                        | Pending::Hover { keyboard: true, .. }
                )
            });
            // A card asked for by a key, and the signature; a card the pointer brought goes with the pointer.
            let keyboard_card = self.lsp.hover.as_ref().is_some_and(|c| c.keyboard);
            if keyboard_card || self.lsp.signature.is_open() {
                if keyboard_card {
                    self.lsp.hover = None;
                }
                self.lsp.signature.close();
                return Ok(Some(KeyOutcome::Done));
            }
            return Ok(None);
        }
        Ok(self.lsp_command_key(file, input))
    }

    /// One of the language server's own keys (F12, ⌘., ⌃Space, …).
    fn lsp_command_key(&mut self, file: &mut OpenFile, input: &KeyInput) -> Option<KeyOutcome> {
        let key = lsp_key_action(input)?;
        let Some(lsp) = &file.lsp else {
            // ⌘L selects the line where no server offers actions.
            if key == LspKey::CodeActionsOrLine {
                return None;
            }
            self.lsp.note = Some(LspNote::NoServer);
            return Some(KeyOutcome::Done);
        };
        let offers_actions = lsp.caps.code_actions;
        let at = self.sel.head;
        match key {
            LspKey::Definition => self.ask_locations(LocationKind::Definition, at),
            LspKey::Implementations => self.ask_locations(LocationKind::Implementation, at),
            LspKey::References => self.ask_locations(LocationKind::References, at),
            LspKey::NextProblem | LspKey::PreviousProblem => {
                self.go_to_problem(file, key == LspKey::NextProblem);
            }
            LspKey::CodeActionsOrLine if !offers_actions => return None,
            LspKey::CodeActions | LspKey::CodeActionsOrLine => {
                if offers_actions {
                    self.lsp.queue.push(Ask::Actions {
                        range: self.sel.range(),
                        anchor: at,
                        fix: None,
                    });
                } else {
                    self.lsp.note = Some(LspNote::ServerHasNoActions);
                }
            }
            LspKey::Format => self.lsp.queue.push(Ask::Format),
            LspKey::Complete => {
                if let Some(ask) = self.lsp.completion.invoke(self.caret(file)) {
                    self.lsp.queue.push(Ask::Completion(ask));
                }
            }
            LspKey::Signature => {
                if let Some(ask) = self.lsp.signature.invoke(self.caret(file)) {
                    self.lsp.queue.push(Ask::Signature(ask));
                }
            }
            // Renaming needs a field of the host's: it asks with `Pane::rename` (d4b).
            LspKey::Rename => return None,
        }
        Some(KeyOutcome::Done)
    }

    /// F8 / ⇧F8: the cursor goes to the next problem, or the one before; round at the ends.
    pub(super) fn go_to_problem(&mut self, file: &mut OpenFile, forward: bool) {
        let Some(lsp) = &file.lsp else {
            return;
        };
        let here = self.sel.head;
        let found = if forward {
            lsp.diagnostics.next(here)
        } else {
            lsp.diagnostics.previous(here)
        };
        let Some(at) = found.map(|d| d.range.start) else {
            return;
        };
        self.go_to_pos(file, at);
    }

    /// The cursor goes to the next problem of `severity`, round at the end: a host that counts them leads there.
    pub fn go_to_next_of(&mut self, file: &mut OpenFile, severity: Severity) {
        let found = file
            .lsp
            .as_ref()
            .and_then(|lsp| lsp.diagnostics.next_of(self.sel.head, severity))
            .map(|d| d.range.start);
        if let Some(at) = found {
            self.go_to_pos(file, at);
        }
    }

    /// One cursor at `at`, shown.
    fn go_to_pos(&mut self, file: &mut OpenFile, at: Pos) {
        self.enter(file);
        file.doc.set_selections(Selection::cursor(at), &[], false);
        self.leave(file);
        self.reveal_cursor(file);
    }

    /// Takes the lit completion: inserted, a snippet's stops walked with ⇥.
    fn take_completion(&mut self, file: &mut OpenFile, now: Millis) -> Result<(), EditError> {
        let caret = self.caret(file);
        let taken = self.lsp.completion.take(caret);
        self.lsp.taking = None;
        self.lsp.resolved = None;
        self.drop_pending(|p| matches!(p, Pending::Completion(_) | Pending::ResolveCompletion(_)));
        let Some(edit) = taken else {
            return Ok(());
        };
        self.lsp.typed.clear();
        self.end_snippet(file);
        self.enter(file);
        let targets = completion_targets(&file.doc, &edit);
        self.leave(file);
        let targets = targets?;
        self.run(file, &Command::Complete(edit), now)?;
        if !targets.stops.is_empty() {
            self.enter(file);
            let mut session = SnippetSession::new(&mut file.doc, targets.stops);
            if let Some(first) = session.current(&mut file.doc) {
                file.doc.set_selection(
                    Selection {
                        anchor: first.start,
                        head: first.end,
                    },
                    false,
                );
            }
            self.snippet = Some(session);
            self.leave(file);
        }
        // The text the menu just put in is no typing to answer.
        self.lsp.seen = Some((self.sel, file.doc.revision()));
        Ok(())
    }

    /// Whether the lit completion should be filled in by the server before it is taken: the server fills in, and
    /// has not for this one (rust-analyzer sends an auto-import's edits only then).
    fn needs_resolve(&self, file: &OpenFile) -> bool {
        let resolves = file
            .lsp
            .as_ref()
            .is_some_and(|l| l.caps.resolves_completion);
        resolves
            && self.lsp.completion.selected().is_some_and(|item| {
                item.additional_edits.is_empty()
                    && self.lsp.resolved.as_deref() != Some(item.label.as_str())
            })
    }

    /// Takes the lit completion once the server filled it in, or at once when there is nothing to wait for.
    fn take_completion_soon(&mut self, file: &mut OpenFile, now: Millis) -> Result<(), EditError> {
        if self.needs_resolve(file) {
            self.lsp.queue.push(Ask::ResolveCompletion);
            self.lsp.taking = Some(Millis(now.0 + RESOLVE_WAIT_MS));
            Ok(())
        } else {
            self.take_completion(file, now)
        }
    }

    /// Takes the lit code action (or number `number`): filled in by the server, then carried out.
    fn take_action(&mut self, number: Option<usize>) {
        if let Some(item) = self.lsp.actions.take(number) {
            self.lsp.queue.push(Ask::ResolveAction(item));
        }
    }

    /// A click on item `index` of the menu or list that shows.
    ///
    /// # Errors
    /// As [`Pane::run`], when a completion is inserted.
    pub fn popup_pick(
        &mut self,
        file: &mut OpenFile,
        index: usize,
        now: Millis,
    ) -> Result<(), EditError> {
        self.lsp_input();
        if self.lsp.completion.is_open() {
            self.lsp.completion.select(index);
            return self.take_completion_soon(file, now);
        }
        if self.lsp.actions.is_open() {
            self.lsp.actions.select(index);
            self.take_action(None);
            return Ok(());
        }
        if self.lsp.places.is_some() {
            self.pick_place(file, index);
        }
        Ok(())
    }

    /// Goes to place `index` of the list, which closes.
    fn pick_place(&mut self, file: &mut OpenFile, index: usize) {
        if let Some(places) = self.lsp.places.take()
            && let Some(place) = places.items.into_iter().nth(index)
        {
            self.go_to_place(file, place);
        }
    }

    /// Goes to `place`: here, or the host opens its file.
    fn go_to_place(&mut self, file: &mut OpenFile, place: Location) {
        if file.is_this(&place.uri) {
            match place.bytes {
                Some(bytes) => self.go_to_pos(file, bytes.start),
                None => self.lsp.note = Some(LspNote::TextChanged),
            }
        } else if uri_path(&place.uri).is_some() {
            // Only a plain file reaches the host; the place's name is the server's and is checked again there.
            self.lsp.out.push(LspDo::Open(place));
        } else {
            self.lsp.note = Some(LspNote::NotAFile);
        }
    }

    /// Sends what waits, follows the cursor and the pointer, and returns what only the host can do. Call it after
    /// every event the pane took and at [`Pane::lsp_wake`].
    pub fn lsp(&mut self, file: &mut OpenFile, client: &mut LspClient, now: Millis) -> Vec<LspDo> {
        let Some(uri) = file.lsp_uri().map(ToOwned::to_owned) else {
            self.lsp.queue.clear();
            self.lsp.typed.clear();
            return std::mem::take(&mut self.lsp.out);
        };
        self.catch_up(file);
        client.changed(&uri, &mut file.doc, now);
        self.follow_cursor(file);
        self.follow_pointer(now);
        // The server did not fill the taken completion in time: it goes in as it is.
        if self.lsp.taking.is_some_and(|until| now >= until)
            && let Err(e) = self.take_completion(file, now)
        {
            self.lsp.note = Some(LspNote::Failed(e.to_string()));
        }
        for ask in std::mem::take(&mut self.lsp.queue) {
            self.send(file, client, &uri, ask, now);
        }
        std::mem::take(&mut self.lsp.out)
    }

    /// Typing asks the menus; a move narrows or closes them.
    fn follow_cursor(&mut self, file: &OpenFile) {
        let now_seen = (self.sel, file.doc.revision());
        let typed = std::mem::take(&mut self.lsp.typed);
        let caret = self.caret(file);
        let caps = file
            .lsp
            .as_ref()
            .map_or_else(Capabilities::default, |l| l.caps.clone());
        if !typed.is_empty() {
            if caps.completes
                && let Some(ask) =
                    self.lsp
                        .completion
                        .typed(caret, &typed, &caps.completion_triggers)
            {
                self.lsp.queue.push(Ask::Completion(ask));
            }
            if let Some(ask) = self.lsp.signature.typed(
                caret,
                &typed,
                &caps.signature_triggers,
                &caps.signature_retriggers,
            ) {
                self.lsp.queue.push(Ask::Signature(ask));
            }
        } else if self.lsp.seen.is_some_and(|seen| seen != now_seen) {
            if let Some(ask) = self.lsp.completion.follow(caret) {
                self.lsp.queue.push(Ask::Completion(ask));
            }
            if self.lsp.seen.is_some_and(|(sel, _)| sel != self.sel)
                && let Some(ask) = self.lsp.signature.follow(caret)
            {
                self.lsp.queue.push(Ask::Signature(ask));
            }
            self.lsp.actions.close();
            self.lsp.places = None;
            if self.lsp.hover.as_ref().is_some_and(|h| h.keyboard) {
                self.lsp.hover = None;
            }
        }
        // The lit item may be another now: it is filled in ahead (its documentation, an auto-import's edits).
        if self.lsp.completion.is_open() {
            self.lsp.queue.push(Ask::ResolveCompletion);
        }
        self.lsp.seen = Some(now_seen);
    }

    /// The pointer's resting time: a card is asked for once it rested; one the pointer left goes after its grace.
    fn follow_pointer(&mut self, now: Millis) {
        let on_card = self.pointer_on_shown_card();
        if self.lsp.leaving_now && !on_card {
            self.lsp.leaving.get_or_insert(now);
        }
        self.lsp.leaving_now = false;
        if let Some(since) = self.lsp.leaving
            && now.0 >= since.0 + HOVER_GRACE_MS
        {
            self.lsp.leaving = None;
            self.lsp.hover = None;
            self.lsp.on_card = false;
        }
        // While a card waits for the pointer to reach it, resting on the text on the way asks nothing: a new card
        // would take its place. The rest counts once the old card is gone, and not while the pointer is on a card.
        if let Some(pointer) = &mut self.lsp.pointer
            && pointer.moved
            && self.lsp.leaving.is_none()
            && !self.lsp.on_card
        {
            pointer.moved = false;
            self.lsp.hover_due = Some(Millis(now.0 + HOVER_MS));
        }
        if let (Some(due), Some(pointer)) = (self.lsp.hover_due, self.lsp.pointer)
            && now >= due
        {
            self.lsp.hover_due = None;
            if self.lsp.link.is_none() {
                self.lsp.queue.push(Ask::Hover {
                    at: pointer.at,
                    keyboard: false,
                });
            }
        }
    }

    /// Sends one request; one that cannot be sent is said when it was asked for by a key.
    fn send(
        &mut self,
        file: &mut OpenFile,
        client: &mut LspClient,
        uri: &str,
        ask: Ask,
        now: Millis,
    ) {
        let doc = &mut file.doc;
        let sent = match ask {
            Ask::Completion(ask) => client
                .completion(uri, doc, ask.at, ask.trigger.as_deref(), ask.again)
                .map(|id| Some((id, Pending::Completion(ask)))),
            Ask::Signature(ask) => client
                .signature_help(uri, doc, ask.at, ask.trigger.as_deref(), ask.retrigger)
                .map(|id| Some((id, Pending::Signature(ask)))),
            Ask::Hover { at, keyboard } => client
                .hover(uri, doc, at)
                .map(|id| Some((id, Pending::Hover { at, keyboard }))),
            Ask::Locations(kind, at) => client
                .locations(kind, uri, doc, at)
                .map(|id| Some((id, Pending::Locations(kind)))),
            Ask::Actions { range, anchor, fix } => {
                let lsp = file.lsp.as_ref();
                let raws: Vec<serde_json::Value> = match &fix {
                    Some(d) => vec![d.raw.clone()],
                    None => lsp.map_or_else(Vec::new, |l| problems_in(&l.diagnostics, range)),
                };
                client.code_actions(uri, doc, range, &raws).map(|id| {
                    Some((
                        id,
                        Pending::Actions {
                            anchor,
                            fix: fix.is_some(),
                        },
                    ))
                })
            }
            Ask::ResolveAction(item) => match client.resolve_code_action(uri, doc, &item) {
                Ok(Asked::Sent(id)) => Ok(Some((id, Pending::ResolveAction))),
                Ok(Asked::Answered(Answer::ResolvedCodeAction(item))) => {
                    self.carry_out(file, client, &item, now);
                    Ok(None)
                }
                Ok(Asked::Answered(_)) => Ok(None),
                Err(e) => Err(e),
            },
            Ask::ResolveCompletion => {
                let resolves = file
                    .lsp
                    .as_ref()
                    .is_some_and(|l| l.caps.resolves_completion);
                // Once per lit item: not when it was filled in, nor while its request is on its way.
                let asked =
                    |label: &str| {
                        self.lsp.resolved.as_deref() == Some(label)
                            || self.lsp.pending.iter().any(
                                |(_, p)| matches!(p, Pending::ResolveCompletion(l) if l == label),
                            )
                    };
                match self.lsp.completion.selected() {
                    Some(item) if resolves && !asked(&item.label) => client
                        .resolve_completion(uri, doc, item)
                        .map(|answer| match answer {
                            Asked::Sent(id) => {
                                Some((id, Pending::ResolveCompletion(item.label.clone())))
                            }
                            Asked::Answered(_) => None,
                        }),
                    _ => Ok(None),
                }
            }
            Ask::Format => {
                let options = self.options;
                let spaces = doc.indent().kind != crate::IndentKind::Tabs;
                client
                    .formatting(uri, doc, options.tab_size, spaces)
                    .map(|id| Some((id, Pending::Format)))
            }
        };
        match sent {
            Ok(Some((id, pending))) => {
                // A newer completion, signature or hover makes the older one's answer stale.
                self.lsp.pending.retain(|(_, p)| !same_kind(p, &pending));
                self.lsp.pending.push((id, pending));
            }
            Ok(None) => {}
            Err(error) => {
                if !matches!(
                    &error,
                    crate::lsp::LspError::NotReady | crate::lsp::LspError::NotOpen(_)
                ) {
                    self.lsp.note = Some(LspNote::Failed(error.to_string()));
                }
            }
        }
    }

    /// What the client read from the server. Returns what only the host can do.
    pub fn lsp_event(
        &mut self,
        file: &mut OpenFile,
        client: &mut LspClient,
        event: &LspEvent,
        now: Millis,
    ) -> Vec<LspDo> {
        match event {
            LspEvent::Ready | LspEvent::Diagnostics { .. } => file.lsp_refresh(client),
            LspEvent::Exited | LspEvent::Failed(_) => {
                file.lsp_refresh(client);
                self.lsp.completion.close();
                self.lsp.signature.close();
                self.lsp.actions.close();
                self.lsp.hover = None;
                self.lsp.pending.clear();
                self.lsp.command = None;
                self.lsp.taking = None;
            }
            LspEvent::Answer {
                id,
                revision,
                answer,
            } => {
                if let Some(at) = self.lsp.pending.iter().position(|(p, _)| p == id) {
                    let (_, pending) = self.lsp.pending.remove(at);
                    self.answered(file, client, pending, *revision, answer.clone(), now);
                }
            }
            LspEvent::AnswerFailed { id, error } => {
                if let Some(at) = self.lsp.pending.iter().position(|(p, _)| p == id) {
                    let (_, pending) = self.lsp.pending.remove(at);
                    if matches!(pending, Pending::Command) {
                        self.command_ended(now);
                    }
                    if matches!(
                        pending,
                        Pending::Locations(_)
                            | Pending::Actions { .. }
                            | Pending::ResolveAction
                            | Pending::Format
                            | Pending::Command
                    ) {
                        self.lsp.note = Some(LspNote::Failed(error.to_string()));
                    }
                }
            }
            LspEvent::ApplyEdit { id, edit } => {
                // Only the pane whose command runs takes the edit, and only for its own file: what a server asks of
                // other files on its own is not done (the owner chose an action on this one).
                if self.lsp.command.is_some_and(|(_, until)| now <= until) {
                    if edit.files.iter().all(|f| file.is_this(&f.uri)) {
                        let applied = self.apply_workspace_edit(file, edit, now);
                        client.answer_apply_edit(id, applied, None);
                    } else {
                        client.answer_apply_edit(
                            id,
                            false,
                            Some("edits to other files are not applied"),
                        );
                        self.lsp.note = Some(LspNote::OtherFilesNotEdited);
                    }
                }
            }
        }
        std::mem::take(&mut self.lsp.out)
    }

    /// An answer to one of this pane's requests.
    fn answered(
        &mut self,
        file: &mut OpenFile,
        client: &mut LspClient,
        pending: Pending,
        revision: u64,
        answer: Answer,
        now: Millis,
    ) {
        self.catch_up(file);
        let caret = self.caret(file);
        match (pending, answer) {
            (Pending::Completion(ask), Answer::Completion(list)) => {
                self.lsp.completion.answered(&ask, list, caret);
                self.lsp.queue.push(Ask::ResolveCompletion);
            }
            (Pending::ResolveCompletion(label), Answer::ResolvedCompletion(item)) => {
                self.lsp.resolved = Some(label);
                self.lsp.completion.resolved(*item);
                // A completion taken while it was filled in goes in now.
                if self.lsp.taking.take().is_some()
                    && let Err(e) = self.take_completion(file, now)
                {
                    self.lsp.note = Some(LspNote::Failed(e.to_string()));
                }
            }
            (Pending::Command, Answer::CommandDone) => self.command_ended(now),
            (Pending::Signature(ask), Answer::Signature(view)) => {
                self.lsp.signature.answered(&ask, view, caret);
            }
            (Pending::Hover { at, keyboard }, Answer::Hover(markdown)) => {
                self.show_hover(file, at, keyboard, markdown);
            }
            (Pending::Locations(kind), Answer::Locations(places)) => {
                self.found_places(file, kind, places);
            }
            (Pending::Actions { anchor, fix }, Answer::CodeActions(items)) => {
                let items = if fix { fixes_only(&items) } else { items };
                if !self.lsp.actions.show(anchor, &items) {
                    self.lsp.note = Some(LspNote::NoActions);
                }
            }
            (Pending::ResolveAction, Answer::ResolvedCodeAction(item)) => {
                if revision == file.doc.revision() {
                    self.carry_out(file, client, &item, now);
                } else {
                    self.lsp.note = Some(LspNote::TextChanged);
                }
            }
            (Pending::Format, Answer::Formatting(edits)) => {
                if revision != file.doc.revision() {
                    self.lsp.note = Some(LspNote::TextChanged);
                } else if let Some(edits) = edits {
                    self.replace_here(
                        file,
                        edits.into_iter().map(|e| Change {
                            range: e.range,
                            text: e.text,
                        }),
                        now,
                    );
                }
            }
            _ => {}
        }
    }

    /// The command answered: its late edits are taken a moment longer (the client's own grace), then no more.
    fn command_ended(&mut self, now: Millis) {
        if let Some((id, _)) = self.lsp.command {
            self.lsp.command = Some((id, Millis(now.0 + crate::lsp::APPLY_EDIT_GRACE.0)));
        }
    }

    /// Shows what is known at `at`: the problems there, and the server's note.
    fn show_hover(&mut self, file: &OpenFile, at: Pos, keyboard: bool, markdown: Option<String>) {
        // The pointer, or for a key the cursor, moved on meanwhile.
        let moved_on = if keyboard {
            self.sel.head != at
        } else {
            self.lsp.pointer.is_none_or(|p| p.at != at)
        };
        if moved_on {
            return;
        }
        // A card is new: the last one's grace is over.
        self.lsp.leaving = None;
        self.lsp.leaving_now = false;
        // The view says again where the pointer is once the new card is drawn under it.
        self.lsp.on_card = false;
        let problems: Vec<&Diagnostic> = file
            .lsp
            .as_ref()
            .map_or_else(Vec::new, |l| l.diagnostics.at(at));
        let fix = file
            .lsp
            .as_ref()
            .filter(|l| l.caps.code_actions)
            .and_then(|_| problems.first().map(|d| (*d).clone()));
        let problems: Vec<HoverProblem> = problems
            .into_iter()
            .map(|d| HoverProblem {
                severity: d.severity,
                message: d.message.clone(),
                source: d.source.as_ref().map(|s| match &d.code {
                    Some(code) => format!("{s} {code}"),
                    None => s.clone(),
                }),
            })
            .collect();
        let markdown = markdown.filter(|m| !m.trim().is_empty());
        if problems.is_empty() && markdown.is_none() {
            return;
        }
        self.lsp.hover = Some(HoverCard {
            at,
            problems,
            markdown,
            fix,
            keyboard,
        });
    }

    /// One place is gone to; several, or every use, are listed; none is said.
    fn found_places(&mut self, file: &mut OpenFile, kind: LocationKind, places: Vec<Location>) {
        if places.is_empty() {
            self.lsp.note = Some(LspNote::NothingFound(kind));
        } else if places.len() > 1 || kind == LocationKind::References {
            self.lsp.places = Some(PlacesList {
                kind,
                items: places,
                selected: 0,
                at: self.sel.head,
            });
        } else if let Some(place) = places.into_iter().next() {
            self.go_to_place(file, place);
        }
    }

    /// Carries out a code action filled in: its edit, then its command.
    fn carry_out(
        &mut self,
        file: &mut OpenFile,
        client: &mut LspClient,
        item: &CodeActionItem,
        now: Millis,
    ) {
        if file.doc.is_read_only() {
            self.lsp.note = Some(LspNote::ReadOnly);
            return;
        }
        if item.edit.is_none() && item.command.is_none() {
            self.lsp.note = Some(LspNote::ChangesNothing(item.title.clone()));
            return;
        }
        if let Some(raw) = &item.edit {
            match client.workspace_edit(raw) {
                Ok(edit) => {
                    if !self.apply_workspace_edit(file, &edit, now) {
                        return;
                    }
                }
                Err(refused) => {
                    self.lsp.note = Some(LspNote::Failed(refused.to_string()));
                    return;
                }
            }
        }
        if let Some(command) = &item.command {
            match client.execute_command(command, now) {
                Ok(id) => {
                    self.lsp.command = Some((id, Millis(now.0 + crate::lsp::COMMAND_LIMIT.0)));
                    self.lsp.pending.push((id, Pending::Command));
                }
                Err(e) => self.lsp.note = Some(LspNote::Failed(e.to_string())),
            }
        }
    }

    /// Applies this file's part of `edit` here and hands the other files' to the host. Whether this file's part could
    /// be applied.
    fn apply_workspace_edit(
        &mut self,
        file: &mut OpenFile,
        edit: &WorkspaceEdit,
        now: Millis,
    ) -> bool {
        let (here, elsewhere): (Vec<&FileEdits>, Vec<&FileEdits>) =
            edit.files.iter().partition(|f| file.is_this(&f.uri));
        let mut applied = true;
        for part in here {
            if let Some(edits) = &part.bytes {
                let changes = edits.iter().map(|e| Change {
                    range: e.range,
                    text: e.text.clone(),
                });
                applied &= self.replace_here(file, changes, now);
            } else {
                // The server made them for a text this one has parted from.
                self.lsp.note = Some(LspNote::TextChanged);
                applied = false;
            }
        }
        if applied && !elsewhere.is_empty() {
            self.lsp.out.push(LspDo::Edit(WorkspaceEdit {
                files: elsewhere.into_iter().cloned().collect(),
            }));
        }
        applied
    }

    /// Applies edits of this file in one step. Whether they went in.
    fn replace_here(
        &mut self,
        file: &mut OpenFile,
        changes: impl IntoIterator<Item = Change>,
        now: Millis,
    ) -> bool {
        let changes: Vec<Change> = changes.into_iter().collect();
        if changes.is_empty() {
            return true;
        }
        match self.run(file, &Command::ReplaceText(changes), now) {
            Ok(()) => true,
            Err(EditError::ReadOnly) => {
                self.lsp.note = Some(LspNote::ReadOnly);
                false
            }
            Err(e) => {
                self.lsp.note = Some(LspNote::Failed(e.to_string()));
                false
            }
        }
    }

    /// Applies edits a server made for this file (another pane's rename or action): the host passes them on.
    ///
    /// # Errors
    /// As [`Pane::run`].
    pub fn apply_edits(
        &mut self,
        file: &mut OpenFile,
        edits: &FileEdits,
        now: Millis,
    ) -> Result<bool, EditError> {
        let Some(bytes) = &edits.bytes else {
            return Ok(false);
        };
        let changes = bytes
            .iter()
            .map(|e| Change {
                range: e.range,
                text: e.text.clone(),
            })
            .collect();
        self.run(file, &Command::ReplaceText(changes), now)?;
        Ok(true)
    }

    /// The problems in the gutter and under the text, the link under the pointer, the menus and cards, the counts.
    pub(super) fn lsp_decorate(
        &mut self,
        file: &mut OpenFile,
        frame: &mut Frame,
        lines: &[(usize, usize)],
        shown: RangeInclusive<usize>,
        window: &Bytes<usize>,
    ) {
        let Some(lsp) = &file.lsp else {
            return;
        };
        let inline = self.options.inline_problems;
        let mut waved: [Vec<Range>; 4] = Default::default();
        for (i, (row, &(line, sub))) in frame.rows.iter_mut().zip(lines).enumerate() {
            let Some(found) = lsp.diagnostics.line(line) else {
                continue;
            };
            if sub == 0 {
                row.problem = Some(found.worst);
                for mark in &found.marks {
                    waved[severity_index(mark.severity)].push(Range::new(
                        Pos::new(line, mark.from),
                        Pos::new(line, mark.to),
                    ));
                }
            }
            let last_of_line = lines.get(i + 1).is_none_or(|(next, _)| *next != line);
            if inline && last_of_line {
                let first = found.message.lines().next().unwrap_or_default().to_owned();
                row.note = Some((found.worst, first));
            }
        }
        frame.status.problems = Some(lsp.diagnostics.counts());
        let rows = self
            .layout
            .current_for(&mut file.doc, &mut self.folds, &self.cursors);
        let mut marks = Vec::new();
        for (index, ranges) in waved.into_iter().enumerate() {
            marks.extend(range_marks(
                rows,
                ranges,
                shown.clone(),
                window,
                MarkKind::of(SEVERITIES[index]),
            ));
        }
        marks.append(&mut frame.marks);
        if let Some(link) = self.lsp.link {
            marks.extend(range_marks(rows, [link], shown, window, MarkKind::Link));
        }
        frame.marks = marks;
        frame.pointer_link = self.lsp.link.is_some();
        frame.popups = Self::popups(&self.lsp, self.sel, rows, window);
    }

    /// The menus and cards that show, each at its cell.
    fn popups(lsp: &LspPane, sel: Selection, rows: Rows<'_>, window: &Bytes<usize>) -> Vec<Popup> {
        let at = |pos: Pos, body: PopupBody| {
            let cell = rows.cursor_cell(pos);
            Popup {
                row: cell.row,
                cell: cell.cell.saturating_sub(window.start),
                body,
            }
        };
        let mut popups = Vec::new();
        if let Some((sig, _)) = lsp.signature.view() {
            let active = (!sig.active.is_empty())
                .then(|| sig.before.len()..sig.before.len() + sig.active.len());
            popups.push(at(
                sel.head,
                PopupBody::Signature(SignatureLine {
                    label: format!("{}{}{}", sig.before, sig.active, sig.after),
                    active,
                    documentation: sig.documentation.clone(),
                    overloads: sig.overloads,
                }),
            ));
        }
        if let Some((anchor, items, selected)) = lsp.completion.view() {
            let line = rows.line_text(anchor.line);
            let query = line
                .get(anchor.col..sel.head.col.max(anchor.col))
                .unwrap_or_default();
            let documentation = items.get(selected).and_then(|i| i.documentation.clone());
            let items = items
                .into_iter()
                .map(|item| CompletionRow {
                    label: item.label.clone(),
                    kind: item.kind,
                    detail: item.detail.clone(),
                    hits: hit_ranges(query, &item.label),
                })
                .collect();
            popups.push(at(
                anchor,
                PopupBody::Completion {
                    items,
                    selected,
                    documentation,
                },
            ));
        }
        if let Some((anchor, items, selected, query)) = lsp.actions.view() {
            let items = items
                .iter()
                .map(|item| ActionRow {
                    title: item.title.clone(),
                    tag: action_tag(&item.kind),
                    preferred: item.preferred,
                    disabled: item.disabled.clone(),
                })
                .collect();
            popups.push(at(
                anchor,
                PopupBody::Actions {
                    items,
                    selected,
                    query: query.to_owned(),
                },
            ));
        }
        if let Some(places) = &lsp.places {
            popups.push(at(
                places.at,
                PopupBody::Places {
                    kind: places.kind,
                    items: places.items.clone(),
                    selected: places.selected,
                },
            ));
        }
        if let Some(card) = &lsp.hover {
            popups.push(at(
                card.at,
                PopupBody::Hover {
                    problems: card.problems.clone(),
                    markdown: card.markdown.clone(),
                    fix: card.fix.is_some(),
                },
            ));
        }
        popups
    }

    /// What the host has to tell of the language server's work (edits it could not make), shown as the pane's own.
    pub fn lsp_say(&mut self, note: LspNote) {
        self.lsp.note = Some(note);
    }

    /// Vi's `gra` / `:action`: the code actions for `range`, or at the cursor.
    pub(super) fn ask_actions(&mut self, file: &OpenFile, range: Option<Range>) {
        if file.lsp.as_ref().is_some_and(|l| l.caps.code_actions) {
            let range = range.unwrap_or_else(|| self.sel.range());
            self.lsp.queue.push(Ask::Actions {
                range,
                anchor: range.start,
                fix: None,
            });
        } else {
            self.lsp.note = Some(if file.lsp.is_some() {
                LspNote::ServerHasNoActions
            } else {
                LspNote::NoServer
            });
        }
    }

    /// Vi's `:format`.
    pub(super) fn ask_format(&mut self, file: &OpenFile) {
        if file.lsp.is_some() {
            self.lsp.queue.push(Ask::Format);
        } else {
            self.lsp.note = Some(LspNote::NoServer);
        }
    }

    /// Whether a menu or list of the language server's takes the keys now.
    pub(super) fn lsp_menu_open(&self) -> bool {
        self.lsp.completion.is_open() || self.lsp.actions.is_open() || self.lsp.places.is_some()
    }

    /// Keyboard hover (Vi's `K`, a host's key): what is known at the cursor.
    pub fn hover_at_cursor(&mut self) {
        self.lsp.hover = None;
        self.lsp.queue.push(Ask::Hover {
            at: self.sel.head,
            keyboard: true,
        });
    }
}

/// The severities in the order of the marks' waves.
const SEVERITIES: [Severity; 4] = [
    Severity::Error,
    Severity::Warning,
    Severity::Information,
    Severity::Hint,
];

fn severity_index(severity: Severity) -> usize {
    match severity {
        Severity::Error => 0,
        Severity::Warning => 1,
        Severity::Information => 2,
        Severity::Hint => 3,
    }
}

/// Whether two requests answer the same question: the older one's answer is stale.
fn same_kind(a: &Pending, b: &Pending) -> bool {
    matches!(
        (a, b),
        (Pending::Completion(_), Pending::Completion(_))
            | (Pending::Signature(_), Pending::Signature(_))
            | (Pending::Hover { .. }, Pending::Hover { .. })
            | (Pending::ResolveCompletion(_), Pending::ResolveCompletion(_))
    )
}

/// The server's objects of the problems in `range` (at a cursor: the ones under it), for a code action request.
fn problems_in(set: &DiagnosticSet, range: Range) -> Vec<serde_json::Value> {
    if range.start == range.end {
        return set
            .at(range.start)
            .into_iter()
            .map(|d| d.raw.clone())
            .collect();
    }
    set.all()
        .iter()
        .filter(|d| d.range.start <= range.end && range.start <= d.range.end)
        .map(|d| d.raw.clone())
        .collect()
}

/// The bytes of `label` the characters of `query` matched, in order and ignoring case: what stands out in the menu.
fn hit_ranges(query: &str, label: &str) -> Vec<Bytes<usize>> {
    let mut hits: Vec<Bytes<usize>> = Vec::new();
    let mut wanted = query.chars().flat_map(char::to_lowercase).peekable();
    for (i, c) in label.char_indices() {
        let Some(&w) = wanted.peek() else {
            break;
        };
        if c.to_lowercase().eq(std::iter::once(w)) {
            wanted.next();
            let end = i + c.len_utf8();
            match hits.last_mut() {
                Some(last) if last.end == i => last.end = end,
                _ => hits.push(i..end),
            }
        }
    }
    if wanted.peek().is_some() {
        return Vec::new();
    }
    hits
}

#[cfg(test)]
#[path = "pane_lsp_tests.rs"]
mod tests;
