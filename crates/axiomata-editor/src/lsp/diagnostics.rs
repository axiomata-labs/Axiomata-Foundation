//! A document's diagnostics, as the surface needs them (Axiomata-OS `editor/lsp/diagnostics.ts`; ED6, L6): the
//! stretches to underline per line, the worst severity per line for the gutter, the messages under a position for the
//! hover, and the next and previous problem for F8 and `]d`/`[d`.
//!
//! Positions are bytes of the document's current text: the client converts what a server published against the
//! version it names and carries it along every edit since (P14), so a mark never ends inside a character.

use std::collections::BTreeMap;

use serde_json::Value;

use super::answers::lsp_range;
use super::encoding::LspRange;
use crate::position::{Pos, Range};
use crate::rope::Rope;
use crate::text::{next_grapheme, prev_grapheme};

/// How bad a problem is; the protocol's order, worst first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Severity {
    /// An error.
    Error,
    /// A warning.
    Warning,
    /// Information.
    Information,
    /// A hint.
    Hint,
}

impl Severity {
    /// The protocol's number for it; anything unknown or missing is an error, as the protocol leaves it to the client.
    #[must_use]
    pub fn from_number(n: Option<u64>) -> Self {
        match n {
            Some(2) => Self::Warning,
            Some(3) => Self::Information,
            Some(4) => Self::Hint,
            _ => Self::Error,
        }
    }
}

/// A problem as a server published it, its place as the server counts.
#[derive(Debug, Clone, PartialEq)]
pub struct ProtocolDiagnostic {
    /// Where.
    pub range: LspRange,
    /// How bad.
    pub severity: Severity,
    /// What the server says, as data.
    pub message: String,
    /// Which tool found it (`rustc`, `clippy`).
    pub source: Option<String>,
    /// The tool's code for it.
    pub code: Option<String>,
    /// The server's own object, handed back as a code action's context (ED6.7).
    pub raw: Value,
}

/// A problem in the document's current text.
#[derive(Debug, Clone, PartialEq)]
pub struct Diagnostic {
    /// Where, in bytes.
    pub range: Range,
    /// How bad.
    pub severity: Severity,
    /// What the server says, as data.
    pub message: String,
    /// Which tool found it.
    pub source: Option<String>,
    /// The tool's code for it.
    pub code: Option<String>,
    /// The server's own object, for a code action's context.
    pub raw: Value,
}

/// The most diagnostics one publish is read with: no file has more worth showing, and a server must not freeze the
/// editor with millions.
pub const MAX_DIAGNOSTICS: usize = 5000;

/// The most lines one diagnostic is underlined on: a range over a whole large file marks its start, not every line.
const MAX_MARKED_LINES: usize = 1000;

/// The diagnostics of a `textDocument/publishDiagnostics`, malformed ones skipped. At most [`MAX_DIAGNOSTICS`].
#[must_use]
pub fn parse_diagnostics(raw: &Value) -> Vec<ProtocolDiagnostic> {
    let Some(list) = raw.as_array() else {
        return Vec::new();
    };
    list.iter()
        .take(MAX_DIAGNOSTICS)
        .filter_map(|item| {
            let code = match item.get("code") {
                Some(Value::Object(o)) => o.get("value").cloned(),
                other => other.cloned(),
            };
            Some(ProtocolDiagnostic {
                range: lsp_range(item.get("range")?)?,
                severity: Severity::from_number(item.get("severity").and_then(Value::as_u64)),
                message: item.get("message")?.as_str()?.to_owned(),
                source: item
                    .get("source")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                code: code.and_then(|c| match c {
                    Value::String(s) => Some(s),
                    Value::Number(n) => Some(n.to_string()),
                    _ => None,
                }),
                raw: item.clone(),
            })
        })
        .collect()
}

/// Sorts diagnostics as the surface steps through them: by place, the worse first at one place.
pub(crate) fn sort_diagnostics(list: &mut [Diagnostic]) {
    list.sort_by(|a, b| {
        a.range
            .start
            .cmp(&b.range.start)
            .then(a.severity.cmp(&b.severity))
    });
}

/// One underlined stretch of one line, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DiagnosticMark {
    /// Where it starts.
    pub from: usize,
    /// Where it ends.
    pub to: usize,
    /// How bad.
    pub severity: Severity,
}

/// What one line carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineDiagnostics {
    /// Its underlined stretches.
    pub marks: Vec<DiagnosticMark>,
    /// The worst severity on it, for its gutter marker.
    pub worst: Severity,
    /// The worst problem's message (the first of the worst), for the "message at line end" setting.
    pub message: String,
}

/// How many problems there are of each severity, for the status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Counts {
    /// Errors.
    pub errors: usize,
    /// Warnings.
    pub warnings: usize,
    /// Information.
    pub information: usize,
    /// Hints.
    pub hints: usize,
}

/// A document's diagnostics, indexed for the surface.
#[derive(Debug, Clone, Default)]
pub struct DiagnosticSet {
    all: Vec<Diagnostic>,
    /// Where each diagnostic is drawn: an empty range takes one character, so it can be seen and hovered.
    visible: Vec<Range>,
    by_line: BTreeMap<usize, LineDiagnostics>,
}

/// The visible stretch of `r` on `line` of `rope`: what lies on the line, at least one character where there is one.
fn mark_on(rope: &Rope, r: Range, line: usize) -> (usize, usize) {
    let text = rope.line(line).unwrap_or("");
    let len = text.len();
    let from = if line == r.start.line {
        r.start.col.min(len)
    } else {
        0
    };
    let to = if line == r.end.line {
        r.end.col.clamp(from, len)
    } else {
        len
    };
    if to > from {
        return (from, to);
    }
    // An empty range (a missing semicolon at the end) still gets one visible character.
    if from < len {
        (from, next_grapheme(text, from))
    } else if from > 0 {
        (prev_grapheme(text, from), from)
    } else {
        (from, to)
    }
}

impl DiagnosticSet {
    /// The diagnostics `all` (sorted by place) of the text `rope`.
    #[must_use]
    pub fn new(all: Vec<Diagnostic>, rope: &Rope) -> Self {
        let mut by_line: BTreeMap<usize, LineDiagnostics> = BTreeMap::new();
        let mut visible = Vec::with_capacity(all.len());
        for d in &all {
            let last_line = d
                .range
                .end
                .line
                .min(rope.line_count().saturating_sub(1))
                .min(d.range.start.line.saturating_add(MAX_MARKED_LINES - 1));
            let mut seen = d.range;
            for line in d.range.start.line..=last_line.max(d.range.start.line) {
                let (from, to) = mark_on(rope, d.range, line);
                if line == d.range.start.line && d.range.start == d.range.end {
                    seen = Range::new(Pos::new(line, from), Pos::new(line, to));
                }
                let entry = by_line.entry(line).or_insert_with(|| LineDiagnostics {
                    marks: Vec::new(),
                    worst: d.severity,
                    message: d.message.clone(),
                });
                // Two problems at one spot (a missing `;` and an expected expression) draw one mark: the view keys
                // its marks by place, and twice the same key once broke drawing the whole surface.
                let mark = DiagnosticMark {
                    from,
                    to,
                    severity: d.severity,
                };
                if !entry.marks.contains(&mark) {
                    entry.marks.push(mark);
                }
                if d.severity < entry.worst {
                    entry.worst = d.severity;
                    entry.message.clone_from(&d.message);
                }
            }
            visible.push(seen);
        }
        Self {
            all,
            visible,
            by_line,
        }
    }

    /// Every diagnostic, by place.
    #[must_use]
    pub fn all(&self) -> &[Diagnostic] {
        &self.all
    }

    /// How many there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.all.len()
    }

    /// Whether there are none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// What `line` carries, if anything.
    #[must_use]
    pub fn line(&self, line: usize) -> Option<&LineDiagnostics> {
        self.by_line.get(&line)
    }

    /// The diagnostics whose range covers `p` (an empty one covers the character it is drawn on), worst first.
    #[must_use]
    pub fn at(&self, p: Pos) -> Vec<&Diagnostic> {
        let mut found: Vec<&Diagnostic> = self
            .all
            .iter()
            .zip(&self.visible)
            .filter(|(d, seen)| {
                let r = if d.range.start == d.range.end {
                    **seen
                } else {
                    d.range
                };
                // An empty one is hovered on its character and right after it.
                let end_ok = if d.range.start == d.range.end {
                    p <= r.end
                } else {
                    p < r.end
                };
                p >= r.start && end_ok
            })
            .map(|(d, _)| d)
            .collect();
        found.sort_by_key(|d| d.severity);
        found
    }

    /// The next problem after `p`, wrapping round; `None` when there are none.
    #[must_use]
    pub fn next(&self, p: Pos) -> Option<&Diagnostic> {
        self.all
            .iter()
            .find(|d| d.range.start > p)
            .or_else(|| self.all.first())
    }

    /// The next problem of `severity` after `p`, wrapping round; `None` when there are none.
    #[must_use]
    pub fn next_of(&self, p: Pos, severity: Severity) -> Option<&Diagnostic> {
        let mut such = self.all.iter().filter(|d| d.severity == severity);
        such.clone()
            .find(|d| d.range.start > p)
            .or_else(|| such.next())
    }

    /// The previous problem before `p`, wrapping round; `None` when there are none.
    #[must_use]
    pub fn previous(&self, p: Pos) -> Option<&Diagnostic> {
        self.all
            .iter()
            .rev()
            .find(|d| d.range.start < p)
            .or_else(|| self.all.last())
    }

    /// How many there are of each severity.
    #[must_use]
    pub fn counts(&self) -> Counts {
        let mut counts = Counts::default();
        for d in &self.all {
            match d.severity {
                Severity::Error => counts.errors += 1,
                Severity::Warning => counts.warnings += 1,
                Severity::Information => counts.information += 1,
                Severity::Hint => counts.hints += 1,
            }
        }
        counts
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::lsp::answers::Coords;
    use crate::lsp::encoding::PositionEncoding;

    fn set_of(raw: &Value, lines: &[&str]) -> DiagnosticSet {
        let rope = Rope::new(&lines.join("\n"));
        let coords = Coords {
            rope: &rope,
            encoding: PositionEncoding::Utf16,
        };
        let mut all: Vec<Diagnostic> = parse_diagnostics(raw)
            .into_iter()
            .map(|d| Diagnostic {
                range: coords.range(d.range),
                severity: d.severity,
                message: d.message,
                source: d.source,
                code: d.code,
                raw: d.raw,
            })
            .collect();
        sort_diagnostics(&mut all);
        DiagnosticSet::new(all, &rope)
    }

    fn r(l1: u32, c1: u32, l2: u32, c2: u32) -> Value {
        json!({ "start": { "line": l1, "character": c1 }, "end": { "line": l2, "character": c2 } })
    }

    fn sample() -> DiagnosticSet {
        let raw = json!([
            { "range": r(2, 4, 2, 9), "severity": 2, "message": "unused" },
            { "range": r(0, 3, 1, 2), "severity": 1, "message": "type" },
            { "range": r(3, 5, 3, 5), "message": "missing ;" },
            { "range": { "start": { "line": 4 } }, "message": "broken" },
            { "range": r(2, 0, 2, 1), "severity": 4, "message": "hint", "code": { "value": "E1" }, "source": "ra" },
        ]);
        set_of(&raw, &["let a = 1", "b", "    unused", "x = 1"])
    }

    #[test]
    fn parses_sorts_and_skips_malformed_entries() {
        let set = sample();
        assert_eq!(set.len(), 4);
        let messages: Vec<&str> = set.all().iter().map(|d| d.message.as_str()).collect();
        assert_eq!(messages, ["type", "hint", "unused", "missing ;"]);
        assert_eq!(
            (
                set.all()[1].code.as_deref(),
                set.all()[1].source.as_deref(),
                set.all()[1].severity
            ),
            (Some("E1"), Some("ra"), Severity::Hint)
        );
        assert_eq!(set.all()[3].severity, Severity::Error);
    }

    fn mark(from: usize, to: usize, severity: Severity) -> DiagnosticMark {
        DiagnosticMark { from, to, severity }
    }

    #[test]
    fn splits_a_range_over_its_lines_and_keeps_the_worst_severity_per_line() {
        let set = sample();
        assert_eq!(
            set.line(0).map(|l| l.marks.clone()),
            Some(vec![mark(3, 9, Severity::Error)])
        );
        assert_eq!(
            set.line(1).map(|l| l.marks.clone()),
            Some(vec![mark(0, 1, Severity::Error)])
        );
        assert_eq!(
            set.line(2).map(|l| (l.worst, l.message.as_str())),
            Some((Severity::Warning, "unused"))
        );
        // An empty range at the end of a line marks the last character.
        assert_eq!(
            set.line(3).map(|l| l.marks.clone()),
            Some(vec![mark(4, 5, Severity::Error)])
        );
    }

    #[test]
    fn finds_what_covers_a_position_and_steps_to_the_next_and_previous_problem() {
        let set = sample();
        let at = |p: Pos| {
            set.at(p)
                .iter()
                .map(|d| d.message.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(at(Pos::new(2, 5)), ["unused"]);
        assert_eq!(at(Pos::new(3, 5)), ["missing ;"]);
        assert_eq!(
            set.next(Pos::new(0, 3)).map(|d| d.message.as_str()),
            Some("hint")
        );
        assert_eq!(
            set.next(Pos::new(3, 9)).map(|d| d.message.as_str()),
            Some("type")
        );
        assert_eq!(
            set.previous(Pos::new(2, 0)).map(|d| d.message.as_str()),
            Some("type")
        );
        assert_eq!(
            set.previous(Pos::new(0, 0)).map(|d| d.message.as_str()),
            Some("missing ;")
        );
        assert_eq!(
            set.counts(),
            Counts {
                errors: 2,
                warnings: 1,
                information: 0,
                hints: 1,
            }
        );
    }

    #[test]
    fn draws_one_mark_for_two_problems_at_the_same_place() {
        let at = r(0, 5, 0, 5);
        let raw = json!([
            { "range": at, "severity": 1, "message": "expected SEMICOLON" },
            { "range": at, "severity": 1, "message": "expected expression" },
            { "range": at, "severity": 2, "message": "a warning is its own mark" },
        ]);
        let set = set_of(&raw, &["0123456789"]);
        assert_eq!(set.len(), 3);
        assert_eq!(
            set.line(0).map(|l| l.marks.clone()),
            Some(vec![
                mark(5, 6, Severity::Error),
                mark(5, 6, Severity::Warning)
            ])
        );
    }

    #[test]
    fn marks_a_whole_character_for_an_empty_range_before_one() {
        // "ä" is two bytes: the mark covers both.
        let set = set_of(
            &json!([{ "range": r(0, 1, 0, 1), "message": "here" }]),
            &["xäy"],
        );
        assert_eq!(
            set.line(0).map(|l| l.marks.clone()),
            Some(vec![mark(1, 3, Severity::Error)])
        );
        assert_eq!(set.at(Pos::new(0, 3)).len(), 1);
    }

    #[test]
    fn underlines_a_range_over_a_huge_file_only_on_its_first_lines() {
        let lines: Vec<String> = (0..3000).map(|i| format!("line {i}")).collect();
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        let set = set_of(
            &json!([{ "range": r(0, 0, 2999, 1), "message": "everything" }]),
            &lines,
        );
        assert!(set.line(MAX_MARKED_LINES - 1).is_some());
        assert!(set.line(MAX_MARKED_LINES).is_none());
    }
}
