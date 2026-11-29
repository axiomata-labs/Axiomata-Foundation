//! Soft wrapping of one line (Axiomata-OS `editor/wrap.ts`, ED1, F6).
//!
//! Widths are counted in cells ([`crate::text::cell_width`]: a wide character two). A line breaks after the last
//! space that still fits; a word longer than a whole row breaks hard. Spaces never start a row — they hang at the
//! end of the row they follow, the way every text editor does it. Continuation rows keep the line's own indentation,
//! so a wrapped list item or code line stays visibly one block.

use unicode_segmentation::UnicodeSegmentation;

use crate::text::{cell_width, display_column, leading_whitespace};

/// One line broken into rows.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WrappedLine {
    /// The byte columns where each row starts; `[0]` if the line fits.
    pub starts: Vec<usize>,
    /// Cells continuation rows are indented by (0 for the first row, and when the line fits).
    pub indent: usize,
}

impl WrappedLine {
    /// The line unwrapped: one row.
    #[must_use]
    pub fn single_row() -> Self {
        Self {
            starts: vec![0],
            indent: 0,
        }
    }
}

/// Wraps `text` into rows of at most `width` cells. The continuation indent is dropped when it would take more than
/// half the row — a deeply indented line in a narrow pane would otherwise wrap one word per row.
#[must_use]
pub fn wrap_line(text: &str, width: usize, tab_size: usize) -> WrappedLine {
    // No grapheme takes more cells than bytes but a tab: a line no longer than a row in bytes fits.
    if text.len() <= width && !text.contains('\t') {
        return WrappedLine::single_row();
    }
    // In ASCII every byte is a grapheme (a line holds no "\r\n"), which spares the segmentation.
    if text.is_ascii() {
        let bytes = text.char_indices().map(|(at, _)| (at, &text[at..=at]));
        wrap_graphemes(text, bytes, width, tab_size)
    } else {
        wrap_graphemes(text, text.grapheme_indices(true), width, tab_size)
    }
}

/// [`wrap_line`] over `graphemes`, `text`'s graphemes with their byte columns.
fn wrap_graphemes<'a>(
    text: &str,
    graphemes: impl Iterator<Item = (usize, &'a str)>,
    width: usize,
    tab_size: usize,
) -> WrappedLine {
    let lead_cells = display_column(text, leading_whitespace(text).len(), tab_size);
    let indent = if lead_cells > 0 && lead_cells * 2 <= width {
        lead_cells
    } else {
        0
    };

    let mut starts = vec![0];
    // The display column, absolute, for tab stops.
    let mut column = 0;
    let mut row_start_column = 0;
    // Just after the latest space in this row, and its display column.
    let mut last_break: Option<(usize, usize)> = None;
    for (at, g) in graphemes {
        let cells = cell_width(g, column, tab_size);
        let limit = if starts.len() == 1 {
            width
        } else {
            width.saturating_sub(indent)
        };
        let is_space = g == " " || g == "\t";
        let row_is_empty = column == row_start_column;
        if !is_space && !row_is_empty && column + cells - row_start_column > limit {
            let row_start = starts.last().copied().unwrap_or(0);
            // After the latest space in this row if there is one, else hard before this grapheme.
            let (start, start_column) = last_break
                .filter(|(b, _)| *b > row_start)
                .unwrap_or((at, column));
            starts.push(start);
            row_start_column = start_column;
        }
        column += cells;
        if is_space {
            last_break = Some((at + g.len(), column));
        }
    }
    let indent = if starts.len() > 1 { indent } else { 0 };
    WrappedLine { starts, indent }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn leaves_a_line_that_fits_alone() {
        assert_eq!(wrap_line("short", 10, 4), WrappedLine::single_row());
    }

    #[test]
    fn breaks_after_the_last_space_that_fits_letting_spaces_hang() {
        assert_eq!(wrap_line("aaaa bbbb cccc", 8, 4).starts, [0, 5, 10]);
        // "aaaa bbbb" is exactly nine cells: it fits, the space after it hangs.
        assert_eq!(wrap_line("aaaa bbbb cccc", 9, 4).starts, [0, 10]);
    }

    #[test]
    fn breaks_a_word_longer_than_a_row_hard() {
        assert_eq!(wrap_line("abcdefghij", 4, 4).starts, [0, 4, 8]);
    }

    #[test]
    fn keeps_the_indentation_on_continuation_rows_unless_it_takes_half_the_row() {
        assert_eq!(
            wrap_line("  aaa bbb ccc", 8, 4),
            WrappedLine {
                starts: vec![0, 6, 10],
                indent: 2
            }
        );
        assert_eq!(wrap_line("        aaa bbb", 10, 4).indent, 0);
    }

    #[test]
    fn counts_a_wide_character_as_two_cells() {
        // Three bytes each (one UTF-16 unit in the TS original: [0, 2, 4]).
        assert_eq!(wrap_line("日本語日本語", 4, 4).starts, [0, 6, 12]);
    }

    #[test]
    fn never_breaks_inside_a_character_a_person_sees_as_one() {
        // e + combining acute is one grapheme of two chars; an emoji with skin tone one of two code points.
        let line = "e\u{301}e\u{301}👍🏽👍🏽";
        let wrapped = wrap_line(line, 2, 4);
        assert_eq!(wrapped.starts, [0, 6, 14]);
    }

    /// Cells of `line[from..to]`, counted from the line's start for tab stops.
    fn cells(line: &str, from: usize, to: usize, tab: usize) -> usize {
        display_column(line, to, tab) - display_column(line, from, tab)
    }

    proptest! {
        #[test]
        fn ascii_wraps_as_the_grapheme_walk_does(line in "[ a-c\t\r.]{0,40}", width in 0usize..20) {
            prop_assert_eq!(
                wrap_line(&line, width, 4),
                wrap_graphemes(&line, line.grapheme_indices(true), width, 4)
            );
        }

        #[test]
        fn rows_cover_the_line_without_gaps_and_fit_unless_one_word_is_too_long(
            line in "[ a-c\t日é]{0,40}",
            width in 1usize..20,
        ) {
            let w = wrap_line(&line, width, 4);
            prop_assert_eq!(w.starts[0], 0);
            for pair in w.starts.windows(2) {
                prop_assert!(pair[0] < pair[1], "rows overlap or are empty: {:?}", w.starts);
                prop_assert!(line.is_char_boundary(pair[1]));
            }
            prop_assert!(*w.starts.last().unwrap() <= line.len());
            for (i, start) in w.starts.iter().enumerate() {
                let end = w.starts.get(i + 1).copied().unwrap_or(line.len());
                let row = &line[*start..end];
                // Spaces hang at a row's end and do not count against it.
                let kept = row.trim_end_matches([' ', '\t']);
                let indent = if i > 0 { w.indent } else { 0 };
                let used = indent + cells(&line, *start, start + kept.len(), 4);
                if used > width {
                    // Too wide only as one word longer than a row (or a single grapheme wider than it).
                    prop_assert!(!kept.contains([' ', '\t']), "row {i} {row:?} of {line:?} at {width}");
                }
                if i > 0 {
                    prop_assert!(!row.starts_with([' ', '\t']), "a continuation row starts with a space: {row:?}");
                }
            }
        }
    }
}
