//! The text as rows on screen (Axiomata-OS `editor/wrap.ts`, `visual.ts`, `geometry.ts`, `sticky.ts`, `gutter.ts`,
//! `minimap.ts` and half of `decorations.ts`; `docs/plans/rust-core.md` L1–L10). No pixels where cells do: every
//! editor font has a fixed width, so a view measures one cell once and everything here is whole cells and rows (L2).
//! Only what moves smoothly — the cursor's glide, the sticky headers' push, the minimap — counts pixels, as `f32`
//! like GPUI.
//!
//! * [`wrap_line`] breaks one line into rows; [`VisualLayout`] keeps the rows of a whole document and hands them
//!   out as [`Rows`] — only through [`VisualLayout::current`], which first lays out again whatever changed and opens a
//!   fold that hides a cursor, so no command and no drawing ever sees stale rows (L7, L10).
//! * [`Rows`] answers where things are: which line a row shows and back, where a cursor is drawn, the selection's
//!   highlight, the position under a click (`geometry`).
//! * [`sticky_at`] pins the headers of the blocks the view is inside, [`line_label`] numbers the gutter,
//!   [`minimap_layout`] and [`ink_runs`] draw the minimap, [`indent_guides`] and [`step_cursor`] what lies around the
//!   text.
//! * [`LineDecoration`]s say what a line shows beyond its text — a diff's colours, gutter labels, word marks and
//!   buttons (D8); behind [`Decorations`], the gutter shows their labels instead of line numbers.

mod decor;
mod geometry;
mod glide;
mod guides;
mod gutter;
mod minimap;
mod sticky;
mod visual;
mod wrap;

pub use decor::{
    DecorKind, Decorations, FoldAction, Gutter, HunkAction, Label, LineAction, LineDecoration,
    LineMark, MarkKind, Note, Sign, gutter_text,
};
pub use geometry::{Cell, RowSlice, Run};
pub use glide::{CursorMotion, GlideStrength, MotionOptions, Point, glide_motion, step_cursor};
pub use guides::indent_guides;
pub use gutter::{GutterMode, gutter_digits, line_label};
pub use minimap::{
    InkPiece, InkRun, MinimapInput, MinimapLayout, ink_runs, minimap_layout, on_slider,
    scroll_for_click, scroll_for_slider,
};
pub use sticky::{MAX_STICKY, Sticky, clear_of_sticky, enclosing, sticky_at};
pub use visual::{RowAt, Rows, VisualLayout, WrapOptions};
pub use wrap::{WrappedLine, wrap_line};

/// `n` rows or cells as pixels' worth of them. Exact up to 2²⁴ — far past any text's rows times a row height.
#[allow(
    clippy::cast_precision_loss,
    reason = "row and cell counts stay far below 2^24"
)]
fn float(n: usize) -> f32 {
    n as f32
}

/// The whole number `v` reaches down to, never below 0.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped at 0 first; rows from pixels stay far below usize::MAX"
)]
fn whole(v: f32) -> usize {
    v.floor().max(0.0) as usize
}
