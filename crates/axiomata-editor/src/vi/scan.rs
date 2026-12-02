//! Walking the text character by character across lines, the way Vi's word, paragraph and bracket motions do
//! (Axiomata-OS `editor/vi/scan.ts`).
//!
//! Positions here may sit at a line's end (`col == len`) — the line break, which Vi counts as a blank between words.
//! An empty line is a word of its own for `w` and `b`, as in Vim. Columns are bytes and steps are graphemes.

use crate::position::Pos;
use crate::rope::Rope;
use crate::text::{is_word_char, next_grapheme, prev_grapheme};

/// What a character is to a word motion: letters, digits, marks and `_` are `Word`, other non-blanks `Punct`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CharClass {
    /// An empty line.
    Empty,
    /// A space, a tab or the line break.
    Blank,
    /// A keyword character (`iskeyword`) — or, for Vi's WORD (`W B E`), any non-blank.
    Word,
    /// Any other non-blank.
    Punct,
}

/// Line `i` of `rope`, or nothing past the end.
pub(crate) fn line(rope: &Rope, i: usize) -> &str {
    rope.line(i).unwrap_or("")
}

/// The class of the character at `p`. With `big` (Vi's WORD) every non-blank is one class.
#[must_use]
pub fn class_at(rope: &Rope, p: Pos, big: bool) -> CharClass {
    let text = line(rope, p.line);
    if text.is_empty() {
        return CharClass::Empty;
    }
    let Some(ch) = text.get(p.col..).and_then(|rest| rest.chars().next()) else {
        return CharClass::Blank;
    };
    if ch == ' ' || ch == '\t' {
        CharClass::Blank
    } else if big || is_word_char(ch) {
        CharClass::Word
    } else {
        CharClass::Punct
    }
}

/// The next position, crossing into the next line after the line break; `None` at the end.
#[must_use]
pub fn next_pos(rope: &Rope, p: Pos) -> Option<Pos> {
    let text = line(rope, p.line);
    if p.col < text.len() {
        Some(Pos::new(p.line, next_grapheme(text, p.col)))
    } else if p.line + 1 < rope.line_count() {
        Some(Pos::new(p.line + 1, 0))
    } else {
        None
    }
}

/// The previous position, landing on the line break of the line before; `None` at the start.
#[must_use]
pub fn prev_pos(rope: &Rope, p: Pos) -> Option<Pos> {
    if p.col > 0 {
        Some(Pos::new(p.line, prev_grapheme(line(rope, p.line), p.col)))
    } else if p.line > 0 {
        Some(Pos::new(p.line - 1, line(rope, p.line - 1).len()))
    } else {
        None
    }
}

/// The character at `p`, or `'\n'` at a line's end.
#[must_use]
pub fn char_at(rope: &Rope, p: Pos) -> char {
    line(rope, p.line)
        .get(p.col..)
        .and_then(|rest| rest.chars().next())
        .unwrap_or('\n')
}

/// The start of the last grapheme of line `i` — Normal mode's rightmost cursor column.
#[must_use]
pub fn last_char_col(rope: &Rope, i: usize) -> usize {
    let text = line(rope, i);
    if text.is_empty() {
        0
    } else {
        prev_grapheme(text, text.len())
    }
}

/// `p` as Normal mode allows it: on a character, never past the last one.
#[must_use]
pub fn clamp_normal(rope: &Rope, p: Pos) -> Pos {
    let i = p.line.min(rope.line_count() - 1);
    let col = p.col.min(last_char_col(rope, i));
    Pos::new(i, floor_grapheme(line(rope, i), col))
}

/// `col` moved back to the start of the grapheme it lies in (a letter and its combining accent are one), so the
/// cursor never stands between them.
#[must_use]
pub fn floor_grapheme(text: &str, col: usize) -> usize {
    let col = crate::position::floor_char_boundary(text, col);
    if col >= text.len() {
        return col;
    }
    // The boundary after `col` and back from it: the start of the grapheme that holds `col`.
    prev_grapheme(text, next_grapheme(text, col))
}

/// The first non-blank column of line `i` (its length if it is all blank), on a grapheme's start.
#[must_use]
pub fn first_non_blank(rope: &Rope, i: usize) -> usize {
    let text = line(rope, i);
    text.find(|c| c != ' ' && c != '\t')
        .map_or(text.len(), |col| floor_grapheme(text, col))
}

/// Whether line `i` is empty — Vi's paragraph boundary (a line of spaces is not one).
#[must_use]
pub fn is_empty_line(rope: &Rope, i: usize) -> bool {
    line(rope, i).is_empty()
}
