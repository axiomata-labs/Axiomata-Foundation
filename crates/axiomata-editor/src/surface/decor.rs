//! What lies around a pane's text (Lohe `lohe.md` L3d-3 d2): the cursor's glide, the minimap's ink, the indentation
//! guides of a row and the folds sticky headers come from. The rules are the layout's (`glide`, `minimap`, `guides`,
//! `sticky`); this module puts them into a [`super::Frame`] — in pixels where something moves, in cells otherwise.

use std::collections::BTreeMap;
use std::ops::{Range, RangeInclusive};
use std::sync::Arc;

use crate::fold::FoldRange;
use crate::layout::{
    CursorMotion, GlideStrength, InkPiece, InkRun, MinimapInput, MinimapLayout, MotionOptions,
    Point, Rows, glide_motion, ink_runs, step_cursor,
};
use crate::syntax::paint::LineSpanList;
use crate::syntax::{PaintToken, row_segments};
use crate::text::{col_for_display_column, display_column};

use super::frame::{CursorGlide, MinimapFrame};

/// The minimap's rows, each as runs of ink in cells; a run without a colour is plain text.
pub(crate) type MinimapInk = Arc<[Vec<InkRun<Option<PaintToken>>>]>;

/// One row's height in the minimap, px.
pub const MINIMAP_ROW_PX: f32 = 2.0;
/// One cell's width in the minimap, px.
pub const MINIMAP_CELL_PX: f32 = 1.0;
/// Cells a minimap row shows at most: what its width holds.
pub const MINIMAP_CELLS: usize = 120;

/// The main cursor's glide: where it is drawn on its way, in pixels of the whole text (its top left corner), so
/// scrolling does not make it travel.
#[derive(Debug, Clone, Default)]
pub(crate) struct Glide {
    /// Where the cursor was last aimed.
    target: Option<Point>,
    /// The glide under way.
    moving: Option<(CursorMotion, MotionOptions)>,
}

impl Glide {
    /// Aims at `target`: a new place starts a glide from where the cursor is drawn now; `None` for `strength` (off,
    /// or reduced motion) jumps.
    pub(crate) fn aim(&mut self, target: Point, strength: Option<GlideStrength>) {
        let previous = self.target.replace(target);
        let (Some(strength), Some(previous)) = (strength, previous) else {
            self.moving = None;
            return;
        };
        if previous == target {
            return;
        }
        let from = self
            .moving
            .map_or_else(|| CursorMotion::at(previous), |(motion, _)| motion);
        let distance = (target.x - from.head.x).hypot(target.y - from.head.y);
        self.moving = Some((from, glide_motion(distance, strength)));
    }

    /// The cursor stayed at its place in the text, but the place moved on screen (a fold above it, another pane's
    /// edit, a new wrap width): a glide under way moves along, nothing starts.
    pub(crate) fn shift_to(&mut self, target: Point) {
        let Some(previous) = self.target.replace(target) else {
            return;
        };
        let (dx, dy) = (target.x - previous.x, target.y - previous.y);
        if let Some((motion, _)) = &mut self.moving {
            for p in [&mut motion.head, &mut motion.tail] {
                p.x += dx;
                p.y += dy;
            }
        }
    }

    /// One step of `dt_ms`: whether the cursor is still on its way.
    pub(crate) fn tick(&mut self, dt_ms: f32) -> bool {
        let (Some(target), Some((motion, options))) = (self.target, self.moving) else {
            return false;
        };
        let (next, arrived) = step_cursor(motion, target, dt_ms, options);
        self.moving = (!arrived).then_some((next, options));
        !arrived
    }

    /// Whether a glide is under way.
    pub(crate) fn moving(&self) -> bool {
        self.moving.is_some()
    }

    /// Where to draw the cursor and its smear, relative to `origin` (the text pixel at the view's top left).
    pub(crate) fn paint(&self, origin: Point) -> Option<CursorGlide> {
        let (motion, _) = self.moving?;
        let at = |p: Point| (p.x - origin.x, p.y - origin.y);
        Some(CursorGlide {
            head: at(motion.head),
            tail: at(motion.tail),
        })
    }
}

/// The ranges sticky headers may come from for a view whose top lines are `lines`: every fold holding one of them,
/// sorted by start, each once — enough for `sticky_at`, which only asks which folds hold the lines under its slots.
pub(crate) fn sticky_candidates(
    lines: impl IntoIterator<Item = usize>,
    mut around: impl FnMut(usize) -> Vec<FoldRange>,
) -> Vec<FoldRange> {
    let mut out: Vec<FoldRange> = lines.into_iter().flat_map(&mut around).collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// The guides of a row of `line` in the window `window`: the line's guide cells that are in view, from the window's
/// left edge; and the active one, if the cursor's block (`active`: its guide cell and its hidden lines) holds the
/// line and its guide is in view.
pub(crate) fn row_guides(
    guides: &BTreeMap<usize, Vec<usize>>,
    line: usize,
    window: &Range<usize>,
    active: Option<(usize, RangeInclusive<usize>)>,
) -> (Vec<usize>, Option<usize>) {
    let cells = guides.get(&line).map_or(&[][..], Vec::as_slice);
    let shown: Vec<usize> = cells
        .iter()
        .filter(|cell| window.contains(cell))
        .map(|cell| cell - window.start)
        .collect();
    let active = active
        .filter(|(cell, lines)| {
            lines.contains(&line) && cells.contains(cell) && window.contains(cell)
        })
        .map(|(cell, _)| cell - window.start);
    (shown, active)
}

/// What the minimap is drawn from, for a view of `view_h` px scrolled to `scroll` over `total_rows` rows `row_h` high,
/// in a minimap `height` px high.
pub(crate) fn minimap_input(
    total_rows: usize,
    row_h: f32,
    view_h: f32,
    scroll: f32,
    height: f32,
) -> MinimapInput {
    MinimapInput {
        total_rows,
        row_h,
        view_h,
        scroll_top: scroll,
        row_px: MINIMAP_ROW_PX,
        height,
    }
}

/// The ink of the minimap's rows `shown`, coloured by `spans` (the lines' colours; lines without are plain). Only
/// what the minimap's width holds of a row is read, however long the line.
pub(crate) fn minimap_ink(
    shown: Range<usize>,
    rows: Rows<'_>,
    spans: &LineSpanList,
    tab_size: usize,
) -> MinimapInk {
    shown
        .map(|row| {
            let slice = rows.row_slice(row);
            let line = rows.line_text(slice.line);
            let first = display_column(line, slice.start, tab_size);
            let end = col_for_display_column(line, first + MINIMAP_CELLS, tab_size)
                .clamp(slice.start, slice.end);
            let line_spans = spans
                .iter()
                .find(|(l, _)| *l == slice.line)
                .map_or(&[][..], |(_, s)| s.as_slice());
            let pieces: Vec<InkPiece<'_, Option<PaintToken>>> =
                row_segments(line, line_spans, slice.start, end)
                    .into_iter()
                    .map(|segment| InkPiece {
                        text: segment.text,
                        token: segment.token,
                    })
                    .collect();
            ink_runs(&pieces, tab_size, slice.indent)
                .into_iter()
                .filter(|run| run.from < MINIMAP_CELLS)
                .map(|run| InkRun {
                    to: run.to.min(MINIMAP_CELLS),
                    ..run
                })
                .collect()
        })
        .collect()
}

/// The minimap laid out as `layout`, with the ink of its rows.
pub(crate) fn minimap_frame(layout: &MinimapLayout, ink: MinimapInk) -> MinimapFrame {
    MinimapFrame {
        rows: ink,
        first_offset: layout.mini_scroll - row_px(layout.rows.start),
        row_px: MINIMAP_ROW_PX,
        cell_px: MINIMAP_CELL_PX,
        slider_top: layout.slider_top,
        slider_height: layout.slider_height,
    }
}

/// The top of minimap row `n`, px.
#[allow(clippy::cast_precision_loss, reason = "row counts stay far below 2^24")]
fn row_px(n: usize) -> f32 {
    n as f32 * MINIMAP_ROW_PX
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_glide_starts_where_the_cursor_is_drawn_and_ends_at_its_target() {
        let mut glide = Glide::default();
        let at = |x: f32, y: f32| Point { x, y };
        glide.aim(at(0.0, 0.0), Some(GlideStrength::Strong));
        assert!(!glide.moving(), "the first place is no glide");
        glide.aim(at(100.0, 40.0), Some(GlideStrength::Strong));
        assert!(glide.moving());
        let first = glide.paint(at(0.0, 0.0)).unwrap();
        assert_eq!(first.head, (0.0, 0.0));
        let mut steps = 0;
        while glide.tick(8.0) {
            steps += 1;
            assert!(steps < 500, "a glide ends");
        }
        assert!(glide.paint(at(0.0, 0.0)).is_none());
        // Off (or reduced motion): a new place is jumped to.
        glide.aim(at(0.0, 0.0), None);
        assert!(!glide.moving());
    }

    #[test]
    fn a_glide_aimed_anew_on_its_way_starts_from_where_it_is() {
        let mut glide = Glide::default();
        let at = |x: f32, y: f32| Point { x, y };
        glide.aim(at(0.0, 0.0), Some(GlideStrength::Subtle));
        glide.aim(at(200.0, 0.0), Some(GlideStrength::Subtle));
        glide.tick(20.0);
        let halfway = glide.paint(at(0.0, 0.0)).unwrap().head.0;
        assert!(halfway > 0.0 && halfway < 200.0);
        glide.aim(at(0.0, 0.0), Some(GlideStrength::Subtle));
        let turned = glide.paint(at(0.0, 0.0)).unwrap().head.0;
        assert!((turned - halfway).abs() < f32::EPSILON);
        // Painted relative to the view: scrolled down by 50 px, the head is 50 px higher.
        assert!((glide.paint(at(0.0, 50.0)).unwrap().head.1 + 50.0).abs() < f32::EPSILON);
    }

    #[test]
    fn sticky_candidates_are_the_folds_around_the_top_lines_once_each_by_start() {
        let a = FoldRange::new(0, 30);
        let b = FoldRange::new(5, 20);
        let found = sticky_candidates(6..8, |_| vec![b, a]);
        assert_eq!(found, [a, b]);
    }

    #[test]
    fn a_rows_guides_are_those_in_view_and_the_active_one_only_inside_its_block() {
        let mut guides = BTreeMap::new();
        guides.insert(3, vec![0, 4, 8]);
        let (shown, active) = row_guides(&guides, 3, &(2..20), Some((4, 2..=5)));
        assert_eq!(shown, [2, 6]);
        assert_eq!(active, Some(2));
        let (_, outside) = row_guides(&guides, 3, &(2..20), Some((4, 4..=5)));
        assert_eq!(outside, None);
        let (none, _) = row_guides(&guides, 7, &(0..20), None);
        assert_eq!(none, Vec::<usize>::new());
    }
}
