//! Vi's text objects (Axiomata-OS `editor/vi/textobjects.ts`): `iw aw iW aW is as ip ap`, the quotes `i" a" i' a'`,
//! `` i` a` ``, the brackets `i( a( ib ab i[ a[ i{ a{ iB aB i< a<` and the tags `it at`. The tree-sitter
//! objects (`if af ic ac ia aa`) are the syntax module's ([`crate::syntax::syntax_object`]); the machine asks it
//! for those.
//!
//! Each returns the stretch it covers — `start` inclusive, `end` exclusive — or `None` if the cursor is not inside
//! one.

use std::sync::LazyLock;

use regex::Regex;

use crate::position::Pos;
use crate::rope::Rope;
use crate::text::{next_grapheme, prev_grapheme};

use super::motions::matching_bracket;
use super::scan::{CharClass, char_at, class_at, is_empty_line, line, next_pos, prev_pos};

/// The stretch a text object covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ObjectRange {
    /// Where it starts.
    pub start: Pos,
    /// Where it ends, exclusive.
    pub end: Pos,
    /// Whole lines.
    pub linewise: bool,
}

fn chars(start: Pos, end: Pos) -> ObjectRange {
    ObjectRange {
        start,
        end,
        linewise: false,
    }
}

/// The pair of brackets an object name stands for.
fn brackets(name: char) -> Option<(char, char)> {
    Some(match name {
        '(' | ')' | 'b' => ('(', ')'),
        '[' | ']' => ('[', ']'),
        '{' | '}' | 'B' => ('{', '}'),
        '<' | '>' => ('<', '>'),
        _ => return None,
    })
}

fn is_quote(name: char) -> bool {
    matches!(name, '"' | '\'' | '`')
}

/// The object `name` (`w`, `"`, `(` …) around `at`, `inner` or around (`a`), `count` times.
#[must_use]
pub fn text_object(
    rope: &Rope,
    at: Pos,
    name: char,
    inner: bool,
    count: usize,
) -> Option<ObjectRange> {
    let count = count.max(1);
    match name {
        'w' | 'W' => Some(word_object(rope, at, inner, count, name == 'W')),
        'p' => Some(paragraph_object(rope, at, inner, count)),
        's' => sentence_object(rope, at, inner),
        't' => tag_object(rope, at, inner, count),
        _ if is_quote(name) => quote_object(rope, at, name, inner),
        _ => bracket_object(rope, at, brackets(name)?, inner, count),
    }
}

/// Whether `name` is a text object this module knows (the tree-sitter ones are not).
#[must_use]
pub fn is_classic_object(name: char) -> bool {
    "wWpst".contains(name) || is_quote(name) || brackets(name).is_some()
}

/// The run of one character class around `col` in line `l` (word, punctuation or blanks).
fn run_at(rope: &Rope, l: usize, col: usize, big: bool) -> (usize, usize) {
    let text = line(rope, l);
    let cls = class_at(rope, Pos::new(l, col), big);
    let mut start = col;
    while start > 0 {
        let prev = prev_grapheme(text, start);
        if class_at(rope, Pos::new(l, prev), big) != cls {
            break;
        }
        start = prev;
    }
    let mut end = col;
    while end < text.len() && class_at(rope, Pos::new(l, end), big) == cls {
        end = next_grapheme(text, end);
    }
    (start, end)
}

/// `iw`: the word (or run of blanks, or of punctuation) under the cursor, and each further count the next run. `aw`:
/// a word with the blanks after it — or, when none follow, the blanks before.
fn word_object(rope: &Rope, at: Pos, inner: bool, count: usize, big: bool) -> ObjectRange {
    let text = line(rope, at.line);
    if text.is_empty() {
        return chars(at, at);
    }
    let col =
        crate::position::floor_char_boundary(text, at.col.min(prev_grapheme(text, text.len())));
    let l = at.line;
    let on_blank = class_at(rope, Pos::new(l, col), big) == CharClass::Blank;
    let (start, mut end) = run_at(rope, l, col, big);
    for _ in 1..count {
        if end >= text.len() {
            break;
        }
        end = run_at(rope, l, end, big).1;
    }
    if inner {
        return chars(Pos::new(l, start), Pos::new(l, end));
    }
    if on_blank {
        // Blanks first, then the word after them.
        if end < text.len() {
            end = run_at(rope, l, end, big).1;
        }
        return chars(Pos::new(l, start), Pos::new(l, end));
    }
    if end < text.len() && class_at(rope, Pos::new(l, end), big) == CharClass::Blank {
        return chars(Pos::new(l, start), Pos::new(l, run_at(rope, l, end, big).1));
    }
    let mut s = start;
    while s > 0 {
        let prev = prev_grapheme(text, s);
        if class_at(rope, Pos::new(l, prev), big) != CharClass::Blank {
            break;
        }
        s = prev;
    }
    chars(Pos::new(l, s), Pos::new(l, end))
}

/// `ip`: the lines of this paragraph (or of this run of empty lines); `ap` adds the empty lines after.
fn paragraph_object(rope: &Rope, at: Pos, inner: bool, count: usize) -> ObjectRange {
    let lines = rope.line_count();
    let empty = is_empty_line(rope, at.line);
    let mut first = at.line;
    while first > 0 && is_empty_line(rope, first - 1) == empty {
        first -= 1;
    }
    let mut last = at.line;
    let blocks = if inner { count } else { count * 2 };
    let mut kind = empty;
    for i in 0..blocks {
        while last + 1 < lines && is_empty_line(rope, last + 1) == kind {
            last += 1;
        }
        if i + 1 < blocks {
            if last + 1 >= lines {
                break;
            }
            last += 1;
            kind = !kind;
        }
    }
    if !inner && !empty && (last + 1 >= lines || !is_empty_line(rope, last)) {
        // No empty lines after the paragraph: take those before it instead.
        while first > 0 && is_empty_line(rope, first - 1) {
            first -= 1;
        }
    }
    line_range(rope, first, last)
}

/// Lines `first..=last` as a linewise range.
#[must_use]
pub fn line_range(rope: &Rope, first: usize, last: usize) -> ObjectRange {
    ObjectRange {
        start: Pos::new(first, 0),
        end: Pos::new(last, line(rope, last).len()),
        linewise: true,
    }
}

/// Where a sentence ends inside a line: `. ! ?`, closing quotes or brackets, then a blank or the line's end.
static SENTENCE_END: LazyLock<Regex> = LazyLock::new(|| {
    // A fixed pattern, checked by the tests: it always compiles.
    Regex::new(r#"[.!?]+['")\]]*(?:\s|$)"#)
        .unwrap_or_else(|e| unreachable!("the sentence pattern compiles: {e}"))
});

/// `is`/`as`: the sentence around the cursor — to the next `. ! ?` and blank, within the line.
fn sentence_object(rope: &Rope, at: Pos, inner: bool) -> Option<ObjectRange> {
    let text = line(rope, at.line);
    if text.is_empty() {
        return None;
    }
    // Sentences inside one line are what matters in notes and comments.
    let mut start = 0;
    let mut end = text.len();
    for m in SENTENCE_END.find_iter(text) {
        // The blank the pattern looked at is not part of the sentence's end.
        let e = m.end()
            - m.as_str()
                .chars()
                .next_back()
                .filter(|c| c.is_whitespace())
                .map_or(0, char::len_utf8);
        if e <= at.col {
            start = e;
        } else {
            end = e;
            break;
        }
    }
    let blank_len = |i: usize| {
        text[i..]
            .chars()
            .next()
            .filter(|c| c.is_whitespace())
            .map(char::len_utf8)
    };
    while let Some(n) = (start < text.len()).then(|| blank_len(start)).flatten() {
        start += n;
    }
    if !inner {
        while let Some(n) = (end < text.len()).then(|| blank_len(end)).flatten() {
            end += n;
        }
    }
    Some(chars(Pos::new(at.line, start), Pos::new(at.line, end)))
}

/// `i"`/`a"`: the quoted text on the cursor's line. On a quote, the pair it belongs to (counting from the line's
/// start); inside a pair, that pair; before the first quote, the first pair after the cursor. `a"` takes the blanks
/// after the closing quote too (or, if none, those before the opening one).
fn quote_object(rope: &Rope, at: Pos, quote: char, inner: bool) -> Option<ObjectRange> {
    let text = line(rope, at.line);
    let bytes = text.as_bytes();
    let quotes: Vec<usize> = text
        .match_indices(quote)
        .map(|(i, _)| i)
        .filter(|&i| i == 0 || bytes[i - 1] != b'\\')
        .collect();
    let (open, close) = quotes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| (pair[0], pair[1]))
        .find(|&(open, close)| open > at.col || at.col <= close)?;
    if inner {
        return Some(chars(Pos::new(at.line, open + 1), Pos::new(at.line, close)));
    }
    let blank = |i: usize| matches!(bytes.get(i), Some(b' ' | b'\t'));
    let mut start = open;
    let mut end = close + 1;
    if blank(end) {
        while blank(end) {
            end += 1;
        }
    } else {
        while start > 0 && blank(start - 1) {
            start -= 1;
        }
    }
    Some(chars(Pos::new(at.line, start), Pos::new(at.line, end)))
}

/// The `count`-th enclosing `open` bracket before (or at) `at`, skipping nested pairs.
fn enclosing_open(
    rope: &Rope,
    at: Pos,
    (open, close): (char, char),
    mut count: usize,
) -> Option<Pos> {
    let mut q = Some(at);
    // On a closing bracket, its own pair is meant.
    if char_at(rope, at) == close {
        q = prev_pos(rope, at);
    } else if char_at(rope, at) == open {
        if count == 1 {
            return Some(at);
        }
        q = prev_pos(rope, at);
        count -= 1;
    }
    let mut depth = 0usize;
    while let Some(p) = q {
        let ch = char_at(rope, p);
        if ch == close {
            depth += 1;
        } else if ch == open {
            if depth == 0 {
                count -= 1;
                if count == 0 {
                    return Some(p);
                }
            }
            depth = depth.saturating_sub(1);
        }
        q = prev_pos(rope, p);
    }
    None
}

/// `i(`/`a(` and friends, across lines. When the inside starts right after the opening bracket at a line's end and the
/// closing bracket stands alone on its line, `i{` takes the lines in between, whole — as `di{` does in Vim.
fn bracket_object(
    rope: &Rope,
    at: Pos,
    pair: (char, char),
    inner: bool,
    count: usize,
) -> Option<ObjectRange> {
    let open_at = enclosing_open(rope, at, pair, count)?;
    let close_at = matching_bracket(rope, open_at)?;
    if close_at < at {
        return None;
    }
    let after_open = next_pos(rope, open_at)?;
    if !inner {
        return Some(chars(open_at, next_pos(rope, close_at).unwrap_or(close_at)));
    }
    let starts_line =
        after_open.col >= line(rope, open_at.line).len() && open_at.line < close_at.line;
    let close_lead = &line(rope, close_at.line)[..close_at.col];
    let ends_line =
        close_lead.chars().all(|c| c == ' ' || c == '\t') && close_at.line > open_at.line;
    if starts_line && ends_line {
        if close_at.line - open_at.line < 2 {
            return Some(chars(after_open, after_open));
        }
        return Some(line_range(rope, open_at.line + 1, close_at.line - 1));
    }
    let start = if starts_line {
        Pos::new(open_at.line + 1, 0)
    } else {
        after_open
    };
    Some(chars(start, close_at))
}

/// An XML/HTML tag: closing `/`, its name, self-closing `/`.
static TAG: LazyLock<Regex> = LazyLock::new(|| {
    // A fixed pattern, checked by the tests: it always compiles.
    Regex::new(r"<(/?)([A-Za-z][\w:.-]*)[^<>]*?(/?)>")
        .unwrap_or_else(|e| unreachable!("the tag pattern compiles: {e}"))
});

/// `it`/`at`: the `count`-th XML/HTML element around the cursor.
fn tag_object(rope: &Rope, at: Pos, inner: bool, count: usize) -> Option<ObjectRange> {
    let text = rope.text();
    let cursor_at = rope.offset_at(rope.clamp(at)).ok()?;
    let mut stack: Vec<(&str, usize, usize)> = Vec::new();
    // (open start, open end, close start, close end)
    let mut pairs: Vec<(usize, usize, usize, usize)> = Vec::new();
    for caps in TAG.captures_iter(text) {
        let whole = caps.get(0)?;
        if caps.get(3).is_some_and(|m| m.as_str() == "/") {
            continue;
        }
        let name = caps.get(2)?.as_str();
        if caps.get(1).is_some_and(|m| m.as_str() == "/") {
            let Some(i) = stack.iter().rposition(|(n, _, _)| *n == name) else {
                continue;
            };
            let (_, start, end) = stack[i];
            stack.truncate(i);
            pairs.push((start, end, whole.start(), whole.end()));
        } else {
            stack.push((name, whole.start(), whole.end()));
        }
    }
    let mut around: Vec<_> = pairs
        .into_iter()
        .filter(|&(open_start, _, _, close_end)| open_start <= cursor_at && cursor_at < close_end)
        .collect();
    around.sort_by_key(|&(open_start, ..)| std::cmp::Reverse(open_start));
    let (open_start, open_end, close_start, close_end) = *around.get(count - 1)?;
    let (s, e) = if inner {
        (open_end, close_start)
    } else {
        (open_start, close_end)
    };
    Some(chars(rope.pos_at(s), rope.pos_at(e)))
}
