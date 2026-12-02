//! Cases from the review of step 8a: what multibyte text, replays and limits must do.

use super::{Vi, table};
use crate::position::Pos;
use crate::vi::keys::{Special, ViKey};
use crate::vi::machine::ViMode;
use crate::vi::regions::VisualMode;
use crate::vi::registers::{RegisterContent, RegisterKind};

#[test]
fn dot_after_a_visual_change_repeats_on_as_many_characters_not_bytes() {
    table(&[("|éxyz\nabcdef", "vldj0.", "yz\n|cdef")]);
}

#[test]
fn the_cursor_never_stands_inside_a_letter_and_its_accent() {
    // A space with a combining accent is one grapheme: `^` lands on its start, and a block over it deletes it.
    let mut v = Vi::new("x\n| \u{301}y");
    v.keys("^<C-v>d");
    assert_eq!(v.text(), "x\ny");
    // `t` stops before `d`, on the whole `ć`, and `x` takes the letter with its accent.
    table(&[("|abc\u{301}d e", "tdx", "ab|d e")]);
}

#[test]
fn visual_line_put_over_the_whole_text_leaves_no_empty_line() {
    table(&[("|ab cd", "yiwVp", "|ab"), ("|a\nb\nc", "yyVGp", "|a")]);
}

#[test]
fn a_column_carried_to_another_line_is_the_one_a_person_sees() {
    let mut v = Vi::new("éé|bc\nxyzw");
    v.viewport = (0, 0);
    v.keys("<C-e>");
    assert_eq!(v.show(), "éébc\nxy|zw");
}

#[test]
fn ctrl_o_v_stays_in_visual_until_it_ends_then_insert_comes_back() {
    let mut v = Vi::new("|abcd");
    v.keys("i<C-o>vl");
    assert_eq!(v.m.mode(), ViMode::Visual(VisualMode::Char));
    v.keys("d");
    assert_eq!(v.text(), "cd");
    assert_eq!(v.m.mode(), ViMode::Insert);
}

#[test]
fn a_number_too_large_to_count_with_is_left_alone() {
    let nines = "9".repeat(41);
    let mut v = Vi::new(&format!("|{nines}"));
    v.keys("<C-a>");
    assert_eq!(v.text(), nines);
    assert!(v.bells() > 0);
}

#[test]
fn dot_and_a_counted_macro_stop_at_their_first_failure() {
    let mut v = Vi::new("|a;b\nxy");
    v.keys("cf;X<Esc>j0.");
    assert_eq!(v.text(), "Xb\nxy");
    assert!(v.bells() > 0);
    let mut v = Vi::new("|a\nb\nc");
    v.shared
        .registers
        .set('q', RegisterContent::new("Ax<Esc>j", RegisterKind::Char));
    v.keys("5@q");
    // The third `j` fails on the last line: the rest of the five runs stop there.
    assert_eq!(v.text(), "ax\nbx\ncx");
}

#[test]
fn repeated_text_and_puts_beyond_the_limit_are_refused() {
    let mut v = Vi::new("|a");
    v.keys("999999i");
    v.feed(ViKey::Text("x".repeat(100)));
    v.keys("<Esc>");
    assert_eq!(v.text().len(), 101);
    let line = "abcdefghij".repeat(10);
    let mut v = Vi::new(&format!("|{line}\nq"));
    v.keys("y$jv999999p");
    assert!(v.bells() > 0);
    assert_eq!(v.text(), format!("{line}\nq"));
}

#[test]
fn a_mouse_drag_selects_characterwise() {
    let mut v = Vi::new("|abcd");
    v.m.select_visual(&mut v.doc, Pos::new(0, 0), Pos::new(0, 2));
    assert_eq!(v.m.mode(), ViMode::Visual(VisualMode::Char));
    v.keys("d");
    assert_eq!(v.show(), "|d");
}

#[test]
fn typed_text_inserts_and_replaces_and_backspace_restores_it() {
    let mut v = Vi::new("|abcd");
    v.keys("R");
    v.feed(ViKey::Text("xy".to_owned()));
    v.feed(ViKey::Special(Special::Bs));
    v.keys("<Esc>");
    assert_eq!(v.show(), "|xbcd");
    let mut v = Vi::new("|ab");
    v.keys("i");
    v.feed(ViKey::Text("äö".to_owned()));
    v.keys("<Esc>");
    assert_eq!(v.show(), "ä|öab");
}

#[test]
fn close_without_an_open_undo_group_is_harmless() {
    let Vi { mut doc, m, .. } = Vi::new("|foo");
    assert!(!doc.in_undo_group());
    m.close(&mut doc);
    assert!(!doc.in_undo_group());
}
