//! Syntax colours for a diff pane (Axiomata-OS `editor/diff/highlight.ts`, git-layer H2; `rust-core.md` D1, Y9):
//! each row takes its colours from the highlighter of the side it shows, which has parsed that side's whole text — a
//! parser reading removed and added lines mixed together would colour them wrongly.

use super::pane::{DiffPane, LineSource, Side};
use crate::syntax::paint::LineSpanList;
use crate::syntax::{Highlighter, SpanOptions};

/// The highlighters of a diff's two sides; a side without one (plain text, or no text) stays uncoloured.
#[derive(Debug, Default)]
pub struct DiffSides<'a> {
    /// The base.
    pub old: Option<&'a mut Highlighter>,
    /// The change.
    pub new: Option<&'a mut Highlighter>,
}

/// A stretch of consecutive pane lines showing consecutive lines of one side.
struct Run {
    side: Side,
    from: usize,
    to: usize,
    pane_from: usize,
}

/// The spans of `pane`'s lines `first..=last`, each from its side's highlighter, keyed by pane line. Consecutive pane
/// lines showing consecutive lines of one side are asked for in one go; a fold or a switch of side starts a new run.
pub fn diff_spans(
    pane: &DiffPane,
    sides: &mut DiffSides<'_>,
    first: usize,
    last: usize,
    options: SpanOptions,
) -> LineSpanList {
    let mut out = LineSpanList::new();
    let mut run: Option<Run> = None;
    let mut flush = |run: Option<Run>, out: &mut LineSpanList| {
        let Some(run) = run else {
            return;
        };
        let highlighter = match run.side {
            Side::Old => sides.old.as_deref_mut(),
            Side::New => sides.new.as_deref_mut(),
        };
        if let Some(highlighter) = highlighter {
            let spans = highlighter.spans(run.from, run.to, options);
            out.extend(
                spans
                    .lines
                    .into_iter()
                    .map(|(line, spans)| (run.pane_from + (line - run.from), spans)),
            );
        }
    };
    let end = last.min(pane.line_count().saturating_sub(1));
    for line in first..=end {
        let Some(LineSource { side, line: source }) = pane.source(line) else {
            flush(run.take(), &mut out);
            continue;
        };
        if let Some(r) = &mut run
            && r.side == side
            && source == r.to + 1
            && line == r.pane_from + (r.to - r.from) + 1
        {
            r.to = source;
            continue;
        }
        flush(run.take(), &mut out);
        run = Some(Run {
            side,
            from: source,
            to: source,
            pane_from: line,
        });
    }
    flush(run, &mut out);
    out
}
