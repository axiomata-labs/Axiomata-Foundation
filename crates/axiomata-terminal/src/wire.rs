//! What travels between whoever runs a terminal and whoever draws it: a frame of the screen, and the owner's input as
//! the view has it. Plain data with serde, no PTY — a view that draws a terminal another process runs needs only
//! these and [`crate::Cell`].
//!
//! A frame carries only the rows that changed since the previous one; a view draws from the first frame marked
//! [`Frame::whole`] on and drops what came before it. Links (OSC 8) are a table the frames add to: a frame's
//! [`Frame::new_links`] go at [`Frame::links_from`], and everything the view had from there on is replaced.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{Cell, MouseReporting, MouseTracking};

/// A running terminal session, as its runner numbers them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(pub u64);

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "term-{}", self.0)
    }
}

/// One frame of a terminal's screen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Frame {
    /// Every row is in it (a first frame, after a resize, or for a view that just began to follow): the view starts
    /// over.
    pub whole: bool,
    /// One entry per screen row: the row's cells where it changed since the previous frame, `None` where it did not.
    pub rows: Vec<Option<Vec<Cell>>>,
    /// The cursor's row, 0-based.
    pub cursor_row: u16,
    /// The cursor's column, 0-based.
    pub cursor_col: u16,
    /// Whether pasted text is wrapped in `ESC [200~ … ESC [201~`.
    pub bracketed_paste: bool,
    /// Whether a BEL arrived since the previous frame; told once.
    pub bell: bool,
    /// How the program wants the mouse wheel: reported to it, or kept by the terminal.
    pub mouse: MouseReporting,
    /// Whether the alternate screen is up: it has no history of its own, so the wheel becomes arrow keys there.
    pub alt_screen: bool,
    /// How many lines of history lie above the screen — the scrollbar's length.
    pub scrollback: u64,
    /// How many lines went into the history since the terminal began, counted on when it is full and drops its oldest:
    /// a view scrolled back keeps its place by the difference between two frames, which `scrollback` stops showing
    /// once the history is full.
    #[serde(default)]
    pub history_pushed: u64,
    /// Whether the cursor is shown (`?25`).
    pub cursor_visible: bool,
    /// The cursor's shape as DECSCUSR set it (0–6, 0 the terminal's default).
    pub cursor_shape: u8,
    /// Which mouse events beyond the wheel the program asked for.
    pub mouse_tracking: MouseTracking,
    /// Where in the view's link table [`Frame::new_links`] begin; the table is cut there first.
    pub links_from: u64,
    /// OSC 8 URLs: a cell's `link` `n` is the table's entry `n - 1`.
    pub new_links: Vec<String>,
    /// Text the program put on the clipboard (OSC 52) since the previous frame; told once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clipboard: Option<String>,
}

/// A window of a terminal's history: `rows` screen-high rows whose top one is history line `offset` (the newest
/// line above the screen is 1), then the screen. `offset` is the one really used — no more than the history held — and
/// `history_pushed` the count of [`Frame::history_pushed`] at that moment: a view whose numbering comes from an older
/// frame shifts by the difference.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryWindow {
    /// The rows, the farthest first.
    pub rows: Vec<Vec<Cell>>,
    /// How many history lines the window starts above the screen.
    pub offset: u64,
    /// How many lines had gone into the history when the window was taken.
    pub history_pushed: u64,
}

/// A pane's text and background colours as RGB: what a program's OSC 10/11 query is answered with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneColors {
    /// The text colour, RGB.
    pub foreground: [u8; 3],
    /// The background colour, RGB.
    pub background: [u8; 3],
}

/// A key press in a pane, as a webview's `KeyboardEvent` has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyInput {
    /// `KeyboardEvent.key`: what the key means in the layout (`a`, `Enter`, `ArrowUp`).
    pub key: String,
    /// `KeyboardEvent.code`: which key it is on the keyboard (`KeyA`).
    pub code: String,
    /// Ctrl held.
    pub ctrl: bool,
    /// Alt (Option) held.
    pub alt: bool,
    /// Shift held.
    pub shift: bool,
    /// ⌘ (Meta) held.
    pub meta: bool,
    /// `AltGr` elsewhere: every character is left to the text input.
    pub typing: bool,
}

/// What a mouse button or the pointer did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseInputKind {
    /// A button went down.
    Press,
    /// A button went up.
    Release,
    /// The pointer moved with a button down.
    Drag,
    /// The pointer moved with no button down.
    Move,
}

/// A mouse report a view asks for: what happened, the DOM button, the modifiers and the 0-based cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MouseInput {
    /// What happened.
    pub kind: MouseInputKind,
    /// The DOM button: 0 left, 1 middle, 2 right.
    pub button: u8,
    /// Shift held.
    pub shift: bool,
    /// Alt (Option) held.
    pub alt: bool,
    /// Ctrl held.
    pub ctrl: bool,
    /// The cell's row, 0-based; outside the screen when the pointer left it while dragging.
    pub row: i32,
    /// The cell's column, 0-based; outside the screen like [`Self::row`].
    pub col: i32,
}

/// What an input did: bytes went to the program, nothing happened, or the pane's own history scrolls — the view's
/// offset is the view's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InputAnswer {
    /// Bytes went to the program.
    Sent,
    /// Nothing was sent (the program did not ask for this, or a report was dropped).
    Nothing,
    /// This many lines further back (negative: towards the live bottom).
    History {
        /// The lines.
        lines: i32,
    },
    /// To the oldest line of the history.
    Top,
    /// Back to the live screen.
    Bottom,
    /// The session is gone (the shell ended, it was closed) or takes no more input.
    Gone,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_reads_back_from_cbor_with_its_cells() {
        let cell = Cell {
            ch: 'x',
            italic: true,
            link: 1,
            ..Cell::default()
        };
        let frame = Frame {
            whole: true,
            rows: vec![Some(vec![cell]), None],
            cursor_row: 1,
            cursor_col: 2,
            bracketed_paste: true,
            bell: false,
            mouse: MouseReporting::Sgr,
            alt_screen: false,
            scrollback: 7,
            history_pushed: 42,
            cursor_visible: true,
            cursor_shape: 2,
            mouse_tracking: MouseTracking::Drags,
            links_from: 0,
            new_links: vec!["https://example.org".into()],
            clipboard: None,
        };
        let mut bytes = Vec::new();
        ciborium::into_writer(&frame, &mut bytes).unwrap();
        let back: Frame = ciborium::from_reader(bytes.as_slice()).unwrap();
        assert_eq!(back, frame);

        // A frame of a runner that does not count yet reads as none pushed.
        let mut older = serde_json::to_value(&frame).unwrap();
        older.as_object_mut().unwrap().remove("history_pushed");
        assert_eq!(
            serde_json::from_value::<Frame>(older)
                .unwrap()
                .history_pushed,
            0
        );

        let answer = InputAnswer::History { lines: -3 };
        let mut bytes = Vec::new();
        ciborium::into_writer(&answer, &mut bytes).unwrap();
        assert_eq!(
            ciborium::from_reader::<InputAnswer, _>(bytes.as_slice()).unwrap(),
            answer
        );
    }
}
