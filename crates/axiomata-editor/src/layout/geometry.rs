//! Where things are on screen, in cells and rows (Axiomata-OS `editor/geometry.ts`, ED1.2): the cursor, the
//! selection's highlight runs, and the position under a click. The view only multiplies by the measured cell width and
//! row height, so every rule here — a continuation row's indent, the extra cell a selected line break gets, which row
//! owns a column at a wrap point — is tested without a surface.

use super::visual::Rows;
use crate::commands::row_index;
use crate::position::{Pos, Range};
use crate::text::{col_for_display_column, display_column, prev_grapheme};

/// One row: which part of which line it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RowSlice<'a> {
    /// The line.
    pub line: usize,
    /// Which of the line's rows.
    pub sub: usize,
    /// The byte range of the line this row shows.
    pub start: usize,
    /// Its end.
    pub end: usize,
    /// The text it shows.
    pub text: &'a str,
    /// Cells the row is indented by (continuation rows only).
    pub indent: usize,
    /// Whether the row is the line's last.
    pub last: bool,
}

/// Where something is drawn: its row and the cells from the row's left edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Cell {
    /// The row.
    pub row: usize,
    /// Cells from the row's left edge.
    pub cell: usize,
}

/// A highlighted stretch of one row, `[from, to)` in cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Run {
    /// The row.
    pub row: usize,
    /// The first cell.
    pub from: usize,
    /// One past the last.
    pub to: usize,
}

impl<'a> Rows<'a> {
    /// What row `row` shows (clamped into the text).
    #[must_use]
    pub fn row_slice(&self, row: usize) -> RowSlice<'a> {
        let at = self.line_at(row);
        let wrapped = self.wrapped(at.line);
        let text = self.line_text(at.line);
        let start = wrapped.starts.get(at.sub).copied().unwrap_or(0);
        let last = at.sub + 1 >= wrapped.starts.len();
        let end = if last {
            text.len()
        } else {
            wrapped.starts[at.sub + 1]
        };
        RowSlice {
            line: at.line,
            sub: at.sub,
            start,
            end,
            text: &text[start..end],
            indent: if at.sub > 0 { wrapped.indent } else { 0 },
            last,
        }
    }

    /// Cells from the left edge of a row of `line` starting at `start` to `col`, indent included.
    fn cell_in_row(self, line: usize, start: usize, indent: usize, col: usize) -> usize {
        let text = self.line_text(line);
        let tab = self.options().tab_size;
        indent + display_column(text, col, tab) - display_column(text, start, tab)
    }

    /// The row and cell `p` is drawn at. At a wrap point the column belongs to the row it starts.
    #[must_use]
    pub fn cursor_cell(&self, p: Pos) -> Cell {
        let wrapped = self.wrapped(p.line);
        let sub = row_index(&wrapped.starts, p.col);
        let indent = if sub > 0 { wrapped.indent } else { 0 };
        Cell {
            row: self.first_row(p.line) + sub,
            cell: self.cell_in_row(p.line, wrapped.starts[sub], indent, p.col),
        }
    }

    /// The highlight of `r` on rows `first_row..=last_row` (the visible ones). A selected line break shows as one
    /// extra cell at the end of the line's last row, so selecting across an empty line still shows it selected.
    #[must_use]
    pub fn selection_runs(&self, r: Range, first_row: usize, last_row: usize) -> Vec<Run> {
        let mut runs = Vec::new();
        let from = first_row.max(self.first_row(r.start.line));
        // `row_count`, not the wrapped rows: a line a fold hides has no rows, and its first row belongs to the line
        // after the fold — counting one made every mark on a hidden line cover that line (live, 2026-09-29).
        let Some(to) = (self.first_row(r.end.line) + self.row_count(r.end.line)).checked_sub(1)
        else {
            return runs;
        };
        for row in from..=last_row.min(to) {
            let slice = self.row_slice(row);
            let sel_start = if slice.line == r.start.line {
                r.start.col
            } else {
                0
            };
            let sel_end = if slice.line == r.end.line {
                r.end.col
            } else {
                self.line_text(slice.line).len()
            };
            let a = sel_start.max(slice.start);
            let b = sel_end.min(slice.end);
            let break_selected = slice.last && slice.line < r.end.line;
            if a > b || (a == b && !break_selected) {
                continue;
            }
            let left = self.cell_in_row(slice.line, slice.start, slice.indent, a);
            let right = self.cell_in_row(slice.line, slice.start, slice.indent, b)
                + usize::from(break_selected);
            if right > left {
                runs.push(Run {
                    row,
                    from: left,
                    to: right,
                });
            }
        }
        runs
    }

    /// The position at the cell boundary `cell` on row `row` — a click, rounded to the nearest boundary by the view.
    /// Inside a tab it snaps to the nearer side. Past the end of a row that continues on the next one it stays on
    /// this row (just before the wrap point), so a click in the right margin of a wrapped paragraph does not jump a
    /// row down.
    #[must_use]
    pub fn pos_at_cell(&self, row: usize, cell: usize) -> Pos {
        let slice = self.row_slice(row);
        let text = self.line_text(slice.line);
        let tab = self.options().tab_size;
        // `col_for_display_column` counts from the line's start: shift by the cells before the row so tabs keep
        // their stops.
        let target = cell
            .saturating_sub(slice.indent)
            .saturating_add(display_column(text, slice.start, tab));
        let mut col = col_for_display_column(text, target, tab).clamp(slice.start, slice.end);
        if !slice.last && col == slice.end && slice.end > slice.start {
            col = prev_grapheme(text, slice.end);
        }
        Pos::new(slice.line, col)
    }
}

#[cfg(test)]
mod tests {
    use super::super::visual::{VisualLayout, WrapOptions};
    use super::*;
    use crate::document::Document;
    use crate::fold::{FoldRange, FoldState};
    use crate::testing::FOUR;

    // "  aaa bbb ccc" wraps at width 8 into rows [0, 6, 10], continuation indent 2.
    const TEXT: &str = "  aaa bbb ccc\n\n\tx";

    fn setup(text: &str, wrap: bool) -> (Document, VisualLayout, FoldState) {
        let options = WrapOptions {
            wrap,
            width: 8,
            tab_size: 4,
        };
        (
            Document::new(text, FOUR),
            VisualLayout::new(options),
            FoldState::fixed(),
        )
    }

    fn run(row: usize, from: usize, to: usize) -> Run {
        Run { row, from, to }
    }

    fn range(a: (usize, usize), b: (usize, usize)) -> Range {
        Range::new(Pos::new(a.0, a.1), Pos::new(b.0, b.1))
    }

    #[test]
    fn describes_a_continuation_row_with_its_indent() {
        let (mut d, mut l, mut f) = setup(TEXT, true);
        let rows = l.current(&mut d, &mut f);
        assert_eq!(
            rows.row_slice(1),
            RowSlice {
                line: 0,
                sub: 1,
                start: 6,
                end: 10,
                text: "bbb ",
                indent: 2,
                last: false,
            }
        );
        let empty = rows.row_slice(3);
        assert_eq!((empty.line, empty.text, empty.last), (1, "", true));
    }

    #[test]
    fn places_the_cursor_after_the_indent_on_a_continuation_row() {
        let (mut d, mut l, mut f) = setup(TEXT, true);
        let rows = l.current(&mut d, &mut f);
        assert_eq!(rows.cursor_cell(Pos::new(0, 7)), Cell { row: 1, cell: 3 });
        // At the wrap point the column belongs to the row it starts.
        assert_eq!(rows.cursor_cell(Pos::new(0, 6)), Cell { row: 1, cell: 2 });
    }

    #[test]
    fn counts_a_tab_to_its_stop() {
        let (mut d, mut l, mut f) = setup(TEXT, true);
        let rows = l.current(&mut d, &mut f);
        assert_eq!(rows.cursor_cell(Pos::new(2, 1)), Cell { row: 4, cell: 4 });
    }

    #[test]
    fn covers_each_row_with_one_cell_for_a_selected_line_break() {
        let (mut d, mut l, mut f) = setup(TEXT, true);
        let rows = l.current(&mut d, &mut f);
        assert_eq!(
            rows.selection_runs(range((0, 3), (2, 1)), 0, 10),
            [
                run(0, 3, 6),
                run(1, 2, 6),
                run(2, 2, 6),
                run(3, 0, 1),
                run(4, 0, 4)
            ]
        );
    }

    #[test]
    fn only_returns_rows_inside_the_visible_window() {
        let (mut d, mut l, mut f) = setup(TEXT, true);
        let rows = l.current(&mut d, &mut f);
        assert_eq!(
            rows.selection_runs(range((0, 0), (2, 2)), 3, 3),
            [run(3, 0, 1)]
        );
    }

    #[test]
    fn draws_nothing_for_lines_a_fold_hides_and_still_the_rest_of_a_range_that_crosses_it() {
        // Live, 2026-09-29: diagnostics inside a folded range were drawn over the line after the fold.
        let (mut d, mut l, mut f) = setup("head\n  a\n  b\n  c\ntail", false);
        f.close(&mut d, FoldRange::new(0, 3));
        let rows = l.current(&mut d, &mut f);
        assert_eq!(rows.row_count(1), 0);
        assert_eq!(rows.row_count(0), 1);
        // A mark on a hidden line: nothing.
        assert_eq!(rows.selection_runs(range((2, 2), (2, 3)), 0, 10), []);
        // A range from the header across the fold to the tail: the two shown rows only.
        assert_eq!(
            rows.selection_runs(range((0, 0), (4, 4)), 0, 10),
            [run(0, 0, 5), run(1, 0, 4)]
        );
    }

    #[test]
    fn draws_nothing_for_an_empty_selection() {
        let (mut d, mut l, mut f) = setup(TEXT, true);
        let rows = l.current(&mut d, &mut f);
        assert_eq!(rows.selection_runs(range((0, 3), (0, 3)), 0, 10), []);
    }

    #[test]
    fn finds_the_nearest_column_respecting_the_indent() {
        let (mut d, mut l, mut f) = setup(TEXT, true);
        let rows = l.current(&mut d, &mut f);
        // TS: cell 3.4; the view rounds to the nearest boundary.
        assert_eq!(rows.pos_at_cell(1, 3), Pos::new(0, 7));
        assert_eq!(rows.pos_at_cell(1, 0), Pos::new(0, 6));
    }

    #[test]
    fn stays_on_a_wrapped_row_when_clicking_past_its_end() {
        let (mut d, mut l, mut f) = setup(TEXT, true);
        let rows = l.current(&mut d, &mut f);
        assert_eq!(rows.pos_at_cell(0, 40), Pos::new(0, 5));
        assert_eq!(rows.pos_at_cell(2, 40), Pos::new(0, 13));
    }

    #[test]
    fn clamps_rows_past_the_document() {
        let (mut d, mut l, mut f) = setup(TEXT, true);
        let rows = l.current(&mut d, &mut f);
        // TS took a row of -3 too; above the text the view passes row 0.
        assert_eq!(rows.pos_at_cell(0, 0), Pos::new(0, 0));
        assert_eq!(rows.pos_at_cell(99, 99), Pos::new(2, 2));
    }

    #[test]
    fn snaps_inside_a_tab_to_the_nearer_side() {
        let (mut d, mut l, mut f) = setup(TEXT, true);
        let rows = l.current(&mut d, &mut f);
        assert_eq!(rows.pos_at_cell(4, 1), Pos::new(2, 0));
        assert_eq!(rows.pos_at_cell(4, 3), Pos::new(2, 1));
    }

    #[test]
    fn stays_before_a_wide_character_at_a_wrap_point() {
        // Two rows of 8 cells: "日本語日" (12 bytes, 8 cells) and "本".
        let (mut d, mut l, mut f) = setup("日本語日本", true);
        let rows = l.current(&mut d, &mut f);
        assert_eq!(rows.wrapped(0).starts, [0, 12]);
        assert_eq!(rows.pos_at_cell(0, 40), Pos::new(0, 9));
        assert_eq!(rows.cursor_cell(Pos::new(0, 12)), Cell { row: 1, cell: 0 });
    }
}
