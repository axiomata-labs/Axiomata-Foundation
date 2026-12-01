//! Moving between matches (Axiomata-OS `editor/search/jump.ts` and `editor/vi/search.ts` `findMatch`/`matchesIn`):
//! from matches already found, by binary search over their starts, and — for Vi — straight from the text, line by
//! line, wrapping around the file's ends.

use std::ops::Range as ColRange;

use super::matches::{MatchSpan, SearchError, line_matches};
use super::pattern::Pattern;
use crate::position::{Pos, Range};
use crate::rope::Rope;

/// Most marks one line gets in [`matches_on_lines`] and [`matches_in`] (a one-letter pattern on a long line).
pub const MAX_PER_LINE: usize = 200;

/// A match reached, and whether getting there went past an end of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Jump {
    /// The match.
    pub range: Range,
    /// The way there went past the end (forward) or the start (backward) and came round.
    pub wrapped: bool,
}

/// The matches of the lines asked for: each line with marks, its `[start, end)` columns in bytes, in order.
pub type LineMarks = Vec<(usize, Vec<ColRange<usize>>)>;

/// Index of the first match starting after `offset`.
pub(crate) fn first_after(spans: &[MatchSpan], offset: usize) -> usize {
    spans.partition_point(|s| s.start <= offset)
}

/// Index of the first match starting at or after `offset`.
pub(crate) fn first_from(spans: &[MatchSpan], offset: usize) -> usize {
    spans.partition_point(|s| s.start < offset)
}

/// `span` as a range of positions in `rope`.
pub(crate) fn range_of(rope: &Rope, span: MatchSpan) -> Range {
    Range::new(rope.pos_at(span.start), rope.pos_at(span.end))
}

/// The `count`-th match after `from` (before it when `backward`), wrapping around the ends; a match *at* `from` does
/// not count, as with Vim's `n`. `None` when there is no match at all.
#[must_use]
pub fn jump_to(
    rope: &Rope,
    spans: &[MatchSpan],
    from: Pos,
    backward: bool,
    count: usize,
) -> Option<Jump> {
    if spans.is_empty() {
        return None;
    }
    let mut at = rope.offset_at(rope.clamp(from)).unwrap_or(0);
    let mut index = 0;
    let mut wrapped = false;
    for _ in 0..count.max(1) {
        let after = first_after(spans, at);
        if backward {
            // The last match starting before `at`.
            index = spans[..after]
                .iter()
                .rposition(|s| s.start < at)
                .unwrap_or_else(|| {
                    wrapped = true;
                    spans.len() - 1
                });
        } else if after < spans.len() {
            index = after;
        } else {
            index = 0;
            wrapped = true;
        }
        at = spans[index].start;
    }
    Some(Jump {
        range: range_of(rope, spans[index]),
        wrapped,
    })
}

/// The non-empty match `at` lies in (its start included, its end not), or `None`.
#[must_use]
pub fn match_around(rope: &Rope, spans: &[MatchSpan], at: Pos) -> Option<Range> {
    let offset = rope.offset_at(rope.clamp(at)).ok()?;
    let k = first_after(spans, offset).checked_sub(1)?;
    (spans[k].end > offset).then(|| range_of(rope, spans[k]))
}

/// The non-empty matches touching lines `first`–`last`, cut into one column span per line — a match across a line
/// break shows on every line it touches. At most `per_line` spans on one line.
#[must_use]
pub fn matches_on_lines(
    rope: &Rope,
    spans: &[MatchSpan],
    first: usize,
    last: usize,
    per_line: usize,
) -> LineMarks {
    let mut out: LineMarks = Vec::new();
    let bottom = last.min(rope.line_count() - 1);
    if first > bottom || per_line == 0 {
        return out;
    }
    let start_offset = rope.offset_at(Pos::new(first, 0)).unwrap_or(0);
    let end_offset = rope
        .offset_at(rope.clamp(Pos::new(bottom, usize::MAX)))
        .unwrap_or(0);
    // Matches are sorted by start; one starting before the window may still reach into it.
    let mut k = first_after(spans, start_offset).saturating_sub(1);
    while k > 0 && spans[k].end > start_offset {
        k -= 1;
    }
    for span in spans[k..].iter().take_while(|s| s.start <= end_offset) {
        if span.end <= span.start || span.end <= start_offset {
            continue;
        }
        let a = rope.pos_at(span.start.max(start_offset));
        let b = rope.pos_at(span.end.min(end_offset));
        for line in a.line..=b.line {
            let from = if line == a.line { a.col } else { 0 };
            let to = if line == b.line {
                b.col
            } else {
                rope.line(line).map_or(0, str::len)
            };
            if to <= from {
                continue;
            }
            // Matches never overlap and come sorted, so the lines they touch come in order.
            match out.last_mut() {
                Some((l, marks)) if *l == line => {
                    if marks.len() < per_line {
                        marks.push(from..to);
                    }
                }
                _ => out.push((line, std::iter::once(from..to).collect())),
            }
        }
    }
    out
}

/// Vi's `n`: the `count`-th match of `pattern` after `from` (before it when `backward`), line by line, wrapping around
/// the file's ends. A match *at* `from` does not count — `n` on a match goes to the next one. `None` when the pattern
/// is nowhere in the file.
///
/// # Errors
/// [`SearchError::TooExpensive`] when the engine gave up on a line.
pub fn find_match(
    rope: &Rope,
    pattern: &Pattern,
    from: Pos,
    backward: bool,
    count: usize,
) -> Result<Option<Jump>, SearchError> {
    let mut at = from;
    let mut wrapped = false;
    let mut found = None;
    for _ in 0..count.max(1) {
        let step = if backward {
            step_backward(rope, pattern, at)?
        } else {
            step_forward(rope, pattern, at)?
        };
        let Some(step) = step else {
            return Ok(None);
        };
        wrapped |= step.wrapped;
        at = step.range.start;
        found = Some(step.range);
    }
    Ok(found.map(|range| Jump { range, wrapped }))
}

fn step_forward(rope: &Rope, pattern: &Pattern, from: Pos) -> Result<Option<Jump>, SearchError> {
    let lines = rope.line_count();
    for i in 0..=lines {
        let line = (from.line + i) % lines;
        let wrapped = from.line + i >= lines;
        for span in line_matches(rope.line(line).unwrap_or(""), pattern, usize::MAX)? {
            let start = Pos::new(line, span.start);
            // The cursor's own line, first time round: only matches after the cursor.
            if i == 0 && start <= from {
                continue;
            }
            // Back on the cursor's line after wrapping: only matches up to the cursor.
            if i == lines && start > from {
                break;
            }
            return Ok(Some(Jump {
                range: Range::new(start, Pos::new(line, span.end)),
                wrapped,
            }));
        }
    }
    Ok(None)
}

fn step_backward(rope: &Rope, pattern: &Pattern, from: Pos) -> Result<Option<Jump>, SearchError> {
    let lines = rope.line_count();
    for i in 0..=lines {
        let line = (from.line + lines * 2 - i) % lines;
        let wrapped = i > from.line;
        let found = line_matches(rope.line(line).unwrap_or(""), pattern, usize::MAX)?;
        for span in found.iter().rev() {
            let start = Pos::new(line, span.start);
            if i == 0 && start >= from {
                continue;
            }
            if i == lines && start < from {
                break;
            }
            return Ok(Some(Jump {
                range: Range::new(start, Pos::new(line, span.end)),
                wrapped,
            }));
        }
    }
    Ok(None)
}

/// Vi's hlsearch: the non-empty matches on lines `first`–`last`, at most `per_line` looked at on each.
///
/// # Errors
/// [`SearchError::TooExpensive`] when the engine gave up on a line.
pub fn matches_in(
    rope: &Rope,
    pattern: &Pattern,
    first: usize,
    last: usize,
    per_line: usize,
) -> Result<LineMarks, SearchError> {
    let mut out = Vec::new();
    for (i, line) in rope.lines(first, last).into_iter().enumerate() {
        let marks: Vec<_> = line_matches(line, pattern, per_line)?
            .into_iter()
            .filter(|s| !s.is_empty())
            .map(|s| s.start..s.end)
            .collect();
        if !marks.is_empty() {
            out.push((first + i, marks));
        }
    }
    Ok(out)
}
