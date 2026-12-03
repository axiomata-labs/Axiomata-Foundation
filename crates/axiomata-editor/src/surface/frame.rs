//! What a drawing surface shows of one pane (Lohe `lohe.md` L3d-1, L3d-4): the visible rows cut into stretches of
//! characters one cell wide — each set as one run of text, so a font's ligatures stay — with their colours, the
//! gutter's labels, the cursors and the marked runs, all in the core's cells and rows. The surface multiplies by its
//! measured cell width and row height and knows nothing of tabs, wide characters or wrapping.

use std::ops::Range;
use std::sync::Arc;

use unicode_segmentation::UnicodeSegmentation as _;

use crate::layout::{InkRun, Run};
use crate::lsp::{Counts, Severity};

pub use super::lsp_frame::{
    ActionRow, CompletionRow, HoverProblem, Popup, PopupBody, SignatureLine,
};
use crate::syntax::{PaintToken, Span};
use crate::text::{cell_width, col_for_display_column, display_column, prev_grapheme};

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
    /// The gutter has a column for fold marks (a steady width, whether a row on screen has one or not).
    pub folding: bool,
    /// The header rows of the blocks the view's top is inside, pinned above the text, outermost first (d2).
    pub sticky: Vec<FrameRow>,
    /// How far the innermost pinned header is pushed up, px (0 or less).
    pub sticky_push: f32,
    /// The minimap beside the text, while it is on and the surface gave it a height.
    pub minimap: Option<MinimapFrame>,
    /// Where the main cursor is drawn while it glides, and its smear's end; `None` at rest (L3d-3 d2, K8).
    pub glide: Option<CursorGlide>,
    /// What the language server's menus and cards show, each at its cell (d4): drawn over the text.
    pub popups: Vec<Popup>,
    /// ⌘ is held over a symbol: it is a link (marked [`MarkKind::Link`]) and the pointer a hand.
    pub pointer_link: bool,
    /// Vi's mode, a half-typed command, a recording, the command line and its message, while the pane is in Vi (d5).
    pub vi: Option<crate::vi::ViStatus>,
}

/// One row on screen.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrameRow {
    /// Its text in stretches; empty for an empty row.
    pub stretches: Vec<Stretch>,
    /// The gutter's label — only on a line's first row, `None` on the rows a wrapped line continues on.
    pub gutter: Option<String>,
    /// The row belongs to the main cursor's line: tinted, its number stronger.
    pub current: bool,
    /// The line starts a fold: open or closed (a line's first row only).
    pub fold: Option<FoldMark>,
    /// Lines folded away after this row's line, shown as a mark after its text.
    pub folded: Option<usize>,
    /// Cells, from the window's left edge, at which an indentation guide runs through the row.
    pub guides: Vec<usize>,
    /// The guide of the block around the cursor, drawn stronger: one of `guides`.
    pub active_guide: Option<usize>,
    /// The row's line was changed by an agent on disk a moment ago: how strongly it still glows, 1 down to 0 (d3).
    pub trail: Option<f32>,
    /// The agent's flag at the last line it changed: its name.
    pub flag: Option<String>,
    /// The worst problem the language server reports on the row's line — only on its first row (d4).
    pub problem: Option<Severity>,
    /// The worst problem's message, after the text of the line's last row: while the setting asks for it.
    pub note: Option<(Severity, String)>,
}

/// A line that starts a fold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FoldMark {
    /// Its block is shown.
    Open,
    /// Its block is folded away.
    Closed,
}

/// The minimap: every row of the text as a strip of ink, the view as a slider over it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MinimapFrame {
    /// The rows it shows, top down, each as runs of ink in cells; a run without a colour is plain text.
    pub rows: Arc<[Vec<InkRun<Option<PaintToken>>>]>,
    /// How far its first row is pushed up out of it, px.
    pub first_offset: f32,
    /// One row's height in it, px.
    pub row_px: f32,
    /// One cell's width in it, px.
    pub cell_px: f32,
    /// The slider's top, px from the minimap's top.
    pub slider_top: f32,
    /// The slider's height, px.
    pub slider_height: f32,
}

/// The main cursor in the middle of a glide, px from the text area's top left corner.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CursorGlide {
    /// Where the cursor is drawn.
    pub head: (f32, f32),
    /// Where its smear ends; the head when there is none.
    pub tail: (f32, f32),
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
    /// A match of the find bar's query.
    Match,
    /// The match the find bar stands on.
    MatchCurrent,
    /// The text the find bar searches in ("in selection").
    FindScope,
    /// A snippet's tab stop, other than the one being edited (which is the selection).
    SnippetStop,
    /// A problem the language server reports: a line waved under it (d4).
    Error,
    /// A warning: waved under it.
    Warning,
    /// Information: waved under it.
    Info,
    /// A hint: waved under it.
    Hint,
    /// The symbol under the pointer while ⌘ is held: a click goes to its definition.
    Link,
}

impl MarkKind {
    /// The mark of a problem of `severity`.
    #[must_use]
    pub fn of(severity: Severity) -> Self {
        match severity {
            Severity::Error => Self::Error,
            Severity::Warning => Self::Warning,
            Severity::Information => Self::Info,
            Severity::Hint => Self::Hint,
        }
    }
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
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct CursorStatus {
    /// Line, from 1.
    pub line: usize,
    /// Column on screen, from 1 (tabs expanded, a wide character two).
    pub column: usize,
    /// Characters selected, over every cursor.
    pub selected: usize,
    /// An agent changed lines of the file a moment ago (its name, empty when unknown): while its trail glows.
    pub changed_by: Option<String>,
    /// The language server's problems in the file by severity; `None` while no server looks at it (d4).
    pub problems: Option<Counts>,
    /// What the language server part has to say just now (nothing found, no server, …).
    pub lsp_note: Option<LspNote>,
}

/// What the language server part has to tell, for the host to put into words (d4).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LspNote {
    /// No language server looks at this file.
    NoServer,
    /// The server found no place of this kind.
    NothingFound(crate::lsp::LocationKind),
    /// No code actions here.
    NoActions,
    /// The server does not offer code actions at all.
    ServerHasNoActions,
    /// The file cannot be changed.
    ReadOnly,
    /// The text changed while the server worked: nothing was done.
    TextChanged,
    /// The action changes nothing: its title.
    ChangesNothing(String),
    /// The server failed: its reason.
    Failed(String),
    /// The symbol here cannot be renamed.
    CannotRename,
    /// The place the server named is no file.
    NotAFile,
    /// The server asked to change other files on its own: not done.
    OtherFilesNotEdited,
    /// Edits for files open in no editor here were not made.
    OtherFilesNotOpen,
}

/// The part `[start, end)` of `line` as stretches, the first at cell `indent`, coloured by `spans` (the line's,
/// sorted and apart, in bytes of the line) — only what lies in the cells `window` of the row, its cells counted from
/// the window's left edge. A long line costs only what is seen (L3d-11); a wide character cut by the window's left
/// edge is left out, a tab cut by it keeps the spaces that are in.
#[must_use]
pub fn row_stretches(
    line: &str,
    start: usize,
    end: usize,
    indent: usize,
    tab_size: usize,
    spans: &[Span],
    window: Range<usize>,
) -> Vec<Stretch> {
    let first_column = display_column(line, start, tab_size);
    // Where to begin: the character at the window's left edge, one before it should it straddle the edge.
    let begin = if window.start > indent {
        let target = first_column + (window.start - indent);
        let at = col_for_display_column(line, target, tab_size).clamp(start, end);
        if at > start {
            prev_grapheme(line, at).max(start)
        } else {
            at
        }
    } else {
        start
    };
    let mut column = display_column(line, begin, tab_size);
    let mut out = Vec::new();
    let mut open: Option<Stretch> = None;
    let mut next_span = spans.partition_point(|span| span.to <= begin);
    for (i, grapheme) in line[begin..end].grapheme_indices(true) {
        let at = begin + i;
        let width = cell_width(grapheme, column, tab_size);
        let cell = indent + column - first_column;
        column += width;
        if cell >= window.end {
            break;
        }
        // Wholly left of the window, or a wide character it cuts.
        let tab = grapheme == "\t";
        if cell + width <= window.start || (cell < window.start && !tab) {
            continue;
        }
        while next_span < spans.len() && spans[next_span].to <= at {
            next_span += 1;
        }
        let token = spans
            .get(next_span)
            .filter(|span| span.from <= at)
            .map(|span| span.token);
        let shown_from = cell.max(window.start);
        let place = shown_from - window.start;
        if width == 2 && !tab {
            out.extend(open.take());
            let mut wide = Stretch {
                cell: place,
                wide: true,
                ..Stretch::default()
            };
            push_text(&mut wide, grapheme, token);
            out.push(wide);
        } else {
            let stretch = open.get_or_insert_with(|| Stretch {
                cell: place,
                ..Stretch::default()
            });
            if tab {
                push_text(stretch, &" ".repeat(cell + width - shown_from), token);
            } else {
                push_text(stretch, grapheme, token);
            }
        }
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

    /// The whole row, as wide as it is.
    const ALL: Range<usize> = 0..usize::MAX;

    fn texts(stretches: &[Stretch]) -> Vec<(usize, &str)> {
        stretches
            .iter()
            .map(|s| (s.cell, s.text.as_str()))
            .collect()
    }

    #[test]
    fn a_plain_row_is_one_stretch_from_its_indent() {
        let s = row_stretches("let x = 1;", 0, 10, 0, 4, &[], ALL);
        assert_eq!(texts(&s), [(0, "let x = 1;")]);
        assert_eq!(s[0].spans, []);
        let continued = row_stretches("abcdef", 3, 6, 2, 4, &[], ALL);
        assert_eq!(texts(&continued), [(2, "def")]);
    }

    #[test]
    fn a_tab_becomes_the_spaces_to_its_stop() {
        let s = row_stretches("a\tb", 0, 3, 0, 4, &[], ALL);
        assert_eq!(texts(&s), [(0, "a   b")]);
        let at_stop = row_stretches("\tx", 0, 2, 0, 4, &[], ALL);
        assert_eq!(texts(&at_stop), [(0, "    x")]);
    }

    #[test]
    fn a_continuation_row_keeps_the_tab_stops_of_its_line() {
        // "ab" fills cells 0–1, the row starts at "\t" in display column 2: the tab takes the two cells to 4.
        let s = row_stretches("ab\tc", 2, 4, 0, 4, &[], ALL);
        assert_eq!(texts(&s), [(0, "  c")]);
    }

    #[test]
    fn a_wide_character_is_a_stretch_of_its_own_and_takes_two_cells() {
        let s = row_stretches("a漢b", 0, "a漢b".len(), 0, 4, &[], ALL);
        assert_eq!(texts(&s), [(0, "a"), (1, "漢"), (3, "b")]);
        let wide: Vec<bool> = s.iter().map(|s| s.wide).collect();
        assert_eq!(wide, [false, true, false]);
    }

    #[test]
    fn accented_and_combined_characters_stay_in_the_run_as_one_cell() {
        let line = "e\u{301}é→x";
        let s = row_stretches(line, 0, line.len(), 0, 4, &[], ALL);
        assert_eq!(texts(&s), [(0, line)]);
    }

    #[test]
    fn colours_follow_the_bytes_through_expanded_tabs_and_merge_when_equal() {
        let kw = PaintToken::Syntax(SyntaxToken::Keyword);
        let num = PaintToken::Syntax(SyntaxToken::Number);
        // "\tfn 1": the tab is 4 spaces, "fn" a keyword, "1" a number.
        let spans = [Span::new(1, 3, kw), Span::new(4, 5, num)];
        let s = row_stretches("\tfn 1", 0, 5, 0, 4, &spans, ALL);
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
            ALL,
        );
        assert_eq!(texts(&s), [(0, "\""), (1, "漢"), (3, "\"")]);
        for stretch in &s {
            assert_eq!(stretch.spans.len(), 1);
            assert_eq!(stretch.spans[0].range, 0..stretch.text.len());
        }
    }

    #[test]
    fn an_empty_row_has_no_stretch() {
        assert_eq!(row_stretches("", 0, 0, 0, 4, &[], ALL), []);
    }

    #[test]
    fn a_window_shows_only_its_cells_counted_from_its_left_edge() {
        let s = row_stretches("abcdef", 0, 6, 0, 4, &[], 2..4);
        assert_eq!(texts(&s), [(0, "cd")]);
        let past = row_stretches("abc", 0, 3, 0, 4, &[], 5..9);
        assert_eq!(past, []);
    }

    #[test]
    fn a_tab_the_window_cuts_keeps_the_spaces_inside_it() {
        // The tab covers cells 1–3; the window starts at 2.
        let s = row_stretches("a\tb", 0, 3, 0, 4, &[], 2..10);
        assert_eq!(texts(&s), [(0, "  b")]);
    }

    #[test]
    fn a_wide_character_the_window_cuts_is_left_out() {
        // 漢 covers cells 1–2; the window starts at 2.
        let s = row_stretches("a漢b", 0, "a漢b".len(), 0, 4, &[], 2..10);
        assert_eq!(texts(&s), [(1, "b")]);
        let whole = row_stretches("a漢b", 0, "a漢b".len(), 0, 4, &[], 1..10);
        assert_eq!(texts(&whole), [(0, "漢"), (2, "b")]);
    }

    #[test]
    fn colours_stay_with_their_bytes_inside_a_window() {
        let kw = PaintToken::Syntax(SyntaxToken::Keyword);
        let line = "let x = fn_call(); fn y";
        let s = row_stretches(line, 0, line.len(), 0, 4, &[Span::new(19, 21, kw)], 17..23);
        assert_eq!(texts(&s), [(0, "; fn y")]);
        assert_eq!(
            s[0].spans,
            [StretchSpan {
                range: 2..4,
                token: kw
            }]
        );
    }

    #[test]
    fn a_window_on_a_continuation_row_counts_from_the_rows_edge() {
        // The row shows "def" of "abcdef" from cell 2 (its indent); the window starts at cell 3.
        let s = row_stretches("abcdef", 3, 6, 2, 4, &[], 3..10);
        assert_eq!(texts(&s), [(0, "ef")]);
    }
}
