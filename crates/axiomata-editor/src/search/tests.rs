//! The cases of Axiomata-OS `editor/search/find.test.ts`, `jump.test.ts`, `findModel.test.ts` and
//! `editor/vi/search.test.ts` (the search guard's cases went with the worker, `rust-core.md` Z1), columns in bytes;
//! and a random test of "replace all".

#![allow(
    clippy::single_range_in_vec_init,
    reason = "a line with one match is a list of one column range"
)]

use proptest::prelude::*;

use super::*;
use crate::document::{Change, Document, EditKind, Millis};
use crate::multicursor::all_selections;
use crate::position::{Pos, Range, Selection};
use crate::rope::Rope;
use crate::testing::{FOUR, doc_from, p, show};

const NORMAL: FindMode = FindMode::Normal;
const VI: FindMode = FindMode::Vi;

fn opts() -> FindOptions {
    FindOptions::default()
}

fn regex_opts() -> FindOptions {
    FindOptions {
        regex: true,
        ..FindOptions::default()
    }
}

fn compiled(query: &str, options: FindOptions) -> Pattern {
    match compile_find(query, options) {
        Some(Ok(pattern)) => pattern,
        other => panic!("{query:?} did not compile: {other:?}"),
    }
}

fn vi(pattern: &str, mode: CaseMode) -> Pattern {
    compile_pattern(pattern, mode).unwrap_or_else(|e| panic!("{pattern:?}: {e}"))
}

/// The texts `pattern` matches in `text`, line by line.
fn matches_of(pattern: &Pattern, text: &str) -> Vec<String> {
    let found = all_matches(text, pattern, usize::MAX).unwrap_or_else(|e| panic!("{e}"));
    found
        .spans
        .iter()
        .map(|s| text[s.start..s.end].to_owned())
        .collect()
}

fn is_match(pattern: &Pattern, text: &str) -> bool {
    !matches_of(pattern, text).is_empty()
}

fn spans(line: &str, pattern: &Pattern) -> Vec<(usize, usize)> {
    line_matches(line, pattern, usize::MAX)
        .unwrap_or_else(|e| panic!("{e}"))
        .iter()
        .map(|s| (s.start, s.end))
        .collect()
}

fn range(a: (usize, usize), b: (usize, usize)) -> Range {
    Range::new(p(a.0, a.1), p(b.0, b.1))
}

fn selected(doc: &Document) -> String {
    doc.rope()
        .slice(doc.selection().range())
        .unwrap_or_default()
}

fn edit(doc: &mut Document, r: Range, text: &str, after: Pos) {
    let change = Change {
        range: r,
        text: text.to_owned(),
    };
    doc.edit(
        &[change],
        Selection::cursor(after),
        EditKind::Other,
        Millis(0),
    )
    .unwrap_or_else(|e| panic!("{e}"));
}

// ------------------------------------------------------------------ find patterns (find.test.ts)

#[test]
fn takes_a_literal_query_literally_special_characters_and_all() {
    assert_eq!(matches_of(&compiled("a.b(", opts()), "a.b( axb("), ["a.b("]);
    assert_eq!(
        matches_of(&compiled(r"c:\x/y", opts()), r"c:\x/y"),
        [r"c:\x/y"]
    );
}

#[test]
fn ignores_case_unless_asked_with_no_smartcase() {
    assert_eq!(matches_of(&compiled("Foo", opts()), "foo FOO Foo").len(), 3);
    let exact = FindOptions {
        case_sensitive: true,
        ..opts()
    };
    assert_eq!(matches_of(&compiled("foo", exact), "foo FOO Foo"), ["foo"]);
}

#[test]
fn matches_whole_words_only_for_literal_text_and_regular_expressions_alike() {
    let words = FindOptions {
        whole_word: true,
        ..opts()
    };
    assert_eq!(
        matches_of(&compiled("in", words), "in inside pin in").len(),
        2
    );
    let both = FindOptions {
        regex: true,
        ..words
    };
    assert_eq!(
        matches_of(&compiled("a|in", both), "a ab in pin"),
        ["a", "in"]
    );
}

#[test]
fn speaks_vis_language_in_a_regular_expression() {
    assert_eq!(matches_of(&compiled(r"\<x", regex_opts()), "x ax"), ["x"]);
    assert!(matches!(compile_find("(", regex_opts()), Some(Err(_))));
    assert!(compile_find("", opts()).is_none());
}

#[test]
fn hands_vi_the_same_search_with_its_case_spelled_out_and_takes_vis_back_as_a_regex() {
    let pattern = vi(&vi_pattern_for("a.b", opts()), CaseMode::Smart);
    assert_eq!(matches_of(&pattern, "A.B axb"), ["A.B"]);
    let exact = FindOptions {
        case_sensitive: true,
        ..opts()
    };
    assert_eq!(vi_pattern_for("x", exact), r"x\C");
    let (query, options) = from_vi_pattern(r"foo\d", opts());
    assert_eq!(query, r"foo\d");
    assert_eq!(
        options,
        FindOptions {
            regex: true,
            whole_word: false,
            case_sensitive: false,
            preserve_case: false,
        }
    );
    assert!(from_vi_pattern("Foo", opts()).1.case_sensitive);
    // No capital anywhere: smartcase leaves it case-insensitive.
    assert!(!from_vi_pattern("123", opts()).1.case_sensitive);
    // The bar's replacement option is not Vi's to change.
    let keep = FindOptions {
        preserve_case: true,
        ..opts()
    };
    assert!(from_vi_pattern("x", keep).1.preserve_case);
}

#[test]
fn escapes_what_it_must_and_nothing_else() {
    assert_eq!(escape_pattern("a+b"), r"a\+b");
    assert_eq!(find_pattern("a+b", regex_opts()), "a+b");
}

// ------------------------------------------------------------------ replacements (find.test.ts)

/// The groups of `pattern`'s first match in `text`.
fn groups_in<'t>(pattern: &Pattern, text: &'t str) -> Groups<'t> {
    let captures = pattern
        .regex()
        .captures(text)
        .unwrap_or_else(|e| panic!("{e}"))
        .unwrap_or_else(|| panic!("no match in {text:?}"));
    Groups::of(pattern, &captures)
}

#[test]
fn fills_in_groups_the_match_and_escapes_in_a_regular_expression() {
    let pattern = vi(r"(\w+)@(?<host>\w+)", CaseMode::Match);
    let m = groups_in(&pattern, "joe@home");
    assert_eq!(
        expand_replacement("$2:$1 [$&] $0 $<host>", &m, true),
        "home:joe [joe@home] joe@home home"
    );
    assert_eq!(
        expand_replacement(r"$$1 a\tb\nc \\", &m, true),
        "$1 a\tb\nc \\"
    );
}

#[test]
fn leaves_what_names_no_group_as_it_is() {
    let pattern = vi(r"(\w+)@(?<host>\w+)", CaseMode::Match);
    let m = groups_in(&pattern, "joe@home");
    assert_eq!(expand_replacement("$9 $<nope> $", &m, true), "$9 $<nope> $");
    // Two digits only while that many groups exist: `$10` is group 1 and a 0.
    assert_eq!(expand_replacement("$10", &m, true), "joe0");
    // `$<name` with no closing `>` names nothing either: left as it is.
    assert_eq!(expand_replacement("$<abc", &m, true), "$<abc");
}

#[test]
fn takes_the_template_literally_for_a_literal_query() {
    let pattern = vi(r"(\w+)@(?<host>\w+)", CaseMode::Match);
    let m = groups_in(&pattern, "joe@home");
    assert_eq!(expand_replacement(r"$1\n", &m, false), r"$1\n");
}

#[test]
fn uses_a_two_digit_group_index_once_that_many_groups_exist() {
    let many = vi("(A)(B)(C)(D)(E)(F)(G)(H)(I)(J)(K)", CaseMode::Match);
    // 11 groups exist, so `$11` is the eleventh one, not group 1 followed by a literal "1".
    assert_eq!(
        expand_replacement("$11", &groups_in(&many, "ABCDEFGHIJK"), true),
        "K"
    );
    let few = vi("(A)(B)(C)", CaseMode::Match);
    // Only 3 groups: `$11` falls back to group 1 plus a literal "1".
    assert_eq!(
        expand_replacement("$11", &groups_in(&few, "ABC"), true),
        "A1"
    );
}

#[test]
fn an_empty_or_missing_group_and_a_trailing_escape() {
    let pattern = vi("(a)|(b)", CaseMode::Match);
    let m = groups_in(&pattern, "b");
    assert_eq!(expand_replacement("[$1][$2]", &m, true), "[][b]");
    assert_eq!(expand_replacement("x\\", &m, true), "x\\");
    assert_eq!(expand_replacement("$05", &m, true), "b5");
}

#[test]
fn preserve_case_follows_capitals_small_letters_and_a_capitalised_word() {
    assert_eq!(preserve_case("FOO", "bar"), "BAR");
    assert_eq!(preserve_case("foo", "Bar"), "bar");
    assert_eq!(preserve_case("Foo", "bAR"), "Bar");
    assert_eq!(preserve_case("Über", "äpfel"), "Äpfel");
}

#[test]
fn preserve_case_leaves_mixed_case_and_letterless_matches_alone() {
    assert_eq!(preserve_case("fOo", "bar"), "bar");
    assert_eq!(preserve_case("123", "Bar"), "Bar");
}

// ------------------------------------------------------------------ Vi's patterns (vi/search.test.ts)

#[test]
fn smartcase_ignores_case_for_a_lower_case_pattern_and_matches_it_for_a_capital() {
    assert!(is_match(&vi("foo", CaseMode::Smart), "FOO"));
    assert!(!is_match(&vi("Foo", CaseMode::Smart), "foo"));
    assert!(is_match(&vi("Foo", CaseMode::Smart), "Foo"));
}

#[test]
fn backslash_c_overrides_smartcase_wherever_it_stands() {
    assert!(is_match(&vi(r"Foo\c", CaseMode::Smart), "foo"));
    assert!(!is_match(&vi(r"\Cfoo", CaseMode::Smart), "FOO"));
}

#[test]
fn an_escaped_capital_is_no_capital() {
    assert!(is_match(&vi(r"a\Sc", CaseMode::Smart), "AXC"));
}

#[test]
fn follows_the_i_and_capital_i_flags() {
    assert!(is_match(&vi("Foo", CaseMode::Ignore), "foo"));
    assert!(!is_match(&vi("foo", CaseMode::Match), "FOO"));
}

#[test]
fn word_edges_count_umlauts_as_letters() {
    assert_eq!(
        spans("cat concat cats", &vi(r"\<cat\>", CaseMode::Smart)),
        [(0, 3)]
    );
    assert_eq!(
        spans("über überall", &vi(r"\<über\>", CaseMode::Smart)),
        [(0, 5)]
    );
}

#[test]
fn keeps_a_word_edge_inside_a_character_class_as_it_is() {
    assert_eq!(spans("a<b", &vi(r"[\<]", CaseMode::Smart)), [(1, 2)]);
}

#[test]
fn an_escaped_punctuation_character_means_itself() {
    assert_eq!(spans("a/b=c", &vi(r"\/b\=", CaseMode::Smart)), [(1, 4)]);
    assert_eq!(
        spans("a-b]", &vi(r"[\-\]]", CaseMode::Smart)),
        [(1, 2), (3, 4)]
    );
}

#[test]
fn keeps_backreferences_and_lookaround() {
    assert_eq!(
        spans("ab ab ac", &vi(r"(\w+) \1", CaseMode::Smart)),
        [(0, 5)]
    );
    assert_eq!(spans("x1 y2", &vi(r"(?<=y)\d", CaseMode::Smart)), [(4, 5)]);
}

#[test]
fn reports_a_broken_pattern_instead_of_panicking() {
    assert!(compile_pattern("(", CaseMode::Smart).is_err());
    assert!(compile_pattern("a\\", CaseMode::Smart).is_err());
}

#[test]
fn a_pattern_spans_lines_only_when_it_names_a_line_break() {
    assert!(vi(r"a\nb", CaseMode::Smart).spans_lines());
    assert!(!vi(r"a\sb", CaseMode::Smart).spans_lines());
    assert!(!vi(r"a\\n", CaseMode::Smart).spans_lines());
}

#[test]
fn word_pattern_searches_a_whole_word_case_exactly_escaping_specials() {
    assert_eq!(word_pattern("foo"), r"\<foo\>\C");
    assert_eq!(
        spans("Foo foo food", &vi(&word_pattern("foo"), CaseMode::Smart)),
        [(4, 7)]
    );
    assert_eq!(word_pattern("$x"), r"\$x\C");
    assert_eq!(word_pattern("a.b+c"), r"\<a\.b\+c\>\C");
    assert_eq!(
        spans("a.b+c aXbXc", &vi(&word_pattern("a.b+c"), CaseMode::Smart)),
        [(0, 5)]
    );
}

#[test]
fn line_matches_steps_past_empty_matches_instead_of_looping() {
    assert_eq!(
        spans("ab", &vi("x*", CaseMode::Smart)),
        [(0, 0), (1, 1), (2, 2)]
    );
    assert_eq!(
        spans("ba", &vi("a*", CaseMode::Smart)),
        [(0, 0), (1, 2), (2, 2)]
    );
}

#[test]
fn line_matches_stops_at_the_limit() {
    let found = line_matches("aaaa", &vi("a", CaseMode::Smart), 2).unwrap_or_default();
    assert_eq!(found.len(), 2);
}

#[test]
fn finds_an_emoji_as_one_match_in_bytes() {
    assert_eq!(
        spans("a😀b😀c", &vi("😀", CaseMode::Smart)),
        [(1, 5), (6, 10)]
    );
}

#[test]
fn steps_past_an_empty_match_by_the_whole_character() {
    assert_eq!(
        spans("😀b", &vi("x*", CaseMode::Smart)),
        [(0, 0), (4, 4), (5, 5)]
    );
}

// ------------------------------------------------------------------ Vi's n and hlsearch (vi/search.test.ts)

fn vi_find(rope: &Rope, pattern: &str, from: Pos, backward: bool, count: usize) -> Option<Jump> {
    find_match(rope, &vi(pattern, CaseMode::Smart), from, backward, count)
        .unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn find_match_goes_to_the_next_match_not_the_one_it_stands_on() {
    let rope = Rope::new("foo bar\nbaz foo\nfoo");
    assert_eq!(
        vi_find(&rope, "foo", p(0, 0), false, 1),
        Some(Jump {
            range: range((1, 4), (1, 7)),
            wrapped: false
        })
    );
}

#[test]
fn find_match_goes_backwards() {
    let rope = Rope::new("foo bar\nbaz foo\nfoo");
    assert_eq!(
        vi_find(&rope, "foo", p(2, 0), true, 1).map(|j| j.range.start),
        Some(p(1, 4))
    );
}

#[test]
fn find_match_wraps_around_the_end_and_says_so() {
    let rope = Rope::new("foo bar\nbaz foo\nfoo");
    assert_eq!(
        vi_find(&rope, "foo", p(2, 0), false, 1),
        Some(Jump {
            range: range((0, 0), (0, 3)),
            wrapped: true
        })
    );
    let back = vi_find(&rope, "foo", p(0, 0), true, 1);
    assert_eq!(
        back.map(|j| (j.range.start, j.wrapped)),
        Some((p(2, 0), true))
    );
}

#[test]
fn find_match_counts() {
    let rope = Rope::new("foo bar\nbaz foo\nfoo");
    assert_eq!(
        vi_find(&rope, "foo", p(0, 0), false, 3).map(|j| j.range.start),
        Some(p(0, 0))
    );
}

#[test]
fn find_match_finds_a_lone_match_again_after_going_all_the_way_round() {
    let rope = Rope::new("a x b");
    let found = vi_find(&rope, "x", p(0, 2), false, 1);
    assert_eq!(
        found.map(|j| (j.range.start, j.wrapped)),
        Some((p(0, 2), true))
    );
}

#[test]
fn find_match_is_none_when_the_pattern_is_nowhere() {
    let rope = Rope::new("foo bar\nbaz foo\nfoo");
    assert_eq!(vi_find(&rope, "nope", p(0, 0), false, 1), None);
}

#[test]
fn find_match_remembers_a_wrap_even_once_it_stops_wrapping() {
    let rope = Rope::new("foo bar\nbaz foo\nfoo");
    assert_eq!(
        vi_find(&rope, "foo", p(0, 0), true, 2),
        Some(Jump {
            range: range((1, 4), (1, 7)),
            wrapped: true
        })
    );
}

#[test]
fn matches_in_lists_the_non_empty_matches_of_the_lines_asked_for() {
    let rope = Rope::new("a a\nb\na");
    let marks =
        matches_in(&rope, &vi("a", CaseMode::Smart), 0, 5, MAX_PER_LINE).unwrap_or_default();
    assert_eq!(marks, vec![(0, vec![0..1, 2..3]), (2, vec![0..1])]);
    let empty =
        matches_in(&rope, &vi("x*", CaseMode::Smart), 0, 2, MAX_PER_LINE).unwrap_or_default();
    assert_eq!(empty, LineMarks::new());
}

// ------------------------------------------------------------------ jumping over found matches (jump.test.ts)

fn found(text: &str, pattern: &str) -> (Rope, Vec<MatchSpan>) {
    let rope = Rope::new(text);
    let all = all_matches(rope.text(), &vi(pattern, CaseMode::Smart), 1000).unwrap_or_default();
    (rope, all.spans)
}

#[test]
fn jump_to_goes_to_the_next_match_after_the_cursor() {
    let (rope, spans) = found("foo foo\nfoo", "foo");
    assert_eq!(
        jump_to(&rope, &spans, p(0, 0), false, 1),
        Some(Jump {
            range: range((0, 4), (0, 7)),
            wrapped: false
        })
    );
    assert_eq!(
        jump_to(&rope, &spans, p(0, 4), false, 1).map(|j| j.range.start),
        Some(p(1, 0))
    );
}

#[test]
fn jump_to_wraps_around_both_ends_and_says_so() {
    let (rope, spans) = found("foo\nbar\nfoo", "foo");
    assert_eq!(
        jump_to(&rope, &spans, p(2, 0), false, 1),
        Some(Jump {
            range: range((0, 0), (0, 3)),
            wrapped: true
        })
    );
    assert_eq!(
        jump_to(&rope, &spans, p(0, 0), true, 1),
        Some(Jump {
            range: range((2, 0), (2, 3)),
            wrapped: true
        })
    );
    assert_eq!(
        jump_to(&rope, &spans, p(2, 0), true, 1).map(|j| j.range.start),
        Some(p(0, 0))
    );
}

#[test]
fn jump_to_counts() {
    let (rope, spans) = found("a a a a", "a");
    assert_eq!(
        jump_to(&rope, &spans, p(0, 0), false, 3).map(|j| j.range.start),
        Some(p(0, 6))
    );
    assert_eq!(
        jump_to(&rope, &spans, p(0, 0), false, 5),
        Some(Jump {
            range: range((0, 2), (0, 3)),
            wrapped: true
        })
    );
}

#[test]
fn jump_to_is_none_without_a_match() {
    let (rope, spans) = found("abc", "z");
    assert_eq!(jump_to(&rope, &spans, p(0, 0), false, 1), None);
}

#[test]
fn jump_to_reaches_a_match_across_a_line_break() {
    let (rope, spans) = found("ab\ncd\nab\ncd", r"b\nc");
    assert_eq!(
        jump_to(&rope, &spans, p(0, 0), false, 1),
        Some(Jump {
            range: range((0, 1), (1, 1)),
            wrapped: false
        })
    );
}

#[test]
fn match_around_finds_the_match_a_position_lies_in() {
    let (rope, spans) = found("x abc y", "abc");
    assert_eq!(
        match_around(&rope, &spans, p(0, 3)),
        Some(range((0, 2), (0, 5)))
    );
    assert_eq!(
        match_around(&rope, &spans, p(0, 2)),
        Some(range((0, 2), (0, 5)))
    );
    assert_eq!(match_around(&rope, &spans, p(0, 5)), None);
    assert_eq!(match_around(&rope, &spans, p(0, 0)), None);
}

#[test]
fn matches_on_lines_lists_the_matches_of_the_lines_asked_for() {
    let (rope, spans) = found("ab ab\nx\nab", "ab");
    assert_eq!(
        matches_on_lines(&rope, &spans, 0, 1, MAX_PER_LINE),
        vec![(0, vec![0..2, 3..5])]
    );
    assert_eq!(
        matches_on_lines(&rope, &spans, 2, 9, MAX_PER_LINE),
        vec![(2, vec![0..2])]
    );
}

#[test]
fn matches_on_lines_shows_a_match_across_a_break_on_each_line_even_from_above() {
    let (rope, spans) = found("xab\ncdy", r"ab\ncd");
    assert_eq!(
        matches_on_lines(&rope, &spans, 0, 1, MAX_PER_LINE),
        vec![(0, vec![1..3]), (1, vec![0..2])]
    );
    assert_eq!(
        matches_on_lines(&rope, &spans, 1, 1, MAX_PER_LINE),
        vec![(1, vec![0..2])]
    );
}

#[test]
fn matches_on_lines_leaves_out_empty_matches() {
    let (rope, spans) = found("abc", "x*");
    assert_eq!(
        matches_on_lines(&rope, &spans, 0, 0, MAX_PER_LINE),
        LineMarks::new()
    );
}

#[test]
fn all_matches_counts_past_the_limit() {
    let all = all_matches("a a a", &vi("a", CaseMode::Smart), 2).unwrap_or_default();
    assert_eq!((all.spans.len(), all.count, all.truncated), (2, 3, true));
}

// ------------------------------------------------------------------ the find bar (findModel.test.ts)

fn status_of(model: &mut FindModel, doc: &mut Document, mode: FindMode) -> FindStatus {
    model.status(doc, mode)
}

fn found_status(count: usize, index: Option<usize>) -> FindStatus {
    FindStatus::Found {
        count,
        truncated: false,
        index,
    }
}

fn count_of(status: &FindStatus) -> Option<usize> {
    match status {
        FindStatus::Found { count, .. } => Some(*count),
        _ => None,
    }
}

fn index_of(status: &FindStatus) -> Option<usize> {
    match status {
        FindStatus::Found { index, .. } => *index,
        _ => None,
    }
}

#[test]
fn shows_the_first_match_from_where_the_bar_opened_while_typing_and_counts() {
    let mut doc = doc_from("foo bar |foo baz foo");
    let mut model = FindModel::new();
    model.show(&mut doc, NORMAL);
    let _ = model.set_query(&mut doc, NORMAL, "fo");
    assert_eq!(show(&doc), "foo bar ^fo|o baz foo");
    let _ = model.set_query(&mut doc, NORMAL, "foo");
    assert_eq!(show(&doc), "foo bar ^foo| baz foo");
    assert_eq!(
        status_of(&mut model, &mut doc, NORMAL),
        found_status(3, Some(1))
    );
}

#[test]
fn takes_a_one_line_selection_as_the_query_and_a_longer_one_as_the_scope() {
    let mut one = doc_from("a ^foo| b");
    let mut model = FindModel::new();
    model.show(&mut one, NORMAL);
    assert_eq!(model.query(), "foo");

    let mut many = doc_from("x\n^foo\nfoo|\nfoo");
    let mut model = FindModel::new();
    model.show(&mut many, NORMAL);
    assert_eq!(model.query(), "");
    let _ = model.set_query(&mut many, NORMAL, "foo");
    assert_eq!(count_of(&status_of(&mut model, &mut many, NORMAL)), Some(2));
    let _ = model.hide(&mut many);
}

#[test]
fn goes_forward_and_back_wrapping_round_and_saying_so() {
    let mut doc = doc_from("|a1 a2 a3");
    let mut model = FindModel::new();
    let _ = model.set_query(&mut doc, NORMAL, "a");
    assert_eq!(doc.selection().anchor, p(0, 0));
    let _ = model.next(&mut doc, NORMAL, false);
    assert_eq!(doc.selection().anchor, p(0, 3));
    let _ = model.next(&mut doc, NORMAL, false);
    let wrapped = model.next(&mut doc, NORMAL, false);
    assert_eq!(doc.selection().anchor, p(0, 0));
    assert_eq!(wrapped.message, Some(FindMessage::WrappedToStart));
    let back = model.next(&mut doc, NORMAL, true);
    assert_eq!(doc.selection().anchor, p(0, 6));
    assert_eq!(back.message, Some(FindMessage::WrappedToEnd));
    assert_eq!(back.reached, Some(range((0, 6), (0, 7))));
}

#[test]
fn reports_a_broken_pattern_and_finds_nothing() {
    let mut doc = doc_from("|abc");
    let mut model = FindModel::new();
    let _ = model.set_options(&mut doc, NORMAL, regex_opts());
    let _ = model.set_query(&mut doc, NORMAL, "(");
    assert!(matches!(
        status_of(&mut model, &mut doc, NORMAL),
        FindStatus::Error(FindError::Invalid(_))
    ));
    assert!(!model.valid());
}

#[test]
fn replaces_the_current_match_and_moves_on_never_into_the_replacement() {
    let mut doc = doc_from("|a a a");
    let mut model = FindModel::new();
    let _ = model.set_query(&mut doc, NORMAL, "a");
    "aa".clone_into(&mut model.replacement);
    let _ = model.replace_one(&mut doc, NORMAL, Millis(0));
    assert_eq!(doc.rope().text(), "aa a a");
    assert_eq!(show(&doc), "aa ^a| a");
    let _ = model.replace_one(&mut doc, NORMAL, Millis(0));
    let _ = model.replace_one(&mut doc, NORMAL, Millis(0));
    assert_eq!(doc.rope().text(), "aa aa aa");
}

#[test]
fn replaces_off_a_match_by_first_going_to_one() {
    let mut doc = doc_from("x |y a");
    let mut model = FindModel::new();
    let _ = model.set_query(&mut doc, NORMAL, "a");
    doc.set_selection(Selection::cursor(p(0, 0)), false);
    "b".clone_into(&mut model.replacement);
    let _ = model.replace_one(&mut doc, NORMAL, Millis(0));
    assert_eq!(doc.rope().text(), "x y a");
    assert_eq!(selected(&doc), "a");
}

#[test]
fn replaces_all_with_groups_and_kept_case_as_one_undo_step() {
    let mut doc = doc_from("|Foo=1\nfoo=2\nFOO=3");
    let mut model = FindModel::new();
    let options = FindOptions {
        preserve_case: true,
        ..regex_opts()
    };
    let _ = model.set_options(&mut doc, NORMAL, options);
    let _ = model.set_query(&mut doc, NORMAL, r"(foo)=(\d)");
    "bar-$2".clone_into(&mut model.replacement);
    let outcome = model.replace_all(&mut doc, NORMAL, Millis(0));
    assert_eq!(doc.rope().text(), "Bar-1\nbar-2\nBAR-3");
    assert_eq!(
        outcome.map(|o| o.message),
        Ok(Some(FindMessage::Replaced(3)))
    );
    assert_eq!(doc.undo(), Ok(true));
    assert_eq!(doc.rope().text(), "Foo=1\nfoo=2\nFOO=3");
}

#[test]
fn replaces_with_a_caret_as_the_line_sees_it() {
    let mut doc = doc_from("|ab\nab");
    let mut model = FindModel::new();
    let _ = model.set_options(&mut doc, NORMAL, regex_opts());
    let _ = model.set_query(&mut doc, NORMAL, "^a");
    "X".clone_into(&mut model.replacement);
    let _ = model.replace_all(&mut doc, NORMAL, Millis(0));
    assert_eq!(doc.rope().text(), "Xb\nXb");
}

#[test]
fn replaces_with_lookbehind_and_groups_as_the_line_sees_them() {
    let mut doc = doc_from("|x=1 y=2\ny=3");
    let mut model = FindModel::new();
    let _ = model.set_options(&mut doc, NORMAL, regex_opts());
    let _ = model.set_query(&mut doc, NORMAL, r"(?<=y=)(\d)");
    "<$1>".clone_into(&mut model.replacement);
    let _ = model.replace_all(&mut doc, NORMAL, Millis(0));
    assert_eq!(doc.rope().text(), "x=1 y=<2>\ny=<3>");
}

#[test]
fn keeps_to_the_scope_which_follows_the_edits() {
    let mut doc = doc_from("a\n^a a\na|\na");
    let mut model = FindModel::new();
    let _ = model.toggle_scope(&mut doc, NORMAL);
    assert_eq!(model.scope(), Some(range((1, 0), (2, 1))));
    let _ = model.set_query(&mut doc, NORMAL, "a");
    assert_eq!(count_of(&status_of(&mut model, &mut doc, NORMAL)), Some(3));
    "bb".clone_into(&mut model.replacement);
    let _ = model.replace_all(&mut doc, NORMAL, Millis(0));
    assert_eq!(doc.rope().text(), "a\nbb bb\nbb\na");
    assert_eq!(model.scope(), Some(range((1, 0), (2, 2))));
    let _ = model.hide(&mut doc);
}

#[test]
fn will_not_scope_without_a_selection() {
    let mut doc = doc_from("a |b");
    let mut model = FindModel::new();
    let outcome = model.toggle_scope(&mut doc, NORMAL);
    assert_eq!(model.scope(), None);
    assert_eq!(outcome.message, Some(FindMessage::SelectFirst));
}

#[test]
fn turns_every_match_into_a_cursor_the_one_from_the_cursor_on_being_the_main_one() {
    let mut doc = doc_from("x a |a a");
    let mut model = FindModel::new();
    let _ = model.set_query(&mut doc, NORMAL, "a");
    doc.set_selection(Selection::cursor(p(0, 3)), false);
    let _ = model.select_all(&mut doc, NORMAL);
    let cols: Vec<usize> = all_selections(&doc).iter().map(|s| s.anchor.col).collect();
    assert_eq!(cols, [4, 2, 6]);
}

#[test]
fn in_vi_mode_puts_the_cursor_on_a_matchs_start_and_makes_no_cursors() {
    let mut doc = doc_from("|x ab ab");
    let mut model = FindModel::new();
    let _ = model.set_query(&mut doc, VI, "ab");
    assert_eq!(doc.selection(), Selection::cursor(p(0, 2)));
    assert_eq!(index_of(&status_of(&mut model, &mut doc, VI)), Some(0));
    let _ = model.next(&mut doc, VI, false);
    assert_eq!(doc.selection().head, p(0, 5));
    let refused = model.select_all(&mut doc, VI);
    assert_eq!(refused.message, Some(FindMessage::CursorsNeedNormalMap));
    assert_eq!(doc.extra(), &[] as &[Selection]);
    "c".clone_into(&mut model.replacement);
    let _ = model.replace_one(&mut doc, VI, Millis(0));
    assert_eq!(doc.rope().text(), "x ab c");
}

#[test]
fn makes_the_query_the_last_search_when_it_is_used_not_while_it_is_typed() {
    let mut doc = doc_from("|a");
    let mut model = FindModel::new();
    assert!(!model.set_query(&mut doc, NORMAL, "a").commit);
    assert!(model.next(&mut doc, NORMAL, false).commit);
    assert!(model.hide(&mut doc).commit);
}

#[test]
fn command_e_takes_the_word_at_the_cursor_as_literal_text() {
    let mut doc = doc_from("foo.b|ar");
    let mut model = FindModel::new();
    let _ = model.set_options(&mut doc, NORMAL, regex_opts());
    assert!(model.use_selection(&mut doc).commit);
    assert_eq!(model.query(), "bar");

    let mut dotted = doc_from("^a.b| c");
    let mut model = FindModel::new();
    let _ = model.set_options(&mut dotted, NORMAL, regex_opts());
    let _ = model.use_selection(&mut dotted);
    assert_eq!(model.query(), r"a\.b");
}

#[test]
fn command_e_does_nothing_without_a_word_at_the_cursor() {
    let mut doc = doc_from("|");
    let mut model = FindModel::new();
    let _ = model.use_selection(&mut doc);
    assert_eq!(model.query(), "");
}

#[test]
fn replaces_matches_spanning_a_line_break_moving_between_them() {
    let mut doc = doc_from("|a\nb\na\nb");
    let mut model = FindModel::new();
    let _ = model.set_options(&mut doc, NORMAL, regex_opts());
    let _ = model.set_query(&mut doc, NORMAL, r"a\nb");
    "X".clone_into(&mut model.replacement);
    // The search while typing already selected the first match, so this replaces it directly.
    let _ = model.replace_one(&mut doc, NORMAL, Millis(0));
    assert_eq!(doc.rope().text(), "X\na\nb");
    let _ = model.replace_one(&mut doc, NORMAL, Millis(0));
    assert_eq!(doc.rope().text(), "X\nX");
}

#[test]
fn replaces_every_match_spanning_a_line_break_in_one_go() {
    let mut doc = doc_from("|a\nb\na\nb");
    let mut model = FindModel::new();
    let _ = model.set_options(&mut doc, NORMAL, regex_opts());
    let _ = model.set_query(&mut doc, NORMAL, r"a\nb");
    "X".clone_into(&mut model.replacement);
    let outcome = model.replace_all(&mut doc, NORMAL, Millis(0));
    assert_eq!(doc.rope().text(), "X\nX");
    assert_eq!(
        outcome.map(|o| o.message),
        Ok(Some(FindMessage::Replaced(2)))
    );
}

#[test]
fn steps_through_empty_matches_one_position_at_a_time() {
    let mut doc = doc_from("|aaa");
    let mut model = FindModel::new();
    let _ = model.set_options(&mut doc, NORMAL, regex_opts());
    let _ = model.set_query(&mut doc, NORMAL, "x*");
    assert_eq!(
        status_of(&mut model, &mut doc, NORMAL),
        found_status(4, Some(0))
    );
    let _ = model.next(&mut doc, NORMAL, false);
    assert_eq!(doc.selection().anchor, p(0, 1));
    assert_eq!(index_of(&status_of(&mut model, &mut doc, NORMAL)), Some(1));
    let _ = model.next(&mut doc, NORMAL, false);
    assert_eq!(doc.selection().anchor, p(0, 2));
}

#[test]
fn replaces_every_empty_match_without_looping_forever() {
    let mut doc = doc_from("|aaa");
    let mut model = FindModel::new();
    let _ = model.set_options(&mut doc, NORMAL, regex_opts());
    let _ = model.set_query(&mut doc, NORMAL, "x*");
    "-".clone_into(&mut model.replacement);
    let _ = model.replace_all(&mut doc, NORMAL, Millis(0));
    assert_eq!(doc.rope().text(), "-a-a-a-");
}

#[test]
fn in_vi_mode_an_empty_match_at_the_cursor_counts_as_current() {
    let mut doc = doc_from("|aaa");
    let mut model = FindModel::new();
    let _ = model.set_options(&mut doc, VI, regex_opts());
    let _ = model.set_query(&mut doc, VI, "x*");
    assert_eq!(index_of(&status_of(&mut model, &mut doc, VI)), Some(0));
}

#[test]
fn next_finds_the_match_after_an_arbitrary_selection() {
    let mut doc = doc_from("x a y a z");
    let mut model = FindModel::new();
    let _ = model.set_query(&mut doc, NORMAL, "a");
    doc.set_selection(
        Selection {
            anchor: p(0, 4),
            head: p(0, 5),
        },
        false,
    );
    let _ = model.next(&mut doc, NORMAL, false);
    assert_eq!(doc.selection().anchor, p(0, 6));
}

#[test]
fn next_backward_finds_the_match_before_an_arbitrary_selection() {
    let mut doc = doc_from("x a y a z");
    let mut model = FindModel::new();
    let _ = model.set_query(&mut doc, NORMAL, "a");
    doc.set_selection(
        Selection {
            anchor: p(0, 4),
            head: p(0, 5),
        },
        false,
    );
    let _ = model.next(&mut doc, NORMAL, true);
    assert_eq!(doc.selection().anchor, p(0, 2));
}

#[test]
fn next_backward_from_inside_a_match_lands_on_its_own_start() {
    let mut doc = doc_from("z ab z ab z");
    let mut model = FindModel::new();
    let _ = model.set_query(&mut doc, NORMAL, "ab");
    doc.set_selection(Selection::cursor(p(0, 3)), false);
    let _ = model.next(&mut doc, NORMAL, true);
    assert_eq!(doc.selection().anchor, p(0, 2));
}

#[test]
fn shifts_the_scope_when_an_edit_lands_before_it_on_the_same_line() {
    let mut doc = doc_from("abc ^def|ghi");
    let mut model = FindModel::new();
    let _ = model.toggle_scope(&mut doc, NORMAL);
    assert_eq!(model.scope(), Some(range((0, 4), (0, 7))));
    edit(&mut doc, Range::at(p(0, 0)), "XY", p(0, 2));
    let _ = model.status(&mut doc, NORMAL);
    assert_eq!(model.scope(), Some(range((0, 6), (0, 9))));
    let _ = model.hide(&mut doc);
}

#[test]
fn collapses_the_scopes_start_into_an_edit_that_spans_across_it() {
    let mut doc = doc_from("abc ^def|ghi");
    let mut model = FindModel::new();
    let _ = model.toggle_scope(&mut doc, NORMAL);
    edit(&mut doc, range((0, 2), (0, 7)), "Q", p(0, 3));
    let _ = model.status(&mut doc, NORMAL);
    assert_eq!(model.scope(), Some(range((0, 3), (0, 3))));
    let _ = model.hide(&mut doc);
}

#[test]
fn refuses_select_all_on_more_matches_than_can_become_cursors() {
    let mut doc = doc_from(&format!("|{}", "a ".repeat(10_001)));
    let mut model = FindModel::new();
    let _ = model.set_query(&mut doc, NORMAL, "a");
    assert_eq!(
        status_of(&mut model, &mut doc, NORMAL),
        found_status(10_001, Some(0))
    );
    let outcome = model.select_all(&mut doc, NORMAL);
    assert_eq!(
        outcome.message,
        Some(FindMessage::TooManyCursors(MAX_FIND_CURSORS))
    );
}

#[test]
fn keeps_the_cursors_while_a_query_is_typed_and_goes_to_one_match_on_a_jump() {
    let mut doc = doc_from("|a b a b");
    doc.set_selections(
        Selection {
            anchor: p(0, 0),
            head: p(0, 1),
        },
        &[Selection {
            anchor: p(0, 4),
            head: p(0, 5),
        }],
        false,
    );
    let mut model = FindModel::new();
    let typed = model.set_query(&mut doc, NORMAL, "b");
    assert_eq!(typed.reached, None);
    assert_eq!(doc.extra().len(), 1);
    assert_eq!(count_of(&status_of(&mut model, &mut doc, NORMAL)), Some(2));
    let _ = model.next(&mut doc, NORMAL, false);
    assert_eq!(doc.extra(), &[] as &[Selection]);
    assert_eq!(selected(&doc), "b");
}

#[test]
fn draws_the_matches_of_the_lines_on_screen_and_the_current_one() {
    let mut doc = doc_from("|ab\nx ab");
    let mut model = FindModel::new();
    let _ = model.set_query(&mut doc, NORMAL, "ab");
    let drawn = model.highlights(&mut doc, NORMAL, 0, 9);
    assert_eq!(drawn.matches, vec![(0, vec![0..2]), (1, vec![2..4])]);
    assert_eq!(drawn.current, Some(range((0, 0), (0, 2))));
    assert_eq!(drawn.scope, None);
}

#[test]
fn a_read_only_document_refuses_a_replacement() {
    let mut doc = doc_from("|a");
    doc.set_read_only(true);
    let mut model = FindModel::new();
    let _ = model.set_query(&mut doc, NORMAL, "a");
    "b".clone_into(&mut model.replacement);
    assert!(model.replace_all(&mut doc, NORMAL, Millis(0)).is_err());
    assert!(model.replace_one(&mut doc, NORMAL, Millis(0)).is_err());
    assert_eq!(doc.rope().text(), "a");
}

// ------------------------------------------------------------------ truncated and outside searches

/// A result claiming only the first `a` of "a a" was kept, as a search with a limit of 1 would.
fn truncated(doc: &mut Document) -> SearchResult {
    let pattern = compiled("a", opts());
    let all = all_matches(doc.rope().text(), &pattern, 1).unwrap_or_default();
    SearchResult {
        revision: doc.revision(),
        key: pattern.key().to_owned(),
        found: Ok(std::sync::Arc::new(all)),
    }
}

#[test]
fn replace_all_runs_the_pattern_again_rather_than_trusting_kept_matches_alone() {
    let mut doc = doc_from("|a a");
    let mut model = FindModel::new();
    let _ = model.set_query(&mut doc, NORMAL, "a");
    model.accept(truncated(&mut doc));
    assert_eq!(
        status_of(&mut model, &mut doc, NORMAL),
        FindStatus::Found {
            count: 2,
            truncated: true,
            index: Some(0)
        }
    );
    "b".clone_into(&mut model.replacement);
    let _ = model.replace_all(&mut doc, NORMAL, Millis(0));
    assert_eq!(doc.rope().text(), "b b");
}

#[test]
fn refuses_select_all_when_not_every_match_was_kept() {
    let mut doc = doc_from("|a a");
    let mut model = FindModel::new();
    let _ = model.set_query(&mut doc, NORMAL, "a");
    model.accept(truncated(&mut doc));
    let outcome = model.select_all(&mut doc, NORMAL);
    assert_eq!(
        outcome.message,
        Some(FindMessage::TooManyCursors(MAX_FIND_CURSORS))
    );
}

#[test]
fn a_job_runs_elsewhere_and_its_result_counts_only_for_its_own_text() {
    let mut doc = doc_from("|a a");
    let mut model = FindModel::new();
    let _ = model.set_query(&mut doc, NORMAL, "a");
    // Typing searched already: no job left for this text.
    assert!(model.job(&doc).is_none());
    edit(&mut doc, Range::at(p(0, 3)), " a", p(0, 0));
    let job = model
        .job(&doc)
        .unwrap_or_else(|| panic!("a job for the new text"));
    let result = std::thread::spawn(move || job.run())
        .join()
        .unwrap_or_else(|_| panic!("the search thread"));
    model.accept(result);
    assert!(model.job(&doc).is_none());
    assert_eq!(count_of(&status_of(&mut model, &mut doc, NORMAL)), Some(3));
}

#[test]
fn a_result_older_than_the_kept_matches_is_dropped() {
    let mut doc = doc_from("|a a");
    let mut model = FindModel::new();
    let _ = model.set_query(&mut doc, NORMAL, "a");
    let old = model.job(&doc);
    assert!(old.is_none());
    let stale = truncated(&mut doc);
    edit(&mut doc, Range::at(p(0, 3)), " a", p(0, 0));
    assert_eq!(count_of(&status_of(&mut model, &mut doc, NORMAL)), Some(3));
    model.accept(stale);
    assert!(model.job(&doc).is_none());
    assert_eq!(count_of(&status_of(&mut model, &mut doc, NORMAL)), Some(3));
}

#[test]
fn a_pattern_too_expensive_is_reported_and_changes_nothing() {
    let text = format!("{}c", "a".repeat(40));
    let mut doc = doc_from(&format!("|{text}"));
    let mut model = FindModel::new();
    let _ = model.set_options(&mut doc, NORMAL, regex_opts());
    let _ = model.set_query(&mut doc, NORMAL, r"(a|aa)+\1b");
    "x".clone_into(&mut model.replacement);
    let _ = model.replace_all(&mut doc, NORMAL, Millis(0));
    assert_eq!(
        status_of(&mut model, &mut doc, NORMAL),
        FindStatus::Error(FindError::TooExpensive)
    );
    assert_eq!(doc.rope().text(), text);
}

// ------------------------------------------------------------------ replace all, at random

/// "Replace all" as a person would do it: every match, one at a time, from the last to the first.
fn replace_one_by_one(doc: &Document, pattern: &Pattern, replacement: &str) -> String {
    let rope = doc.rope().clone();
    let all = all_matches(rope.text(), pattern, usize::MAX).unwrap_or_default();
    let mut doc = doc.clone();
    for span in all.spans.iter().rev() {
        let r = Range::new(rope.pos_at(span.start), rope.pos_at(span.end));
        edit(&mut doc, r, replacement, r.start);
    }
    doc.rope().text().to_owned()
}

proptest! {
    #[test]
    fn replace_all_equals_replacing_one_by_one_and_undoes_in_one_step(
        text in "[ab\n ]{0,40}",
        query in prop::sample::select(vec!["a", "ab", "b+", "a*", r"\<a", r"a\nb", r"(a)\1"]),
        replacement in "[xy\n]{0,3}",
    ) {
        let mut doc = Document::new(&text, FOUR);
        let mut model = FindModel::new();
        let _ = model.set_options(&mut doc, NORMAL, regex_opts());
        let _ = model.set_query(&mut doc, NORMAL, query);
        model.replacement.clone_from(&replacement);
        let before = doc.rope().text().to_owned();
        let original = doc.clone();
        let _ = model.replace_all(&mut doc, NORMAL, Millis(0));
        let expected = replace_one_by_one(&original, &compiled(query, regex_opts()), &replacement);
        prop_assert_eq!(doc.rope().text(), expected.as_str());
        if doc.can_undo() {
            prop_assert_eq!(doc.undo(), Ok(true));
        }
        prop_assert_eq!(doc.rope().text(), before.as_str());
    }
}

// ------------------------------------------------------------------ whole words of plain text, the quick way

#[test]
fn a_whole_word_of_plain_text_is_searched_the_quick_way() {
    let quick = |pattern: &str| vi(pattern, CaseMode::Smart).word().is_some();
    assert!(quick(r"\<foo\>"));
    assert!(quick(r"\<(?:a\.b)\>\C"));
    assert!(quick(&word_pattern("über")));
    assert!(quick(&vi_pattern_for(
        "a+b",
        FindOptions {
            whole_word: true,
            ..opts()
        }
    )));
    assert!(!quick(r"\<a|b\>"));
    assert!(!quick(r"\<a\d\>"));
    assert!(!quick(r"\<(?:a)|(?:b)\>"));
    assert!(!quick(r"foo"));
    assert!(!quick(r"\<\>"));
}

#[test]
fn the_quick_way_passes_a_place_that_is_no_word_by_one_character() {
    // "aa" at 0 is inside "aaa"; the next try starts at 1, not 2, and still finds no word — then the one at 4.
    assert_eq!(spans("aaa aa", &vi(r"\<aa\>", CaseMode::Smart)), [(4, 6)]);
    assert_eq!(spans("é aé", &vi(r"\<é\>", CaseMode::Smart)), [(0, 2)]);
}

proptest! {
    #[test]
    fn the_quick_way_finds_what_the_engine_finds(
        text in "[ab_äé\u{301}²\n -]{0,30}",
        query in "[ab_ä\u{301}.-]{1,3}",
        case_sensitive in any::<bool>(),
    ) {
        let options = FindOptions { whole_word: true, case_sensitive, ..opts() };
        let quick = compiled(&query, options);
        prop_assume!(quick.word().is_some());
        let slow = quick.clone().without_word();
        prop_assert_eq!(
            all_matches(&text, &quick, usize::MAX).map(|m| m.spans),
            all_matches(&text, &slow, usize::MAX).map(|m| m.spans)
        );
        for line in text.split('\n') {
            prop_assert_eq!(line_matches(line, &quick, usize::MAX), line_matches(line, &slow, usize::MAX));
        }
    }
}

#[test]
fn a_limit_of_nothing_finds_nothing() {
    assert_eq!(
        line_matches("aaa", &vi("a", CaseMode::Smart), 0),
        Ok(Vec::new())
    );
    let rope = Rope::new("a\na");
    assert_eq!(
        matches_in(&rope, &vi("a", CaseMode::Smart), 0, 9, 0),
        Ok(LineMarks::new())
    );
}

#[test]
fn a_capital_is_a_letter_not_an_uppercase_sign() {
    assert!(!from_vi_pattern("Ⅰⓐ", opts()).1.case_sensitive);
    assert!(from_vi_pattern("Ä", opts()).1.case_sensitive);
}

#[test]
fn the_scope_gives_its_bookmark_back_however_it_ends() {
    let mut doc = doc_from("^a a\na|");
    let mut model = FindModel::new();
    let _ = model.toggle_scope(&mut doc, NORMAL);
    assert!(doc.is_followed());
    let _ = model.toggle_scope(&mut doc, NORMAL);
    assert!(!doc.is_followed());

    doc.set_selection(
        Selection {
            anchor: p(0, 0),
            head: p(1, 1),
        },
        false,
    );
    let _ = model.toggle_scope(&mut doc, NORMAL);
    let _ = model.hide(&mut doc);
    assert!(!doc.is_followed());

    doc.set_selection(
        Selection {
            anchor: p(0, 0),
            head: p(1, 1),
        },
        false,
    );
    model.show(&mut doc, NORMAL);
    assert!(doc.is_followed());
    let _ = model.set_query(&mut doc, NORMAL, "a");
    let _ = model.select_all(&mut doc, NORMAL);
    assert!(!doc.is_followed());
}
