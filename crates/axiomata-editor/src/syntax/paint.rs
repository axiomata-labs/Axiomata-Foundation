//! Turning highlight captures into coloured spans per line (Axiomata-OS `editor/syntax/paint.ts`): the pure half of
//! highlighting, tested without tree-sitter (`rust-core.md` Y6).
//!
//! Captures overlap: a string contains an escape, a call contains its name, and several query patterns may capture
//! the very same node. Painting settles it the way tree-sitter's own highlighter does: captures are painted outermost
//! first so an inner one overrides the part it covers, and of captures with the same extent the one from the earlier
//! pattern wins. Injected languages (a code fence's Rust inside Markdown) are painted after their host and override
//! it. Columns are bytes, as everywhere in the editor.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use super::tokens::SyntaxToken;
use crate::position::floor_char_boundary;

/// A bracket pair's colour by its nesting depth (D8, G7), cycling through three.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[allow(missing_docs, reason = "the first, second and third colour")]
pub enum BracketDepth {
    One,
    Two,
    Three,
}

impl BracketDepth {
    /// The colour of a pair `depth` bracketed nodes deep: one, two, three, one …
    #[must_use]
    pub const fn of(depth: usize) -> Self {
        match depth % 3 {
            0 => Self::One,
            1 => Self::Two,
            _ => Self::Three,
        }
    }
}

/// Colours a host paints over the grammar's own with [`overlay_spans`]: a note's wikilinks (a dangling one dimmed)
/// and tags, which no grammar has a word for (`docs/plans/tags-links.md`, TL2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum OverlayToken {
    /// A wikilink to a note that exists.
    NoteLink,
    /// A wikilink to no note.
    NoteLinkMissing,
    /// A `#tag`.
    NoteTag,
}

/// Anything a span is coloured with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PaintToken {
    /// A syntax colour from the grammar's queries.
    Syntax(SyntaxToken),
    /// A bracket pair's colour.
    Bracket(BracketDepth),
    /// A colour the host lays over the grammar's.
    Overlay(OverlayToken),
}

impl From<SyntaxToken> for PaintToken {
    fn from(token: SyntaxToken) -> Self {
        Self::Syntax(token)
    }
}

/// One capture to paint: a stretch of text, possibly over several lines, and its colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capture {
    /// First line.
    pub start_row: usize,
    /// Byte column on the first line.
    pub start_col: usize,
    /// Last line.
    pub end_row: usize,
    /// Byte column on the last line, exclusive.
    pub end_col: usize,
    /// Its colour.
    pub token: PaintToken,
    /// Pattern index in its query: lower wins among equal extents.
    pub priority: usize,
}

/// A coloured stretch of one line, `[from, to)` in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// First byte.
    pub from: usize,
    /// Byte after the last.
    pub to: usize,
    /// Its colour.
    pub token: PaintToken,
}

impl Span {
    /// The stretch `[from, to)` in `token`'s colour.
    #[must_use]
    pub fn new(from: usize, to: usize, token: impl Into<PaintToken>) -> Self {
        Self {
            from,
            to,
            token: token.into(),
        }
    }
}

/// Lines and their spans, in line order; a line without colour is left out.
pub type LineSpanList = Vec<(usize, Vec<Span>)>;

/// Earlier start first; of equal starts the longer (outer) one first; of equal extents the higher pattern index
/// first, so the lowest is painted last and wins.
fn paint_order(a: &Capture, b: &Capture) -> Ordering {
    a.start_row
        .cmp(&b.start_row)
        .then(a.start_col.cmp(&b.start_col))
        .then(b.end_row.cmp(&a.end_row))
        .then(b.end_col.cmp(&a.end_col))
        .then(b.priority.cmp(&a.priority))
}

/// Paints `layers` (host captures first, then each injection's) onto lines `first..=last`, each line
/// `line_len(line)` bytes long, and returns the spans of every line that has any.
pub fn paint_lines(
    layers: &[Vec<Capture>],
    first: usize,
    last: usize,
    line_len: impl Fn(usize) -> usize,
) -> LineSpanList {
    let mut canvases: BTreeMap<usize, Vec<Option<PaintToken>>> = BTreeMap::new();
    for layer in layers {
        let mut ordered = layer.clone();
        ordered.sort_by(paint_order);
        for cap in &ordered {
            let to = cap.end_row.min(last);
            for line in cap.start_row.max(first)..=to {
                let cells = canvases
                    .entry(line)
                    .or_insert_with(|| vec![None; line_len(line)]);
                let start = if line == cap.start_row {
                    cap.start_col
                } else {
                    0
                };
                let end = if line == cap.end_row {
                    cap.end_col.min(cells.len())
                } else {
                    cells.len()
                };
                if start < end {
                    cells[start..end].fill(Some(cap.token));
                }
            }
        }
    }
    canvases
        .into_iter()
        .filter_map(|(line, cells)| {
            let runs = encode_runs(&cells);
            (!runs.is_empty()).then_some((line, runs))
        })
        .collect()
}

/// Run-length-encodes one line's canvas into spans, dropping the uncoloured runs.
fn encode_runs(cells: &[Option<PaintToken>]) -> Vec<Span> {
    let mut runs = Vec::new();
    let mut col = 0;
    while col < cells.len() {
        let token = cells[col];
        let mut end = col + 1;
        while end < cells.len() && cells[end] == token {
            end += 1;
        }
        if let Some(token) = token {
            runs.push(Span {
                from: col,
                to: end,
                token,
            });
        }
        col = end;
    }
    runs
}

/// A piece of one visual row: its text and the colour it is drawn in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment<'a> {
    /// The text.
    pub text: &'a str,
    /// Its colour; `None` draws it plain.
    pub token: Option<PaintToken>,
}

/// Cuts the part `[start, end)` of `line` into coloured segments, given the line's spans (sorted, not overlapping).
/// Uncoloured gaps become segments without a colour, so the row's text is exactly the segments' texts joined. A
/// bound inside a character moves back to where it starts; one past the line's end stops there.
#[must_use]
pub fn row_segments<'a>(
    line: &'a str,
    spans: &[Span],
    start: usize,
    end: usize,
) -> Vec<Segment<'a>> {
    let cut = |col: usize| floor_char_boundary(line, col.min(line.len()));
    let (start, end) = (cut(start), cut(end));
    let mut out = Vec::new();
    let mut at = start;
    for span in spans {
        if span.to <= at || span.from >= end {
            continue;
        }
        let from = cut(span.from.max(at));
        let to = cut(span.to.min(end));
        if from > at {
            out.push(Segment {
                text: &line[at..from],
                token: None,
            });
        }
        if to > from {
            out.push(Segment {
                text: &line[from..to],
                token: Some(span.token),
            });
        }
        at = at.max(to);
    }
    if at < end {
        out.push(Segment {
            text: &line[at..end],
            token: None,
        });
    }
    if out.is_empty() {
        out.push(Segment {
            text: &line[start..end.max(start)],
            token: None,
        });
    }
    out
}

/// `extra` painted over `base` (both sorted and not overlapping): where an extra span lies, its colour wins; the
/// rest of `base` stays as it was, cut where needed.
#[must_use]
pub fn overlay_spans(base: &[Span], extra: &[Span]) -> Vec<Span> {
    if extra.is_empty() {
        return base.to_vec();
    }
    let mut out = Vec::new();
    let mut push = |s: Span| {
        if s.to > s.from {
            out.push(s);
        }
    };
    let mut e = 0;
    for span in base {
        let mut from = span.from;
        while e < extra.len() && extra[e].to <= from {
            push(extra[e]);
            e += 1;
        }
        while from < span.to {
            let Some(next) = extra.get(e).copied().filter(|next| next.from < span.to) else {
                push(Span { from, ..*span });
                break;
            };
            push(Span {
                from,
                to: span.to.min(next.from),
                token: span.token,
            });
            from = from.max(next.to);
            if next.to <= span.to {
                push(next);
                e += 1;
            } else {
                break;
            }
        }
    }
    for span in &extra[e..] {
        push(*span);
    }
    out.sort_by_key(|s| s.from);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use SyntaxToken as T;

    fn cap(
        sr: usize,
        sc: usize,
        er: usize,
        ec: usize,
        token: SyntaxToken,
        priority: usize,
    ) -> Capture {
        Capture {
            start_row: sr,
            start_col: sc,
            end_row: er,
            end_col: ec,
            token: token.into(),
            priority,
        }
    }

    fn lengths(widths: &[usize]) -> impl Fn(usize) -> usize + '_ {
        move |line| widths.get(line).copied().unwrap_or(0)
    }

    fn line_of(spans: &LineSpanList, line: usize) -> Option<&Vec<Span>> {
        spans.iter().find(|(l, _)| *l == line).map(|(_, s)| s)
    }

    #[test]
    fn an_inner_capture_overrides_the_outer_one_it_sits_in() {
        let spans = paint_lines(
            &[vec![
                cap(0, 0, 0, 6, T::String, 0),
                cap(0, 2, 0, 4, T::Constant, 0),
            ]],
            0,
            0,
            lengths(&[6]),
        );
        assert_eq!(
            line_of(&spans, 0).unwrap(),
            &vec![
                Span::new(0, 2, T::String),
                Span::new(2, 4, T::Constant),
                Span::new(4, 6, T::String)
            ]
        );
    }

    #[test]
    fn an_equal_extent_goes_to_the_earlier_pattern() {
        let spans = paint_lines(
            &[vec![
                cap(0, 0, 0, 3, T::Type, 5),
                cap(0, 0, 0, 3, T::Variable, 2),
            ]],
            0,
            0,
            lengths(&[3]),
        );
        assert_eq!(
            line_of(&spans, 0).unwrap(),
            &vec![Span::new(0, 3, T::Variable)]
        );
    }

    #[test]
    fn a_multi_line_capture_splits_over_its_lines_and_clips_to_the_range_asked_for() {
        let spans = paint_lines(
            &[vec![cap(0, 4, 3, 2, T::Comment, 0)]],
            1,
            2,
            lengths(&[6, 5, 0, 4]),
        );
        assert_eq!(spans, vec![(1, vec![Span::new(0, 5, T::Comment)])]);
    }

    #[test]
    fn an_injected_layer_paints_over_its_host() {
        let host = vec![cap(0, 0, 0, 10, T::Code, 0)];
        let injected = vec![cap(0, 3, 0, 5, T::Keyword, 0)];
        assert_eq!(
            line_of(&paint_lines(&[host, injected], 0, 0, lengths(&[10])), 0).unwrap(),
            &vec![
                Span::new(0, 3, T::Code),
                Span::new(3, 5, T::Keyword),
                Span::new(5, 10, T::Code)
            ]
        );
    }

    #[test]
    fn columns_past_the_line_end_are_ignored() {
        let spans = paint_lines(&[vec![cap(0, 2, 0, 99, T::String, 0)]], 0, 0, lengths(&[4]));
        assert_eq!(
            line_of(&spans, 0).unwrap(),
            &vec![Span::new(2, 4, T::String)]
        );
        // A start past the end paints nothing at all.
        assert_eq!(
            paint_lines(&[vec![cap(0, 9, 0, 12, T::String, 0)]], 0, 0, lengths(&[4])),
            Vec::new()
        );
    }

    fn segs<'a>(segments: &[Segment<'a>]) -> Vec<(&'a str, Option<PaintToken>)> {
        segments.iter().map(|s| (s.text, s.token)).collect()
    }

    const ROW: [Span; 2] = [
        Span {
            from: 0,
            to: 2,
            token: PaintToken::Syntax(T::Keyword),
        },
        Span {
            from: 3,
            to: 7,
            token: PaintToken::Syntax(T::Function),
        },
    ];

    #[test]
    fn segments_cover_the_whole_row_gaps_uncoloured() {
        assert_eq!(
            segs(&row_segments("fn main()", &ROW, 0, 9)),
            vec![
                ("fn", Some(T::Keyword.into())),
                (" ", None),
                ("main", Some(T::Function.into())),
                ("()", None)
            ]
        );
    }

    #[test]
    fn segments_cut_spans_at_a_wrapped_rows_edges() {
        assert_eq!(
            segs(&row_segments("fn main()", &ROW, 5, 9)),
            vec![("in", Some(T::Function.into())), ("()", None)]
        );
    }

    #[test]
    fn a_row_without_spans_is_one_plain_segment() {
        assert_eq!(segs(&row_segments("text", &[], 1, 3)), vec![("ex", None)]);
    }

    #[test]
    fn segments_never_cut_a_character_and_stop_at_the_line_end() {
        // "é" is two bytes; a span ending inside it ends before it, a row end past the line stops at its end.
        let spans = [Span::new(0, 2, T::String)];
        assert_eq!(
            segs(&row_segments("aé", &spans, 0, 99)),
            vec![("a", Some(T::String.into())), ("é", None)]
        );
        assert_eq!(segs(&row_segments("aé", &[], 2, 3)), vec![("é", None)]);
    }

    fn s(from: usize, to: usize, token: impl Into<PaintToken>) -> Span {
        Span::new(from, to, token)
    }

    const LINK: PaintToken = PaintToken::Overlay(OverlayToken::NoteLink);
    const TAG: PaintToken = PaintToken::Overlay(OverlayToken::NoteTag);

    #[test]
    fn overlay_paints_the_extra_spans_over_the_base_cutting_it_where_needed() {
        assert_eq!(
            overlay_spans(&[s(0, 10, T::Link)], &[s(3, 5, LINK)]),
            vec![s(0, 3, T::Link), s(3, 5, LINK), s(5, 10, T::Link)]
        );
    }

    #[test]
    fn overlay_covers_base_spans_across_their_edges_and_keeps_gaps() {
        assert_eq!(
            overlay_spans(
                &[s(0, 4, T::Heading), s(6, 10, T::Emphasis)],
                &[s(3, 8, TAG)]
            ),
            vec![s(0, 3, T::Heading), s(3, 8, TAG), s(8, 10, T::Emphasis)]
        );
        assert_eq!(
            overlay_spans(&[s(0, 2, T::Code), s(5, 7, T::Code)], &[s(3, 4, TAG)]),
            vec![s(0, 2, T::Code), s(3, 4, TAG), s(5, 7, T::Code)]
        );
    }

    #[test]
    fn overlay_works_without_a_base() {
        let missing = PaintToken::Overlay(OverlayToken::NoteLinkMissing);
        assert_eq!(
            overlay_spans(&[], &[s(1, 2, missing)]),
            vec![s(1, 2, missing)]
        );
        assert_eq!(
            overlay_spans(&[s(0, 1, T::Code)], &[]),
            vec![s(0, 1, T::Code)]
        );
    }

    #[test]
    fn bracket_depths_cycle_through_three() {
        assert_eq!(BracketDepth::of(0), BracketDepth::One);
        assert_eq!(BracketDepth::of(2), BracketDepth::Three);
        assert_eq!(BracketDepth::of(3), BracketDepth::One);
    }
}
