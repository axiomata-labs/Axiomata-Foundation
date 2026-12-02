//! The cases of `insert.test.ts`.

use super::{Vi, table};
use crate::position::{Pos, Selection};

#[test]
fn a_replace_count_and_numbers() {
    table(&[
        // The two typed characters overwrite the text three times over.
        ("|abcdefgh", "3Rab<Esc>", "ababa|bgh"),
        // Past the line's end, Replace mode inserts instead.
        ("|ab", "2Rxyz<Esc>", "xyzxy|z"),
        ("|x -5 y", "<C-a>", "x -|4 y"),
        ("|x -1 y", "<C-x>", "x -|2 y"),
        ("|x 0xff y", "<C-a>", "x 0x10|0 y"),
        // Keeps the `0X` capital as typed.
        ("|x 0Xff y", "<C-a>", "x 0X10|0 y"),
        // Clamped at zero, not negative.
        ("|x 0x00 y", "<C-x>", "x 0x0|0 y"),
    ]);
}

#[test]
fn a_macro_that_yanks_and_pastes_replays_both() {
    let mut v = Vi::new("|foo\nbar\nbaz\nqux");
    v.keys("qqyyjpq");
    assert_eq!(v.show(), "foo\nbar\n|foo\nbaz\nqux");
    v.keys("j@q");
    assert_eq!(v.show(), "foo\nbar\nfoo\nbaz\nqux\n|baz");
}

#[test]
fn a_macro_that_reads_a_named_register() {
    let mut v = Vi::new("|one\ntwo\nthree");
    v.keys("\"ayyj").keys("qq\"apq");
    assert_eq!(v.show(), "one\ntwo\n|one\nthree");
    v.keys("j@q");
    assert_eq!(v.show(), "one\ntwo\none\nthree\n|one");
}

#[test]
fn an_insert_session_is_one_undo_step_unless_an_arrow_splits_it() {
    let mut v = Vi::new("|ab");
    v.keys("ixy<Esc>u");
    assert_eq!(v.show(), "|ab");

    let mut v = Vi::new("|ab");
    v.keys("ix<Left>y<Esc>");
    assert_eq!(v.show(), "|yxab");
    v.keys("u");
    assert_eq!(v.show(), "|xab");
    v.keys("u");
    assert_eq!(v.show(), "|ab");
}

#[test]
fn a_click_inside_insert_splits_the_session_like_an_arrow() {
    let mut v = Vi::new("|ab");
    v.keys("ix");
    v.m.place_cursor(&mut v.doc, Pos::new(0, 0));
    v.keys("y<Esc>");
    assert_eq!(v.text(), "yxab");
    v.keys("u");
    assert_eq!(v.text(), "xab");
    v.keys("u");
    assert_eq!(v.text(), "ab");
}

#[test]
fn ctrl_o_one_command_is_its_own_undo_step() {
    let mut v = Vi::new("|ab");
    v.keys("ix<C-o>xy<Esc>");
    assert_eq!(v.show(), "x|yb");
    v.keys("u");
    assert_eq!(v.show(), "x|b");
    v.keys("u");
    assert_eq!(v.show(), "x|ab");
    v.keys("u");
    assert_eq!(v.show(), "|ab");
}

#[test]
fn the_split_works_when_the_session_reopens_its_own_group_after_ctrl_o() {
    let mut v = Vi::new("|ab");
    v.keys("i1").keys("<C-o>l").keys("2<Left>3<Esc>");
    assert_eq!(v.show(), "1a|32b");
    v.keys("u");
    assert_eq!(v.show(), "1a|2b");
    v.keys("u");
    assert_eq!(v.show(), "1a|b");
    v.keys("u");
    assert_eq!(v.show(), "|ab");
}

#[test]
fn a_jump_the_surface_makes_inside_insert_breaks_the_repeat() {
    let mut v = Vi::new("|ab cd");
    v.keys("ix");
    v.doc
        .set_selection(Selection::cursor(Pos::new(0, 4)), false);
    v.m.insert_jumped();
    v.keys("y<Esc>");
    assert_eq!(v.show(), "xab |ycd");
    v.keys("0.");
    assert_eq!(v.show(), "|yxab ycd");
}

#[test]
fn ctrl_o_with_a_command_that_inserts_again_does_not_come_back_later() {
    // Found by the random undo test: `<C-o>cw` left the way back to Insert pending, and the next Normal command
    // (`u`) went into Insert again.
    let mut v = Vi::new("|ab cd");
    v.keys("ix<C-o>cwy<Esc>u");
    assert_eq!(v.m.mode(), crate::vi::ViMode::Normal);
    assert_eq!(v.text(), "xab cd");
}
