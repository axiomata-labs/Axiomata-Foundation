//! Where a document can fold (Axiomata-OS `editor/fold/ranges.ts`, ED5, T7): a range is a header line that stays
//! visible and the lines under it that a fold hides.
//!
//! * **Indentation**, always — every non-blank line followed by more deeply indented ones. It fills the gaps a
//!   grammar leaves (Python's `if`, a method chain) and is all there is in a diff.
//! * **Block ranges from outside** — the syntax step hands over what its tree folds (functions, classes, bracketed
//!   blocks, comments; `rust-core.md` L8). They win over the indentation on the lines they start at, so badly
//!   indented code still folds right. This module knows no tree.
//! * **Markdown headings** in a Markdown file ([`crate::is_markdown`]): a heading folds everything up to the next
//!   heading of the same or a higher level. A Markdown file takes no block ranges, as in the TypeScript editor.
//!
//! All ranges are worked out at once and kept until the text or the block ranges change — one pass over the lines.
//! A very long text ([`LOCAL_LINES`] lines and more) is not passed over for the gutter: the range at a line on
//! screen is found by looking down from it ([`FoldRanges::near`]).

use std::collections::BTreeMap;

use super::FoldRange;
use crate::document::Document;
use crate::rope::Rope;
use crate::text::{display_column, leading_whitespace};

/// From this many lines on, the gutter asks line by line ([`FoldRanges::near`]) rather than for every range.
pub const LOCAL_LINES: usize = 50_000;
/// How far [`FoldRanges::near`] looks down for the end of a block before it gives up on it.
pub const NEAR_SCAN_LINES: usize = 5_000;

/// How deep a line is indented, in cells; `None` for a blank line.
fn depth(line: &str, tab_size: usize) -> Option<usize> {
    let lead = leading_whitespace(line);
    (lead.len() < line.len()).then(|| display_column(line, lead.len(), tab_size))
}

/// Every range that starts at a non-blank line followed by more deeply indented ones, up to the last of them (blank
/// lines inside belong to it, trailing ones do not): start line → last hidden line. One pass with a stack of the
/// headers still open.
#[must_use]
pub fn indent_ranges(rope: &Rope, tab_size: usize) -> BTreeMap<usize, usize> {
    let mut out = BTreeMap::new();
    let mut open: Vec<(usize, usize)> = Vec::new();
    let mut last_text = None;
    let close = |out: &mut BTreeMap<usize, usize>, header: usize, last_text: Option<usize>| {
        if let Some(last) = last_text.filter(|last| *last > header) {
            out.insert(header, last);
        }
    };
    for (line, text) in rope.lines(0, rope.line_count() - 1).into_iter().enumerate() {
        let Some(indent) = depth(text, tab_size) else {
            continue;
        };
        while let Some(&(header, header_indent)) = open.last() {
            if header_indent < indent {
                break;
            }
            open.pop();
            close(&mut out, header, last_text);
        }
        open.push((line, indent));
        last_text = Some(line);
    }
    for (header, _) in open {
        close(&mut out, header, last_text);
    }
    out
}

/// The indentation ranges that hold `line` (as header or hidden line), innermost first, found from the line alone —
/// looking up at most `limit` lines for headers and down at most `limit` for their ends: what a view of a very long
/// text asks instead of working out every range (sticky headers, the active guide).
#[must_use]
pub fn indent_ranges_around(
    rope: &Rope,
    line: usize,
    tab_size: usize,
    limit: usize,
) -> Vec<FoldRange> {
    let mut out: Vec<FoldRange> = indent_range_at(rope, line, tab_size, limit)
        .into_iter()
        .collect();
    // Any less indented line above may head a block that holds this one; a blank line takes any.
    let mut below = rope
        .line(line)
        .ok()
        .and_then(|text| depth(text, tab_size))
        .unwrap_or(usize::MAX);
    for i in (line.saturating_sub(limit)..line).rev() {
        if below == 0 {
            break;
        }
        let Some(d) = rope.line(i).ok().and_then(|text| depth(text, tab_size)) else {
            continue;
        };
        if d >= below {
            continue;
        }
        below = d;
        if let Some(range) = indent_range_at(rope, i, tab_size, limit)
            && range.end >= line
        {
            out.push(range);
        }
    }
    out
}

/// The indentation range starting at `line` alone, looking down at most `limit` lines for its end — `None` if it has
/// none, or goes on further.
#[must_use]
pub fn indent_range_at(
    rope: &Rope,
    line: usize,
    tab_size: usize,
    limit: usize,
) -> Option<FoldRange> {
    let header = depth(rope.line(line).ok()?, tab_size)?;
    let mut last_text = line;
    for i in line + 1..rope.line_count() {
        if i - line > limit {
            return None;
        }
        let Some(d) = rope.line(i).ok().and_then(|text| depth(text, tab_size)) else {
            continue;
        };
        if d <= header {
            break;
        }
        last_text = i;
    }
    (last_text > line).then_some(FoldRange::new(line, last_text))
}

/// The fence a line opens or closes (```` ``` ```` or `~~~` after at most three blanks), if any.
fn fence(line: &str) -> Option<&'static str> {
    let mut rest = line;
    for _ in 0..3 {
        match rest.chars().next() {
            Some(c) if c.is_whitespace() => rest = &rest[c.len_utf8()..],
            _ => break,
        }
    }
    ["```", "~~~"].into_iter().find(|f| rest.starts_with(f))
}

/// The level of an ATX heading (`#` to `######`, then a blank or the line's end), if the line is one.
fn heading_level(line: &str) -> Option<usize> {
    let level = line.bytes().take_while(|b| *b == b'#').count();
    let after = line[level..].chars().next();
    ((1..=6).contains(&level) && after.is_none_or(char::is_whitespace)).then_some(level)
}

/// Markdown headings (outside code fences), each up to the next heading at its level or above, without the blank
/// lines before it: start line → last hidden line.
#[must_use]
pub fn heading_ranges(rope: &Rope) -> BTreeMap<usize, usize> {
    let mut out = BTreeMap::new();
    let mut open: Vec<(usize, usize)> = Vec::new();
    let mut last_text = None;
    let mut in_fence: Option<&str> = None;
    let close = |out: &mut BTreeMap<usize, usize>, header: usize, last_text: Option<usize>| {
        if let Some(last) = last_text.filter(|last| *last > header) {
            out.insert(header, last);
        }
    };
    for (line, text) in rope.lines(0, rope.line_count() - 1).into_iter().enumerate() {
        let f = fence(text);
        if let Some(f) = f {
            in_fence = match in_fence {
                None => Some(f),
                Some(open_fence) if open_fence == f => None,
                still => still,
            };
        }
        let level = (in_fence.is_none() && f.is_none())
            .then(|| heading_level(text))
            .flatten();
        if let Some(level) = level {
            while let Some(&(header, header_level)) = open.last() {
                if header_level < level {
                    break;
                }
                open.pop();
                close(&mut out, header, last_text);
            }
            open.push((line, level));
        }
        if !text.trim().is_empty() {
            last_text = Some(line);
        }
    }
    for (header, _) in open {
        close(&mut out, header, last_text);
    }
    out
}

/// What [`FoldRanges`] last worked out, and for which text and block ranges.
#[derive(Debug, Clone)]
struct Cached {
    revision: u64,
    blocks: u64,
    starts: BTreeMap<usize, usize>,
}

/// Every range one document can fold, kept until its text or the block ranges change.
#[derive(Debug, Clone)]
pub struct FoldRanges {
    tab_size: usize,
    markdown: bool,
    blocks: BTreeMap<usize, usize>,
    /// Grows with every [`FoldRanges::set_block_ranges`].
    blocks_version: u64,
    cached: Option<Cached>,
}

impl FoldRanges {
    /// The ranges of a document with tabs of `tab_size`; `markdown` folds its headings ([`crate::is_markdown`]).
    #[must_use]
    pub fn new(tab_size: usize, markdown: bool) -> Self {
        Self {
            tab_size,
            markdown,
            blocks: BTreeMap::new(),
            blocks_version: 0,
            cached: None,
        }
    }

    /// The ranges a syntax tree folds, replacing the ones given before (none: back to the indentation alone). Given
    /// again after every parse: ranges of an older tree stay until then. Of several ranges on one start line the
    /// outermost (the longest) is kept — the function, not its body block that opens on the same line.
    pub fn set_block_ranges(&mut self, ranges: impl IntoIterator<Item = FoldRange>) {
        self.blocks.clear();
        for r in ranges.into_iter().filter(|r| r.end > r.start) {
            let end = self.blocks.entry(r.start).or_insert(r.end);
            *end = (*end).max(r.end);
        }
        self.blocks_version += 1;
    }

    /// Start line → last hidden line, for every range of `doc`.
    pub fn starts(&mut self, doc: &Document) -> &BTreeMap<usize, usize> {
        let cached = match self.cached.take() {
            Some(c) if c.revision == doc.revision() && c.blocks == self.blocks_version => c,
            _ => self.worked_out(doc),
        };
        &self.cached.insert(cached).starts
    }

    /// Every range of `doc` as it is now.
    fn worked_out(&self, doc: &Document) -> Cached {
        let rope = doc.rope();
        let mut starts = indent_ranges(rope, self.tab_size);
        if self.markdown {
            starts.extend(heading_ranges(rope));
        } else {
            // Block ranges of an older tree may name lines the text no longer has.
            starts.extend(
                self.blocks
                    .iter()
                    .filter(|(_, end)| **end < rope.line_count())
                    .map(|(s, e)| (*s, *e)),
            );
        }
        Cached {
            revision: doc.revision(),
            blocks: self.blocks_version,
            starts,
        }
    }

    /// Whether the gutter should ask [`FoldRanges::near`] line by line instead of for every range.
    #[must_use]
    pub fn is_local(doc: &Document) -> bool {
        doc.rope().line_count() >= LOCAL_LINES
    }

    /// The range at `line` for the gutter of a very long text: indentation only, looked for from the line.
    #[must_use]
    pub fn near(&self, doc: &Document, line: usize) -> Option<FoldRange> {
        indent_range_at(doc.rope(), line, self.tab_size, NEAR_SCAN_LINES)
    }

    /// The range that starts at `line`, if any.
    pub fn at(&mut self, doc: &Document, line: usize) -> Option<FoldRange> {
        self.starts(doc)
            .get(&line)
            .map(|end| FoldRange::new(line, *end))
    }

    /// Every range, in order of their start.
    pub fn all(&mut self, doc: &Document) -> Vec<FoldRange> {
        self.starts(doc)
            .iter()
            .map(|(s, e)| FoldRange::new(*s, *e))
            .collect()
    }

    /// The ranges that hold `line` (as header or hidden line), innermost first.
    pub fn around(&mut self, doc: &Document, line: usize) -> Vec<FoldRange> {
        let mut out: Vec<FoldRange> = self
            .starts(doc)
            .range(..=line)
            .filter(|(_, end)| line <= **end)
            .map(|(s, e)| FoldRange::new(*s, *e))
            .collect();
        out.sort_by(|a, b| b.start.cmp(&a.start).then(a.end.cmp(&b.end)));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Change, EditKind, Millis};
    use crate::position::{Pos, Range};
    use crate::testing::FOUR;

    fn rope(lines: &[&str]) -> Rope {
        Rope::new(&lines.join("\n"))
    }

    fn list(ranges: &BTreeMap<usize, usize>) -> Vec<String> {
        ranges.iter().map(|(s, e)| format!("{s}-{e}")).collect()
    }

    fn doc(lines: &[&str]) -> Document {
        Document::new(&lines.join("\n"), FOUR)
    }

    #[test]
    fn folds_every_line_followed_by_deeper_ones_up_to_the_last_of_them() {
        let r = rope(&["a:", "  b", "  c:", "    d", "e"]);
        assert_eq!(list(&indent_ranges(&r, 4)), ["0-3", "2-3"]);
    }

    #[test]
    fn keeps_blank_lines_inside_a_block_but_not_after_it() {
        let r = rope(&["a", "  b", "", "  c", "", "d"]);
        assert_eq!(list(&indent_ranges(&r, 4)), ["0-3"]);
    }

    #[test]
    fn closes_blocks_still_open_at_the_end_of_the_text() {
        let r = rope(&["a", "  b", "    c"]);
        assert_eq!(list(&indent_ranges(&r, 4)), ["0-2", "1-2"]);
    }

    #[test]
    fn measures_a_tab_at_the_tab_size() {
        let r = rope(&["a", "\tb", "    c", "d"]);
        // A tab and four spaces are the same depth at tab size 4, two different ones at 2.
        assert_eq!(list(&indent_ranges(&r, 4)), ["0-2"]);
        assert_eq!(list(&indent_ranges(&r, 2)), ["0-2", "1-2"]);
    }

    #[test]
    fn finds_the_range_at_a_line_alone_and_gives_up_on_a_long_block() {
        let r = rope(&["a", "  b", "", "  c", "d", "e"]);
        assert_eq!(indent_range_at(&r, 0, 4, 100), Some(FoldRange::new(0, 3)));
        assert_eq!(indent_range_at(&r, 4, 4, 100), None);
        assert_eq!(indent_range_at(&r, 2, 4, 100), None);
        assert_eq!(indent_range_at(&r, 0, 4, 2), None);
        assert_eq!(indent_range_at(&r, 99, 4, 100), None);
    }

    #[test]
    fn folds_a_heading_up_to_the_next_one_at_its_level_or_above() {
        let r = rope(&["# A", "text", "## B", "more", "# C", "end"]);
        assert_eq!(list(&heading_ranges(&r)), ["0-3", "2-3", "4-5"]);
    }

    #[test]
    fn ignores_lines_in_code_fences_and_leaves_out_trailing_blank_lines() {
        let r = rope(&["# A", "```", "# not a heading", "```", "", "# B"]);
        assert_eq!(list(&heading_ranges(&r)), ["0-3"]);
        // `~~~` does not close a ``` fence, and `#7` or `####### x` is no heading.
        let r = rope(&["# A", "```", "~~~", "# no", "```", "#7", "####### x", "x"]);
        assert_eq!(list(&heading_ranges(&r)), ["0-7"]);
    }

    #[test]
    fn lists_the_ranges_around_a_line_innermost_first_and_caches_until_the_text_changes() {
        let mut d = doc(&["a", "  b", "    c", "d"]);
        let mut ranges = FoldRanges::new(4, false);
        assert_eq!(
            ranges.around(&d, 2),
            [FoldRange::new(1, 2), FoldRange::new(0, 2)]
        );
        let revision = ranges.cached.as_ref().map(|c| c.revision);
        let _ = ranges.starts(&d);
        assert_eq!(ranges.cached.as_ref().map(|c| c.revision), revision);
        let at = Range::at(Pos::new(3, 0));
        d.edit(
            &[Change {
                range: at,
                text: "  ".into(),
            }],
            d.selection(),
            EditKind::Other,
            Millis(0),
        )
        .unwrap();
        assert_eq!(ranges.at(&d, 0), Some(FoldRange::new(0, 3)));
    }

    #[test]
    fn asks_line_by_line_only_for_a_very_long_text() {
        let lines: Vec<&str> = (0..LOCAL_LINES)
            .map(|i| if i % 2 == 1 { "  x" } else { "y" })
            .collect();
        let d = doc(&lines);
        let ranges = FoldRanges::new(4, false);
        assert!(FoldRanges::is_local(&d));
        assert_eq!(ranges.near(&d, 0), Some(FoldRange::new(0, 1)));
        assert!(!FoldRanges::is_local(&doc(&["a"])));
    }

    #[test]
    fn folds_markdown_by_its_headings() {
        let d = doc(&["# A", "- item", "  - sub", "# B"]);
        let mut ranges = FoldRanges::new(4, true);
        assert_eq!(ranges.at(&d, 0), Some(FoldRange::new(0, 2)));
        assert_eq!(ranges.at(&d, 1), Some(FoldRange::new(1, 2)));
    }

    #[test]
    fn prefers_block_ranges_on_their_lines_and_keeps_indentation_elsewhere() {
        // As a Python tree would give them: `def` to its last line; the `if` is the indentation's.
        let d = doc(&["def f():", "    if x:", "        y", "    z"]);
        let mut ranges = FoldRanges::new(4, false);
        ranges.set_block_ranges([FoldRange::new(0, 3)]);
        assert_eq!(ranges.all(&d), [FoldRange::new(0, 3), FoldRange::new(1, 2)]);
        // A block range wins over the indentation on its line, and one past the text is dropped.
        let d = doc(&["fn f() {", "x", "}", "y"]);
        ranges.set_block_ranges([FoldRange::new(0, 1), FoldRange::new(2, 9)]);
        assert_eq!(ranges.all(&d), [FoldRange::new(0, 1)]);
        // Of two on one line the outermost stays, in whichever order the tree gave them.
        ranges.set_block_ranges([FoldRange::new(0, 2), FoldRange::new(0, 1)]);
        assert_eq!(ranges.at(&d, 0), Some(FoldRange::new(0, 2)));
        ranges.set_block_ranges([FoldRange::new(0, 1), FoldRange::new(0, 2)]);
        assert_eq!(ranges.at(&d, 0), Some(FoldRange::new(0, 2)));
        // A Markdown file takes none.
        let mut md = FoldRanges::new(4, true);
        md.set_block_ranges([FoldRange::new(0, 1)]);
        assert_eq!(md.all(&d), []);
    }

    mod around {
        use proptest::prelude::*;

        use super::*;

        proptest! {
            /// What a long text asks line by line agrees with what working out every range gives.
            #[test]
            fn the_ranges_around_a_line_found_from_it_are_the_ones_holding_it(
                lines in proptest::collection::vec(("( {0,3}| {4}| {8}|\t)", "[a-z]{0,3}"), 1..30),
                at in 0usize..30,
            ) {
                let text: Vec<String> = lines.iter().map(|(lead, word)| format!("{lead}{word}")).collect();
                let rope = Rope::new(&text.join("\n"));
                let line = at.min(text.len() - 1);
                let mut holding: Vec<FoldRange> = indent_ranges(&rope, 4)
                    .into_iter()
                    .filter(|(s, e)| *s <= line && line <= *e)
                    .map(|(s, e)| FoldRange::new(s, e))
                    .collect();
                holding.sort_by_key(|r| std::cmp::Reverse(r.start));
                prop_assert_eq!(indent_ranges_around(&rope, line, 4, 100), holding);
            }
        }
    }
}
