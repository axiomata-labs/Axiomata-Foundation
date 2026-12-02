//! The cases of `folds.test.ts`: `j`/`k` step over a closed fold, linewise operators take it whole.

use super::Vi;
use crate::fold::{FoldRange, FoldState};
use crate::vi::machine::{FoldAction, ViEffect, ViMode};

const TEXT: &str = "|a\nb {\n  c\n  d\n}\ne";

/// A machine on `marked` with the given folds closed.
fn folded(marked: &str, closed: &[(usize, usize)]) -> Vi {
    let mut v = Vi::new(marked);
    let mut folds = FoldState::following(&mut v.doc);
    for &(start, end) in closed {
        folds.close(&mut v.doc, FoldRange::new(start, end));
    }
    v.folds = Some(folds);
    v
}

fn closed(v: &mut Vi) -> Vec<FoldRange> {
    let Vi { doc, folds, .. } = v;
    folds.as_mut().map_or_default(|f| f.closed(doc).to_vec())
}

fn line(v: &Vi) -> usize {
    v.doc.selection().head.line
}

#[test]
fn j_and_k_count_a_closed_fold_as_one_line() {
    let mut v = folded(TEXT, &[(1, 4)]);
    v.keys("jj");
    assert_eq!(v.show(), "a\nb {\n  c\n  d\n}\n|e");
    v.keys("k");
    assert_eq!(v.show(), "a\n|b {\n  c\n  d\n}\ne");
    v.keys("gg2j");
    assert_eq!(v.show(), "a\nb {\n  c\n  d\n}\n|e");
}

#[test]
fn dd_on_a_folded_header_deletes_the_whole_fold() {
    let mut v = folded("a\n|b {\n  c\n}\ne", &[(1, 3)]);
    v.keys("dd");
    assert_eq!(v.show(), "a\n|e");
    assert_eq!(closed(&mut v), []);
    v.keys("P");
    assert_eq!(v.show(), "a\n|b {\n  c\n}\ne");
}

#[test]
fn yanking_over_or_on_a_fold_takes_all_of_it() {
    let mut v = folded("|a\nb {\n  c\n}\ne", &[(1, 3)]);
    v.keys("yjGp");
    assert_eq!(v.show(), "a\nb {\n  c\n}\ne\n|a\nb {\n  c\n}");
    let mut v = folded("a\n|b {\n  c\n}\ne", &[(1, 3)]);
    v.keys("yyGp");
    assert_eq!(v.show(), "a\nb {\n  c\n}\ne\n|b {\n  c\n}");
}

#[test]
fn z_commands_ask_the_view_to_fold() {
    let mut v = folded(TEXT, &[(1, 4)]);
    v.keys("zczozazMzR");
    let actions = [
        FoldAction::Close,
        FoldAction::Open,
        FoldAction::Toggle,
        FoldAction::CloseAll,
        FoldAction::OpenAll,
    ];
    assert_eq!(v.effects, actions.map(ViEffect::Fold));
}

#[test]
fn k_from_under_a_fold_lands_on_its_header_at_the_goal_column() {
    let mut v = folded("a\nbbb {\n  c\n}\ne|ee", &[(1, 3)]);
    v.keys("k");
    assert_eq!(v.show(), "a\nb|bb {\n  c\n}\neee");
    v.keys("k");
    assert_eq!(v.show(), "|a\nbbb {\n  c\n}\neee");
}

#[test]
fn a_count_past_either_end_stops_at_the_last_or_first_shown_line() {
    let mut v = folded(TEXT, &[(1, 4)]);
    v.keys("9j");
    assert_eq!(v.show(), "a\nb {\n  c\n  d\n}\n|e");
    v.keys("9k");
    assert_eq!(v.show(), "|a\nb {\n  c\n  d\n}\ne");
}

#[test]
fn j_on_a_fold_that_ends_the_text_fails_and_a_count_stops_on_the_header() {
    let mut v = folded("|a\nb {\n  c\n}", &[(1, 3)]);
    v.keys("j");
    assert_eq!(v.show(), "a\n|b {\n  c\n}");
    v.keys("j");
    assert_eq!(v.show(), "a\n|b {\n  c\n}");
    v.keys("gg5j");
    assert_eq!(v.show(), "a\n|b {\n  c\n}");
}

#[test]
fn steps_over_two_folds_side_by_side_one_at_a_time() {
    let mut v = folded("|a\nb\n c\nd\n e\nf", &[(1, 2), (3, 4)]);
    for want in [1, 3, 5] {
        v.keys("j");
        assert_eq!(line(&v), want);
    }
    v.keys("2k");
    assert_eq!(line(&v), 1);
}

#[test]
fn dj_and_dk_take_the_fold_and_the_line_beyond() {
    let mut v = folded("a\n|b {\n  c\n}\ne\nf", &[(1, 3)]);
    v.keys("dj");
    assert_eq!(v.show(), "a\n|f");
    let mut v = folded("a\nb {\n  c\n}\n|e\nf", &[(1, 3)]);
    v.keys("dk");
    assert_eq!(v.show(), "a\n|f");
}

#[test]
fn shifting_a_folded_header_shifts_the_fold_and_keeps_it_closed() {
    let mut v = folded("a\n|b {\n  c\n}\ne", &[(1, 3)]);
    v.keys(">>");
    // The shift width is the indentation the text itself uses (two spaces).
    assert_eq!(v.text(), "a\n  b {\n    c\n  }\ne");
    assert_eq!(line(&v), 1);
    assert_eq!(closed(&mut v), [FoldRange::new(1, 3)]);
}

#[test]
fn cc_on_a_folded_header_changes_the_whole_fold() {
    let mut v = folded("a\n|b {\n  c\n}\ne", &[(1, 3)]);
    v.keys("cc");
    assert_eq!(v.show(), "a\n|\ne");
    assert_eq!(v.m.mode(), ViMode::Insert);
    assert_eq!(closed(&mut v), []);
}

#[test]
fn without_folds_j_and_k_count_lines() {
    let mut v = Vi::new(TEXT);
    v.keys("2j");
    assert_eq!(line(&v), 2);
    v.keys("9j");
    assert_eq!(line(&v), 5);
}

#[test]
fn o_and_p_on_a_folded_header_go_below_the_whole_fold() {
    let mut v = folded("a\n|b {\n  c\n}\ne", &[(1, 3)]);
    v.keys("ox<Esc>");
    assert_eq!(v.show(), "a\nb {\n  c\n}\n|x\ne");
    assert_eq!(closed(&mut v), [FoldRange::new(1, 3)]);
    let mut v = folded("|a\nb {\n  c\n}\ne", &[(1, 3)]);
    v.keys("yyjp");
    assert_eq!(v.show(), "a\nb {\n  c\n}\n|a\ne");
}

#[test]
fn screen_motions_a_bare_g_and_paging_land_on_a_header() {
    let mut v = folded(TEXT, &[(4, 5)]);
    v.keys("G");
    assert_eq!(line(&v), 4);
    let mut v = folded(TEXT, &[(1, 3)]);
    v.keys("3H");
    assert_eq!(line(&v), 4);
    let mut v = folded(TEXT, &[(3, 5)]);
    v.keys("M");
    assert_eq!(line(&v), 3);
    let mut v = folded(TEXT, &[(1, 3)]);
    v.keys("2<C-d>");
    assert_eq!(line(&v), 1);
}
