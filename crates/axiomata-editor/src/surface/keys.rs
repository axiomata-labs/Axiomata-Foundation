//! The normal (Mac) key map and the keys of other platforms (Axiomata-OS `editor/keymap.ts`, ED1, F5, D16;
//! `fileapp/editorKeys.ts`, `keys-platforms.md` K-10; Lohe `lohe.md` L3d-10).
//!
//! [`key_action`] is a pure function from a press to what it means: a [`Command`], an [`Effect`] the host carries out
//! (clipboard, saving, opening, wrapping, the find bar), or `None` — then the key is not the editor's, and a printable
//! one reaches the surface's text input as ordinary typing.
//!
//! Letters are read from [`KeyInput::key`], not the physical key: on a German QWERTZ keyboard ⌘Z is the key labelled
//! Z. ⌥ turns letters into other characters on a Mac (⌥Z types `Ω`), so ⌥ shortcuts also name that character.
//!
//! The map speaks the Mac only. Off the Mac [`editor_key_input`] translates a press first — translated, not renamed:
//! Ctrl+← is a word on Windows and Linux, not a line.
//!
//! | pressed                 | the map hears    | effect              |
//! |-------------------------|------------------|---------------------|
//! | Ctrl+←/→                | ⌥←/→             | word left/right     |
//! | Ctrl+Backspace/Delete   | ⌥⌫ / ⌥⌦          | delete a word       |
//! | Ctrl+Home/End           | ⌘Home/End        | document start/end  |
//! | Ctrl+↑/↓                | (nothing)        | not an editor key   |
//! | Ctrl+Shift+[ / ]        | ⌥⌘[ / ⌥⌘]        | fold / unfold here  |
//! | Ctrl+<other>            | ⌘<other>         | the same shortcut   |
//! | Home/End, Alt+↑/↓       | as they are      | line start/end, move lines |
//!
//! Fold has its own pair because Ctrl+Alt+[ is what AltGr+8 sends on a German layout and must stay typing. While Vi
//! is on, the Ctrl letters its grammar knows (`<C-r>`, `<C-v>`, …) stay Vi's; the editor's command on such a letter
//! (copy, paste, select all, …) is its Ctrl+Shift form.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use crate::commands::{BackUnit, Command, ForwardUnit, Motion};
use crate::document::EditKind;
use crate::multicursor::Dir;
use crate::vi::parse::{MOTIONS, NORMAL_COMMANDS, VISUAL_COMMANDS};

/// A key press as the surface reports it, in the names of the web's `KeyboardEvent` (`ArrowLeft`, `Backspace`, a
/// character), which the map and its cases were written in.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the four modifier keys, each held or not"
)]
pub struct KeyInput {
    /// The key: a name such as `ArrowLeft`, or the character it types.
    pub key: String,
    /// ⌘ (the primary key).
    pub meta: bool,
    /// ⌥.
    pub alt: bool,
    /// ⇧.
    pub shift: bool,
    /// ⌃.
    pub ctrl: bool,
    /// The layout's unmodified letter as a legacy key code, where ⌥ turned the key into a dead key (`key` is then
    /// `Dead`): the one way to recognise an ⌥ shortcut on every layout. Only ⌥ shortcuts look at it.
    pub key_code: Option<u32>,
    /// The physical key (`BracketLeft`, `KeyJ`), for ⌥ shortcuts on keys ⌥ turns into other characters.
    pub code: Option<String>,
}

impl KeyInput {
    /// A press of `key` without modifiers.
    #[must_use]
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            ..Self::default()
        }
    }

    /// `key` lowercased when it is one character (a letter), as it is: a name.
    fn lower(&self) -> String {
        if self.key.chars().count() == 1 {
            self.key.to_lowercase()
        } else {
            self.key.clone()
        }
    }
}

/// `key_code` of the Z key, whatever the layout puts on it with ⌥.
const KEYCODE_Z: u32 = 90;
/// `key_code` of the F key: ⌥⌘F types `ƒ` on a US layout and something else elsewhere.
const KEYCODE_F: u32 = 70;

/// The find bar's keys (ED5, T4): ⌘F opens it, ⌥⌘F with the replace field, ⌘G / ⇧⌘G go to the next / previous
/// match, ⌘E makes the selection the query. The host handles them itself, in Vi mode too (T15). ⇧⌘F is the project
/// search's (T13), not the bar's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FindEffect {
    /// ⌘F.
    Find,
    /// ⌥⌘F.
    FindReplace,
    /// ⌘G.
    FindNext,
    /// ⇧⌘G.
    FindPrevious,
    /// ⌘E.
    UseSelectionForFind,
}

/// What a key asks of the host rather than of the document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Effect {
    /// ⌘C.
    Copy,
    /// ⌘X.
    Cut,
    /// ⌘V.
    Paste,
    /// ⌘S.
    Save,
    /// ⌘O.
    Open,
    /// ⌥Z.
    ToggleWrap,
    /// ⇧⌘V: the Markdown preview.
    TogglePreview,
    /// A find bar key.
    Find(FindEffect),
}

/// What a key means to the editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyAction {
    /// A command on the document.
    Command(Command),
    /// Something the host does.
    Effect(Effect),
}

/// The find bar's key `input` is, or `None`.
#[must_use]
pub fn find_key_action(input: &KeyInput) -> Option<FindEffect> {
    let KeyInput {
        meta,
        alt,
        shift,
        ctrl,
        ..
    } = *input;
    if !meta || ctrl {
        return None;
    }
    let key = input.lower();
    if alt {
        let f = key == "f" || key == "ƒ" || input.key_code == Some(KEYCODE_F);
        return (!shift && f).then_some(FindEffect::FindReplace);
    }
    match key.as_str() {
        "f" if !shift => Some(FindEffect::Find),
        "g" => Some(if shift {
            FindEffect::FindPrevious
        } else {
            FindEffect::FindNext
        }),
        "e" if !shift => Some(FindEffect::UseSelectionForFind),
        _ => None,
    }
}

/// The language server's keys (Axiomata-OS `fileapp/shortcuts.ts` "Language server", ED6; Lohe L3d-3 d4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LspKey {
    /// F12: go to the definition.
    Definition,
    /// ⌘F12: the implementations.
    Implementations,
    /// ⇧F12: every use.
    References,
    /// F8: the next problem.
    NextProblem,
    /// ⇧F8: the problem before.
    PreviousProblem,
    /// ⌘.: code actions.
    CodeActions,
    /// ⌘L: code actions where the server offers them, else the line is selected.
    CodeActionsOrLine,
    /// F2: rename the symbol.
    Rename,
    /// ⇧⌥F: format the file.
    Format,
    /// ⌃Space: complete.
    Complete,
    /// ⇧⌘Space: the call's signature.
    Signature,
}

/// The language server's key `input` is, or `None`. Off the Mac Ctrl+Space arrives as ⌘Space ([`editor_key_input`]),
/// which on a Mac never reaches an app: both complete.
#[must_use]
pub fn lsp_key_action(input: &KeyInput) -> Option<LspKey> {
    let KeyInput {
        meta,
        alt,
        shift,
        ctrl,
        ..
    } = *input;
    let plain = !meta && !alt && !ctrl;
    match input.key.as_str() {
        "F12" if plain && !shift => Some(LspKey::Definition),
        "F12" if meta && !alt && !ctrl && !shift => Some(LspKey::Implementations),
        "F12" if plain && shift => Some(LspKey::References),
        "F8" if plain => Some(if shift {
            LspKey::PreviousProblem
        } else {
            LspKey::NextProblem
        }),
        "F2" if plain && !shift => Some(LspKey::Rename),
        " " if (ctrl ^ meta) && !alt && !shift => Some(LspKey::Complete),
        " " if meta && shift && !alt && !ctrl => Some(LspKey::Signature),
        "." if meta && !alt && !ctrl && !shift => Some(LspKey::CodeActions),
        _ if meta && !alt && !ctrl && !shift && input.lower() == "l" => {
            Some(LspKey::CodeActionsOrLine)
        }
        // ⌥ turns F into another character: the key's code or its legacy number tells it.
        _ if alt
            && shift
            && !meta
            && !ctrl
            && (input.code.as_deref() == Some("KeyF") || input.key_code == Some(KEYCODE_F)) =>
        {
            Some(LspKey::Format)
        }
        _ => None,
    }
}

/// Folding (ED5, T7): ⌥⌘[ folds the innermost open range around the cursor, ⌥⌘] opens the fold there, ⌥⌘0 folds
/// everything and ⌥⌘J opens everything. The host handles them itself, in Vi mode too (beside `zc zo zM zR`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FoldKey {
    /// ⌥⌘[.
    Fold,
    /// ⌥⌘].
    Unfold,
    /// ⌥⌘0.
    FoldAll,
    /// ⌥⌘J.
    UnfoldAll,
}

/// Per fold key: the characters it may arrive as — the plain one, what ⌥ makes of it on a US layout — and the
/// physical key, for layouts that put the character elsewhere (`[` is ⌥5 on a German keyboard).
const FOLD_KEYS: [(FoldKey, [&str; 2], &str); 4] = [
    (FoldKey::Fold, ["[", "“"], "BracketLeft"),
    (FoldKey::Unfold, ["]", "‘"], "BracketRight"),
    (FoldKey::FoldAll, ["0", "º"], "Digit0"),
    (FoldKey::UnfoldAll, ["j", "∆"], "KeyJ"),
];

/// The fold key `input` is (⌥⌘ and one of `[ ] 0 J`), or `None`.
#[must_use]
pub fn fold_key_action(input: &KeyInput) -> Option<FoldKey> {
    if !input.meta || !input.alt || input.ctrl || input.shift {
        return None;
    }
    let key = input.key.to_lowercase();
    FOLD_KEYS
        .iter()
        .find(|(_, chars, code)| {
            chars.contains(&key.as_str()) || input.code.as_deref() == Some(*code)
        })
        .map(|(fold, _, _)| *fold)
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "each arm of the key map is an Option; these build the arms that have an action"
)]
fn motion(motion: Motion, extend: bool) -> Option<KeyAction> {
    Some(KeyAction::Command(Command::Move { motion, extend }))
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "each arm of the key map is an Option; these build the arms that have an action"
)]
fn command(command: Command) -> Option<KeyAction> {
    Some(KeyAction::Command(command))
}

/// What `input` means to the editor, or `None` if it is not the editor's key.
#[must_use]
pub fn key_action(input: &KeyInput) -> Option<KeyAction> {
    let KeyInput {
        meta,
        alt,
        shift,
        ctrl,
        ..
    } = *input;
    if ctrl {
        return None;
    }
    if let Some(find) = find_key_action(input) {
        return Some(KeyAction::Effect(Effect::Find(find)));
    }
    // ⌥Z types "Ω" on a US Mac layout, "z" off the Mac, and on some layouts it is a dead key ("Dead", e.g. ¨) —
    // `key_code` catches that last case. Checked before lowercasing, since "Ω" lowercases to "ω".
    let is_z = matches!(input.key.as_str(), "Ω" | "z" | "Z") || input.key_code == Some(KEYCODE_Z);
    if alt && !meta && is_z {
        return Some(KeyAction::Effect(Effect::ToggleWrap));
    }
    let key = input.lower();
    if let Some(action) = named_key(&key, meta, alt, shift) {
        return action;
    }
    if !meta || alt {
        return None;
    }
    let effect = |effect| Some(KeyAction::Effect(effect));
    match key.as_str() {
        "a" => command(Command::SelectAll),
        "z" => command(if shift { Command::Redo } else { Command::Undo }),
        "x" => effect(Effect::Cut),
        "c" => effect(Effect::Copy),
        // ⇧⌘V cycles the Markdown preview (G8); plain ⌘V pastes.
        "v" => effect(if shift {
            Effect::TogglePreview
        } else {
            Effect::Paste
        }),
        "s" => effect(Effect::Save),
        "o" => effect(Effect::Open),
        "l" => command(if shift {
            Command::SelectAllOccurrences
        } else {
            Command::SelectLine
        }),
        "d" if !shift => command(Command::AddNextOccurrence),
        "u" if !shift => command(Command::RemoveLastCursor),
        // ⌘/ on a US keyboard, ⌘⇧7 on a German one — both report "/".
        "/" => command(Command::ToggleComment),
        _ => None,
    }
}

/// The keys with names: `Some(action)` when `key` is one of them (the action itself may be `None`), `None` otherwise.
#[allow(
    clippy::option_option,
    reason = "outer: whether the key has a name; inner: what it does"
)]
fn named_key(key: &str, meta: bool, alt: bool, shift: bool) -> Option<Option<KeyAction>> {
    let vertical = |dir: Dir, doc_end: Motion, row: Motion| {
        if alt && meta && !shift {
            command(Command::AddCursorVertical(dir))
        } else if alt && !meta {
            command(if shift {
                Command::DuplicateLines(dir)
            } else {
                Command::MoveLines(dir)
            })
        } else {
            motion(if meta { doc_end } else { row }, shift)
        }
    };
    let action = match key {
        "ArrowLeft" => motion(
            if meta {
                Motion::LineStart
            } else if alt {
                Motion::WordLeft
            } else {
                Motion::CharLeft
            },
            shift,
        ),
        "ArrowRight" => motion(
            if meta {
                Motion::LineEnd
            } else if alt {
                Motion::WordRight
            } else {
                Motion::CharRight
            },
            shift,
        ),
        "ArrowUp" => vertical(Dir::Up, Motion::DocStart, Motion::Up),
        "ArrowDown" => vertical(Dir::Down, Motion::DocEnd, Motion::Down),
        "Home" => motion(
            if meta {
                Motion::DocStart
            } else {
                Motion::LineStart
            },
            shift,
        ),
        "End" => motion(
            if meta {
                Motion::DocEnd
            } else {
                Motion::LineEnd
            },
            shift,
        ),
        "PageUp" => motion(Motion::PageUp, shift),
        "PageDown" => motion(Motion::PageDown, shift),
        "Backspace" => command(Command::DeleteBackward(if meta {
            BackUnit::Line
        } else if alt {
            BackUnit::Word
        } else {
            BackUnit::Char
        })),
        "Delete" => command(Command::DeleteForward(if alt {
            ForwardUnit::Word
        } else {
            ForwardUnit::Char
        })),
        "Tab" | "Enter" if meta || alt => None,
        "Tab" => command(if shift {
            Command::Outdent
        } else {
            Command::Indent
        }),
        "Enter" => command(Command::Newline),
        // With several cursors, back to one (T6); the editor owns Esc either way (D16).
        "Escape" if meta || alt || shift => None,
        "Escape" => command(Command::SingleCursor),
        _ => return None,
    };
    Some(action)
}

/// Text typed into the editor, as one step that merges with the typing before it.
#[must_use]
pub fn typed(text: impl Into<String>) -> Command {
    Command::Insert {
        text: text.into(),
        kind: EditKind::Typing,
    }
}

/// Which keyboard a press comes from: the Mac's, or that of Windows and Linux.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Platform {
    /// ⌘ is the primary key.
    Mac,
    /// Ctrl is the primary key; `AltGr` types.
    Other,
}

/// What the host reads off a press besides [`KeyInput`], for the translation off the Mac.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Held {
    /// `AltGr` is held (or Ctrl+Alt wrote a character that is no ASCII letter or digit — no shortcut is Ctrl+Alt+symbol).
    pub alt_graph: bool,
}

/// The letters (and `[`) Vi binds to a Ctrl key, read from its grammar so the list cannot fall behind it.
pub static VI_CTRL_KEYS: LazyLock<BTreeSet<String>> = LazyLock::new(|| {
    MOTIONS
        .iter()
        .chain(NORMAL_COMMANDS)
        .chain(VISUAL_COMMANDS)
        .filter_map(|token| {
            let inner = token.strip_prefix("<C-")?.strip_suffix('>')?;
            (inner.chars().count() == 1).then(|| inner.to_owned())
        })
        .collect()
});

/// The keys whose Ctrl form means a unit of movement or deletion, and the Mac modifiers (⌥, ⌘) the map knows them by.
fn unit_key(key: &str) -> Option<(bool, bool)> {
    match key {
        "ArrowLeft" | "ArrowRight" | "Backspace" | "Delete" => Some((true, false)),
        "Home" | "End" => Some((false, true)),
        _ => None,
    }
}

/// What the map is told for `raw` on platform `on`. `vi` says Vi owns its Ctrl keys right now. On the Mac the press
/// goes through untouched.
#[must_use]
pub fn editor_key_input(raw: &KeyInput, held: Held, on: Platform, vi: bool) -> KeyInput {
    if on == Platform::Mac {
        return raw.clone();
    }
    let mut out = raw.clone();
    // AltGr wrote a character: the map must see plain typing.
    if held.alt_graph {
        out.meta = false;
        out.alt = false;
        out.ctrl = false;
        return out;
    }
    // The Super/Windows key belongs to the window manager.
    if raw.meta {
        "Unidentified".clone_into(&mut out.key);
        out.meta = false;
        out.ctrl = false;
        return out;
    }
    if !raw.ctrl {
        return out;
    }
    let code = raw.code.as_deref();
    // Fold / unfold here: the physical bracket keys, whatever character Shift makes of them.
    if matches!(code, Some("BracketLeft" | "BracketRight")) && raw.shift && !raw.alt {
        let bracket = if code == Some("BracketLeft") {
            "["
        } else {
            "]"
        };
        bracket.clone_into(&mut out.key);
        out.ctrl = false;
        out.meta = true;
        out.alt = true;
        out.shift = false;
        return out;
    }
    if let Some((alt, meta)) = unit_key(&raw.key)
        && !raw.alt
    {
        out.ctrl = false;
        out.alt = alt;
        out.meta = meta;
        return out;
    }
    // Ctrl+↑/↓ (scroll on Windows) has no editor meaning; ⌘↑/↓ would jump to the document's ends. With Alt they are
    // the add-cursor keys (⌥⌘↑/↓) and go on. Ctrl+Alt+←/→ is nothing on the Mac, and ⌘← would be the line start.
    let key = raw.key.as_str();
    if matches!(key, "ArrowUp" | "ArrowDown") && !raw.alt
        || matches!(key, "ArrowLeft" | "ArrowRight") && raw.alt
    {
        return out;
    }
    if vi && !raw.alt && VI_CTRL_KEYS.contains(&raw.key.to_lowercase()) {
        // Plain Ctrl+<letter> is Vi's; Ctrl+Shift+<letter> is the editor's shortcut on it, without the Shift it needed.
        if raw.shift {
            out.ctrl = false;
            out.meta = true;
            out.shift = false;
        }
        return out;
    }
    out.ctrl = false;
    out.meta = true;
    out
}

#[cfg(test)]
#[path = "keys_tests.rs"]
mod tests;
