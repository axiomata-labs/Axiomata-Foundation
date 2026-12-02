//! The cases of `substitute.test.ts` and `global.test.ts`.

use std::sync::Arc;

use crate::document::{Change, Document, EditKind, Millis, TextChange};
use crate::position::{Pos, Range, Selection};
use crate::rope::Rope;
use crate::search::{CaseMode, compile_pattern};
use crate::testing::FOUR;
use crate::vi::ex::LineRange;
use crate::vi::global::{LineAnchors, marked_lines};
use crate::vi::message::ViMessage;
use crate::vi::substitute::{
    SubstituteSpec, expand_vim_replacement, parse_substitute, substitute_lines, substitute_spanning,
};

fn spec(pattern: &str, replacement: &str) -> SubstituteSpec {
    SubstituteSpec {
        pattern: pattern.to_owned(),
        replacement: replacement.to_owned(),
        global: false,
        case: CaseMode::Smart,
        confirm: false,
    }
}

fn lines(first: usize, last: usize) -> LineRange {
    LineRange { first, last }
}

#[test]
fn reads_pattern_replacement_and_flags_with_any_delimiter() {
    let want = SubstituteSpec {
        global: true,
        case: CaseMode::Ignore,
        ..spec("foo", "bar")
    };
    assert_eq!(parse_substitute("/foo/bar/gi", None), Ok(want));
    assert_eq!(parse_substitute("#a/b#c#", None), Ok(spec("a/b", "c")));
    assert_eq!(
        parse_substitute("/a\\/b/c/", None).map(|s| s.pattern),
        Ok("a\\/b".to_owned())
    );
    assert_eq!(
        parse_substitute("#a\\#b#c#", None).map(|s| s.pattern),
        Ok("a#b".to_owned())
    );
    assert!(parse_substitute("|a\\|b|c|", None).is_err());
    assert_eq!(
        parse_substitute(".a\\.b.c.", None).map(|s| s.pattern),
        Ok("a\\.b".to_owned())
    );
    assert_eq!(parse_substitute("/foo", None), Ok(spec("foo", "")));
    assert_eq!(parse_substitute("/foo/bar", None), Ok(spec("foo", "bar")));
}

#[test]
fn repeats_the_last_one_without_or_with_its_flags() {
    let last = SubstituteSpec {
        global: true,
        case: CaseMode::Match,
        ..spec("x", "y")
    };
    assert_eq!(parse_substitute("", Some(&last)), Ok(spec("x", "y")));
    assert_eq!(parse_substitute("&", Some(&last)), Ok(last.clone()));
    let with = parse_substitute("/p/q/&", Some(&last));
    assert_eq!(
        with.map(|s| (s.pattern, s.global, s.case)),
        Ok(("p".to_owned(), true, CaseMode::Match))
    );
    assert_eq!(parse_substitute("", None), Err(ViMessage::NoPreviousRegex));
    assert!(parse_substitute("xaxbx", None).is_err());
    assert_eq!(
        parse_substitute("/a/b/z", None),
        Err(ViMessage::TrailingCharacters("z".to_owned()))
    );
}

#[test]
fn expands_vims_replacement_atoms() {
    let groups = [Some("foo-bar"), Some("foo"), Some("bar")];
    let cases = [
        ("&", "foo-bar"),
        ("\\0", "foo-bar"),
        ("\\2 \\1", "bar foo"),
        ("\\&", "&"),
        ("\\\\", "\\"),
        ("a\\rb", "a\nb"),
        ("a\\nb", "a\nb"),
        ("\\t", "\t"),
        ("\\u\\1", "Foo"),
        ("\\U\\1\\E-\\2", "FOO-bar"),
        ("\\L\\U&", "FOO-BAR"),
        ("~!", "prev!"),
        ("\\~", "~"),
    ];
    for (replacement, want) in cases {
        assert_eq!(
            expand_vim_replacement(replacement, &groups, "prev"),
            want,
            "{replacement}"
        );
    }
}

#[test]
fn replaces_the_first_match_on_each_line_or_all_with_g_bottom_line_first() {
    let rope = Rope::new("a a\nb\na");
    let found = substitute_lines(&rope, lines(0, 2), &spec("a", "b"), "");
    let result = found.unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(result.lines, [(2, "b".to_owned()), (0, "b a".to_owned())]);
    assert_eq!((result.count, result.last_line), (2, 2));
    let every = SubstituteSpec {
        global: true,
        ..spec("a", "b")
    };
    let result =
        substitute_lines(&rope, lines(0, 0), &every, "").unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(
        (result.lines, result.count),
        (vec![(0, "b b".to_owned())], 2)
    );
}

#[test]
fn handles_empty_matches_and_case_overrides() {
    let gaps = SubstituteSpec {
        global: true,
        ..spec("x*", "-")
    };
    let result = substitute_lines(&Rope::new("ab"), lines(0, 0), &gaps, "").map(|r| r.lines);
    assert_eq!(result, Ok(vec![(0, "-a-b-".to_owned())]));
    let exact = SubstituteSpec {
        case: CaseMode::Match,
        ..spec("foo\\c", "x")
    };
    let result = substitute_lines(&Rope::new("FOO"), lines(0, 0), &exact, "").map(|r| r.lines);
    assert_eq!(result, Ok(vec![(0, "x".to_owned())]));
}

#[test]
fn says_pattern_not_found_and_passes_a_bad_patterns_error_on() {
    let rope = Rope::new("a a\nb\na");
    assert_eq!(
        substitute_lines(&rope, lines(1, 1), &spec("a", "b"), "").map(|r| r.count),
        Err(ViMessage::PatternNotFound("a".to_owned()))
    );
    assert!(substitute_lines(&rope, lines(0, 0), &spec("(", "b"), "").is_err());
}

#[test]
fn joins_lines_on_a_pattern_naming_a_line_break() {
    let rope = Rope::new("a,\nb");
    let result = substitute_spanning(&rope, lines(0, 1), &spec(",\\n", " "), "")
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(result.range, Range::new(Pos::new(0, 0), Pos::new(1, 1)));
    assert_eq!(
        (result.text.as_str(), result.count, result.last_line),
        ("a b", 1, 0)
    );
}

#[test]
fn spanning_without_g_caps_at_one_replacement_per_starting_line() {
    let rope = Rope::new("xa\nb\na\nc");
    let result = substitute_spanning(&rope, lines(0, 3), &spec("x|a\\n", "Z"), "")
        .map(|r| (r.text, r.count));
    assert_eq!(result, Ok(("Za\nb\nZc".to_owned(), 2)));
}

#[test]
fn spanning_with_g_and_line_breaks_put_in_and_empty_matches() {
    let every = |pattern, replacement| SubstituteSpec {
        global: true,
        ..spec(pattern, replacement)
    };
    let rope = Rope::new("a,\nb,\nc,\nd");
    let result =
        substitute_spanning(&rope, lines(0, 3), &every(",\\n", " "), "").map(|r| (r.text, r.count));
    assert_eq!(result, Ok(("a b c d".to_owned(), 3)));
    let rope = Rope::new("a b\nc");
    let result =
        substitute_spanning(&rope, lines(0, 1), &spec(" ", "\\r"), "").map(|r| (r.text, r.count));
    assert_eq!(result, Ok(("a\nb\nc".to_owned(), 1)));
    let rope = Rope::new("a\nb");
    assert!(substitute_spanning(&rope, lines(0, 1), &every("x*\\n?", "-"), "").is_ok());
    assert_eq!(
        substitute_spanning(&rope, lines(0, 1), &spec("z\\n", "-"), "").map(|r| r.count),
        Err(ViMessage::PatternNotFound("z\\n".to_owned()))
    );
    assert!(substitute_spanning(&rope, lines(0, 1), &spec("(\\n", "-"), "").is_err());
}

fn pattern(text: &str) -> crate::search::Pattern {
    compile_pattern(text, CaseMode::Smart).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn marks_the_lines_with_a_match_or_without_one() {
    let rope = Rope::new("a1\nb\na2\nc");
    assert_eq!(
        marked_lines(&rope, &pattern("a"), lines(0, 3), false),
        Ok(vec![0, 2])
    );
    assert_eq!(
        marked_lines(&rope, &pattern("a"), lines(0, 3), true),
        Ok(vec![1, 3])
    );
    assert_eq!(
        marked_lines(&rope, &pattern("a"), lines(1, 3), false),
        Ok(vec![2])
    );
    let rope = Rope::new("x\nab\ncd\nab");
    assert_eq!(
        marked_lines(&rope, &pattern("b\\nc"), lines(0, 3), false),
        Ok(vec![1])
    );
}

/// Where `anchors` are after `edit` on `text`.
fn follow(text: &str, anchors: &[usize], r: Range, put: &str) -> Vec<Option<usize>> {
    let mut doc = Document::new(text, FOUR);
    let follower = doc.follow();
    let mut a = LineAnchors::new(anchors);
    let change = Change {
        range: r,
        text: put.to_owned(),
    };
    doc.edit(
        &[change],
        Selection::cursor(r.start),
        EditKind::Other,
        Millis(0),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    for c in doc.changes_since(&follower) {
        a.change(&c);
    }
    doc.unfollow(follower);
    (0..anchors.len()).map(|i| a.at(i)).collect()
}

#[test]
fn line_anchors_follow_deleted_and_split_lines() {
    let r =
        |a: (usize, usize), b: (usize, usize)| Range::new(Pos::new(a.0, a.1), Pos::new(b.0, b.1));
    assert_eq!(
        follow("0\n1\n2\n3", &[0, 1, 2, 3], r((1, 0), (2, 0)), ""),
        [Some(0), None, Some(1), Some(2)]
    );
    assert_eq!(
        follow("0\n1\n2", &[0, 1, 2], r((0, 1), (2, 1)), ""),
        [Some(0), None, None]
    );
    assert_eq!(
        follow("ab\ncd", &[0, 1], r((0, 1), (0, 1)), "\n"),
        [Some(0), Some(2)]
    );
    let unchanged = TextChange {
        start: Pos::new(0, 0),
        old_end: Pos::new(0, 1),
        new_end: Pos::new(0, 1),
        start_byte: 0,
        old_end_byte: 1,
        new_end_byte: 1,
        text: Arc::from("x"),
    };
    let mut a = LineAnchors::new(&[0, 1]);
    a.change(&unchanged);
    assert_eq!((a.at(0), a.at(1)), (Some(0), Some(1)));
}

/// The anchors' rule one anchor at a time, as the TypeScript editor applied it — what the Fenwick tree must equal.
fn reference_change(lines: &mut [Option<usize>], c: &TextChange) {
    let spans = c.old_end.line > c.start.line;
    for anchor in lines {
        let Some(l) = *anchor else { continue };
        if l < c.start.line {
            continue;
        }
        *anchor = if l > c.old_end.line {
            Some(l + c.new_end.line - c.old_end.line)
        } else if l == c.start.line {
            let emptied =
                spans && c.start.col == 0 && c.new_end.line == c.start.line && c.new_end.col == 0;
            if emptied && l != c.old_end.line {
                None
            } else {
                Some(l)
            }
        } else if l == c.old_end.line {
            (c.old_end.col == 0).then_some(c.new_end.line)
        } else {
            None
        };
    }
}

proptest::proptest! {
    #[test]
    fn line_anchors_move_as_one_anchor_at_a_time_would(
        edits in proptest::collection::vec((0usize..12, 0usize..3, 0usize..12, 0usize..3, "[ab\n]{0,4}"), 1..12),
    ) {
        let text = (0..12).map(|i| format!("l{i}")).collect::<Vec<_>>().join("\n");
        let mut doc = Document::new(&text, FOUR);
        let follower = doc.follow();
        let all: Vec<usize> = (0..12).collect();
        let mut fast = LineAnchors::new(&all);
        let mut slow: Vec<Option<usize>> = all.iter().copied().map(Some).collect();
        for (l1, c1, l2, c2, put) in edits {
            let rope = doc.rope();
            let at = |l: usize, c: usize| rope.clamp(Pos::new(l, c));
            let r = Range::new(at(l1, c1), at(l2, c2));
            let change = Change { range: r, text: put };
            let edited = doc.edit(&[change], Selection::cursor(r.start), EditKind::Other, Millis(0));
            edited.unwrap_or_else(|e| panic!("{e}"));
            for c in doc.changes_since(&follower) {
                fast.change(&c);
                reference_change(&mut slow, &c);
            }
            let now: Vec<Option<usize>> = (0..all.len()).map(|i| fast.at(i)).collect();
            proptest::prop_assert_eq!(&now, &slow);
        }
        doc.unfollow(follower);
    }
}
