//! The minimap's geometry (Axiomata-OS `editor/minimap.ts`, ED5, T8): every row as a strip `row_px` high, the part
//! of the text on screen as a slider over it.
//!
//! * **A text taller than the minimap scrolls it** in proportion to the view: at the top of the text the minimap
//!   shows its top, at the bottom its bottom, and the slider travels the minimap's whole height in between.
//! * **Dragging the slider scrolls the text** by the same proportion, so the slider stays under the mouse; a click
//!   beside it centres the text there.
//!
//! Pixels throughout, as `f32`; the view multiplies by the display's scale when it draws.

use std::ops::Range;

use super::{float, whole};

/// What the minimap is drawn from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MinimapInput {
    /// Rows in the text (folded lines have none).
    pub total_rows: usize,
    /// The text's row height.
    pub row_h: f32,
    /// The view's height.
    pub view_h: f32,
    /// How far the view is scrolled.
    pub scroll_top: f32,
    /// One row's height in the minimap.
    pub row_px: f32,
    /// The minimap's height.
    pub height: f32,
}

/// Where the minimap's parts are.
#[derive(Debug, Clone, PartialEq)]
pub struct MinimapLayout {
    /// How far the minimap's own content is scrolled.
    pub mini_scroll: f32,
    /// The slider's top: where the view is.
    pub slider_top: f32,
    /// The slider's height.
    pub slider_height: f32,
    /// The rows the minimap shows (either end may be partly cut off); empty for an empty text.
    pub rows: Range<usize>,
}

impl MinimapInput {
    /// How far the text can scroll.
    fn max_scroll(&self) -> f32 {
        (float(self.total_rows) * self.row_h - self.view_h).max(0.0)
    }

    /// How far the slider can travel.
    fn slider_range(&self, slider_height: f32) -> f32 {
        ((float(self.total_rows) * self.row_px).min(self.height) - slider_height).max(0.0)
    }
}

impl MinimapInput {
    /// Whether there is anything to draw: rows with a height, in a minimap with one (not yet, before the view has
    /// measured its cells).
    fn drawable(&self) -> bool {
        self.total_rows > 0 && self.row_h > 0.0 && self.row_px > 0.0 && self.height > 0.0
    }
}

/// Where the minimap's parts are for `input`; nothing at all while it cannot be drawn (no rows, or a height of 0).
#[must_use]
pub fn minimap_layout(input: &MinimapInput) -> MinimapLayout {
    if !input.drawable() {
        return MinimapLayout {
            mini_scroll: 0.0,
            slider_top: 0.0,
            slider_height: 0.0,
            rows: 0..0,
        };
    }
    let slider_height = input.height.min(input.view_h / input.row_h * input.row_px);
    let max = input.max_scroll();
    let ratio = if max > 0.0 {
        (input.scroll_top / max).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mini_scroll = ratio * (float(input.total_rows) * input.row_px - input.height).max(0.0);
    let first = whole(mini_scroll / input.row_px);
    let end = input
        .total_rows
        .min(whole(((mini_scroll + input.height) / input.row_px).ceil()).saturating_add(1));
    MinimapLayout {
        mini_scroll,
        slider_top: ratio * input.slider_range(slider_height),
        slider_height,
        rows: first.min(end)..end,
    }
}

/// The `scroll_top` that puts the slider's top at `slider_top` — dragging it.
#[must_use]
pub fn scroll_for_slider(input: &MinimapInput, slider_top: f32) -> f32 {
    let range = input.slider_range(minimap_layout(input).slider_height);
    if range <= 0.0 {
        return 0.0;
    }
    slider_top.clamp(0.0, range) / range * input.max_scroll()
}

/// The `scroll_top` that centres the view on the row under minimap pixel `y` — a click beside the slider.
#[must_use]
pub fn scroll_for_click(input: &MinimapInput, y: f32) -> f32 {
    if !input.drawable() {
        return 0.0;
    }
    let row = (y + minimap_layout(input).mini_scroll) / input.row_px;
    (row * input.row_h - input.view_h / 2.0).clamp(0.0, input.max_scroll())
}

/// Whether minimap pixel `y` is on the slider (both edges included).
#[must_use]
pub fn on_slider(input: &MinimapInput, y: f32) -> bool {
    let m = minimap_layout(input);
    y >= m.slider_top && y <= m.slider_top + m.slider_height
}

/// A piece of a row's text and its colour (a painted segment of the syntax step).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InkPiece<'a, T> {
    /// The text.
    pub text: &'a str,
    /// Its colour, as the caller names colours.
    pub token: T,
}

/// A stretch of non-blank characters in the minimap: `[from, to)` in cells, in one colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InkRun<T> {
    /// The first cell.
    pub from: usize,
    /// One past the last.
    pub to: usize,
    /// The colour.
    pub token: T,
}

/// The cells a row's characters take in the minimap, as runs of non-blank text per colour, starting at cell
/// `indent`. Tabs reach the next stop, every other character one cell — the minimap is a silhouette; a wide
/// character one cell too narrow does not show.
#[must_use]
pub fn ink_runs<T: Clone>(
    pieces: &[InkPiece<'_, T>],
    tab_size: usize,
    indent: usize,
) -> Vec<InkRun<T>> {
    let tab = tab_size.max(1);
    let mut runs = Vec::new();
    let mut cell = indent;
    for piece in pieces {
        let mut from = None;
        for ch in piece.text.chars() {
            let blank = ch == ' ' || ch == '\t';
            match from {
                Some(start) if blank => {
                    runs.push(InkRun {
                        from: start,
                        to: cell,
                        token: piece.token.clone(),
                    });
                    from = None;
                }
                None if !blank => from = Some(cell),
                _ => {}
            }
            cell = if ch == '\t' {
                (cell / tab + 1) * tab
            } else {
                cell + 1
            };
        }
        if let Some(start) = from {
            runs.push(InkRun {
                from: start,
                to: cell,
                token: piece.token.clone(),
            });
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1000 rows of 20 px, a 400 px view; the minimap draws rows 2 px high in 300 px.
    const TALL: MinimapInput = MinimapInput {
        total_rows: 1000,
        row_h: 20.0,
        view_h: 400.0,
        scroll_top: 0.0,
        row_px: 2.0,
        height: 300.0,
    };

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3 * b.abs().max(1.0)
    }

    fn with(f: impl FnOnce(&mut MinimapInput)) -> MinimapInput {
        let mut input = TALL;
        f(&mut input);
        input
    }

    fn piece(text: &str) -> InkPiece<'_, Option<&'static str>> {
        InkPiece { text, token: None }
    }

    fn ink(from: usize, to: usize) -> InkRun<Option<&'static str>> {
        InkRun {
            from,
            to,
            token: None,
        }
    }

    #[test]
    fn shows_a_short_text_whole_the_slider_over_the_rows_in_view() {
        let short = with(|i| {
            i.total_rows = 100;
            i.scroll_top = 400.0;
        });
        assert_eq!(
            minimap_layout(&short),
            MinimapLayout {
                mini_scroll: 0.0,
                slider_top: 40.0,
                slider_height: 40.0,
                rows: 0..100,
            }
        );
    }

    #[test]
    fn scrolls_a_tall_texts_minimap_in_proportion_the_slider_travelling_its_whole_height() {
        let top = minimap_layout(&TALL);
        assert!(close(top.mini_scroll, 0.0) && close(top.slider_top, 0.0));
        let end = minimap_layout(&with(|i| i.scroll_top = 1000.0 * 20.0 - 400.0));
        assert!(close(end.mini_scroll, 2000.0 - 300.0));
        assert!(close(end.slider_top, 300.0 - 40.0));
        assert_eq!(end.rows, 850..1000);
    }

    #[test]
    fn dragging_the_slider_to_a_place_and_reading_it_back_agree() {
        let top = scroll_for_slider(&TALL, 130.0);
        assert!(close(
            minimap_layout(&with(|i| i.scroll_top = top)).slider_top,
            130.0
        ));
        assert!(close(scroll_for_slider(&TALL, -50.0), 0.0));
        assert!(close(
            scroll_for_slider(&TALL, 1000.0),
            1000.0 * 20.0 - 400.0
        ));
    }

    #[test]
    fn a_click_centres_the_view_on_the_row_under_it() {
        // Row 50 is at minimap y 100 when unscrolled: its middle goes to the view's middle.
        assert!(close(scroll_for_click(&TALL, 100.0), 50.0 * 20.0 - 200.0));
        assert!(close(scroll_for_click(&TALL, 0.0), 0.0));
    }

    #[test]
    fn knows_whether_a_point_is_on_the_slider_both_edges_included() {
        assert!(on_slider(&TALL, 10.0));
        assert!(!on_slider(&TALL, 60.0));
        assert!(on_slider(&TALL, 0.0));
        assert!(on_slider(&TALL, 40.0));
        assert!(!on_slider(&TALL, 40.5));
        assert!(!on_slider(&TALL, -1.0));
    }

    #[test]
    fn draws_no_rows_for_an_empty_text_and_cannot_scroll_it() {
        let empty = with(|i| {
            i.total_rows = 0;
            i.scroll_top = 50.0;
        });
        let m = minimap_layout(&empty);
        assert!(close(m.mini_scroll, 0.0) && close(m.slider_top, 0.0));
        assert!(m.rows.is_empty());
        assert!(close(scroll_for_slider(&empty, 100.0), 0.0));
        assert!(close(scroll_for_click(&empty, 100.0), 0.0));
    }

    #[test]
    fn draws_nothing_before_the_view_has_measured_its_rows() {
        for input in [
            with(|i| i.row_px = 0.0),
            with(|i| i.row_px = 1e-30),
            with(|i| i.row_h = 0.0),
            with(|i| i.height = 0.0),
            with(|i| i.row_px = f32::NAN),
        ] {
            let m = minimap_layout(&input);
            assert!(m.rows.end <= input.total_rows, "{input:?}");
            assert!(scroll_for_slider(&input, 50.0).is_finite());
            assert!(scroll_for_click(&input, 50.0).is_finite());
            let _ = on_slider(&input, 10.0);
        }
    }

    #[test]
    fn keeps_the_slider_at_the_top_when_the_whole_text_fits_in_the_view() {
        let fits = with(|i| i.total_rows = 10);
        let m = minimap_layout(&fits);
        assert!(close(m.mini_scroll, 0.0) && close(m.slider_top, 0.0));
        assert_eq!(m.rows, 0..10);
        assert!(close(scroll_for_slider(&fits, 100.0), 0.0));
        assert!(close(scroll_for_click(&fits, 15.0), 0.0));
    }

    #[test]
    fn clamps_a_scroll_position_past_either_end_of_the_text() {
        let past = minimap_layout(&with(|i| i.scroll_top = 1e6));
        let end = minimap_layout(&with(|i| i.scroll_top = 1000.0 * 20.0 - 400.0));
        assert_eq!(past, end);
        assert_eq!(
            minimap_layout(&with(|i| i.scroll_top = -100.0)),
            minimap_layout(&TALL)
        );
    }

    #[test]
    fn never_lets_the_slider_be_taller_than_the_minimap() {
        let huge = minimap_layout(&with(|i| i.view_h = 20.0 * 400.0));
        assert!(close(huge.slider_height, 300.0) && close(huge.slider_top, 0.0));
    }

    #[test]
    fn handles_fractional_row_heights_the_cut_off_rows_included() {
        let frac = with(|i| {
            i.row_px = 1.5;
            i.row_h = 19.5;
        });
        let mid = minimap_layout(&MinimapInput {
            scroll_top: (1000.0 * 19.5 - 400.0) / 2.0,
            ..frac
        });
        assert!(close(mid.mini_scroll, (1000.0 * 1.5 - 300.0) / 2.0));
        assert_eq!(mid.rows.start, whole(mid.mini_scroll / 1.5));
        assert_eq!(
            mid.rows.end,
            whole(((mid.mini_scroll + 300.0) / 1.5).ceil()) + 1
        );
        assert!(close(mid.slider_height, 400.0 / 19.5 * 1.5));
        // Dragging and reading back still agree.
        let top = scroll_for_slider(&frac, 77.7);
        assert!(close(
            minimap_layout(&MinimapInput {
                scroll_top: top,
                ..frac
            })
            .slider_top,
            77.7
        ));
    }

    #[test]
    fn puts_the_text_at_its_top_and_bottom_with_the_slider_at_the_minimaps() {
        let range = 300.0 - 40.0;
        assert!(close(scroll_for_slider(&TALL, 0.0), 0.0));
        assert!(close(
            scroll_for_slider(&TALL, range),
            1000.0 * 20.0 - 400.0
        ));
    }

    #[test]
    fn scales_the_drag_to_a_short_texts_own_slider_range() {
        // 100 rows fill 200 px of the minimap: the slider travels 160 px for a 1600 px scroll.
        let short = with(|i| i.total_rows = 100);
        assert!(close(scroll_for_slider(&short, 80.0), 800.0));
        assert!(close(
            scroll_for_slider(&short, 250.0),
            100.0 * 20.0 - 400.0
        ));
    }

    #[test]
    fn clamps_a_click_at_the_very_bottom_of_a_scrolled_minimap_to_the_end_of_the_text() {
        let end = with(|i| i.scroll_top = 1000.0 * 20.0 - 400.0);
        assert!(close(scroll_for_click(&end, 300.0), 1000.0 * 20.0 - 400.0));
        // A click at its top centres on the first row shown.
        assert!(close(
            scroll_for_click(&end, 0.0),
            (2000.0 - 300.0) / 2.0 * 20.0 - 200.0
        ));
    }

    #[test]
    fn turns_each_coloured_piece_into_runs_of_non_blank_cells_tabs_to_their_stop() {
        let pieces = [
            InkPiece {
                text: "\tlet x",
                token: Some("keyword"),
            },
            piece(" = 1;"),
        ];
        let kw = |from, to| InkRun {
            from,
            to,
            token: Some("keyword"),
        };
        assert_eq!(
            ink_runs(&pieces, 4, 0),
            [kw(4, 7), kw(8, 9), ink(10, 11), ink(12, 14)]
        );
    }

    #[test]
    fn starts_a_continuation_row_at_its_indent_and_counts_tab_stops_from_there() {
        assert_eq!(ink_runs(&[piece("ab")], 4, 2), [ink(2, 4)]);
        assert_eq!(ink_runs(&[piece("\tx")], 4, 2), [ink(4, 5)]);
    }

    #[test]
    fn has_no_ink_for_an_empty_or_blank_row() {
        assert_eq!(ink_runs::<Option<&str>>(&[], 4, 0), []);
        assert_eq!(ink_runs(&[piece("")], 4, 0), []);
        assert_eq!(ink_runs(&[piece("  \t  \t")], 4, 0), []);
    }

    #[test]
    fn gives_a_character_outside_the_bmp_one_cell_not_two() {
        assert_eq!(ink_runs(&[piece("a😀b c")], 4, 0), [ink(0, 3), ink(4, 5)]);
    }

    #[test]
    fn takes_a_tab_in_the_middle_of_a_row_to_the_next_stop_a_full_stop_when_already_on_one() {
        assert_eq!(ink_runs(&[piece("ab\tc")], 4, 0), [ink(0, 2), ink(4, 5)]);
        assert_eq!(ink_runs(&[piece("abcd\te")], 4, 0), [ink(0, 4), ink(8, 9)]);
    }

    #[test]
    fn splits_a_word_across_two_coloured_pieces_into_two_runs_carrying_each_token() {
        let pieces = [
            InkPiece {
                text: "ab",
                token: Some("a"),
            },
            piece("cd"),
        ];
        assert_eq!(
            ink_runs(&pieces, 4, 0),
            [
                InkRun {
                    from: 0,
                    to: 2,
                    token: Some("a")
                },
                ink(2, 4)
            ]
        );
    }
}
