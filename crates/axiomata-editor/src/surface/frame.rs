//! What a drawing surface shows of one pane (Lohe `lohe.md` L3d-1, L3d-4): the visible rows cut into stretches of
//! characters one cell wide — each set as one run of text, so a font's ligatures stay — with their colours, the
//! gutter's labels, the cursors and the marked runs, all in the core's cells and rows. The surface multiplies by its
//! measured cell width and row height and knows nothing of tabs, wide characters or wrapping.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation as _;

use crate::layout::Run;
use crate::syntax::{PaintToken, Span};
use crate::text::{cell_width, display_column};

/// One picture of a pane: only the rows that can be seen.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Frame {
    /// The absolute row of `rows[0]`.
    pub first_row: usize,
    /// How far `rows[0]` is pushed up out of view, px (`0 ≤ offset < row height`): smooth scrolling.
    pub offset: f32,
    /// Every row of the text, for the scroll bar.
    pub total_rows: usize,
    /// The rows from `first_row` on.
    pub rows: Vec<FrameRow>,
    /// The gutter's width in cells (the widest label); 0 without line numbers.
    pub gutter_cells: usize,
    /// Every cursor on a shown row, the main one first.
    pub cursors: Vec<FrameCursor>,
    /// Marked runs on shown rows: the selection now, matches and messages later.
    pub marks: Vec<FrameMark>,
    /// What an input method may read around the main cursor.
    pub ime: Option<ImeContext>,
    /// Where the main cursor is, for the screen reader and a status line.
    pub status: CursorStatus,
}

/// One row on screen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrameRow {
    /// Its text in stretches; empty for an empty row.
    pub stretches: Vec<Stretch>,
    /// The gutter's label — only on a line's first row, `None` on the rows a wrapped line continues on.
    pub gutter: Option<String>,
    /// The row belongs to the main cursor's line: tinted, its number stronger.
    pub current: bool,
}

/// Characters of one cell each, set from `cell` on as one run. A tab arrives as its spaces; a character two cells
/// wide is a stretch of its own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stretch {
    /// The cell of its first character, from the row's left edge.
    pub cell: usize,
    /// Its text.
    pub text: String,
    /// Coloured byte ranges of `text`, sorted and apart; the rest is plain.
    pub spans: Vec<StretchSpan>,
    /// One character two cells wide (CJK, most emoji), alone in its stretch.
    pub wide: bool,
}

/// A coloured piece of a [`Stretch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StretchSpan {
    /// Bytes of the stretch's text.
    pub range: Range<usize>,
    /// Its colour.
    pub token: PaintToken,
}

/// How a cursor is drawn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum CursorShape {
    /// A thin bar before the cell.
    #[default]
    Bar,
    /// The whole cell (Vi's normal mode).
    Block,
    /// A line under the cell (Vi's replace mode).
    Underline,
}

/// A cursor on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FrameCursor {
    /// Absolute row.
    pub row: usize,
    /// Cells from the row's left edge.
    pub cell: usize,
    /// Its shape.
    pub shape: CursorShape,
}

/// What a marked run is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MarkKind {
    /// Selected text.
    Selection,
}

/// A marked run of cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FrameMark {
    /// Where (absolute row).
    pub run: Run,
    /// What.
    pub kind: MarkKind,
}

/// The main cursor's line for an input method: macOS reads the text around the cursor and may replace a piece of
/// it (holding a key for an accent replaces the letter typed before).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImeContext {
    /// The line's text.
    pub text: String,
    /// The selection on it in bytes; empty is the cursor. A selection reaching past the line is shown as the cursor.
    pub selection: Range<usize>,
}

/// The main cursor's place as a person counts it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct CursorStatus {
    /// Line, from 1.
    pub line: usize,
    /// Column on screen, from 1 (tabs expanded, a wide character two).
    pub column: usize,
    /// Characters selected, over every cursor.
    pub selected: usize,
}

/// The part `[start, end)` of `line` as stretches, the first at cell `indent`, coloured by `spans` (the line's,
/// sorted and apart, in bytes of the line).
#[must_use]
pub fn row_stretches(
    line: &str,
    start: usize,
    end: usize,
    indent: usize,
    tab_size: usize,
    spans: &[Span],
) -> Vec<Stretch> {
    let first_column = display_column(line, start, tab_size);
    let mut column = first_column;
    let mut out = Vec::new();
    let mut open: Option<Stretch> = None;
    let mut next_span = 0;
    for (i, grapheme) in line[start..end].grapheme_indices(true) {
        let at = start + i;
        let width = cell_width(grapheme, column, tab_size);
        let cell = indent + column - first_column;
        while next_span < spans.len() && spans[next_span].to <= at {
            next_span += 1;
        }
        let token = spans
            .get(next_span)
            .filter(|span| span.from <= at)
            .map(|span| span.token);
        if width == 2 && grapheme != "\t" {
            out.extend(open.take());
            let mut wide = Stretch {
                cell,
                wide: true,
                ..Stretch::default()
            };
            push_text(&mut wide, grapheme, token);
            out.push(wide);
        } else {
            let stretch = open.get_or_insert_with(|| Stretch {
                cell,
                ..Stretch::default()
            });
            if grapheme == "\t" {
                push_text(stretch, &" ".repeat(width), token);
            } else {
                push_text(stretch, grapheme, token);
            }
        }
        column += width;
    }
    out.extend(open);
    out
}

/// Appends `text` in `token`'s colour, growing the last span when it has the same colour.
fn push_text(stretch: &mut Stretch, text: &str, token: Option<PaintToken>) {
    let from = stretch.text.len();
    stretch.text.push_str(text);
    let to = stretch.text.len();
    let Some(token) = token else {
        return;
    };
    match stretch.spans.last_mut() {
        Some(last) if last.token == token && last.range.end == from => last.range.end = to,
        _ => stretch.spans.push(StretchSpan {
            range: from..to,
            token,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::SyntaxToken;

    fn texts(stretches: &[Stretch]) -> Vec<(usize, &str)> {
        stretches
            .iter()
            .map(|s| (s.cell, s.text.as_str()))
            .collect()
    }

    #[test]
    fn a_plain_row_is_one_stretch_from_its_indent() {
        let s = row_stretches("let x = 1;", 0, 10, 0, 4, &[]);
        assert_eq!(texts(&s), [(0, "let x = 1;")]);
        assert_eq!(s[0].spans, []);
        let continued = row_stretches("abcdef", 3, 6, 2, 4, &[]);
        assert_eq!(texts(&continued), [(2, "def")]);
    }

    #[test]
    fn a_tab_becomes_the_spaces_to_its_stop() {
        let s = row_stretches("a\tb", 0, 3, 0, 4, &[]);
        assert_eq!(texts(&s), [(0, "a   b")]);
        let at_stop = row_stretches("\tx", 0, 2, 0, 4, &[]);
        assert_eq!(texts(&at_stop), [(0, "    x")]);
    }

    #[test]
    fn a_continuation_row_keeps_the_tab_stops_of_its_line() {
        // "ab" fills cells 0–1, the row starts at "\t" in display column 2: the tab takes the two cells to 4.
        let s = row_stretches("ab\tc", 2, 4, 0, 4, &[]);
        assert_eq!(texts(&s), [(0, "  c")]);
    }

    #[test]
    fn a_wide_character_is_a_stretch_of_its_own_and_takes_two_cells() {
        let s = row_stretches("a漢b", 0, "a漢b".len(), 0, 4, &[]);
        assert_eq!(texts(&s), [(0, "a"), (1, "漢"), (3, "b")]);
        let wide: Vec<bool> = s.iter().map(|s| s.wide).collect();
        assert_eq!(wide, [false, true, false]);
    }

    #[test]
    fn accented_and_combined_characters_stay_in_the_run_as_one_cell() {
        let line = "e\u{301}é→x";
        let s = row_stretches(line, 0, line.len(), 0, 4, &[]);
        assert_eq!(texts(&s), [(0, line)]);
    }

    #[test]
    fn colours_follow_the_bytes_through_expanded_tabs_and_merge_when_equal() {
        let kw = PaintToken::Syntax(SyntaxToken::Keyword);
        let num = PaintToken::Syntax(SyntaxToken::Number);
        // "\tfn 1": the tab is 4 spaces, "fn" a keyword, "1" a number.
        let spans = [Span::new(1, 3, kw), Span::new(4, 5, num)];
        let s = row_stretches("\tfn 1", 0, 5, 0, 4, &spans);
        assert_eq!(s[0].text, "    fn 1");
        assert_eq!(
            s[0].spans,
            [
                StretchSpan {
                    range: 4..6,
                    token: kw
                },
                StretchSpan {
                    range: 7..8,
                    token: num
                }
            ]
        );
    }

    #[test]
    fn a_wide_character_keeps_its_colour() {
        let string = PaintToken::Syntax(SyntaxToken::String);
        let line = "\"漢\"";
        let s = row_stretches(
            line,
            0,
            line.len(),
            0,
            4,
            &[Span::new(0, line.len(), string)],
        );
        assert_eq!(texts(&s), [(0, "\""), (1, "漢"), (3, "\"")]);
        for stretch in &s {
            assert_eq!(stretch.spans.len(), 1);
            assert_eq!(stretch.spans[0].range, 0..stretch.text.len());
        }
    }

    #[test]
    fn an_empty_row_has_no_stretch() {
        assert_eq!(row_stretches("", 0, 0, 0, 4, &[]), []);
    }
}
