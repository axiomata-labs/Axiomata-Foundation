//! The geometry Vi's scrolling needs from a surface (Axiomata-OS `fileapp/viScroll.ts`): which logical lines are on
//! screen (`H M L`, Ctrl-d/u) and where `zt zz zb` put the scroller. Pure arithmetic over the rows of the layout.

use crate::layout::Rows;

/// Where `zt`, `zz` and `zb` put a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScrollTo {
    /// `zt`: at the top.
    Top,
    /// `zz`: in the middle.
    Center,
    /// `zb`: at the bottom.
    Bottom,
}

/// The scroller's state, in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollView {
    /// How far the content is scrolled.
    pub scroll_top: f64,
    /// The view's height.
    pub view_height: f64,
    /// One row's height.
    pub row_height: f64,
}

/// A row index from a pixel position, never negative.
fn row_of(y: f64, row_height: f64) -> usize {
    let row = (y / row_height).floor();
    if row.is_finite() && row > 0.0 {
        // Rows of a text fit in `usize`; a larger value is clamped by the callers' `min`.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "positive and finite, checked above"
        )]
        let row = row as usize;
        row
    } else {
        0
    }
}

/// The first and last logical line with a row fully on screen.
#[must_use]
pub fn visible_lines(rows: &Rows<'_>, view: ScrollView) -> (usize, usize) {
    let top = rows.line_at(row_of(view.scroll_top, view.row_height)).line;
    let last_row = row_of(view.scroll_top + view.view_height, view.row_height)
        .saturating_sub(1)
        .min(rows.total_rows().saturating_sub(1));
    (top, top.max(rows.line_at(last_row).line))
}

/// The scroll position that puts line `line` at the top, centre or bottom of the view (`zt zz zb`).
#[must_use]
pub fn scroll_top_for(rows: &Rows<'_>, view: ScrollView, line: usize, to: ScrollTo) -> f64 {
    #[allow(clippy::cast_precision_loss, reason = "row counts stay far below 2^52")]
    let y = rows.first_row(line) as f64 * view.row_height;
    let top = match to {
        ScrollTo::Top => y,
        ScrollTo::Center => y - (view.view_height - view.row_height) / 2.0,
        ScrollTo::Bottom => y - view.view_height + view.row_height,
    };
    top.max(0.0)
}
