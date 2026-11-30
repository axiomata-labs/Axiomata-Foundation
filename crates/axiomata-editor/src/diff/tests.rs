//! The diff view's cases from Axiomata-OS `editor/diff/diff.test.ts`, the random checks of D6, and the view's own
//! (D10–D12). The TS's action-id round trips have no counterpart: buttons are enums now (D3).

use proptest::prelude::*;

use super::*;
use crate::commands::{Command, run};
use crate::error::EditError;
use crate::layout::{
    DecorKind, Decorations, FoldAction, HunkAction, Label, LineAction, LineMark, MarkKind, Note,
};
use crate::multicursor::Dir;
use crate::position::{Pos, Selection};
use crate::rope::Rope;

fn lines(n: usize) -> Vec<String> {
    (1..=n).map(|i| format!("l{i}")).collect()
}

fn rope(lines: &[String]) -> Rope {
    Rope::new(&lines.join("\n"))
}

fn line(kind: LineKind, old: Option<usize>, new: Option<usize>, text: &str) -> DiffLine {
    DiffLine {
        kind,
        old_line: old,
        new_line: new,
        text: text.to_owned(),
    }
}

/// A diff of a 30-line file where line 15 changed, as git would send it.
fn mid_file_hunk() -> Hunk {
    use LineKind::{Add, Context, Remove};
    Hunk {
        header: "@@ -12,7 +12,7 @@ fn middle".to_owned(),
        lines: vec![
            line(Context, Some(12), Some(12), "l12"),
            line(Context, Some(13), Some(13), "l13"),
            line(Context, Some(14), Some(14), "l14"),
            line(Remove, Some(15), None, "let a = 1;"),
            line(Add, None, Some(15), "let a = 2;"),
            line(Context, Some(16), Some(16), "l16"),
            line(Context, Some(17), Some(17), "l17"),
            line(Context, Some(18), Some(18), "l18"),
        ],
    }
}

fn thirty_lines() -> DiffSource {
    let mut old = lines(30);
    old[14] = "let a = 1;".to_owned();
    let mut new = old.clone();
    new[14] = "let a = 2;".to_owned();
    DiffSource {
        hunks: vec![mid_file_hunk()],
        old: Some(rope(&old)),
        new: Some(rope(&new)),
        truncated: false,
    }
}

fn compare(old: &[String], new: &[String]) -> DiffSource {
    DiffSource::compare(&rope(old), &rope(new))
}

fn fold_at(model: &DiffModel, i: usize) -> &FoldRow {
    match &model.unified()[i] {
        UnifiedRow::Fold(f) => f,
        other => panic!("row {i} is no fold: {other:?}"),
    }
}

fn line_at(model: &DiffModel, i: usize) -> &LineRow {
    match &model.unified()[i] {
        UnifiedRow::Line(l) => l,
        other => panic!("row {i} is no line: {other:?}"),
    }
}

fn gap_fold(model: &DiffModel, gap: usize) -> Option<&FoldRow> {
    model.unified().iter().find_map(|r| match r {
        UnifiedRow::Fold(f) if f.gap == gap => Some(f),
        _ => None,
    })
}

fn pane_lines(pane: &DiffPane) -> Vec<String> {
    let rope = pane.document().rope();
    rope.lines(0, rope.line_count() - 1)
        .into_iter()
        .map(str::to_owned)
        .collect()
}

// ------------------------------------------------------------------------------------------------- the model

#[test]
fn folds_the_unchanged_lines_around_a_hunk_with_gits_context_as_the_label() {
    let model = DiffModel::new(thirty_lines());
    assert_eq!(
        *fold_at(&model, 0),
        FoldRow {
            gap: 0,
            hidden: 11,
            label: "fn middle".to_owned(),
            actions: vec![FoldAction::All],
        }
    );
    let last = fold_at(&model, model.unified().len() - 1);
    assert_eq!((last.gap, last.hidden, last.label.as_str()), (1, 12, ""));
    let changed: Vec<&LineRow> = model
        .unified()
        .iter()
        .filter_map(|r| match r {
            UnifiedRow::Line(l) if l.kind != RowKind::Context => Some(l),
            _ => None,
        })
        .collect();
    let shape: Vec<(RowKind, Option<usize>, Option<usize>)> = changed
        .iter()
        .map(|r| (r.kind, r.old_line, r.new_line))
        .collect();
    assert_eq!(
        shape,
        [
            (RowKind::Remove, Some(14), None),
            (RowKind::Add, None, Some(14))
        ]
    );
    assert_eq!(changed[0].words, vec![8..9]);
}

#[test]
fn unfolds_a_gap_in_steps_from_either_end_then_entirely() {
    let old = lines(100);
    let mut new = old.clone();
    new[79] = "changed".to_owned();
    let mut model = DiffModel::new(compare(&old, &new));
    assert_eq!(fold_at(&model, 0).hidden, 76);
    assert_eq!(
        fold_at(&model, 0).actions,
        [FoldAction::Up, FoldAction::All]
    );
    assert!(model.unfold(0, FoldAction::Up));
    assert_eq!(fold_at(&model, 0).hidden, 76 - UNFOLD_STEP);
    // The unfolded lines sit right above the hunk, numbered on both sides.
    let row = line_at(&model, 1);
    assert_eq!(
        (row.kind, row.old_line, row.new_line, row.hunk),
        (RowKind::Context, Some(56), Some(56), None)
    );
    assert_eq!(model.text(row.text), "l57");
    assert!(model.unfold(0, FoldAction::All));
    assert_eq!(line_at(&model, 0).old_line, Some(0));
    assert_eq!(model.text(line_at(&model, 0).text), "l1");
}

#[test]
fn shows_the_whole_file_and_folds_back() {
    let mut model = DiffModel::new(thirty_lines());
    assert!(model.set_whole_file(true));
    assert!(
        model
            .unified()
            .iter()
            .all(|r| matches!(r, UnifiedRow::Line(_)))
    );
    assert_eq!(model.unified().len(), 31);
    assert!(model.set_whole_file(false));
    assert!(matches!(model.unified()[0], UnifiedRow::Fold(_)));
    assert!(!model.set_whole_file(false), "nothing left to fold back");
}

#[test]
fn cannot_unfold_without_the_full_text_and_says_nothing_about_the_end() {
    let mut model = DiffModel::new(DiffSource {
        hunks: vec![mid_file_hunk()],
        ..DiffSource::default()
    });
    assert_eq!(
        (fold_at(&model, 0).hidden, fold_at(&model, 0).actions.len()),
        (11, 0)
    );
    let last = line_at(&model, model.unified().len() - 1);
    assert_eq!(model.text(last.text), "l18");
    assert!(!model.unfold(0, FoldAction::All));
    assert!(!model.set_whole_file(true));
    assert!(matches!(model.unified()[0], UnifiedRow::Fold(_)));
}

#[test]
fn notes_a_missing_final_newline_and_a_cut_off_diff() {
    use LineKind::{Add, NoNewline};
    let hunk = Hunk {
        header: "@@ -0,0 +1,2 @@".to_owned(),
        lines: vec![
            line(Add, None, Some(1), "a"),
            line(Add, None, Some(2), "b"),
            line(NoNewline, None, None, ""),
        ],
    };
    let model = DiffModel::new(DiffSource {
        hunks: vec![hunk],
        old: None,
        new: Some(Rope::new("a\nb")),
        truncated: true,
    });
    let rows = model.unified();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[2], UnifiedRow::Note(Note::NoNewline));
    assert_eq!(rows[3], UnifiedRow::Note(Note::CutOff));
}

/// The split rows as the texts left and right, `None` for a blank; a fold or note as its row's kind.
fn split_texts(model: &DiffModel) -> Vec<(Option<&str>, Option<&str>)> {
    let text = |i: Option<usize>| {
        i.map(|i| match &model.unified()[i] {
            UnifiedRow::Line(l) => model.text(l.text),
            UnifiedRow::Note(_) => "note",
            UnifiedRow::Fold(_) => "fold",
        })
    };
    model
        .split()
        .iter()
        .map(|r| match *r {
            SplitRow::Pair { left, right } => (text(left), text(right)),
            SplitRow::Across(i) => (text(Some(i)), text(Some(i))),
        })
        .collect()
}

#[test]
fn pairs_a_change_block_side_by_side_blank_where_one_side_has_fewer_lines() {
    use LineKind::{Add, Context, Remove};
    let hunk = Hunk {
        header: "@@ -1,3 +1,2 @@".to_owned(),
        lines: vec![
            line(Remove, Some(1), None, "a"),
            line(Remove, Some(2), None, "b"),
            line(Add, None, Some(1), "A"),
            line(Context, Some(3), Some(2), "c"),
        ],
    };
    let model = DiffModel::new(DiffSource {
        hunks: vec![hunk],
        ..DiffSource::default()
    });
    assert_eq!(
        split_texts(&model),
        [
            (Some("a"), Some("A")),
            (Some("b"), None),
            (Some("c"), Some("c"))
        ]
    );
}

#[test]
fn counts_lines_the_way_git_does() {
    let texts = |r: Rope| -> Vec<String> {
        r.lines(0, r.line_count() - 1)
            .into_iter()
            .map(str::to_owned)
            .collect()
    };
    assert_eq!(texts(side_rope("a\nb\n")), ["a", "b"]);
    assert_eq!(texts(side_rope("a\r\nb")), ["a", "b"]);
    assert_eq!(texts(side_rope("")), [""]);
}

#[test]
fn shows_a_pure_deletion_hunk_with_no_gap_either_side_when_it_covers_the_whole_file() {
    let old = lines(4);
    let hunk = Hunk {
        header: "@@ -1,4 +0,0 @@".to_owned(),
        lines: (0..4)
            .map(|i| line(LineKind::Remove, Some(i + 1), None, &old[i]))
            .collect(),
    };
    let model = DiffModel::new(DiffSource {
        hunks: vec![hunk],
        old: Some(rope(&old)),
        new: None,
        truncated: false,
    });
    assert_eq!(model.unified().len(), 4);
    assert!(
        model
            .unified()
            .iter()
            .all(|r| matches!(r, UnifiedRow::Line(l) if l.kind == RowKind::Remove))
    );
}

#[test]
fn falls_back_to_the_old_side_alone_for_gap_text_once_the_file_has_no_new_side() {
    let old = lines(10);
    let hunk = Hunk {
        header: "@@ -1,3 +0,0 @@".to_owned(),
        lines: (0..3)
            .map(|i| line(LineKind::Remove, Some(i + 1), None, &old[i]))
            .collect(),
    };
    let mut model = DiffModel::new(DiffSource {
        hunks: vec![hunk],
        old: Some(rope(&old)),
        new: None,
        truncated: false,
    });
    model.set_whole_file(true);
    let last = line_at(&model, model.unified().len() - 1);
    assert_eq!((last.kind, last.old_line), (RowKind::Context, Some(9)));
    assert_eq!(model.text(last.text), "l10");
}

#[test]
fn unfolds_a_middle_gap_from_each_end_independently_without_reaching_the_other_hunk() {
    let old = lines(200);
    let mut new = old.clone();
    new[9] = "x".to_owned();
    new[149] = "y".to_owned();
    let mut model = DiffModel::new(compare(&old, &new));
    assert_eq!(model.hunk_count(), 2);
    let middle = |m: &DiffModel| gap_fold(m, 1).expect("the middle fold").clone();
    assert_eq!(
        middle(&model).actions,
        [FoldAction::Down, FoldAction::Up, FoldAction::All]
    );
    let initial = middle(&model).hidden;
    model.unfold(1, FoldAction::Down);
    assert_eq!(middle(&model).hidden, initial - UNFOLD_STEP);
    model.unfold(1, FoldAction::Up);
    assert_eq!(middle(&model).hidden, initial - 2 * UNFOLD_STEP);
    // The lines just below hunk 1 and just above hunk 2 are unfolded context.
    let at = model
        .unified()
        .iter()
        .position(|r| matches!(r, UnifiedRow::Fold(f) if f.gap == 1))
        .expect("the middle fold");
    assert_eq!(line_at(&model, at - 1).kind, RowKind::Context);
    assert_eq!(line_at(&model, at + 1).kind, RowKind::Context);
}

#[test]
fn clamps_repeated_unfolding_so_a_gaps_two_ends_never_overlap() {
    use LineKind::{Add, Context, Remove};
    let hunk = Hunk {
        header: "@@ -26,3 +26,3 @@".to_owned(),
        lines: vec![
            line(Context, Some(26), Some(26), "l26"),
            line(Remove, Some(27), None, "old"),
            line(Add, None, Some(27), "new"),
            line(Context, Some(28), Some(28), "l28"),
        ],
    };
    let old = lines(30);
    let mut new = old.clone();
    new[26] = "new".to_owned();
    let mut model = DiffModel::new(DiffSource {
        hunks: vec![hunk],
        old: Some(rope(&old)),
        new: Some(rope(&new)),
        truncated: false,
    });
    assert_eq!(gap_fold(&model, 0).map(|f| f.hidden), Some(25));
    model.unfold(0, FoldAction::Down);
    assert_eq!(gap_fold(&model, 0).map(|f| f.hidden), Some(5));
    model.unfold(0, FoldAction::Down);
    assert!(gap_fold(&model, 0).is_none());
    assert_eq!(model.text(line_at(&model, 0).text), "l1");
    // The unrelated trailing gap is still folded — clamping is per gap.
    assert_eq!(fold_at(&model, model.unified().len() - 1).hidden, 2);
    // A further unfold of the fully shown gap changes nothing.
    assert!(!model.unfold(0, FoldAction::Down));
    let shown = model
        .unified()
        .iter()
        .filter(|r| matches!(r, UnifiedRow::Line(l) if l.old_line.is_some_and(|o| o < 25)))
        .count();
    assert_eq!(shown, 25);
}

#[test]
fn pairs_a_removed_and_an_added_line_across_a_no_newline_note_between_them() {
    use LineKind::{Add, NoNewline, Remove};
    let hunk = Hunk {
        header: "@@ -1 +1 @@".to_owned(),
        lines: vec![
            line(Remove, Some(1), None, "let a = 1;"),
            line(NoNewline, None, None, ""),
            line(Add, None, Some(1), "let a = 2;"),
            line(NoNewline, None, None, ""),
        ],
    };
    let model = DiffModel::new(DiffSource {
        hunks: vec![hunk],
        ..DiffSource::default()
    });
    assert_eq!(
        split_texts(&model),
        [
            (Some("let a = 1;"), Some("let a = 2;")),
            (Some("note"), Some("note")),
            (Some("note"), Some("note")),
        ]
    );
    assert_eq!(line_at(&model, 0).words, vec![8..9]);
    assert_eq!(line_at(&model, 2).words, vec![8..9]);
}

#[test]
fn takes_a_hunks_carriage_return_off_its_lines() {
    let hunk = Hunk {
        header: "@@ -1 +1 @@".to_owned(),
        lines: vec![
            line(LineKind::Remove, Some(1), None, "a\r"),
            line(LineKind::Add, None, Some(1), "b\r"),
        ],
    };
    let model = DiffModel::new(DiffSource {
        hunks: vec![hunk],
        ..DiffSource::default()
    });
    assert_eq!(model.text(line_at(&model, 0).text), "a");
    let pane = unified_pane(&model, None);
    assert_eq!(pane_lines(&pane), ["a", "b"]);
}

// ------------------------------------------------------------------------------------------------- the panes

#[test]
fn builds_a_unified_document_with_both_numbers_signs_word_marks_and_fold_buttons() {
    let model = DiffModel::new(thirty_lines());
    let pane = unified_pane(&model, None);
    let text = pane_lines(&pane);
    assert_eq!(text[0], "");
    assert_eq!(text[4], "let a = 1;");
    let fold = pane.line(0).expect("a decoration");
    assert_eq!(fold.kind, DecorKind::Fold);
    assert_eq!(
        fold.label,
        Some(Label::Unchanged {
            hidden: 11,
            context: "fn middle".to_owned(),
        })
    );
    assert_eq!(
        fold.actions,
        [LineAction::Fold {
            gap: 0,
            action: FoldAction::All,
        }]
    );
    assert_eq!(pane.gutter_label(0), "⋯");
    let removed = pane.line(4).expect("a decoration");
    assert_eq!(removed.kind, DecorKind::Remove);
    assert_eq!(pane.gutter_label(4), "15    -");
    assert_eq!(
        removed.marks,
        [LineMark {
            range: 8..9,
            kind: MarkKind::RemoveWord,
        }]
    );
    assert_eq!(pane.gutter_label(5), "   15 +");
    assert_eq!(pane.gutter_cells(), 9);
    assert_eq!(pane.source(0), None);
    assert_eq!(
        pane.source(4),
        Some(LineSource {
            side: Side::Old,
            line: 14
        })
    );
    assert_eq!(
        pane.source(5),
        Some(LineSource {
            side: Side::New,
            line: 14
        })
    );
    assert_eq!(pane.hunk_starts(), [1]);
    assert!(pane.document().is_read_only());
}

#[test]
fn keeps_the_split_panes_row_for_row_hunk_starts_included() {
    let old = lines(40);
    let mut new = old.clone();
    new[0] = "new first".to_owned();
    new[30] = "x".to_owned();
    let model = DiffModel::new(DiffSource {
        new: None,
        ..compare(&old, &new)
    });
    let (left, right) = split_panes(&model, None);
    assert_eq!(left.line_count(), right.line_count());
    assert_eq!(pane_lines(&left).len(), pane_lines(&right).len());
    assert_eq!(left.hunk_starts(), right.hunk_starts());
    assert_eq!(left.hunk_starts().len(), 2);
    assert_eq!(
        (left.line(0).map(|d| d.kind), left.gutter_label(0).as_str()),
        (Some(DecorKind::Remove), " 1 -")
    );
    assert_eq!(
        (
            right.line(0).map(|d| d.kind),
            right.gutter_label(0).as_str()
        ),
        (Some(DecorKind::Add), " 1 +")
    );
}

#[test]
fn finds_the_changed_sides_line_to_open_even_from_a_removed_line_or_a_fold() {
    let model = DiffModel::new(thirty_lines());
    let pane = unified_pane(&model, None);
    assert_eq!(pane.changed_line_near(5), Some(14)); // the added line itself
    assert_eq!(pane.changed_line_near(4), Some(14)); // the removed line: where it was replaced
    assert_eq!(pane.changed_line_near(0), Some(11)); // the fold before the hunk: its first line
    let ab = vec!["a".to_owned(), "b".to_owned()];
    let deleted = DiffModel::new(DiffSource {
        new: None,
        hunks: hunks_from_texts(&ab, &[] as &[String], DEFAULT_CONTEXT),
        old: Some(rope(&ab)),
        truncated: false,
    });
    assert_eq!(unified_pane(&deleted, None).changed_line_near(0), None);
}

fn discard() -> HunkHeaders {
    HunkHeaders {
        discard: true,
        stage: None,
    }
}

fn hunk_actions(pane: &DiffPane, line: usize) -> Vec<HunkAction> {
    pane.line(line).map_or_else(Vec::new, |d| {
        d.actions
            .iter()
            .filter_map(|a| match *a {
                LineAction::Hunk { action, .. } => Some(action),
                LineAction::Fold { .. } => None,
            })
            .collect()
    })
}

#[test]
fn puts_a_header_row_with_a_discard_button_above_each_hunk_when_asked() {
    let model = DiffModel::new(thirty_lines());
    let plain = unified_pane(&model, None);
    let pane = unified_pane(&model, Some(discard()));
    assert_eq!(pane.line_count(), plain.line_count() + 1);
    let head = pane.line(1).expect("a decoration");
    assert_eq!(head.kind, DecorKind::HunkHead);
    assert_eq!(
        head.label,
        Some(Label::HunkHeader("@@ -12,7 +12,7 @@ fn middle".to_owned()))
    );
    assert_eq!(pane.gutter_label(1), "@@");
    assert_eq!(
        head.actions,
        [LineAction::Hunk {
            hunk: 0,
            action: HunkAction::Discard,
        }]
    );
    assert_eq!(pane.hunk_starts(), [1]);
    assert_eq!(
        (pane.hunk_of(1), pane.hunk_of(5), pane.hunk_of(0)),
        (Some(0), Some(0), None)
    );
    assert_eq!(pane.origin(1), Some(Origin::HunkHead(0)));
    let (left, right) = split_panes(&model, Some(discard()));
    assert_eq!(hunk_actions(&left, 1), []);
    assert_eq!(hunk_actions(&right, 1), [HunkAction::Discard]);
}

#[test]
fn offers_stage_or_unstage_on_a_hunk_for_the_git_panel_instead_of_discard() {
    let model = DiffModel::new(thirty_lines());
    let with = |discard, stage| {
        hunk_actions(
            &unified_pane(
                &model,
                Some(HunkHeaders {
                    discard,
                    stage: Some(stage),
                }),
            ),
            1,
        )
    };
    assert_eq!(with(false, StageButton::Stage), [HunkAction::Stage]);
    assert_eq!(with(false, StageButton::Unstage), [HunkAction::Unstage]);
    assert_eq!(
        with(true, StageButton::Stage),
        [HunkAction::Stage, HunkAction::Discard]
    );
    // The base's side of a split view shows no button, Stage included.
    let (left, _) = split_panes(
        &model,
        Some(HunkHeaders {
            discard: true,
            stage: Some(StageButton::Stage),
        }),
    );
    assert_eq!(hunk_actions(&left, 1), []);
}

#[test]
fn shows_a_header_with_no_buttons_for_a_compare() {
    let model = DiffModel::new(thirty_lines());
    let pane = unified_pane(&model, Some(HunkHeaders::default()));
    assert_eq!(pane.line(1).map(|d| d.kind), Some(DecorKind::HunkHead));
    assert_eq!(hunk_actions(&pane, 1), []);
}

#[test]
fn gives_a_blank_row_the_same_hunk_index_as_its_partner() {
    let ab = vec!["a".to_owned(), "b".to_owned()];
    let axb = vec!["a".to_owned(), "x".to_owned(), "b".to_owned()];
    let model = DiffModel::new(DiffSource {
        new: None,
        ..compare(&ab, &axb)
    });
    let (left, right) = split_panes(&model, None);
    let inserted = pane_lines(&right)
        .iter()
        .position(|l| l == "x")
        .expect("the inserted line");
    assert_eq!(left.line(inserted).map(|d| d.kind), Some(DecorKind::Blank));
    assert_eq!(left.origin(inserted), Some(Origin::Blank));
    assert!(left.hunk_of(inserted).is_some());
    assert_eq!(left.hunk_of(inserted), right.hunk_of(inserted));
}

#[test]
fn lines_up_hunk_starts_and_hunk_of_on_both_sides_of_the_split_layout() {
    let old = lines(60);
    let mut new = old.clone();
    new[4] = "changed near the top".to_owned();
    new[54] = "changed near the bottom".to_owned();
    let model = DiffModel::new(compare(&old, &new));
    let (left, right) = split_panes(&model, Some(discard()));
    assert_eq!(left.hunk_starts(), right.hunk_starts());
    assert_eq!(left.hunk_starts().len(), 2);
    assert!((0..left.line_count()).all(|i| left.hunk_of(i) == right.hunk_of(i)));
    for &start in right.hunk_starts() {
        assert_eq!(hunk_actions(&left, start), []);
        assert_eq!(hunk_actions(&right, start).len(), 1);
    }
}

#[test]
fn keeps_a_carriage_return_inside_a_line_from_breaking_the_row() {
    let hunk = Hunk {
        header: "@@ -1 +1 @@".to_owned(),
        lines: vec![
            line(LineKind::Remove, Some(1), None, "a\rb"),
            line(LineKind::Add, None, Some(1), "c"),
        ],
    };
    let model = DiffModel::new(DiffSource {
        hunks: vec![hunk],
        ..DiffSource::default()
    });
    assert_eq!(pane_lines(&unified_pane(&model, None)), ["a b", "c"]);
}

// ------------------------------------------------------------------------------------------------- the view

fn two_hunks() -> DiffSource {
    let old = lines(120);
    let mut new = old.clone();
    new[29] = "changed in the middle".to_owned();
    new[99] = "changed near the end".to_owned();
    compare(&old, &new)
}

fn cursor(view: &DiffView) -> (usize, Pos) {
    (
        view.active(),
        view.panes()[view.active()].document().selection().head,
    )
}

fn set_cursor(view: &mut DiffView, pane: usize, line: usize) {
    view.set_active(pane);
    let (doc, _) = view.pane_mut(pane).expect("the pane");
    doc.set_selection(Selection::cursor(Pos::new(line, 0)), false);
}

#[test]
fn opens_on_the_first_change() {
    let view = DiffView::new(two_hunks(), DiffLayout::Split, Some(discard()));
    let first = view.panes()[0].hunk_starts()[0];
    assert_eq!(cursor(&view), (0, Pos::new(first, 0)));
    assert_eq!(view.panes()[1].document().selection().head.line, first);
    assert_eq!(view.hunk_at_cursor(), Some(0));
}

#[test]
fn steps_from_hunk_to_hunk_keeping_the_other_side_on_the_same_row() {
    let mut view = DiffView::new(two_hunks(), DiffLayout::Split, None);
    let starts = view.panes()[0].hunk_starts().to_vec();
    view.set_active(1);
    assert!(view.step_hunk(Dir::Down));
    assert_eq!(cursor(&view), (1, Pos::new(starts[1], 0)));
    assert_eq!(view.panes()[0].document().selection().head.line, starts[1]);
    assert!(!view.step_hunk(Dir::Down), "no hunk after the last");
    assert!(view.step_hunk(Dir::Up));
    assert_eq!(view.cursor_line(), starts[0]);
    assert!(!view.step_hunk(Dir::Up));
}

#[test]
fn hands_a_hunks_button_back_as_a_request() {
    let mut view = DiffView::new(two_hunks(), DiffLayout::Unified, Some(discard()));
    let request = view.click(LineAction::Hunk {
        hunk: 1,
        action: HunkAction::Discard,
    });
    assert_eq!(
        request,
        Some(HunkRequest {
            hunk: 1,
            action: HunkAction::Discard,
        })
    );
}

#[test]
fn keeps_the_cursor_on_its_line_when_a_fold_above_opens() {
    let mut view = DiffView::new(two_hunks(), DiffLayout::Unified, None);
    let pane = &view.panes()[0];
    let added = (0..pane.line_count())
        .find(|&i| {
            pane.source(i)
                == Some(LineSource {
                    side: Side::New,
                    line: 99,
                })
        })
        .expect("the second change");
    set_cursor(&mut view, 0, added);
    assert_eq!(
        view.click(LineAction::Fold {
            gap: 0,
            action: FoldAction::All
        }),
        None
    );
    let (_, head) = cursor(&view);
    assert!(head.line > added, "the lines above grew");
    assert_eq!(
        view.panes()[0].source(head.line),
        Some(LineSource {
            side: Side::New,
            line: 99
        })
    );
}

#[test]
fn puts_the_cursor_on_the_first_line_a_fold_it_sat_on_opened() {
    let mut view = DiffView::new(two_hunks(), DiffLayout::Unified, None);
    let pane = &view.panes()[0];
    let fold = pane.line_of(Origin::Fold(1)).expect("the middle fold");
    let hidden = view.model().hidden_of(1).expect("the gap");
    set_cursor(&mut view, 0, fold);
    // Up opens the lines just above the next hunk: the first newly shown is the first of those.
    view.click(LineAction::Fold {
        gap: 1,
        action: FoldAction::Up,
    });
    let (old, new) = view
        .model()
        .gap_line(1, hidden.end - UNFOLD_STEP.min(hidden.len()))
        .expect("a gap line");
    let (_, head) = cursor(&view);
    assert_eq!(
        view.panes()[0].origin(head.line),
        Some(Origin::Line {
            old: Some(old),
            new: Some(new)
        })
    );
    // Down from the fold's new row: the first line below the hunk before.
    let fold = view.panes()[0]
        .line_of(Origin::Fold(1))
        .expect("still a fold");
    set_cursor(&mut view, 0, fold);
    let first = view.model().hidden_of(1).expect("the gap").start;
    view.click(LineAction::Fold {
        gap: 1,
        action: FoldAction::Down,
    });
    let (old, new) = view.model().gap_line(1, first).expect("a gap line");
    let (_, head) = cursor(&view);
    assert_eq!(
        view.panes()[0].origin(head.line),
        Some(Origin::Line {
            old: Some(old),
            new: Some(new)
        })
    );
}

#[test]
fn keeps_the_cursor_on_its_line_across_layouts_and_whole_file() {
    let mut view = DiffView::new(two_hunks(), DiffLayout::Unified, None);
    let pane = &view.panes()[0];
    let removed = (0..pane.line_count())
        .find(|&i| {
            pane.source(i)
                == Some(LineSource {
                    side: Side::Old,
                    line: 29,
                })
        })
        .expect("the removed line");
    set_cursor(&mut view, 0, removed);
    view.set_layout(DiffLayout::Split);
    let (active, head) = cursor(&view);
    assert_eq!(active, 0, "a removed line is on the base's side");
    assert_eq!(
        view.panes()[0].source(head.line),
        Some(LineSource {
            side: Side::Old,
            line: 29
        })
    );
    view.set_whole_file(true);
    let (_, head) = cursor(&view);
    assert_eq!(head.line, 29, "the whole file above it is shown");
    view.set_layout(DiffLayout::Unified);
    assert_eq!(
        view.panes()[0].source(view.cursor_line()),
        Some(LineSource {
            side: Side::Old,
            line: 29
        })
    );
}

#[test]
fn moves_the_cursor_onto_the_fold_that_hides_its_line_again() {
    let mut view = DiffView::new(two_hunks(), DiffLayout::Unified, None);
    view.set_whole_file(true);
    set_cursor(&mut view, 0, 10);
    view.set_whole_file(false);
    assert_eq!(
        view.panes()[0].origin(view.cursor_line()),
        Some(Origin::Fold(0))
    );
}

#[test]
fn reads_the_line_to_open_on_the_changes_side_from_either_pane() {
    let mut view = DiffView::new(two_hunks(), DiffLayout::Split, None);
    let row = (0..view.panes()[0].line_count())
        .find(|&i| {
            view.panes()[0].source(i)
                == Some(LineSource {
                    side: Side::Old,
                    line: 29,
                })
        })
        .expect("the removed line");
    set_cursor(&mut view, 0, row);
    assert_eq!(view.changed_line_at_cursor(), Some(29));
}

#[test]
fn refuses_every_change_of_a_panes_text_but_moves_and_selects() {
    let mut view = DiffView::new(two_hunks(), DiffLayout::Unified, None);
    let (doc, _) = view.pane_mut(0).expect("the pane");
    let before = doc.rope().text().to_owned();
    let ctx = crate::testing::ctx();
    assert_eq!(
        run(doc, &Command::insert("x"), &ctx),
        Err(EditError::ReadOnly)
    );
    assert_eq!(run(doc, &Command::Undo, &ctx), Err(EditError::ReadOnly));
    assert_eq!(run(doc, &Command::SelectAll, &ctx), Ok(()));
    assert_eq!(doc.rope().text(), before);
    assert_eq!(doc.reset("other"), Err(EditError::ReadOnly));
    assert_eq!(doc.undo(), Err(EditError::ReadOnly));
    assert_eq!(doc.rope().text(), before);
    assert!(!doc.selection().is_cursor(), "⌘A still selects");
}

#[test]
fn a_layout_kept_across_a_rebuild_lays_the_new_panes_out() {
    let mut view = DiffView::new(two_hunks(), DiffLayout::Unified, None);
    let mut layout = crate::layout::VisualLayout::new(crate::layout::WrapOptions {
        wrap: false,
        width: 80,
        tab_size: 4,
    });
    let before = view.revision();
    let (doc, folds) = view.pane_mut(0).expect("the pane");
    assert_eq!(
        layout.current(doc, folds).line_count(),
        view.panes()[0].line_count()
    );
    view.click(LineAction::Fold {
        gap: 0,
        action: FoldAction::All,
    });
    assert!(view.revision() > before);
    let lines = view.panes()[0].line_count();
    let (doc, folds) = view.pane_mut(0).expect("the pane");
    assert_eq!(layout.current(doc, folds).line_count(), lines);
    view.set_layout(DiffLayout::Split);
    view.set_layout(DiffLayout::Unified);
    let lines = view.panes()[0].line_count();
    let (doc, folds) = view.pane_mut(0).expect("the pane");
    assert_eq!(layout.current(doc, folds).line_count(), lines);
}

#[test]
fn takes_a_blank_rows_partner_across_a_change_of_layout() {
    let ab = vec!["a".to_owned(), "b".to_owned()];
    let axb = vec!["a".to_owned(), "x".to_owned(), "b".to_owned()];
    let mut view = DiffView::new(compare(&ab, &axb), DiffLayout::Split, None);
    let row = (0..view.panes()[0].line_count())
        .find(|&i| view.panes()[0].origin(i) == Some(Origin::Blank))
        .expect("a blank row");
    set_cursor(&mut view, 0, row);
    view.set_layout(DiffLayout::Unified);
    assert_eq!(
        view.panes()[0].source(view.cursor_line()),
        Some(LineSource {
            side: Side::New,
            line: 1,
        })
    );
}

#[test]
fn ignores_a_pane_past_the_last_and_steps_back_to_the_start_of_the_hunk_it_is_in() {
    let mut view = DiffView::new(two_hunks(), DiffLayout::Split, None);
    view.set_active(5);
    assert_eq!(view.active(), 0);
    let start = view.panes()[0].hunk_starts()[1];
    set_cursor(&mut view, 0, start + 2);
    assert!(view.step_hunk(Dir::Up));
    assert_eq!(view.cursor_line(), start);
}

#[test]
fn refuses_on_a_read_only_document_exactly_the_commands_that_edit() {
    use crate::commands::{BackUnit, ForwardUnit, Motion};
    let editing = [
        Command::insert("x"),
        Command::Newline,
        Command::DeleteBackward(BackUnit::Char),
        Command::DeleteForward(ForwardUnit::Char),
        Command::Indent,
        Command::Outdent,
        Command::MoveLines(Dir::Down),
        Command::DuplicateLines(Dir::Down),
        Command::ToggleComment,
        Command::Undo,
        Command::Redo,
        Command::ReplaceText(Vec::new()),
    ];
    let moving = [
        Command::Move {
            motion: Motion::CharRight,
            extend: true,
        },
        Command::SelectAll,
        Command::SelectLine,
        Command::AddCursorVertical(Dir::Down),
        Command::AddNextOccurrence,
        Command::RemoveLastCursor,
        Command::SelectAllOccurrences,
        Command::SingleCursor,
    ];
    let mut view = DiffView::new(two_hunks(), DiffLayout::Unified, None);
    let (doc, _) = view.pane_mut(0).expect("the pane");
    let text = doc.rope().text().to_owned();
    let ctx = crate::testing::ctx();
    for cmd in &editing {
        assert!(cmd.edits(), "{cmd:?}");
        assert_eq!(run(doc, cmd, &ctx), Err(EditError::ReadOnly), "{cmd:?}");
    }
    for cmd in &moving {
        assert!(!cmd.edits(), "{cmd:?}");
        assert_eq!(run(doc, cmd, &ctx), Ok(()), "{cmd:?}");
    }
    assert_eq!(doc.rope().text(), text);
}

#[test]
fn survives_odd_hunks_a_header_it_cannot_read_one_past_the_text_and_one_of_notes_only() {
    use LineKind::{Add, Context, NoNewline, Remove};
    let src = thirty_lines();
    // No header to read: the range comes from the hunk's own line numbers.
    let unreadable = Hunk {
        header: "garbled".to_owned(),
        ..mid_file_hunk()
    };
    let model = DiffModel::new(DiffSource {
        hunks: vec![unreadable],
        ..src.clone()
    });
    assert_eq!(fold_at(&model, 0).hidden, 11);
    // A header far past the text: the gap is no longer than the text it stands for.
    let past = Hunk {
        header: "@@ -99999999999,1 +99999999999,1 @@".to_owned(),
        lines: vec![
            line(Remove, Some(99_999_999_999), None, "a"),
            line(Add, None, Some(99_999_999_999), "b"),
        ],
    };
    let mut model = DiffModel::new(DiffSource {
        hunks: vec![past],
        ..src.clone()
    });
    assert!(model.set_whole_file(true));
    assert!(
        model.unified().len() <= 32,
        "{} rows",
        model.unified().len()
    );
    // Notes only: no line row, so no hunk start and no header row — and nothing to fall over.
    let notes = Hunk {
        header: "@@ -1 +1 @@".to_owned(),
        lines: vec![line(NoNewline, None, None, "")],
    };
    let context = Hunk {
        header: "@@ -5 +5 @@".to_owned(),
        lines: vec![line(Context, Some(5), Some(5), "l5")],
    };
    let mut view = DiffView::new(
        DiffSource {
            hunks: vec![notes, context],
            ..src
        },
        DiffLayout::Split,
        Some(discard()),
    );
    assert_eq!(view.panes()[0].hunk_starts().len(), 1);
    assert_eq!(view.hunk_at_cursor(), Some(1));
    view.set_layout(DiffLayout::Unified);
    view.set_whole_file(true);
    assert!(view.panes()[0].line_count() > 30);
}

#[test]
fn keeps_a_line_break_inside_a_hunk_line_from_breaking_the_row() {
    let hunk = Hunk {
        header: "@@ -1 +1 @@".to_owned(),
        lines: vec![
            line(LineKind::Remove, Some(1), None, "a\nb"),
            line(LineKind::Add, None, Some(1), "c"),
        ],
    };
    let model = DiffModel::new(DiffSource {
        hunks: vec![hunk],
        ..DiffSource::default()
    });
    assert_eq!(pane_lines(&unified_pane(&model, None)), ["a b", "c"]);
}

// ------------------------------------------------------------------------------------------------- D6, at random

fn texts() -> impl Strategy<Value = Vec<String>> {
    prop::collection::vec("l[0-9]{1,2}( x)?", 0..40)
}

proptest! {
    /// With "whole file", the unified rows give both sides whole and in order.
    #[test]
    fn whole_file_rows_give_both_sides_whole_and_in_order(old in texts(), new in texts()) {
        let mut model = DiffModel::new(compare(&old, &new));
        model.set_whole_file(true);
        let mut olds = Vec::new();
        let mut news = Vec::new();
        for row in model.unified() {
            let UnifiedRow::Line(l) = row else {
                return Err(TestCaseError::fail(format!("a row that is no line: {row:?}")));
            };
            if let Some(o) = l.old_line {
                prop_assert_eq!(o, olds.len());
                olds.push(model.text(l.text).to_owned());
            }
            if let Some(n) = l.new_line {
                prop_assert_eq!(n, news.len());
                news.push(model.text(l.text).to_owned());
            }
        }
        // An empty list of lines is one empty line, as a file is.
        let side = |v: &[String]| if v.is_empty() { vec![String::new()] } else { v.to_vec() };
        if model.unified().is_empty() {
            // No rows only when nothing changed.
            prop_assert_eq!(side(&old), side(&new));
        } else {
            prop_assert_eq!(olds, side(&old));
            prop_assert_eq!(news, side(&new));
        }
    }

    /// The split panes stay row for row, and each side shows its own lines in order.
    #[test]
    fn split_panes_keep_row_for_row(old in texts(), new in texts(), unfold in 0usize..4) {
        let mut model = DiffModel::new(compare(&old, &new));
        for gap in 0..unfold {
            model.unfold(gap, FoldAction::Down);
        }
        let (left, right) = split_panes(&model, Some(discard()));
        prop_assert_eq!(left.line_count(), right.line_count());
        // A document is never shorter than one line, even for a diff without rows.
        prop_assert_eq!(left.document().rope().line_count(), left.line_count().max(1));
        prop_assert_eq!(right.document().rope().line_count(), right.line_count().max(1));
        prop_assert_eq!(left.hunk_starts(), right.hunk_starts());
        for (pane, side) in [(&left, Side::Old), (&right, Side::New)] {
            let mut last = None;
            for i in 0..pane.line_count() {
                prop_assert_eq!(left.hunk_of(i), right.hunk_of(i));
                if let Some(source) = pane.source(i) {
                    prop_assert_eq!(source.side, side);
                    prop_assert!(last.is_none_or(|l| source.line > l), "lines out of order");
                    last = Some(source.line);
                }
            }
        }
    }
}
