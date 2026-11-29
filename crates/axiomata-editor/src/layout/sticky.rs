//! Sticky scroll (Axiomata-OS `editor/sticky.ts`, ED5, T9, T18): the header lines of the blocks the top of the view
//! is inside, pinned above the text — up to five, outermost first.
//!
//! * **Which blocks** are the fold ranges ([`crate::FoldRanges`]): one idea of "a block" for folding and for this.
//! * **A header sticks once it has scrolled away**: while its own line is still in view it is not repeated above it.
//! * **The innermost header is pushed up** by the line after its block, so a block ending under it never looks as if
//!   the next one belonged to it.
//! * **What the headers cover counts**: the text under them is not really on screen, so the cursor is kept below
//!   them and Vi's `H` starts there ([`clear_of_sticky`]).
//!
//! Pixels, as `f32`: the view scrolls smoothly, a header is pushed by part of a row.

use super::visual::Rows;
use super::{float, whole};
use crate::fold::FoldRange;

/// Headers pinned at most.
pub const MAX_STICKY: usize = 5;
/// Rounds [`clear_of_sticky`] searches at most; each moves up by at least a pixel, the headers are at most five rows.
const CLEAR_ROUNDS: usize = 16;

/// The headers that stick, and how.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Sticky {
    /// The blocks whose headers stick, outermost first.
    pub headers: Vec<FoldRange>,
    /// Pixels the innermost header is pushed up by (0 or less): the line after its block arrives under it.
    pub push: f32,
    /// Pixels the headers cover from the top of the view.
    pub height: f32,
}

/// The ranges holding `line` below their header, outermost first (`ranges` sorted by start).
#[must_use]
pub fn enclosing(ranges: &[FoldRange], line: usize) -> Vec<FoldRange> {
    ranges
        .iter()
        .take_while(|r| r.start < line)
        .filter(|r| r.end >= line)
        .copied()
        .collect()
}

/// The headers that stick with the view scrolled to `scroll_top` (pixels, rows `row_h` tall), at most `max`.
/// `ranges` must be sorted by start line.
#[must_use]
pub fn sticky_at(
    ranges: &[FoldRange],
    rows: &Rows<'_>,
    scroll_top: f32,
    row_h: f32,
    max: usize,
) -> Sticky {
    if ranges.is_empty() || max == 0 || row_h <= 0.0 {
        return Sticky::default();
    }
    let line_under = |y: f32| rows.line_at(whole(y / row_h)).line;
    // A header is only needed once its own rows have scrolled up past its slot — all of them: the pin shows a wrapped
    // header's first row only, and its last row still in view would show it twice.
    let scrolled_past = |r: &FoldRange, slot: usize| {
        let last_row = rows.first_row(r.start) + rows.wrapped(r.start).starts.len() - 1;
        float(last_row) * row_h < scroll_top + float(slot) * row_h
    };
    // Slot by slot: the line under slot `i` names the block of depth `i` around it — as long as the blocks above it
    // are the ones already pinned, and its header has scrolled up past the slot.
    let mut headers: Vec<FoldRange> = Vec::new();
    for i in 0..max {
        let around = enclosing(ranges, line_under(scroll_top + float(i) * row_h));
        let Some(next) = around.get(i) else {
            break;
        };
        if !scrolled_past(next, i) || headers.iter().zip(&around).any(|(h, a)| h != a) {
            break;
        }
        headers.push(*next);
    }
    let Some(last) = headers.last() else {
        return Sticky::default();
    };
    let n = float(headers.len());
    let after_y = float(rows.first_row(last.end.saturating_add(1))) * row_h - scroll_top;
    let push = (after_y - n * row_h).min(0.0);
    Sticky {
        height: (n * row_h + push).max(0.0),
        push,
        headers,
    }
}

/// The `scroll_top` that puts pixel `y` (from the top of the text) just below the headers that stick there — for
/// keeping the cursor clear of them, and for Vi's `zt`. `height_at` is the headers' height at a scroll position.
pub fn clear_of_sticky(y: f32, mut height_at: impl FnMut(f32) -> f32) -> f32 {
    // The headers depend on where the view is, so the answer is searched for — only ever upwards, so it ends where
    // `y` is clear of them (the height can jump, so there is not always an exact fit).
    let mut top = y.max(0.0);
    for _ in 0..CLEAR_ROUNDS {
        let next = top.min(y - height_at(top)).max(0.0);
        if (next - top).abs() < f32::EPSILON {
            break;
        }
        top = next;
    }
    top
}

#[cfg(test)]
mod tests {
    use super::super::visual::{VisualLayout, WrapOptions};
    use super::*;
    use crate::document::Document;
    use crate::fold::FoldState;
    use crate::testing::FOUR;

    /// 40 lines; `fn` 0–30 holds `if` 5–20, which holds `loop` 10–15. Rows are 10 px.
    const RANGES: [FoldRange; 3] = [
        FoldRange::new(0, 30),
        FoldRange::new(5, 20),
        FoldRange::new(10, 15),
    ];
    const ROW: f32 = 10.0;

    const NO_WRAP: WrapOptions = WrapOptions {
        wrap: false,
        width: 80,
        tab_size: 4,
    };

    struct View {
        doc: Document,
        layout: VisualLayout,
        folds: FoldState,
    }

    impl View {
        fn of(text: &str, options: WrapOptions) -> Self {
            Self {
                doc: Document::new(text, FOUR),
                layout: VisualLayout::new(options),
                folds: FoldState::fixed(),
            }
        }

        fn lines(n: usize) -> Self {
            let text: Vec<String> = (0..n).map(|i| format!("l{i}")).collect();
            Self::of(&text.join("\n"), NO_WRAP)
        }

        fn rows(&mut self) -> Rows<'_> {
            self.layout.current(&mut self.doc, &mut self.folds)
        }

        fn at(&mut self, ranges: &[FoldRange], top: f32) -> Sticky {
            sticky_at(ranges, &self.rows(), top, ROW, MAX_STICKY)
        }
    }

    fn sticky(headers: &[FoldRange], push: f32, height: f32) -> Sticky {
        Sticky {
            headers: headers.to_vec(),
            push,
            height,
        }
    }

    #[test]
    fn lists_the_blocks_a_line_is_inside_below_their_headers_outermost_first() {
        assert_eq!(enclosing(&RANGES, 12), RANGES);
        assert_eq!(enclosing(&RANGES, 10), RANGES[..2]);
        assert_eq!(enclosing(&RANGES, 25), RANGES[..1]);
        assert_eq!(enclosing(&RANGES, 0), []);
    }

    #[test]
    fn pins_nothing_at_the_top_of_the_text() {
        assert_eq!(View::lines(40).at(&RANGES, 0.0).headers, []);
    }

    #[test]
    fn pins_a_header_once_it_has_scrolled_away_and_the_ones_inside_it_as_they_do() {
        let mut v = View::lines(40);
        // Line 1 at the top: `fn` scrolled away; `if` (line 5) still in view below the one header.
        assert_eq!(v.at(&RANGES, ROW).headers, RANGES[..1]);
        // Line 12 at the top: all three blocks around it have scrolled away.
        assert_eq!(v.at(&RANGES, 12.0 * ROW), sticky(&RANGES, 0.0, 3.0 * ROW));
    }

    #[test]
    fn pushes_the_innermost_header_up_as_the_line_after_its_block_arrives_under_it() {
        let mut v = View::lines(40);
        // `loop` ends at 15; with line 13 at the top the three headers cover lines 13–15, line 16 is right under.
        assert_eq!(v.at(&RANGES, 13.0 * ROW), sticky(&RANGES, 0.0, 30.0));
        assert_eq!(v.at(&RANGES, 13.0 * ROW + 5.0), sticky(&RANGES, -5.0, 25.0));
    }

    #[test]
    fn stops_at_the_given_number_of_headers() {
        let mut v = View::lines(40);
        let rows = v.rows();
        assert_eq!(
            sticky_at(&RANGES, &rows, 12.0 * ROW, ROW, 2).headers,
            RANGES[..2]
        );
    }

    #[test]
    fn counts_rows_not_lines_when_lines_are_folded() {
        let mut v = View::lines(40);
        v.folds.close(&mut v.doc, FoldRange::new(1, 4));
        // Row 2 now shows line 6: inside `fn` and `if`, both scrolled away.
        assert_eq!(v.at(&RANGES, 2.0 * ROW + 1.0).headers, RANGES[..2]);
    }

    #[test]
    fn puts_a_row_just_below_the_headers_that_stick_at_the_resulting_position() {
        let mut v = View::lines(40);
        let rows = v.rows();
        let height_at = |top: f32| sticky_at(&RANGES, &rows, top, ROW, MAX_STICKY).height;
        // Line 12 must show below the three headers there: the view starts three rows above it.
        assert!((clear_of_sticky(12.0 * ROW, height_at) - 9.0 * ROW).abs() < f32::EPSILON);
        assert!(clear_of_sticky(0.0, height_at).abs() < f32::EPSILON);
    }

    #[test]
    fn pins_nothing_without_ranges_or_with_no_room_for_a_header() {
        let mut v = View::lines(40);
        let rows = v.rows();
        assert_eq!(sticky_at(&[], &rows, 12.0 * ROW, ROW, 5), Sticky::default());
        assert_eq!(
            sticky_at(&RANGES, &rows, 12.0 * ROW, ROW, 0),
            Sticky::default()
        );
        // TS also took an empty layout of no rows; `Rows` always has one.
        assert_eq!(
            sticky_at(&RANGES, &rows, 12.0 * ROW, 0.0, 5),
            Sticky::default()
        );
    }

    #[test]
    fn does_not_repeat_a_header_whose_own_line_is_still_in_view_below_the_pinned_ones() {
        let mut v = View::lines(40);
        // Line 4 at the top: `fn` is pinned over it, `if` (line 5) shows right under it and is not pinned.
        assert_eq!(v.at(&RANGES, 4.0 * ROW).headers, RANGES[..1]);
        // One row further, line 5 has gone under `fn`'s header: `if` sticks too.
        assert_eq!(v.at(&RANGES, 5.0 * ROW).headers, RANGES[..2]);
    }

    #[test]
    fn pins_a_wrapped_header_only_once_all_of_its_rows_have_scrolled_away() {
        // Line 0 wraps into four rows (0–3); lines 1–5 are its block, line 6 the one after.
        let first = format!("fn {}", "a".repeat(25));
        let text = [first.as_str(), "b1", "b2", "b3", "b4", "b5", "c"].join("\n");
        let mut v = View::of(
            &text,
            WrapOptions {
                wrap: true,
                width: 10,
                tab_size: 4,
            },
        );
        assert_eq!(v.rows().first_row(1), 4);
        let block = [FoldRange::new(0, 5)];
        for top in [1.0, 2.0, 3.0] {
            assert_eq!(v.at(&block, top * ROW).headers, []);
        }
        assert_eq!(v.at(&block, 4.0 * ROW), sticky(&block, 0.0, ROW));
        // Line 6 is row 9: it starts pushing once the header's one row reaches it.
        assert_eq!(v.at(&block, 8.0 * ROW), sticky(&block, 0.0, ROW));
        assert_eq!(v.at(&block, 8.0 * ROW + 5.0), sticky(&block, -5.0, 5.0));
    }

    #[test]
    fn pushes_only_the_innermost_of_two_blocks_that_end_on_the_same_line_then_drops_it() {
        let nested = [FoldRange::new(0, 10), FoldRange::new(2, 10)];
        let mut v = View::lines(20);
        // Line 9 at the top: both headers cover lines 9–10, line 11 arrives right under them.
        assert_eq!(v.at(&nested, 9.0 * ROW), sticky(&nested, 0.0, 2.0 * ROW));
        assert_eq!(v.at(&nested, 9.0 * ROW + 5.0), sticky(&nested, -5.0, 15.0));
        // Line 10 at the top: the inner header is gone, the outer one now gets pushed in turn.
        assert_eq!(v.at(&nested, 10.0 * ROW), sticky(&nested[..1], 0.0, ROW));
        assert_eq!(
            v.at(&nested, 10.0 * ROW + 5.0),
            sticky(&nested[..1], -5.0, 5.0)
        );
    }

    #[test]
    fn pushes_a_block_ending_on_the_last_line_out_against_the_end_of_the_text() {
        let all = [FoldRange::new(0, 19)];
        let mut v = View::lines(20);
        assert_eq!(v.at(&all, 15.0 * ROW), sticky(&all, 0.0, ROW));
        assert_eq!(v.at(&all, 18.0 * ROW), sticky(&all, 0.0, ROW));
        assert_eq!(v.at(&all, 19.0 * ROW + 5.0), sticky(&all, -5.0, 5.0));
    }

    #[test]
    fn never_reports_a_negative_height_however_far_the_header_is_pushed() {
        let mut v = View::lines(40);
        let rows = v.rows();
        for top in (0..=390).step_by(3) {
            let s = sticky_at(&RANGES, &rows, float(top), ROW, MAX_STICKY);
            assert!(s.height >= 0.0);
            assert!(s.push <= 0.0);
            assert!(s.headers.len() <= MAX_STICKY);
        }
    }

    #[test]
    fn takes_a_block_reaching_far_past_the_text_and_odd_pixels_without_overflowing() {
        let mut v = View::lines(40);
        let far = [FoldRange::new(0, usize::MAX)];
        assert_eq!(v.at(&far, 12.0 * ROW).headers, far);
        let rows = v.rows();
        for top in [f32::NAN, f32::INFINITY, -1.0, 1e30] {
            let s = sticky_at(&RANGES, &rows, top, ROW, MAX_STICKY);
            assert!(s.headers.len() <= MAX_STICKY);
        }
    }

    #[test]
    fn stops_at_max_sticky_headers_for_deeper_nesting() {
        let deep: Vec<FoldRange> = (0..8).map(|i| FoldRange::new(i, 30 - i)).collect();
        let s = View::lines(40).at(&deep, 12.0 * ROW);
        assert_eq!(s.headers, deep[..MAX_STICKY]);
        assert!((s.height - float(MAX_STICKY) * ROW).abs() < f32::EPSILON);
    }

    #[test]
    fn never_scrolls_above_the_text_and_subtracts_a_height_that_does_not_depend_on_the_position() {
        assert!(clear_of_sticky(-50.0, |_| 0.0).abs() < f32::EPSILON);
        assert!(clear_of_sticky(5.0, |_| 30.0).abs() < f32::EPSILON);
        assert!((clear_of_sticky(100.0, |_| 25.0) - 75.0).abs() < f32::EPSILON);
    }

    #[test]
    fn leaves_every_row_start_and_any_pixel_clear_of_the_headers_at_most_one_row_below_them() {
        let mut v = View::lines(40);
        let rows = v.rows();
        let height_at = |top: f32| sticky_at(&RANGES, &rows, top, ROW, MAX_STICKY).height;
        for row in 0..40 {
            let y = float(row) * ROW;
            let top = clear_of_sticky(y, height_at);
            // Not under the headers, and no more than a row of gap where no exact position exists.
            assert!(top + height_at(top) <= y);
            assert!(y - (top + height_at(top)) <= ROW);
        }
        for y in [156.0, 157.0, 206.0, 209.0, 307.0, 309.0] {
            let top = clear_of_sticky(y, height_at);
            assert!(top + height_at(top) <= y);
        }
    }

    #[test]
    fn sticks_a_wrapped_header_only_once_its_last_row_has_scrolled_up_so_it_never_shows_twice() {
        let mut lines = vec![format!("# {}", "long heading ".repeat(3))];
        lines.extend((0..20).map(|i| format!("text {i}")));
        let mut v = View::of(
            &lines.join("\n"),
            WrapOptions {
                wrap: true,
                width: 16,
                tab_size: 4,
            },
        );
        let header_rows = v.rows().wrapped(0).starts.len();
        assert!(header_rows > 1);
        let ranges = [FoldRange::new(0, 20)];
        // Part of the header's last row is still on screen: nothing pinned yet; the next line at the top pins it.
        assert_eq!(v.at(&ranges, float(header_rows) * ROW - 1.0).headers, []);
        assert_eq!(v.at(&ranges, float(header_rows) * ROW).headers, ranges);
    }
}
