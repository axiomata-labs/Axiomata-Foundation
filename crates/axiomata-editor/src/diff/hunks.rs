//! Hunks — the unit a diff comes in (Axiomata-OS `editor/diff/hunks.ts`; `docs/plans/git-layer.md` H2, H7). The
//! shape is that of the git layer's (`axiomata-git`'s `Hunk`, D2), so the view does not care whether a diff came
//! from git or from comparing two texts here. Line numbers are **one-based**, as git prints them; the model turns them
//! into indices.

use std::sync::LazyLock;

use regex::Regex;

use super::myers::{DiffKind, diff};

/// The kind of one line in a hunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LineKind {
    /// Unchanged, on both sides.
    Context,
    /// Only on the changed side.
    Add,
    /// Only on the base side.
    Remove,
    /// Git's `\ No newline at end of file` after the line before it.
    NoNewline,
}

/// One line of a hunk.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DiffLine {
    /// What the line is.
    pub kind: LineKind,
    /// Its one-based line on the base side; `None` for an added line.
    pub old_line: Option<usize>,
    /// Its one-based line on the changed side; `None` for a removed line.
    pub new_line: Option<usize>,
    /// Its text, without the line break.
    pub text: String,
}

/// One `@@` hunk.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Hunk {
    /// The whole `@@ -a,b +c,d @@ context` line.
    pub header: String,
    /// Its lines, in order.
    pub lines: Vec<DiffLine>,
}

/// What a hunk header says: where each side starts (one-based) and how many lines it covers.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HunkRange {
    /// The base side's first line — the line before, when it covers none.
    pub old_start: usize,
    /// How many base lines it covers.
    pub old_count: usize,
    /// The changed side's first line — the line before, when it covers none.
    pub new_start: usize,
    /// How many changed lines it covers.
    pub new_count: usize,
    /// The text after the second `@@`, usually the enclosing function.
    pub context: String,
}

static HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@ ?(.*)$")
        .unwrap_or_else(|e| unreachable!("the hunk header pattern compiles: {e}"))
});

/// Reads a hunk header; `None` if it is not one (or a number does not fit). A missing count means 1.
#[must_use]
pub fn parse_hunk_header(header: &str) -> Option<HunkRange> {
    let caps = HEADER.captures(header)?;
    let number = |i: usize| caps.get(i).map(|m| m.as_str().parse::<usize>());
    let count = |i: usize| number(i).unwrap_or(Ok(1));
    Some(HunkRange {
        old_start: number(1)?.ok()?,
        old_count: count(2).ok()?,
        new_start: number(3)?.ok()?,
        new_count: count(4).ok()?,
        context: caps.get(5).map_or("", |m| m.as_str()).trim().to_owned(),
    })
}

/// Lines of unchanged context kept around each change, as git's `-U3`.
pub const DEFAULT_CONTEXT: usize = 3;

/// One side of a range for a header: git names the line *before* an empty range.
fn header_range(first: usize, count: usize) -> String {
    let start = if count == 0 {
        first.saturating_sub(1)
    } else {
        first
    };
    if count == 1 {
        start.to_string()
    } else {
        format!("{start},{count}")
    }
}

/// One line of the edit script, with both sides' indices.
#[derive(Clone, Copy)]
struct Step {
    kind: LineKind,
    old: usize,
    new: usize,
}

/// The edit script between the two sides as one step per line, both sides' indices tracked.
fn steps_of<S: AsRef<str>>(old: &[S], new: &[S]) -> Vec<Step> {
    let a: Vec<&str> = old.iter().map(AsRef::as_ref).collect();
    let b: Vec<&str> = new.iter().map(AsRef::as_ref).collect();
    let mut steps = Vec::with_capacity(a.len().max(b.len()));
    let (mut i, mut j) = (0, 0);
    for op in diff(&a, &b) {
        for _ in 0..op.count {
            let (kind, di, dj) = match op.kind {
                DiffKind::Equal => (LineKind::Context, 1, 1),
                DiffKind::Delete => (LineKind::Remove, 1, 0),
                DiffKind::Insert => (LineKind::Add, 0, 1),
            };
            steps.push(Step {
                kind,
                old: i,
                new: j,
            });
            i += di;
            j += dj;
        }
    }
    steps
}

/// The changed steps grouped into windows `[from, to)` with `context` lines either side; windows whose context would
/// overlap merge into one, as git does.
fn windows_around_changes(steps: &[Step], context: usize) -> Vec<(usize, usize)> {
    let mut windows: Vec<(usize, usize)> = Vec::new();
    let mut s = 0;
    while s < steps.len() {
        if steps[s].kind == LineKind::Context {
            s += 1;
            continue;
        }
        let from = s.saturating_sub(context);
        let mut end = s;
        while end + 1 < steps.len() && steps[end + 1].kind != LineKind::Context {
            end += 1;
        }
        let to = steps
            .len()
            .min(end.saturating_add(1).saturating_add(context));
        match windows.last_mut() {
            Some(last) if from <= last.1 => last.1 = to,
            _ => windows.push((from, to)),
        }
        s = end + 1;
    }
    windows
}

/// One window of steps as a hunk, header and all.
fn hunk_of_window<S: AsRef<str>>(
    steps: &[Step],
    old: &[S],
    new: &[S],
    from: usize,
    to: usize,
) -> Hunk {
    let lines: Vec<DiffLine> = steps[from..to]
        .iter()
        .map(|st| DiffLine {
            kind: st.kind,
            old_line: (st.kind != LineKind::Add).then_some(st.old + 1),
            new_line: (st.kind != LineKind::Remove).then_some(st.new + 1),
            text: if st.kind == LineKind::Add {
                new[st.new].as_ref().to_owned()
            } else {
                old[st.old].as_ref().to_owned()
            },
        })
        .collect();
    let old_count = lines.iter().filter(|l| l.kind != LineKind::Add).count();
    let new_count = lines.iter().filter(|l| l.kind != LineKind::Remove).count();
    let first = steps[from];
    Hunk {
        header: format!(
            "@@ -{} +{} @@",
            header_range(first.old + 1, old_count),
            header_range(first.new + 1, new_count)
        ),
        lines,
    }
}

/// The hunks between two texts given as lines (H7: the editor's text against the file on disk), with `context`
/// unchanged lines around each change; changes whose context would overlap share a hunk, as in git. Past the line
/// diff's bound ([`super::DEFAULT_MAX_COST`] differences) the middle comes as one removed and one added block.
#[must_use]
pub fn hunks_from_texts<S: AsRef<str>>(old: &[S], new: &[S], context: usize) -> Vec<Hunk> {
    let steps = steps_of(old, new);
    windows_around_changes(&steps, context)
        .into_iter()
        .map(|(from, to)| hunk_of_window(&steps, old, new, from, to))
        .collect()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    pub(crate) fn lines(n: usize) -> Vec<String> {
        (1..=n).map(|i| format!("l{i}")).collect()
    }

    #[test]
    fn reads_both_ranges_defaulting_a_missing_count_to_one_and_the_context() {
        assert_eq!(
            parse_hunk_header("@@ -3,4 +5,6 @@ fn main() {"),
            Some(HunkRange {
                old_start: 3,
                old_count: 4,
                new_start: 5,
                new_count: 6,
                context: "fn main() {".to_owned(),
            })
        );
        let one = parse_hunk_header("@@ -1 +1 @@").expect("a header");
        assert_eq!(
            (one.old_count, one.new_count, one.context.as_str()),
            (1, 1, "")
        );
        assert_eq!(parse_hunk_header("not a header"), None);
        assert_eq!(parse_hunk_header("@@ -99999999999999999999999 +1 @@"), None);
    }

    #[test]
    fn makes_git_shaped_hunks_with_three_lines_of_context() {
        use LineKind::{Add, Context, Remove};
        let a = lines(20);
        let mut b = a.clone();
        b[9] = "changed".to_owned();
        let hunks = hunks_from_texts(&a, &b, DEFAULT_CONTEXT);
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].header, "@@ -7,7 +7,7 @@");
        let kinds: Vec<LineKind> = hunks[0].lines.iter().map(|l| l.kind).collect();
        assert_eq!(
            kinds,
            [
                Context, Context, Context, Remove, Add, Context, Context, Context
            ]
        );
        assert_eq!(
            hunks[0].lines[3],
            DiffLine {
                kind: Remove,
                old_line: Some(10),
                new_line: None,
                text: "l10".to_owned(),
            }
        );
        assert_eq!(
            hunks[0].lines[4],
            DiffLine {
                kind: Add,
                old_line: None,
                new_line: Some(10),
                text: "changed".to_owned(),
            }
        );
    }

    #[test]
    fn merges_changes_up_to_six_lines_apart_and_splits_those_further_apart() {
        let a = lines(40);
        let mut near = a.clone();
        near[5] = "x".to_owned();
        near[11] = "y".to_owned();
        assert_eq!(hunks_from_texts(&a, &near, DEFAULT_CONTEXT).len(), 1);
        let mut far = a.clone();
        far[5] = "x".to_owned();
        far[30] = "y".to_owned();
        assert_eq!(hunks_from_texts(&a, &far, DEFAULT_CONTEXT).len(), 2);
    }

    #[test]
    fn names_the_line_before_an_empty_range_as_git_does() {
        let none: [&str; 0] = [];
        assert_eq!(
            hunks_from_texts(&none, &["a", "b"], 3)[0].header,
            "@@ -0,0 +1,2 @@"
        );
        assert_eq!(
            hunks_from_texts(&["a", "b"], &["a"], 3)[0].header,
            "@@ -1,2 +1 @@"
        );
        assert_eq!(hunks_from_texts(&["a"], &["a"], 3), Vec::<Hunk>::new());
    }

    /// The new text rebuilt from the old one and the hunks, each line at its own position.
    pub(crate) fn apply_hunks(old: &[String], hunks: &[Hunk]) -> Vec<String> {
        let mut out = Vec::new();
        let mut at = 0;
        for hunk in hunks {
            // The lines before the hunk, up to where its header says it starts on the base side.
            let range = parse_hunk_header(&hunk.header).expect("a header");
            let first = if range.old_count == 0 {
                range.old_start
            } else {
                range.old_start - 1
            };
            while at < first {
                out.push(old[at].clone());
                at += 1;
            }
            for line in &hunk.lines {
                match line.kind {
                    LineKind::Add => out.push(line.text.clone()),
                    LineKind::NoNewline => {}
                    LineKind::Context | LineKind::Remove => {
                        let target = line.old_line.expect("a base line") - 1;
                        while at < target {
                            out.push(old[at].clone());
                            at += 1;
                        }
                        if line.kind == LineKind::Context {
                            out.push(old[at].clone());
                        }
                        at = target + 1;
                    }
                }
            }
        }
        out.extend_from_slice(&old[at.min(old.len())..]);
        out
    }

    #[test]
    fn round_trips_a_pure_insertion_and_a_pure_deletion() {
        let ab = vec!["a".to_owned(), "b".to_owned()];
        let none: Vec<String> = Vec::new();
        assert_eq!(apply_hunks(&none, &hunks_from_texts(&none, &ab, 3)), ab);
        assert_eq!(apply_hunks(&ab, &hunks_from_texts(&ab, &none, 3)), none);
    }

    proptest! {
        /// D6: the hunks between two texts, applied to the first, give the second — for any context width.
        #[test]
        fn hunks_applied_to_the_old_text_give_the_new_one(
            old in prop::collection::vec("l[0-9]", 0..30),
            new in prop::collection::vec("l[0-9]", 0..30),
            context in 0usize..5,
        ) {
            let hunks = hunks_from_texts(&old, &new, context);
            prop_assert_eq!(apply_hunks(&old, &hunks), new);
            for hunk in &hunks {
                let range = parse_hunk_header(&hunk.header).expect("our own header parses");
                let olds = hunk.lines.iter().filter(|l| l.kind != LineKind::Add).count();
                let news = hunk.lines.iter().filter(|l| l.kind != LineKind::Remove).count();
                prop_assert_eq!((range.old_count, range.new_count), (olds, news));
            }
        }
    }
}
