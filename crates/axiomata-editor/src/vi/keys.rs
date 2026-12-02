//! Keys as the Vi machine sees them (Axiomata-OS `editor/vi/keys.ts`, `rust-core.md` W6).
//!
//! A key is a character, a special key, a run of typed text in Insert mode (an input method's composition, a paste —
//! inserted as it is, never read as commands), or a normal-mode command the surface already resolved in Insert mode
//! (⌥⌫, ⌘←, ⇧→ …), run as it is and recorded for `.`.
//!
//! The surface reads characters, not key codes, so every keyboard layout works: `[` typed as ⌥5 on a German keyboard
//! is `[`. Macros live in registers as text, so keys also go to and from Vim's notation ([`keys_to_text`],
//! [`parse_keys`]): `ciw<Esc>` is five keys, `<lt>` a literal `<`.

use std::fmt;

use crate::commands::Command;

/// One key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViKey {
    /// One character: `d`, `ä`, `^`, a space.
    Char(char),
    /// A special key.
    Special(Special),
    /// Typed text in Insert mode, inserted as it is.
    Text(String),
    /// A normal-mode command the surface resolved in Insert mode.
    Command(Command),
}

/// The special keys Vim's notation knows, by their name inside `<…>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Special {
    /// `<Esc>`.
    Esc,
    /// `<CR>`, the return key.
    Cr,
    /// `<BS>`, backspace.
    Bs,
    /// `<Del>`.
    Del,
    /// `<Tab>`.
    Tab,
    /// `<S-Tab>`.
    ShiftTab,
    /// `<Left>`.
    Left,
    /// `<Right>`.
    Right,
    /// `<Up>`.
    Up,
    /// `<Down>`.
    Down,
    /// `<Home>`.
    Home,
    /// `<End>`.
    End,
    /// `<PageUp>`.
    PageUp,
    /// `<PageDown>`.
    PageDown,
    /// `<C-x>`: Control with a small letter, `[` or `]`.
    Ctrl(char),
}

impl Special {
    /// The special key named `name` (the text inside `<…>`), if there is one.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "Esc" => Self::Esc,
            "CR" => Self::Cr,
            "BS" => Self::Bs,
            "Del" => Self::Del,
            "Tab" => Self::Tab,
            "S-Tab" => Self::ShiftTab,
            "Left" => Self::Left,
            "Right" => Self::Right,
            "Up" => Self::Up,
            "Down" => Self::Down,
            "Home" => Self::Home,
            "End" => Self::End,
            "PageUp" => Self::PageUp,
            "PageDown" => Self::PageDown,
            _ => {
                let mut chars = name.strip_prefix("C-")?.chars();
                let ch = chars.next()?;
                if chars.next().is_some() || !(ch.is_ascii_lowercase() || ch == '[' || ch == ']') {
                    return None;
                }
                Self::Ctrl(ch)
            }
        })
    }
}

impl fmt::Display for Special {
    /// The key in Vim's notation: `<Esc>`, `<C-r>`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Esc => "Esc",
            Self::Cr => "CR",
            Self::Bs => "BS",
            Self::Del => "Del",
            Self::Tab => "Tab",
            Self::ShiftTab => "S-Tab",
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Up => "Up",
            Self::Down => "Down",
            Self::Home => "Home",
            Self::End => "End",
            Self::PageUp => "PageUp",
            Self::PageDown => "PageDown",
            Self::Ctrl(ch) => return write!(f, "<C-{ch}>"),
        };
        write!(f, "<{name}>")
    }
}

impl ViKey {
    /// The key `<C-x>`.
    #[must_use]
    pub const fn ctrl(ch: char) -> Self {
        Self::Special(Special::Ctrl(ch))
    }

    /// The key's character, or `None` for a special key, text or a command.
    #[must_use]
    pub fn char(&self) -> Option<char> {
        match self {
            Self::Char(ch) => Some(*ch),
            _ => None,
        }
    }

    /// Whether the key is the character `ch`.
    #[must_use]
    pub fn is_char(&self, ch: char) -> bool {
        self.char() == Some(ch)
    }

    /// Whether the key is the special key `special`.
    #[must_use]
    pub fn is(&self, special: Special) -> bool {
        matches!(self, Self::Special(s) if *s == special)
    }

    /// Whether the key ends Insert mode and cancels a pending command: `<Esc>`, `<C-[>`, `<C-c>`.
    #[must_use]
    pub fn is_escape(&self) -> bool {
        matches!(self, Self::Special(Special::Esc | Special::Ctrl('[' | 'c')))
    }
}

impl From<char> for ViKey {
    fn from(ch: char) -> Self {
        Self::Char(ch)
    }
}

impl From<Special> for ViKey {
    fn from(special: Special) -> Self {
        Self::Special(special)
    }
}

/// The longest name inside `<…>` that names a key (`PageDown`).
const LONGEST_NAME: usize = 8;

/// Keys from Vim notation: `d2w`, `ciwfoo<Esc>`, `<C-r>a`. `<lt>` is a literal `<`, `<Space>` a space; a `<…>` that
/// names no special key is taken as the characters it is made of.
#[must_use]
pub fn parse_keys(notation: &str) -> Vec<ViKey> {
    let mut keys = Vec::new();
    let mut rest = notation;
    while let Some(ch) = rest.chars().next() {
        // Names are short ASCII (`PageDown` is the longest): looking further would make a text of many `<` quadratic.
        if ch == '<'
            && let Some(close) = rest.as_bytes()[1..]
                .iter()
                .take(LONGEST_NAME + 1)
                .position(|b| *b == b'>')
        {
            let name = &rest[1..=close];
            let key = match name {
                "lt" => Some(ViKey::Char('<')),
                "Space" => Some(ViKey::Char(' ')),
                _ => Special::from_name(name).map(ViKey::Special),
            };
            if let Some(key) = key {
                keys.push(key);
                rest = &rest[close + 2..];
                continue;
            }
        }
        keys.push(ViKey::Char(ch));
        rest = &rest[ch.len_utf8()..];
    }
    keys
}

/// Keys as Vim notation, for a macro register. Typed text becomes its characters; a resolved Mac command has no
/// notation and is dropped — a macro records what Vi keys did, not ⌥⌫ in Insert mode.
#[must_use]
pub fn keys_to_text(keys: &[ViKey]) -> String {
    let mut out = String::new();
    for key in keys {
        match key {
            ViKey::Char('<') => out.push_str("<lt>"),
            ViKey::Char(ch) => out.push(*ch),
            ViKey::Special(special) => out.push_str(&special.to_string()),
            ViKey::Text(text) => out.push_str(&text.replace('<', "<lt>")),
            ViKey::Command(_) => {}
        }
    }
    out
}
