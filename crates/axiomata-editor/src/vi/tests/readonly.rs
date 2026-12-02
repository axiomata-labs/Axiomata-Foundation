//! The cases of `readonly.test.ts` and `scope.test.ts` (their command-line cases come with step 8b).

use super::Vi;
use crate::position::Pos;
use crate::syntax::Highlighter;
use crate::vi::machine::{ViEffect, ViMode};
use crate::vi::regions::Region;
use crate::vi::shared::ViShared;

fn read_only(before: &str) -> Vi {
    let mut v = Vi::new(before);
    v.read_only = true;
    v
}

/// `keys` on a read-only `before` change no text and ring the bell.
fn refused(before: &str, keys: &str) {
    let mut v = read_only(before);
    let text = v.text();
    v.keys(keys);
    assert_eq!(v.text(), text, "{keys} changed the text");
    assert!(v.bells() > 0, "{keys} rang no bell");
}

#[test]
fn a_read_only_surface_refuses_every_change() {
    let cases = [
        ("|foo bar", "dw"),
        ("|foo bar", "cw"),
        ("|foo bar", ">j"),
        ("|foo bar", "<<"),
        ("|foo bar", "gUiw"),
        ("|foo bar", "gcc"),
        ("|foo bar", "ysiw)"),
        ("|foo bar", "i"),
        ("|foo bar", "a"),
        ("|foo bar", "I"),
        ("|foo bar", "A"),
        ("|foo bar", "o"),
        ("|foo bar", "O"),
        ("|foo bar", "R"),
        ("|foo bar", "s"),
        ("|foo bar", "S"),
        ("|foo bar", "C"),
        ("|foo bar", "x"),
        ("|foo bar", "X"),
        ("|foo bar", "D"),
        ("foo |bar", "p"),
        ("foo |bar", "P"),
        ("|a\nb", "J"),
        ("|foo bar", "~"),
        ("|foo bar", "rx"),
        ("|x 7 y", "<C-a>"),
        ("|x 7 y", "<C-x>"),
        ("'|foo' bar", "cs'\""),
        ("[ |foo ] bar", "ds["),
        ("|foo bar", "vlld"),
        ("|foo bar", "vllx"),
        ("|a\nb\nc", "Vjd"),
        ("|foo bar", "veU"),
        ("|a\nb\nc", "Vj>"),
        ("|abc\nabc", "<C-v>jIx<Esc>"),
    ];
    for (before, keys) in cases {
        refused(before, keys);
    }
    let mut v = read_only("|foo");
    v.keys("i");
    assert_eq!(v.m.mode(), ViMode::Normal);
}

#[test]
fn a_read_only_surface_still_moves_selects_and_yanks() {
    let mut v = read_only("|foo bar");
    v.keys("w");
    assert_eq!(v.show(), "foo |bar");
    let mut v = read_only("|foo bar");
    v.keys("vlly");
    assert_eq!(v.show(), "|foo bar");
    let mut v = read_only("|foo bar");
    v.keys("yiw");
    assert_eq!(v.show(), "|foo bar");
    let mut v = read_only("|a\nb");
    v.keys("]c[cgf");
    assert_eq!(
        v.effects,
        [
            ViEffect::Hunk { forward: true },
            ViEffect::Hunk { forward: false },
            ViEffect::OpenFile
        ]
    );
}

#[test]
fn a_read_only_surface_is_not_left_with_vis_quit() {
    for keys in ["ZZ", "ZQ"] {
        let mut v = read_only("|a");
        v.keys(keys);
        assert_eq!(v.effects, [ViEffect::Bell], "{keys}");
    }
}

#[test]
fn the_file_name_register_is_the_reading_machines_own() {
    let mut a = Vi::new("|");
    a.keys("\"%p");
    assert_eq!(a.show(), "notes.m|d");
}

#[test]
fn a_read_only_view_does_not_open_another_files_mark() {
    let mut editable = Vi::new("|a");
    editable.file_key = Some("workspace:a.md".to_owned());
    editable.keys("mA");
    let Vi { shared, .. } = editable;
    let mut view = Vi::with("|b", shared);
    view.file_key = Some("workspace:b.md".to_owned());
    view.read_only = true;
    view.keys("'A");
    assert!(
        !view
            .effects
            .iter()
            .any(|e| matches!(e, ViEffect::FileMark { .. }))
    );
    assert!(view.bells() > 0);
}

#[test]
fn vip_selects_every_line_of_the_paragraph() {
    let mut v = Vi::new("|a\nb\nc\n\nd");
    v.keys("vip");
    assert_eq!(
        v.m.visual_region(&v.doc, 4),
        Some(Region::Line { first: 0, last: 2 })
    );
    v.keys("d");
    assert_eq!(v.show(), "|\nd");
}

#[test]
fn syntax_objects_come_from_the_documents_tree() {
    let mut v = Vi::with("fn f() {\n    |a;\n    b;\n}", ViShared::new(false));
    v.syntax = Highlighter::follow("rust", &mut v.doc);
    v.keys("vif");
    assert_eq!(
        v.m.visual_region(&v.doc, 4),
        Some(Region::Line { first: 1, last: 2 })
    );
    v.keys("<Esc>daf");
    assert_eq!(v.text(), "");
    let Vi {
        mut doc, syntax, ..
    } = v;
    if let Some(h) = syntax {
        h.close(&mut doc);
    }
    assert_eq!(doc.selection().head, Pos::new(0, 0));
}
