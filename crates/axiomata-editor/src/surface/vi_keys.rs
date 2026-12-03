//! What a key press is to Vi (Axiomata-OS `fileapp/viKeys.ts`, V5, V12; Lohe L3d-3 d5): a Vi key, keys in Vim
//! notation for a ⌘ shortcut, an effect the host keeps (save, open, preview, wrap, the find bar, paste), or the
//! surface's text input — a character goes there in every mode, so a layout's own characters and dead keys reach
//! Vi as typed.

use crate::vi::{Special, ViKey, ViMode};

use super::keys::{Effect, KeyAction, KeyInput, key_action};

/// What a key is to Vi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViKeyDecision {
    /// One Vi key.
    Key(ViKey),
    /// Keys in Vim notation (a ⌘ shortcut's meaning in Normal mode).
    Keys(&'static str),
    /// Something the host does.
    Effect(Effect),
    /// A character: it reaches Vi through the text input.
    Text,
}

/// The special keys as Vi names them.
fn special(key: &str) -> Option<Special> {
    Some(match key {
        "Escape" => Special::Esc,
        "Enter" => Special::Cr,
        "Backspace" => Special::Bs,
        "Delete" => Special::Del,
        "ArrowLeft" => Special::Left,
        "ArrowRight" => Special::Right,
        "ArrowUp" => Special::Up,
        "ArrowDown" => Special::Down,
        "Home" => Special::Home,
        "End" => Special::End,
        "PageUp" => Special::PageUp,
        "PageDown" => Special::PageDown,
        _ => return None,
    })
}

/// A ⌘ shortcut's meaning outside Insert mode, in Vim notation.
fn command_keys(key: &str, shift: bool, visual: bool) -> Option<&'static str> {
    Some(match key {
        "z" if shift => "<C-r>",
        "z" => "u",
        "c" if visual => "\"+y",
        "c" => "\"+yy",
        "x" if visual => "\"+d",
        "x" => "\"+dd",
        "v" if !shift => "\"+P",
        "a" if visual => "<Esc>ggVG",
        "a" => "ggVG",
        "/" if visual => "gc",
        "/" => "gcc",
        _ => return None,
    })
}

/// Whether `key` types a character (or composes one).
fn types(key: &str) -> bool {
    key.chars().count() == 1 || key == "Dead"
}

/// Tab and ⇧Tab as Vi keys, without ⌘ or ⌥.
fn tab(input: &KeyInput) -> Option<ViKeyDecision> {
    (input.key == "Tab" && !input.meta && !input.alt).then_some({
        ViKeyDecision::Key(ViKey::Special(if input.shift {
            Special::ShiftTab
        } else {
            Special::Tab
        }))
    })
}

/// A plain special key (no modifier) as a Vi key.
fn plain_special(input: &KeyInput) -> Option<ViKeyDecision> {
    (!input.meta && !input.alt && !input.shift)
        .then(|| special(&input.key))
        .flatten()
        .map(|s| ViKeyDecision::Key(ViKey::Special(s)))
}

/// What `input` is to Vi in `mode`; `cmdline` while the command line takes the keys. `None`: not Vi's, nor the host's.
#[must_use]
pub fn vi_key_for(input: &KeyInput, mode: ViMode, cmdline: bool) -> Option<ViKeyDecision> {
    let KeyInput {
        meta,
        alt,
        shift,
        ctrl,
        ..
    } = *input;
    let key = input.key.as_str();
    if ctrl && !meta {
        if key == "[" {
            return Some(ViKeyDecision::Key(ViKey::ctrl('[')));
        }
        let mut chars = key.chars();
        return match (chars.next(), chars.next()) {
            (Some(c), None) if c.is_ascii_alphabetic() => {
                Some(ViKeyDecision::Key(ViKey::ctrl(c.to_ascii_lowercase())))
            }
            _ => None,
        };
    }
    let mac = key_action(input);
    if let Some(KeyAction::Effect(
        effect @ (Effect::Save
        | Effect::Open
        | Effect::TogglePreview
        | Effect::ToggleWrap
        | Effect::Find(_)),
    )) = mac
    {
        return Some(ViKeyDecision::Effect(effect));
    }
    if cmdline {
        if key == "Escape" {
            return Some(ViKeyDecision::Key(ViKey::Special(Special::Esc)));
        }
        if let Some(d) = plain_special(input).or_else(|| tab(input)) {
            return Some(d);
        }
        return match mac {
            Some(KeyAction::Command(command)) => Some(ViKeyDecision::Key(ViKey::Command(command))),
            Some(KeyAction::Effect(Effect::Paste)) => Some(ViKeyDecision::Effect(Effect::Paste)),
            _ if meta => None,
            _ => types(key).then_some(ViKeyDecision::Text),
        };
    }
    if mode.is_inserting() {
        if key == "Escape" {
            return Some(ViKeyDecision::Key(ViKey::Special(Special::Esc)));
        }
        if let Some(d) = plain_special(input).or_else(|| tab(input)) {
            return Some(d);
        }
        return match mac {
            Some(KeyAction::Command(command)) => Some(ViKeyDecision::Key(ViKey::Command(command))),
            Some(KeyAction::Effect(effect)) => Some(ViKeyDecision::Effect(effect)),
            None => types(key).then_some(ViKeyDecision::Text),
        };
    }
    if meta {
        let lower = if key.chars().count() == 1 {
            key.to_lowercase()
        } else {
            key.to_owned()
        };
        return command_keys(&lower, shift, matches!(mode, ViMode::Visual(_)))
            .map(ViKeyDecision::Keys);
    }
    if let Some(s) = special(key) {
        return Some(ViKeyDecision::Key(ViKey::Special(s)));
    }
    if key == "Tab" {
        return Some(ViKeyDecision::Key(ViKey::Special(Special::Tab)));
    }
    (types(key) || alt).then_some(ViKeyDecision::Text)
}

#[cfg(test)]
#[path = "vi_keys_tests.rs"]
mod tests;
