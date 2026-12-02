//! `:s///c` (Axiomata-OS `editor/vi/confirm.ts`): asking at each match — `y` replace, `n` skip, `a` all the rest, `l`
//! this one and stop, `q`/Esc stop.
//!
//! A session of its own, fed the keys while it lasts. Every replacement it makes is one undo step together. The next
//! match is looked for in the text as the replacements so far left it, from just past the last one (or the next line,
//! without `g`).

use crate::document::{Change, Document, EditKind, Millis};
use crate::position::{Pos, Range, Selection};
use crate::search::{MatchSpan, Pattern, SearchError};

use super::ex::LineRange;
use super::keys::ViKey;
use super::message::ViMessage;
use super::scan::line;
use super::substitute::{SubstituteSpec, replacement_for};

/// One `:s///c` round.
#[derive(Debug, Clone)]
pub struct ConfirmSubstitute {
    spec: SubstituteSpec,
    pattern: Pattern,
    /// The replacement before this one, for `~`.
    previous: String,
    /// The range's last line, moved by the lines the replacements add or take.
    last: usize,
    /// Where the next match is looked for.
    from: Pos,
    current: Option<Range>,
    count: usize,
    last_line: Option<usize>,
    /// Whether any match was asked about: none at all is "pattern not found".
    found: bool,
    grouped: bool,
    finished: bool,
    /// Why the round ended early: the pattern gave up, or the text could not change.
    failed: Option<ViMessage>,
}

/// What a round asks of the machine once it ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmEnd {
    /// Where the cursor goes, if anything was replaced.
    pub cursor: Option<Pos>,
    /// The line for the status bar.
    pub message: Option<ViMessage>,
}

impl ConfirmSubstitute {
    /// Starts asking at the first match of `pattern` in `lines`; with none, it is [`done`](Self::done) at once.
    pub fn start(
        doc: &mut Document,
        lines: LineRange,
        spec: SubstituteSpec,
        pattern: Pattern,
        previous: String,
    ) -> Self {
        let grouped = !doc.in_undo_group();
        if grouped {
            doc.begin_undo_group(None);
        }
        let mut session = Self {
            spec,
            pattern,
            previous,
            last: lines.last,
            from: Pos::new(lines.first, 0),
            current: None,
            count: 0,
            last_line: None,
            found: false,
            grouped,
            finished: false,
            failed: None,
        };
        session.find_next(doc);
        session
    }

    /// The round is over: the keys go back to Normal mode.
    #[must_use]
    pub fn done(&self) -> bool {
        self.finished || self.current.is_none()
    }

    /// The match being asked about, for the view to show and scroll to.
    #[must_use]
    pub fn current(&self) -> Option<Range> {
        self.current
    }

    /// The question for the match asked about.
    #[must_use]
    pub fn question(&self, doc: &Document) -> ViMessage {
        let shown = self
            .current
            .and_then(|r| self.replacement(doc, r).ok())
            .map_or_default(|text| text.replace('\n', "^M"));
        ViMessage::ReplaceWith(shown)
    }

    /// One answer; `Some` once the round has ended.
    pub fn key(&mut self, doc: &mut Document, key: &ViKey, now: Millis) -> Option<ConfirmEnd> {
        match key.char() {
            Some('y') => {
                if self.replace(doc, now) {
                    self.find_next(doc);
                }
            }
            Some('l') => {
                self.replace(doc, now);
                return Some(self.end(doc));
            }
            Some('n') => {
                self.skip(doc);
                self.find_next(doc);
            }
            Some('a') => {
                // A replacement that fails (the text cannot change) ends the round instead of asking forever.
                while self.current.is_some() && self.replace(doc, now) {
                    self.find_next(doc);
                }
            }
            Some('q') => return Some(self.end(doc)),
            _ if key.is_escape() => return Some(self.end(doc)),
            // Anything else asks again.
            _ => {}
        }
        if self.current.is_none() {
            return Some(self.end(doc));
        }
        None
    }

    /// The first match from `from` within the range, if any.
    fn find_next(&mut self, doc: &Document) {
        let rope = doc.rope();
        self.current = None;
        if self.pattern.spans_lines() {
            if self.from.line <= self.last {
                // From where the last answer left off: one search, not the whole text again.
                let from = rope.offset_at(rope.clamp(self.from)).unwrap_or(0);
                match self.pattern.regex().find_from_pos(rope.text(), from) {
                    Ok(Some(m)) => {
                        let start = rope.pos_at(m.start());
                        if start.line <= self.last {
                            self.current = Some(Range::new(start, rope.pos_at(m.end())));
                        }
                    }
                    Ok(None) => {}
                    Err(_) => self.fail(),
                }
            }
        } else {
            let last = self.last.min(rope.line_count() - 1);
            for l in self.from.line..=last {
                let text = line(rope, l);
                let from = if l == self.from.line {
                    self.from.col.min(text.len())
                } else {
                    0
                };
                match self.pattern.regex().find_from_pos(text, from) {
                    Ok(Some(m)) => {
                        self.current =
                            Some(Range::new(Pos::new(l, m.start()), Pos::new(l, m.end())));
                        break;
                    }
                    Ok(None) => {}
                    Err(_) => {
                        self.fail();
                        break;
                    }
                }
            }
        }
        if self.current.is_some() {
            self.found = true;
        }
    }

    /// The pattern gave up on this text: the round ends and says so.
    fn fail(&mut self) {
        self.current = None;
        self.failed = Some(ViMessage::PatternTooExpensive(self.spec.pattern.clone()));
    }

    /// The replacement for the match at `r`.
    fn replacement(&self, doc: &Document, r: Range) -> Result<String, SearchError> {
        let rope = doc.rope();
        if self.pattern.spans_lines() {
            let start = rope.offset_at(r.start).unwrap_or(0);
            let end = rope.offset_at(r.end).unwrap_or(start);
            let span = MatchSpan::new(start, end);
            replacement_for(
                &self.spec.replacement,
                rope.text(),
                &self.pattern,
                span,
                &self.previous,
            )
        } else {
            let span = MatchSpan::new(r.start.col, r.end.col);
            replacement_for(
                &self.spec.replacement,
                line(rope, r.start.line),
                &self.pattern,
                span,
                &self.previous,
            )
        }
    }

    /// Replaces the match asked about; `false` when it could not be (the round then ends).
    fn replace(&mut self, doc: &mut Document, now: Millis) -> bool {
        let Some(r) = self.current else {
            return false;
        };
        let Ok(text) = self.replacement(doc, r) else {
            self.fail();
            return false;
        };
        let change = Change {
            range: r,
            text: text.clone(),
        };
        if doc
            .edit(&[change], Selection::cursor(r.start), EditKind::Other, now)
            .is_err()
        {
            self.current = None;
            self.failed = Some(ViMessage::NotModifiable);
            return false;
        }
        let inserted: Vec<&str> = text.split('\n').collect();
        let end_line = r.start.line + inserted.len() - 1;
        let end_col =
            if inserted.len() == 1 { r.start.col } else { 0 } + inserted[inserted.len() - 1].len();
        self.last = (self.last + inserted.len() - 1).saturating_sub(r.end.line - r.start.line);
        self.count += 1;
        self.last_line = Some(r.start.line);
        self.from = self.after(doc, Pos::new(end_line, end_col), r, end_line);
        true
    }

    fn skip(&mut self, doc: &Document) {
        if let Some(r) = self.current {
            self.from = self.after(doc, r.end, r, r.start.line);
        }
    }

    /// Where the search goes on after a match: past it with `g` (a step past an empty one), else the next line.
    fn after(&self, doc: &Document, end: Pos, matched: Range, at_line: usize) -> Pos {
        if !self.spec.global {
            return Pos::new(at_line + 1, 0);
        }
        if !matched.is_empty() {
            return end;
        }
        let text = line(doc.rope(), end.line);
        match text.get(end.col..).and_then(|rest| rest.chars().next()) {
            Some(ch) => Pos::new(end.line, end.col + ch.len_utf8()),
            None => Pos::new(end.line + 1, 0),
        }
    }

    fn end(&mut self, doc: &mut Document) -> ConfirmEnd {
        let mut out = ConfirmEnd {
            cursor: None,
            message: None,
        };
        if self.finished {
            return out;
        }
        self.finished = true;
        self.current = None;
        if self.grouped && doc.in_undo_group() {
            doc.end_undo_group();
        }
        if let Some(failed) = self.failed.take() {
            out.message = Some(failed);
            if self.count == 0 {
                return out;
            }
        }
        if self.count == 0 {
            if !self.found {
                out.message = Some(ViMessage::PatternNotFound(self.spec.pattern.clone()));
            }
            return out;
        }
        let rope = doc.rope();
        let l = self.last_line.unwrap_or(0).min(rope.line_count() - 1);
        out.cursor = Some(Pos::new(l, super::scan::first_non_blank(rope, l)));
        out.message = Some(
            out.message
                .take()
                .unwrap_or(ViMessage::Substitutions(self.count)),
        );
        out
    }

    /// Ends a round that found nothing to ask about at its start.
    pub fn finish_unasked(&mut self, doc: &mut Document) -> ConfirmEnd {
        self.end(doc)
    }
}
