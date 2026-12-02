//! Regions as the Vi machine needs them (Axiomata-OS `editor/vi/regions.ts` and the region type of `ops.ts`): the
//! stretch an operator works on, the Visual selection turned into one, the lines it touches, its first and last
//! position, and its size — so `.` can repeat a Visual change on as much text from the cursor.

use crate::position::Pos;
use crate::rope::Rope;
use crate::text::{col_for_display_column, display_column, next_grapheme, prev_grapheme};

use super::scan::{last_char_col, line, next_pos};

/// A stretch of text an operator works on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Region {
    /// Characters from `start` to `end` (exclusive).
    Char {
        /// The first character.
        start: Pos,
        /// Past the last one.
        end: Pos,
    },
    /// Whole lines `first..=last`.
    Line {
        /// The first line.
        first: usize,
        /// The last line.
        last: usize,
    },
    /// A block: lines `first..=last`, display columns `left..=right`.
    Block {
        /// The first line.
        first: usize,
        /// The last line.
        last: usize,
        /// The leftmost display column.
        left: usize,
        /// The rightmost display column; `None` after `$`: to every line's end.
        right: Option<usize>,
    },
}

/// The Visual modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VisualMode {
    /// `v`: characters.
    Char,
    /// `V`: whole lines.
    Line,
    /// Ctrl-v: a column block.
    Block,
}

/// How big a Visual selection was: lines, and characters (or columns of a block).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VisualSize {
    /// Which Visual mode.
    pub mode: VisualMode,
    /// How many lines.
    pub lines: usize,
    /// Bytes on one line, the last line's end column on several, a block's columns; 0 for lines or a block to `$`.
    pub width: usize,
}

/// The byte columns a block covers on one line (`[s, e)`, empty when the line is too short).
#[must_use]
pub fn block_cols(
    text: &str,
    left: usize,
    right: Option<usize>,
    tab_size: usize,
) -> (usize, usize) {
    let s = col_for_display_column(text, left, tab_size);
    if display_column(text, s, tab_size) < left && s >= text.len() {
        return (text.len(), text.len());
    }
    let Some(right) = right else {
        return (s, text.len());
    };
    let mut e = col_for_display_column(text, right + 1, tab_size);
    if display_column(text, e, tab_size) <= right && e < text.len() {
        e = next_grapheme(text, e);
    }
    (s, s.max(e))
}

/// The region a Visual selection from `anchor` to `head` covers. Characterwise it includes the character under the
/// head (and a line break under it); a block spans display columns, to every line's end after `$` (`to_end`).
#[must_use]
pub fn visual_region(
    rope: &Rope,
    mode: VisualMode,
    anchor: Pos,
    head: Pos,
    to_end: bool,
    tab_size: usize,
) -> Region {
    match mode {
        VisualMode::Line => Region::Line {
            first: anchor.line.min(head.line),
            last: anchor.line.max(head.line),
        },
        VisualMode::Block => {
            let column = |p: Pos| display_column(line(rope, p.line), p.col, tab_size);
            let last_column = |p: Pos| {
                let text = line(rope, p.line);
                if p.col < text.len() {
                    display_column(text, next_grapheme(text, p.col), tab_size) - 1
                } else {
                    column(p)
                }
            };
            Region::Block {
                first: anchor.line.min(head.line),
                last: anchor.line.max(head.line),
                left: column(anchor).min(column(head)),
                right: (!to_end).then(|| last_column(anchor).max(last_column(head))),
            }
        }
        VisualMode::Char => {
            let (start, last) = if anchor <= head {
                (anchor, head)
            } else {
                (head, anchor)
            };
            let text = line(rope, last.line);
            let end = if last.col < text.len() {
                Pos::new(last.line, next_grapheme(text, last.col))
            } else {
                next_pos(rope, last).unwrap_or(last)
            };
            Region::Char { start, end }
        }
    }
}

/// The lines a region touches (a characterwise one that ends at a line's start leaves that line out).
#[must_use]
pub fn region_lines(region: &Region) -> (usize, usize) {
    match *region {
        Region::Char { start, end } => {
            let ends_at_line_start = end.col == 0 && end.line > start.line;
            (
                start.line,
                if ends_at_line_start {
                    end.line - 1
                } else {
                    end.line
                },
            )
        }
        Region::Line { first, last } | Region::Block { first, last, .. } => (first, last),
    }
}

/// The same lines, whole — what `X D Y C S R` in Visual mode act on.
#[must_use]
pub fn whole_lines(region: &Region) -> Region {
    let (first, last) = region_lines(region);
    Region::Line { first, last }
}

/// Where a region starts.
#[must_use]
pub fn region_start(rope: &Rope, region: &Region, tab_size: usize) -> Pos {
    match *region {
        Region::Char { start, .. } => start,
        Region::Line { first, .. } => Pos::new(first, 0),
        Region::Block {
            first, left, right, ..
        } => Pos::new(
            first,
            block_cols(line(rope, first), left, right, tab_size).0,
        ),
    }
}

/// Where a region ends.
#[must_use]
pub fn region_end(rope: &Rope, region: &Region) -> Pos {
    match *region {
        Region::Char { end, .. } => end,
        Region::Line { last, .. } | Region::Block { last, .. } => {
            Pos::new(last, line(rope, last).len())
        }
    }
}

/// The position before `p`, across a line break onto the previous line's last character.
#[must_use]
pub fn prev_char(rope: &Rope, p: Pos) -> Pos {
    if p.col > 0 {
        Pos::new(p.line, prev_grapheme(line(rope, p.line), p.col))
    } else if p.line > 0 {
        Pos::new(p.line - 1, last_char_col(rope, p.line - 1))
    } else {
        p
    }
}

/// Graphemes in `text`.
fn graphemes(text: &str) -> usize {
    crate::text::grapheme_count(text)
}

/// How big a Visual selection of `mode` covering `region` is — in characters as a person sees them, so `.` repeats it
/// on as many characters elsewhere, whatever their bytes.
#[must_use]
pub fn visual_size(rope: &Rope, mode: VisualMode, region: &Region) -> VisualSize {
    match *region {
        Region::Char { start, end } => {
            let lines = end.line - start.line + 1;
            let last = line(rope, end.line);
            let end_col = end.col.min(last.len());
            let width = if lines == 1 {
                graphemes(last.get(start.col.min(end_col)..end_col).unwrap_or(""))
            } else {
                graphemes(last.get(..end_col).unwrap_or(""))
            };
            VisualSize { mode, lines, width }
        }
        Region::Line { first, last } => VisualSize {
            mode,
            lines: last - first + 1,
            width: 0,
        },
        Region::Block {
            first,
            last,
            left,
            right,
        } => VisualSize {
            mode,
            lines: last - first + 1,
            width: right.map_or(0, |right| (right + 1).saturating_sub(left)),
        },
    }
}

/// `count` graphemes on from `col` in `text`, not past its last one.
fn graphemes_on(text: &str, col: usize, count: usize) -> usize {
    let last = if text.is_empty() {
        0
    } else {
        prev_grapheme(text, text.len())
    };
    let mut at = col.min(last);
    for _ in 0..count {
        let next = next_grapheme(text, at);
        if next > last {
            break;
        }
        at = next;
    }
    at
}

/// Where the head of a selection of `size` from `at` lies (for `.` after a Visual change).
#[must_use]
pub fn head_for_size(rope: &Rope, at: Pos, size: VisualSize, tab_size: usize) -> Pos {
    let last_line = (rope.line_count() - 1).min(at.line + size.lines.max(1) - 1);
    if size.mode == VisualMode::Line {
        return Pos::new(last_line, at.col.min(last_char_col(rope, last_line)));
    }
    let text = line(rope, last_line);
    let steps = size.width.saturating_sub(1);
    let col = match size.mode {
        // A block spans display columns, from the cursor's.
        VisualMode::Block => {
            let from = display_column(line(rope, at.line), at.col, tab_size);
            col_for_display_column(text, from + steps, tab_size)
        }
        _ if size.lines == 1 => graphemes_on(text, at.col, steps),
        _ => graphemes_on(text, 0, steps),
    };
    Pos::new(
        last_line,
        super::scan::floor_grapheme(text, col.min(last_char_col(rope, last_line))),
    )
}
