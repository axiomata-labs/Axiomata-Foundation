//! An open editor for a drawing surface (Lohe `docs/plans/lohe.md` §3d, L3d-1): everything between the text core
//! and a surface that only draws — Schimmer's editor part in Lohe, later Axiomata's.
//!
//! * [`OpenFile`] — a file's one document in the process, coloured by its syntax tree; [`Pane`] — one look at it
//!   with its own cursors, folds, wrapping and scrolling (L3d-9).
//! * [`Frame`] — what the surface draws: the visible rows in [`Stretch`]es of one-cell characters with their
//!   colours, the gutter, cursors and marked runs, all in cells and rows (L3d-4).
//! * [`key_action`] — the normal (Mac) key map; [`editor_key_input`] reads Windows and Linux presses into it (L3d-10).
//!
//! The surface reports keys, typed text, the mouse, scrolling and its size; the pane answers with a new frame or an
//! [`Effect`] its host carries out (clipboard, saving, the find bar). No pixels but the scroll offset and the measured
//! cell: a surface multiplies.

mod decor;
mod frame;
mod keys;
mod lsp_frame;
mod lsp_menus;
mod pane;
mod settings;
mod syntax_thread;
mod vi_keys;

pub use decor::{MINIMAP_CELL_PX, MINIMAP_CELLS, MINIMAP_ROW_PX};
pub use frame::{
    ActionRow, CompletionRow, CursorGlide, CursorShape, CursorStatus, FoldMark, Frame, FrameCursor,
    FrameMark, FrameRow, HoverProblem, ImeContext, LspNote, MarkKind, MinimapFrame, Popup,
    PopupBody, SignatureLine, Stretch, StretchSpan, row_stretches,
};
pub use keys::{
    Effect, FindEffect, FoldKey, Held, KeyAction, KeyInput, LspKey, Platform, VI_CTRL_KEYS,
    editor_key_input, find_key_action, fold_key_action, key_action, lsp_key_action, typed,
};
pub use lsp_menus::{
    ActionMenu, Caret, CompletionAsk, CompletionMenu, MAX_SHOWN, NUMBERED, SignatureAsk,
    SignatureHint, initial_choice, word_start,
};
pub use pane::{
    FindView, GutterHit, HOVER_GRACE_MS, HOVER_MS, KeyOutcome, LONG_LINE, LspDo, Metrics, Mouse,
    MouseKind, OpenFile, Pane, PaneOptions, RESOLVE_WAIT_MS, TRAIL_MS, TextInput, ViHost,
    ViKeyOutcome,
};
pub use settings::{
    Autosave, CursorAnimation, EDITOR_THEMES, EditorMode, EditorSettings, FOLLOW_APP_THEME,
    FileIcons, IndentChoice, LineNumbers, PANEL_FONT_SIZE, SETTINGS_VERSION, ViClipboard,
    language_list, usable_family_name,
};
pub use syntax_thread::SyntaxWaker;
pub use vi_keys::{ViKeyDecision, vi_key_for};
