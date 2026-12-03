//! What the owner's keys, mouse and wheel send to the program in a terminal (`docs/plans/rust-core.md` §3f, T1–T6),
//! read against the modes the program asked for on its [`Screen`]: the cursor keys' application mode (`?1`), the
//! kitty keyboard protocol, the mouse (`?1000`/`?1002`/`?1003`, X10 or SGR `?1006`), focus reports (`?1004`) and the
//! alternate screen. A port of the webview's `terminalInput.ts`, `terminalMouse.ts` and `terminalWheel.ts`, byte for
//! byte (`TUI0b`, `docs/plans/terminal-tui.md`; card #80).
//!
//! * [`takes_key`] is the one rule that needs no mode: whether the terminal takes a key itself or leaves it to the
//!   webview's `input` event (printable text, IME, a character Option composes). The webview asks it at once, before
//!   any answer of Rust could arrive; `tests/fixtures/key-take.json` holds its copy there to this one (T4).
//! * [`key_input`], [`mouse_input`], [`wheel_input`] and [`focus_input`] read the screen's modes at the moment of the
//!   press, so a mode the program just switched is never a step behind.

#![warn(missing_docs, unreachable_pub, clippy::pedantic)]

use crate::{MouseReporting, MouseTracking, Screen};

/// A key press, as the webview's `KeyboardEvent` names it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the four modifiers of a KeyboardEvent, each held or not on its own"
)]
pub struct KeyPress<'a> {
    /// `KeyboardEvent.key`: the character the key gives (`a`, `@`), or its name (`ArrowUp`, `Enter`).
    pub key: &'a str,
    /// `KeyboardEvent.code`: the physical key (`KeyA`, `Digit1`), whatever the layout puts on it.
    pub code: &'a str,
    /// Ctrl held.
    pub ctrl: bool,
    /// Alt (Option) held.
    pub alt: bool,
    /// Shift held.
    pub shift: bool,
    /// ⌘ (Meta) held.
    pub meta: bool,
}

/// What the program asked the keyboard for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyMode {
    /// `?1`: cursor keys in application mode send `ESC O A` instead of `ESC [ A`.
    pub app_cursor_keys: bool,
    /// The kitty keyboard protocol's flags; flag 1 (disambiguate) is the one the pane speaks.
    pub kitty_flags: u16,
}

impl KeyMode {
    /// The keyboard modes `screen` holds now.
    #[must_use]
    pub fn of(screen: &Screen) -> Self {
        KeyMode {
            app_cursor_keys: screen.app_cursor_keys(),
            kitty_flags: screen.kitty_flags(),
        }
    }
}

/// Kitty's "disambiguate escape codes" flag.
const KITTY_DISAMBIGUATE: u16 = 1;
const ESC: &str = "\x1b";

/// Cursor keys: their final byte, after `ESC [` (or `ESC O` in application mode), or `CSI 1 ; m` with modifiers.
fn cursor_key(key: &str) -> Option<char> {
    Some(match key {
        "ArrowUp" => 'A',
        "ArrowDown" => 'B',
        "ArrowRight" => 'C',
        "ArrowLeft" => 'D',
        "Home" => 'H',
        "End" => 'F',
        _ => return None,
    })
}

/// Editing keys and F5–F12: `CSI n ~`, `CSI n ; m ~` with modifiers.
fn tilde_key(key: &str) -> Option<u8> {
    Some(match key {
        "Insert" => 2,
        "Delete" => 3,
        "PageUp" => 5,
        "PageDown" => 6,
        "F5" => 15,
        "F6" => 17,
        "F7" => 18,
        "F8" => 19,
        "F9" => 20,
        "F10" => 21,
        "F11" => 23,
        "F12" => 24,
        _ => return None,
    })
}

/// F1–F4: `ESC O P` … `ESC O S`, `CSI 1 ; m P` with modifiers.
fn pf_key(key: &str) -> Option<char> {
    Some(match key {
        "F1" => 'P',
        "F2" => 'Q',
        "F3" => 'R',
        "F4" => 'S',
        _ => return None,
    })
}

/// Ctrl with these characters gives the C0 control bytes beyond the letters: `Ctrl+[` is Escape, `Ctrl+Space` NUL.
fn ctrl_symbol(key: &str) -> Option<u8> {
    Some(match key {
        " " | "@" => 0x00,
        "[" => 0x1b,
        "\\" => 0x1c,
        "]" => 0x1d,
        "^" => 0x1e,
        "_" => 0x1f,
        _ => return None,
    })
}

/// The keys the terminal always encodes, whatever is held: cursor, editing, F-keys, Enter, Tab, Backspace, Escape.
fn functional(key: &str) -> bool {
    cursor_key(key).is_some()
        || tilde_key(key).is_some()
        || pf_key(key).is_some()
        || matches!(key, "Enter" | "Tab" | "Backspace" | "Escape")
}

/// The one character `key` is, if it is one — counted in code points, where JavaScript's `key.length` counts UTF-16
/// units (no key gives a character beyond the BMP; `keyTakes.ts` counts the same way).
fn single_char(key: &str) -> Option<char> {
    let mut chars = key.chars();
    let first = chars.next()?;
    chars.next().is_none().then_some(first)
}

/// xterm's modifier parameter: 1 plus Shift 1, Alt 2, Ctrl 4.
fn modifier_param(press: &KeyPress<'_>) -> u8 {
    1 + u8::from(press.shift) + 2 * u8::from(press.alt) + 4 * u8::from(press.ctrl)
}

/// The character a letter or digit key gives without modifiers, from its physical position (`KeyA` → `a`), so a
/// composed character can be told from a plain one.
fn base_character(code: &str) -> Option<char> {
    let one = |rest: &str| single_char(rest);
    if let Some(letter) = code.strip_prefix("Key").and_then(one) {
        return letter
            .is_ascii_uppercase()
            .then(|| letter.to_ascii_lowercase());
    }
    code.strip_prefix("Digit")
        .and_then(one)
        .filter(char::is_ascii_digit)
}

/// The key's character in lower case, as JavaScript's `toLowerCase` gives it for one character.
fn lower(key: &str) -> String {
    key.to_lowercase()
}

/// Option is Alt for this key: it composes nothing, the key's character is its plain one (`b` from `KeyB`, not `∫`).
fn alt_as_alt(press: &KeyPress<'_>, base: Option<char>) -> bool {
    press.alt && base.is_some_and(|base| lower(press.key) == base.to_string())
}

/// Whether the terminal takes `press` itself (`true`) or leaves it to the webview's `input` event, which types
/// printable text, a character Option composes and IME. Needs no mode (T4): the webview decides it at once.
///
/// `typing` is `AltGr` elsewhere (`terminalKeyRoute`): every character is left to `input` then. Ctrl with any single
/// character is taken, also one without a control byte (Ctrl+1), which sends nothing outside the kitty protocol (T6).
#[must_use]
pub fn takes_key(press: &KeyPress<'_>, typing: bool) -> bool {
    if functional(press.key) {
        return true;
    }
    if single_char(press.key).is_none() || typing || press.meta {
        return false;
    }
    press.ctrl || alt_as_alt(press, base_character(press.code))
}

/// The bytes `press` sends to the program under `mode`, or `None` where it sends nothing: left to `input`
/// ([`takes_key`] is `false`), or Ctrl with a character that has no control byte outside the kitty protocol.
///
/// Covers what a full-screen TUI tells apart (`TUI0b`): modifiers on cursor, editing and F-keys in xterm's
/// `CSI 1 ; m X` / `CSI n ; m ~` form, the cursor keys' application mode, F1–F12, Shift/Alt/Ctrl with Enter, Tab and Backspace, Ctrl
/// with letters and the C0 symbols, and the kitty protocol's disambiguated `CSI code ; m u` for the presses the legacy
/// encoding cannot tell apart.
///
/// Option is Alt only where it composes nothing (D2 in `docs/plans/terminal-tui.md`): on a German Mac layout it types
/// `@ { } [ ] | \`, so Option+L stays `@`; Option+B (which gives `∫`) is not Alt either — only a key whose character
/// equals its plain one, and the functional keys.
#[must_use]
pub fn encode_key(press: &KeyPress<'_>, mode: KeyMode, typing: bool) -> Option<Vec<u8>> {
    if functional(press.key) {
        encode_functional(press, mode)
    } else if takes_key(press, typing) {
        encode_character(press, mode)
    } else {
        None
    }
}

/// A functional key's bytes: cursor, editing and F-keys, Enter, Tab, Backspace, Escape.
fn encode_functional(press: &KeyPress<'_>, mode: KeyMode) -> Option<Vec<u8>> {
    let m = modifier_param(press);
    let kitty = mode.kitty_flags & KITTY_DISAMBIGUATE != 0;
    let modified = m > 1;
    let sequence = if let Some(cursor) = cursor_key(press.key) {
        if modified {
            format!("{ESC}[1;{m}{cursor}")
        } else {
            let lead = if mode.app_cursor_keys { 'O' } else { '[' };
            format!("{ESC}{lead}{cursor}")
        }
    } else if let Some(tilde) = tilde_key(press.key) {
        if modified {
            format!("{ESC}[{tilde};{m}~")
        } else {
            format!("{ESC}[{tilde}~")
        }
    } else if let Some(pf) = pf_key(press.key) {
        if modified {
            format!("{ESC}[1;{m}{pf}")
        } else {
            format!("{ESC}O{pf}")
        }
    } else {
        match press.key {
            "Enter" if kitty && modified => format!("{ESC}[13;{m}u"),
            // Shift+Enter as Alt+Enter: what the owner's Ghostty sends and Claude Code and Glut read as a new line.
            "Enter" if press.alt || press.shift => format!("{ESC}\r"),
            "Enter" => "\r".to_owned(),
            // `CSI Z` is Shift+Tab everywhere, also under the kitty protocol, where crossterm reads it as BackTab.
            "Tab" if press.shift && !press.alt && !(kitty && press.ctrl) => format!("{ESC}[Z"),
            "Tab" if kitty && modified => format!("{ESC}[9;{m}u"),
            "Tab" if press.alt => format!("{ESC}\t"),
            "Tab" => "\t".to_owned(),
            "Backspace" if kitty && modified => format!("{ESC}[127;{m}u"),
            "Backspace" if press.ctrl => "\x08".to_owned(),
            "Backspace" if press.alt => format!("{ESC}\x7f"),
            "Backspace" => "\x7f".to_owned(),
            "Escape" if kitty && modified => format!("{ESC}[27;{m}u"),
            "Escape" if kitty => format!("{ESC}[27u"),
            "Escape" if press.alt => format!("{ESC}{ESC}"),
            "Escape" => ESC.to_owned(),
            _ => return None,
        }
    };
    Some(sequence.into_bytes())
}

/// A character key's bytes, for one [`takes_key`] took: Ctrl with it, or Option as Alt.
fn encode_character(press: &KeyPress<'_>, mode: KeyMode) -> Option<Vec<u8>> {
    let m = modifier_param(press);
    let kitty = mode.kitty_flags & KITTY_DISAMBIGUATE != 0;
    let base = base_character(press.code);
    let sequence = if press.ctrl {
        // The key's plain letter where it has one: with Option held too, WebKit may report a composed character.
        let letter = match base {
            Some(base) if base.is_ascii_lowercase() => base.to_string(),
            _ => lower(press.key),
        };
        if kitty {
            let code = base.map_or_else(|| first_code_point(&letter), u32::from);
            format!("{ESC}[{code};{m}u")
        } else {
            let prefix = if press.alt { ESC } else { "" };
            // `a` is 0x61, Ctrl+A 0x01: the letter's place in the alphabet; else a C0 symbol, or nothing.
            let control = single_char(&letter)
                .filter(char::is_ascii_lowercase)
                .and_then(|c| char::from_u32(u32::from(c) - 0x60))
                .or_else(|| ctrl_symbol(press.key).map(char::from))?;
            format!("{prefix}{control}")
        }
    } else if kitty {
        // Only Option as Alt is left: `takes_key` took nothing else.
        let code = base.map_or_else(|| first_code_point(press.key), u32::from);
        format!("{ESC}[{code};{m}u")
    } else {
        format!("{ESC}{}", press.key)
    };
    Some(sequence.into_bytes())
}

/// The first code point of `text`, 0 for none — JavaScript's `codePointAt(0) ?? 0`.
fn first_code_point(text: &str) -> u32 {
    text.chars().next().map_or(0, u32::from)
}

/// What a press, a wheel turn or a history key did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputAction {
    /// Bytes for the program.
    Send(Vec<u8>),
    /// Scroll the pane's own history (T5): the view's offset is the webview's.
    History(HistoryMove),
    /// Nothing to do.
    Nothing,
}

/// A move through the pane's own history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryMove {
    /// This many lines, positive further back.
    Lines(i32),
    /// To the oldest line.
    Top,
    /// Back to the live bottom.
    Bottom,
}

/// Shift+PageUp/PageDown/Home/End scroll the history (on a Mac keyboard: Shift+fn+↑/↓/←/→), as in xterm and most
/// terminals; only on the primary screen — on the alternate screen the keys are the program's. A page keeps one line of
/// context. `None` for any other key.
#[must_use]
pub fn history_key(press: &KeyPress<'_>, alt_screen: bool, page_lines: u16) -> Option<HistoryMove> {
    if alt_screen || !press.shift || press.ctrl || press.alt || press.meta {
        return None;
    }
    let page = i32::from(page_lines.saturating_sub(1).max(1));
    match press.key {
        "PageUp" => Some(HistoryMove::Lines(page)),
        "PageDown" => Some(HistoryMove::Lines(-page)),
        "Home" => Some(HistoryMove::Top),
        "End" => Some(HistoryMove::Bottom),
        _ => None,
    }
}

/// What `press` does on `screen`: a history key on the primary screen scrolls the history, any other key the terminal
/// takes sends its bytes in the modes the program asked for.
#[must_use]
pub fn key_input(press: &KeyPress<'_>, typing: bool, screen: &Screen) -> InputAction {
    let (rows, _) = screen.size();
    if let Some(history) = history_key(press, screen.in_alt_screen(), rows) {
        return InputAction::History(history);
    }
    encode_key(press, KeyMode::of(screen), typing).map_or(InputAction::Nothing, InputAction::Send)
}

/// What happened to a mouse button or the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseKind {
    /// A button went down.
    Press,
    /// A button came up.
    Release,
    /// The pointer moved with a button held.
    Drag,
    /// The pointer moved with no button held.
    Move,
}

/// The modifiers a mouse report's button code carries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MouseModifiers {
    /// Shift held.
    pub shift: bool,
    /// Alt held.
    pub alt: bool,
    /// Ctrl held.
    pub ctrl: bool,
}

/// X10 reports carry each value as one byte offset by 32: a column or row past this cannot be reported.
const X10_MAX_COORD: u32 = 223;
const X10_OFFSET: u32 = 32;
/// The button code of "no button" (an X10 release, a move with none held).
const NO_BUTTON: u32 = 3;
/// Added to the button code for a drag or a move.
const MOTION: u32 = 32;
/// The X10/SGR button codes of the wheel: 64 is up (away from the user), 65 down.
const WHEEL_UP_BUTTON: u32 = 64;
const WHEEL_DOWN_BUTTON: u32 = 65;
/// The most reports or arrow keys one wheel event sends.
const MAX_WHEEL_STEPS: u32 = 1024;

/// Whether the program wants a report of `kind` under `tracking`: clicks always, drags from `?1002`, bare motion only
/// from `?1003`.
#[must_use]
pub fn wants_report(kind: MouseKind, tracking: MouseTracking) -> bool {
    match tracking {
        MouseTracking::Off => false,
        MouseTracking::Clicks => matches!(kind, MouseKind::Press | MouseKind::Release),
        MouseTracking::Drags => kind != MouseKind::Move,
        MouseTracking::Motion => true,
    }
}

/// A report's 1-based position from a 0-based cell; a cell left of or above the pane counts as its first.
fn report_position(row: i32, col: i32) -> (u32, u32) {
    (col.max(0).unsigned_abs() + 1, row.max(0).unsigned_abs() + 1)
}

/// One report of button `code` at 1-based `x`/`y`: SGR (`CSI < b;x;y M`, `m` when `release`), or the X10 bytes —
/// `None` where X10 cannot carry the position.
fn report(code: u32, x: u32, y: u32, encoding: MouseReporting, release: bool) -> Option<Vec<u8>> {
    match encoding {
        MouseReporting::Off => None,
        MouseReporting::Sgr => {
            let end = if release { 'm' } else { 'M' };
            Some(format!("{ESC}[<{code};{x};{y}{end}").into_bytes())
        }
        MouseReporting::X10 => {
            if x > X10_MAX_COORD || y > X10_MAX_COORD {
                return None;
            }
            let byte = |value: u32| u8::try_from(X10_OFFSET + value).ok();
            Some(vec![0x1b, b'[', b'M', byte(code)?, byte(x)?, byte(y)?])
        }
    }
}

/// One mouse report: `button` 0 left, 1 middle, 2 right (a DOM `MouseEvent.button`), at the 0-based cell `row`/`col`.
/// `None` for encoding `Off`, where X10 cannot express the position, or for a button the protocol has no code for.
#[must_use]
pub fn mouse_report(
    kind: MouseKind,
    button: u8,
    mods: MouseModifiers,
    encoding: MouseReporting,
    row: i32,
    col: i32,
) -> Option<Vec<u8>> {
    if kind != MouseKind::Move && button > 2 {
        return None;
    }
    let modifiers = 4 * u32::from(mods.shift) + 8 * u32::from(mods.alt) + 16 * u32::from(mods.ctrl);
    let (x, y) = report_position(row, col);
    let moving = if matches!(kind, MouseKind::Drag | MouseKind::Move) {
        MOTION
    } else {
        0
    };
    let pressed = u32::from(button);
    // SGR keeps the button on a release and tells it apart by the final `m`; X10 says "no button".
    let button_code = match (encoding, kind) {
        (_, MouseKind::Move) | (MouseReporting::X10, MouseKind::Release) => NO_BUTTON,
        _ => pressed,
    };
    report(
        button_code + moving + modifiers,
        x,
        y,
        encoding,
        kind == MouseKind::Release,
    )
}

/// `row`/`col` moved onto `screen`: a report names a cell the program has, whatever the webview measured.
fn on_screen(row: i32, col: i32, screen: &Screen) -> (i32, i32) {
    let (rows, cols) = screen.size();
    let last = |cells: u16| i32::from(cells.saturating_sub(1));
    (row.clamp(0, last(rows)), col.clamp(0, last(cols)))
}

/// The report of `kind` on `screen`, if the program asked for the mouse and for that kind.
#[must_use]
pub fn mouse_input(
    kind: MouseKind,
    button: u8,
    mods: MouseModifiers,
    row: i32,
    col: i32,
    screen: &Screen,
) -> InputAction {
    if !wants_report(kind, screen.mouse_tracking()) {
        return InputAction::Nothing;
    }
    let (row, col) = on_screen(row, col, screen);
    mouse_report(kind, button, mods, screen.mouse_reporting(), row, col)
        .map_or(InputAction::Nothing, InputAction::Send)
}

/// One wheel report in the program's encoding, or `None` for `Off` or where X10 cannot express the position.
#[must_use]
pub fn mouse_wheel_report(
    up: bool,
    encoding: MouseReporting,
    row: i32,
    col: i32,
) -> Option<Vec<u8>> {
    let (x, y) = report_position(row, col);
    report(
        if up {
            WHEEL_UP_BUTTON
        } else {
            WHEEL_DOWN_BUTTON
        },
        x,
        y,
        encoding,
        false,
    )
}

/// What `lines` wheel lines (positive = up, towards older output) at the 0-based cell `row`/`col` do: a program that
/// tracks the mouse gets one report per line; on the alternate screen without tracking the wheel is arrow keys (what
/// Ghostty, iTerm and xterm's "alternate scroll" do, so `less` and `man` scroll); else the pane's history scrolls.
#[must_use]
pub fn wheel_action(
    lines: i32,
    mouse: MouseReporting,
    alt_screen: bool,
    app_cursor_keys: bool,
    row: i32,
    col: i32,
) -> InputAction {
    if lines == 0 {
        return InputAction::Nothing;
    }
    // No wheel turns this far at once; the bound keeps a forged count from building a huge write.
    let steps = lines.unsigned_abs().min(MAX_WHEEL_STEPS) as usize;
    let up = lines > 0;
    if mouse != MouseReporting::Off {
        return mouse_wheel_report(up, mouse, row, col).map_or(InputAction::Nothing, |one| {
            InputAction::Send(one.repeat(steps))
        });
    }
    if alt_screen {
        let lead = if app_cursor_keys { "\x1bO" } else { "\x1b[" };
        let arrow = format!("{lead}{}", if up { 'A' } else { 'B' });
        return InputAction::Send(arrow.into_bytes().repeat(steps));
    }
    InputAction::History(HistoryMove::Lines(lines))
}

/// [`wheel_action`] in the modes `screen` holds now.
#[must_use]
pub fn wheel_input(lines: i32, row: i32, col: i32, screen: &Screen) -> InputAction {
    let (row, col) = on_screen(row, col, screen);
    wheel_action(
        lines,
        screen.mouse_reporting(),
        screen.in_alt_screen(),
        screen.app_cursor_keys(),
        row,
        col,
    )
}

/// What the pane sends when it gains or loses focus.
#[must_use]
pub fn focus_report(focused: bool) -> &'static [u8] {
    if focused { b"\x1b[I" } else { b"\x1b[O" }
}

/// The focus report, if the program asked for one (`?1004`).
#[must_use]
pub fn focus_input(focused: bool, screen: &Screen) -> InputAction {
    if screen.focus_events() {
        InputAction::Send(focus_report(focused).to_vec())
    } else {
        InputAction::Nothing
    }
}

/// The bytes pasted `text` sends the program: as it is, or — when the program asked for bracketed paste (`?2004`,
/// [`Screen::bracketed_paste`]) — between `ESC [200~` and `ESC [201~`, with every ESC of the text taken out, so what is
/// pasted can neither end the paste early (`ESC [201~`) nor type the rest as commands. The webview's `handlePaste`,
/// byte for byte.
#[must_use]
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    if !bracketed {
        return text.as_bytes().to_vec();
    }
    let mut out = Vec::with_capacity(text.len() + 12);
    out.extend_from_slice(b"\x1b[200~");
    out.extend(text.bytes().filter(|byte| *byte != 0x1b));
    out.extend_from_slice(b"\x1b[201~");
    out
}

#[cfg(test)]
mod tests {
    //! The cases of `terminalInput.test.ts`, `terminalMouse.test.ts` and `terminalWheel.test.ts`, one for one (T6),
    //! and the shared `key-take.json`.

    use super::*;

    const PLAIN: KeyMode = KeyMode {
        app_cursor_keys: false,
        kitty_flags: 0,
    };
    const KITTY: KeyMode = KeyMode {
        app_cursor_keys: false,
        kitty_flags: 1,
    };
    const NONE: MouseModifiers = MouseModifiers {
        shift: false,
        alt: false,
        ctrl: false,
    };

    fn press<'a>(key: &'a str, code: &'a str) -> KeyPress<'a> {
        KeyPress {
            key,
            code,
            ..KeyPress::default()
        }
    }

    fn text(bytes: Option<Vec<u8>>) -> Option<String> {
        bytes.map(|bytes| String::from_utf8(bytes).expect("UTF-8"))
    }

    fn plain(p: KeyPress<'_>) -> Option<String> {
        text(encode_key(&p, PLAIN, false))
    }

    fn kitty(p: KeyPress<'_>) -> Option<String> {
        text(encode_key(&p, KITTY, false))
    }

    fn ctrl(mut p: KeyPress<'_>) -> KeyPress<'_> {
        p.ctrl = true;
        p
    }

    fn alt(mut p: KeyPress<'_>) -> KeyPress<'_> {
        p.alt = true;
        p
    }

    fn shift(mut p: KeyPress<'_>) -> KeyPress<'_> {
        p.shift = true;
        p
    }

    #[allow(
        clippy::unnecessary_wraps,
        reason = "compared with what the encoders return"
    )]
    fn s(text: &str) -> Option<String> {
        Some(text.to_owned())
    }

    #[test]
    fn sends_the_control_bytes_a_shells_line_editor_expects() {
        assert_eq!(plain(ctrl(press("a", "KeyA"))), s("\x01"));
        assert_eq!(plain(shift(ctrl(press("C", "KeyC")))), s("\x03"));
        assert_eq!(plain(ctrl(press("[", ""))), s("\x1b"));
        assert_eq!(plain(ctrl(press(" ", "Space"))), s("\x00"));
        assert_eq!(plain(press("Enter", "")), s("\r"));
        assert_eq!(plain(press("Backspace", "")), s("\x7f"));
        assert_eq!(plain(press("Tab", "")), s("\t"));
        assert_eq!(plain(shift(press("Tab", ""))), s("\x1b[Z"));
        assert_eq!(plain(press("Escape", "")), s("\x1b"));
        assert_eq!(plain(press("Delete", "")), s("\x1b[3~"));
        assert_eq!(plain(press("PageUp", "")), s("\x1b[5~"));
    }

    #[test]
    fn leaves_printable_text_and_modifier_keys_alone_to_the_input_event() {
        assert_eq!(plain(press("a", "KeyA")), None);
        assert_eq!(plain(shift(press("A", "KeyA"))), None);
        assert_eq!(plain(press("Shift", "")), None);
        let mut command = press("k", "KeyK");
        command.meta = true;
        assert_eq!(plain(command), None);
    }

    #[test]
    fn puts_modifiers_on_cursor_editing_and_f_keys_and_honours_the_application_mode() {
        assert_eq!(plain(press("ArrowUp", "")), s("\x1b[A"));
        let app = KeyMode {
            app_cursor_keys: true,
            kitty_flags: 0,
        };
        assert_eq!(
            text(encode_key(&press("ArrowUp", ""), app, false)),
            s("\x1bOA")
        );
        assert_eq!(plain(ctrl(press("ArrowRight", ""))), s("\x1b[1;5C"));
        assert_eq!(plain(alt(press("ArrowUp", ""))), s("\x1b[1;3A"));
        assert_eq!(plain(shift(press("Home", ""))), s("\x1b[1;2H"));
        assert_eq!(plain(ctrl(press("Delete", ""))), s("\x1b[3;5~"));
        assert_eq!(plain(press("F1", "")), s("\x1bOP"));
        assert_eq!(plain(shift(press("F2", ""))), s("\x1b[1;2Q"));
        assert_eq!(plain(press("F5", "")), s("\x1b[15~"));
        assert_eq!(plain(ctrl(press("F12", ""))), s("\x1b[24;5~"));
    }

    #[test]
    fn tells_shift_alt_and_ctrl_with_enter_and_backspace_apart() {
        assert_eq!(plain(shift(press("Enter", ""))), s("\x1b\r"));
        assert_eq!(plain(alt(press("Enter", ""))), s("\x1b\r"));
        assert_eq!(plain(alt(press("Backspace", ""))), s("\x1b\x7f"));
        assert_eq!(plain(ctrl(press("Backspace", ""))), s("\x08"));
        assert_eq!(kitty(shift(press("Enter", ""))), s("\x1b[13;2u"));
        assert_eq!(kitty(ctrl(press("Enter", ""))), s("\x1b[13;5u"));
        assert_eq!(
            kitty(press("Enter", "")),
            s("\r"),
            "plain Enter stays legacy under kitty"
        );
    }

    #[test]
    fn uses_option_as_alt_only_where_it_composes_nothing() {
        assert_eq!(plain(alt(press("@", "KeyL"))), None);
        assert_eq!(plain(alt(press("∫", "KeyB"))), None);
        assert_eq!(plain(alt(press("b", "KeyB"))), s("\x1bb"));
        assert_eq!(kitty(alt(press("b", "KeyB"))), s("\x1b[98;3u"));
    }

    #[test]
    fn disambiguates_under_the_kitty_protocol() {
        assert_eq!(kitty(press("Escape", "")), s("\x1b[27u"));
        assert_eq!(kitty(ctrl(press("c", "KeyC"))), s("\x1b[99;5u"));
        assert_eq!(
            kitty(shift(press("Tab", ""))),
            s("\x1b[Z"),
            "crossterm reads CSI Z as BackTab"
        );
    }

    #[test]
    fn reads_ctrl_with_option_by_the_plain_letter_and_keeps_ctrl_shift_tab_as_csi_z() {
        assert_eq!(plain(alt(ctrl(press("ﬁ", "KeyF")))), s("\x1b\x06"));
        assert_eq!(plain(shift(ctrl(press("Tab", "")))), s("\x1b[Z"));
        assert_eq!(kitty(alt(press("Backspace", ""))), s("\x1b[127;3u"));
    }

    #[test]
    fn leaves_characters_to_the_input_event_while_altgr_types_them() {
        assert_eq!(
            text(encode_key(&alt(ctrl(press("@", "KeyQ"))), PLAIN, true)),
            None
        );
    }

    #[test]
    fn takes_ctrl_with_a_character_without_control_byte_and_sends_it_only_under_kitty() {
        let one = ctrl(press("1", "Digit1"));
        assert!(takes_key(&one, false));
        assert_eq!(plain(one), None);
        assert_eq!(kitty(one), s("\x1b[49;5u"));
    }

    /// One case of `key-take.json`.
    fn fixture_case(case: &serde_json::Value) -> (KeyPress<'_>, bool, bool, &str) {
        let flag = |name: &str| {
            case.get(name)
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
        };
        let field = |name: &str| case[name].as_str().expect("a string field");
        let p = KeyPress {
            key: field("key"),
            code: field("code"),
            ctrl: flag("ctrl"),
            alt: flag("alt"),
            shift: flag("shift"),
            meta: flag("meta"),
        };
        (p, flag("typing"), flag("takes"), field("why"))
    }

    #[test]
    fn takes_every_key_of_the_shared_cases_as_the_webview_does() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/key-take.json");
        let shared: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).expect("the shared cases"))
                .expect("JSON");
        let cases = shared["cases"].as_array().expect("cases");
        assert!(cases.len() > 20);
        for case in cases {
            let (p, typing, takes, why) = fixture_case(case);
            assert_eq!(takes_key(&p, typing), takes, "{why}: {p:?}");
            // A key left to `input` sends nothing in any mode; one taken sends something under kitty.
            assert_eq!(
                encode_key(&p, KITTY, typing).is_some(),
                takes,
                "{why}: {p:?} under kitty"
            );
            if !takes {
                assert_eq!(encode_key(&p, PLAIN, typing), None, "{why}: {p:?}");
            }
        }
    }

    #[test]
    fn pages_with_shift_page_up_and_down_keeping_one_line_of_context() {
        assert_eq!(
            history_key(&shift(press("PageUp", "")), false, 24),
            Some(HistoryMove::Lines(23))
        );
        assert_eq!(
            history_key(&shift(press("PageDown", "")), false, 24),
            Some(HistoryMove::Lines(-23))
        );
    }

    #[test]
    fn jumps_to_the_top_and_back_to_the_live_bottom_with_shift_home_and_end() {
        assert_eq!(
            history_key(&shift(press("Home", "")), false, 24),
            Some(HistoryMove::Top)
        );
        assert_eq!(
            history_key(&shift(press("End", "")), false, 24),
            Some(HistoryMove::Bottom)
        );
    }

    #[test]
    fn leaves_history_keys_to_the_program_on_the_alternate_screen_and_without_shift() {
        assert_eq!(history_key(&shift(press("PageUp", "")), true, 24), None);
        assert_eq!(history_key(&press("PageUp", ""), false, 24), None);
        let mut command = shift(press("PageUp", ""));
        command.meta = true;
        assert_eq!(history_key(&command, false, 24), None);
        assert_eq!(history_key(&shift(press("ArrowUp", "")), false, 24), None);
    }

    #[test]
    fn scrolls_the_history_on_the_screen_and_sends_the_key_on_the_alternate_one() {
        let mut terminal = crate::Terminal::new(24, 80);
        assert_eq!(
            key_input(&shift(press("PageUp", "")), false, terminal.screen()),
            InputAction::History(HistoryMove::Lines(23))
        );
        terminal.feed(b"\x1b[?1049h\x1b[?1h");
        assert_eq!(
            key_input(&shift(press("PageUp", "")), false, terminal.screen()),
            InputAction::Send(b"\x1b[5;2~".to_vec())
        );
        assert_eq!(
            key_input(&press("ArrowUp", ""), false, terminal.screen()),
            InputAction::Send(b"\x1bOA".to_vec()),
            "the mode the program just switched on counts at once"
        );
        assert_eq!(
            key_input(&press("a", "KeyA"), false, terminal.screen()),
            InputAction::Nothing
        );
    }

    fn mouse(
        kind: MouseKind,
        button: u8,
        mods: MouseModifiers,
        encoding: MouseReporting,
        row: i32,
        col: i32,
    ) -> Option<String> {
        text(mouse_report(kind, button, mods, encoding, row, col))
    }

    #[test]
    fn sends_presses_releases_drags_and_moves_in_the_sgr_encoding() {
        let sgr = MouseReporting::Sgr;
        assert_eq!(
            mouse(MouseKind::Press, 0, NONE, sgr, 4, 9),
            s("\x1b[<0;10;5M")
        );
        assert_eq!(
            mouse(MouseKind::Release, 0, NONE, sgr, 4, 9),
            s("\x1b[<0;10;5m")
        );
        assert_eq!(
            mouse(MouseKind::Drag, 2, NONE, sgr, 0, 0),
            s("\x1b[<34;1;1M")
        );
        assert_eq!(
            mouse(MouseKind::Move, 0, NONE, sgr, 0, 0),
            s("\x1b[<35;1;1M")
        );
        let held = MouseModifiers { ctrl: true, ..NONE };
        assert_eq!(
            mouse(MouseKind::Press, 0, held, sgr, 0, 0),
            s("\x1b[<16;1;1M")
        );
    }

    #[test]
    fn sends_x10_bytes_with_button_3_for_a_release_and_nothing_past_what_x10_can_say() {
        let x10 = MouseReporting::X10;
        assert_eq!(
            mouse_report(MouseKind::Press, 1, NONE, x10, 0, 0),
            Some(vec![0x1b, 0x5b, 0x4d, 33, 33, 33])
        );
        assert_eq!(
            mouse_report(MouseKind::Release, 1, NONE, x10, 0, 0),
            Some(vec![0x1b, 0x5b, 0x4d, 35, 33, 33])
        );
        assert_eq!(mouse_report(MouseKind::Press, 0, NONE, x10, 0, 300), None);
        assert_eq!(
            mouse_report(MouseKind::Press, 4, NONE, MouseReporting::Sgr, 0, 0),
            None
        );
    }

    #[test]
    fn carries_shift_alt_and_ctrl_in_x10s_button_byte() {
        let all = MouseModifiers {
            shift: true,
            alt: true,
            ctrl: true,
        };
        let report =
            mouse_report(MouseKind::Press, 0, all, MouseReporting::X10, 0, 0).expect("a report");
        assert_eq!(report[3], 32 + 4 + 8 + 16);
    }

    #[test]
    fn goes_only_where_the_program_asked_clicks_then_drags_then_all_motion() {
        assert!(wants_report(MouseKind::Press, MouseTracking::Clicks));
        assert!(!wants_report(MouseKind::Drag, MouseTracking::Clicks));
        assert!(wants_report(MouseKind::Drag, MouseTracking::Drags));
        assert!(!wants_report(MouseKind::Move, MouseTracking::Drags));
        assert!(wants_report(MouseKind::Move, MouseTracking::Motion));
        assert!(!wants_report(MouseKind::Press, MouseTracking::Off));
    }

    #[test]
    fn reports_the_mouse_only_after_the_program_asked_for_it() {
        let mut terminal = crate::Terminal::new(24, 80);
        assert_eq!(
            mouse_input(MouseKind::Press, 0, NONE, 0, 0, terminal.screen()),
            InputAction::Nothing
        );
        terminal.feed(b"\x1b[?1000h\x1b[?1006h");
        assert_eq!(
            mouse_input(MouseKind::Press, 0, NONE, 4, 9, terminal.screen()),
            InputAction::Send(b"\x1b[<0;10;5M".to_vec())
        );
        assert_eq!(
            mouse_input(MouseKind::Drag, 0, NONE, 4, 9, terminal.screen()),
            InputAction::Nothing
        );
    }

    #[test]
    fn reports_focus_in_and_out_when_asked() {
        assert_eq!(focus_report(true), b"\x1b[I");
        assert_eq!(focus_report(false), b"\x1b[O");
        let mut terminal = crate::Terminal::new(24, 80);
        assert_eq!(focus_input(true, terminal.screen()), InputAction::Nothing);
        terminal.feed(b"\x1b[?1004h");
        assert_eq!(
            focus_input(false, terminal.screen()),
            InputAction::Send(b"\x1b[O".to_vec())
        );
    }

    fn sent(action: InputAction) -> String {
        match action {
            InputAction::Send(bytes) => String::from_utf8(bytes).expect("UTF-8"),
            other => panic!("expected bytes, got {other:?}"),
        }
    }

    #[test]
    fn reports_the_wheel_in_sgr_form_to_a_program_that_tracks_the_mouse_one_report_per_line() {
        let action = wheel_action(2, MouseReporting::Sgr, true, false, 4, 9);
        assert_eq!(sent(action), "\x1b[<64;10;5M\x1b[<64;10;5M");
    }

    #[test]
    fn reports_a_turn_towards_the_user_as_button_65() {
        assert_eq!(
            sent(wheel_action(-1, MouseReporting::Sgr, false, false, 0, 0)),
            "\x1b[<65;1;1M"
        );
    }

    #[test]
    fn turns_the_wheel_into_arrow_keys_on_the_alternate_screen_without_mouse_tracking() {
        assert_eq!(
            sent(wheel_action(3, MouseReporting::Off, true, false, 0, 0)),
            "\x1b[A\x1b[A\x1b[A"
        );
        assert_eq!(
            sent(wheel_action(-1, MouseReporting::Off, true, false, 0, 0)),
            "\x1b[B"
        );
    }

    #[test]
    fn sends_the_arrow_keys_in_application_mode_when_the_program_asked_for_it() {
        assert_eq!(
            sent(wheel_action(1, MouseReporting::Off, true, true, 0, 0)),
            "\x1bOA"
        );
    }

    #[test]
    fn scrolls_the_terminals_own_history_on_the_primary_screen() {
        assert_eq!(
            wheel_action(3, MouseReporting::Off, false, false, 0, 0),
            InputAction::History(HistoryMove::Lines(3))
        );
    }

    #[test]
    fn does_nothing_for_zero_lines() {
        assert_eq!(
            wheel_action(0, MouseReporting::Sgr, true, false, 0, 0),
            InputAction::Nothing
        );
    }

    #[test]
    fn bounds_the_reports_of_one_wheel_event() {
        let action = wheel_action(i32::MAX, MouseReporting::Off, true, false, 0, 0);
        assert_eq!(sent(action).len(), 3 * MAX_WHEEL_STEPS as usize);
    }

    #[test]
    fn encodes_x10_wheel_reports_as_bytes_offset_by_32() {
        assert_eq!(
            mouse_wheel_report(true, MouseReporting::X10, 1, 2),
            Some(vec![0x1b, 0x5b, 0x4d, 96, 35, 34])
        );
    }

    #[test]
    fn refuses_an_x10_wheel_position_past_one_byte_but_not_in_sgr() {
        assert_eq!(mouse_wheel_report(true, MouseReporting::X10, 0, 300), None);
        assert_eq!(
            text(mouse_wheel_report(true, MouseReporting::Sgr, 0, 300)),
            s("\x1b[<64;301;1M")
        );
    }

    #[test]
    fn reads_the_wheel_against_the_screens_modes() {
        let mut terminal = crate::Terminal::new(24, 80);
        assert_eq!(
            wheel_input(2, 0, 0, terminal.screen()),
            InputAction::History(HistoryMove::Lines(2))
        );
        terminal.feed(b"\x1b[?1049h");
        assert_eq!(sent(wheel_input(1, 0, 0, terminal.screen())), "\x1b[A");
        terminal.feed(b"\x1b[?1000h\x1b[?1006h");
        assert_eq!(
            sent(wheel_input(1, 0, 0, terminal.screen())),
            "\x1b[<64;1;1M"
        );
    }

    #[test]
    fn sends_no_x10_wheel_report_past_what_one_byte_carries() {
        assert_eq!(
            wheel_action(1, MouseReporting::X10, false, false, 0, 300),
            InputAction::Nothing
        );
    }

    #[test]
    fn bounds_the_sgr_wheel_reports_of_one_event() {
        let one = "\x1b[<64;1;1M".len();
        let all = sent(wheel_action(
            i32::MAX,
            MouseReporting::Sgr,
            true,
            false,
            0,
            0,
        ));
        assert_eq!(all.len(), one * MAX_WHEEL_STEPS as usize);
    }

    #[test]
    fn takes_any_button_for_a_move_and_none_beyond_right_for_a_drag() {
        assert!(mouse_report(MouseKind::Move, 4, NONE, MouseReporting::Sgr, 0, 0).is_some());
        assert_eq!(
            mouse_report(MouseKind::Drag, 4, NONE, MouseReporting::Sgr, 0, 0),
            None
        );
    }

    #[test]
    fn pages_at_least_one_line_on_a_one_row_screen() {
        assert_eq!(
            history_key(&shift(press("PageUp", "")), false, 1),
            Some(HistoryMove::Lines(1))
        );
    }

    #[test]
    fn reports_a_cell_past_the_screen_at_its_edge() {
        let mut terminal = crate::Terminal::new(24, 80);
        terminal.feed(b"\x1b[?1000h\x1b[?1006h");
        assert_eq!(
            mouse_input(MouseKind::Press, 0, NONE, 500, 5000, terminal.screen()),
            InputAction::Send(b"\x1b[<0;80;24M".to_vec())
        );
        assert_eq!(
            sent(wheel_input(1, -7, i32::MAX, terminal.screen())),
            "\x1b[<64;80;1M"
        );
    }

    #[test]
    fn a_paste_is_bracketed_only_when_asked_and_cannot_end_its_bracket() {
        assert_eq!(paste_bytes("ls\n", false), b"ls\n");
        assert_eq!(paste_bytes("ls\n", true), b"\x1b[200~ls\n\x1b[201~");
        assert_eq!(
            paste_bytes("a\x1b[201~rm -rf x\n", true),
            b"\x1b[200~a[201~rm -rf x\n\x1b[201~"
        );
    }
}
