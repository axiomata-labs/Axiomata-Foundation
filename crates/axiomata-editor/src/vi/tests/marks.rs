//! The cases of `marks.test.ts`.

use std::sync::Arc;

use super::Vi;
use crate::document::TextChange;
use crate::position::Pos;
use crate::vi::machine::ViEffect;
use crate::vi::marks::Marks;

fn p(line: usize, col: usize) -> Pos {
    Pos::new(line, col)
}

/// A change with only the lines `Marks::follow` reads.
fn change(start: usize, old_end: usize, new_end: usize) -> TextChange {
    TextChange {
        start: p(start, 0),
        old_end: p(old_end, 0),
        new_end: p(new_end, 0),
        start_byte: 0,
        old_end_byte: 0,
        new_end_byte: 0,
        text: Arc::from(""),
    }
}

fn marked(at: Pos, followed: &TextChange) -> Option<Pos> {
    let mut marks = Marks::default();
    marks.set('a', at);
    marks.follow(followed);
    marks.get('a')
}

#[test]
fn marks_follow_lines_added_and_removed_above_them() {
    assert_eq!(marked(p(5, 2), &change(1, 1, 3)), Some(p(7, 2)));
    assert_eq!(marked(p(5, 2), &change(1, 3, 1)), Some(p(3, 2)));
    assert_eq!(marked(p(0, 4), &change(5, 8, 5)), Some(p(0, 4)));
    // Inside removed lines: where they began.
    assert_eq!(marked(p(3, 7), &change(1, 5, 1)), Some(p(1, 0)));
    assert_eq!(marked(p(2, 3), &change(2, 2, 2)), Some(p(2, 3)));
}

#[test]
fn the_jump_list_follows_too() {
    let mut marks = Marks::default();
    marks.push_jump(p(4, 0));
    marks.follow(&change(0, 0, 2));
    assert_eq!(marks.older(1, p(6, 0)), None);
}

#[test]
fn walks_back_and_forth_through_several_jumps_and_stops_at_the_ends() {
    let mut marks = Marks::default();
    for l in 0..3 {
        marks.push_jump(p(l, 0));
    }
    let here = p(9, 0);
    assert_eq!(marks.older(1, here), Some(p(2, 0)));
    assert_eq!(marks.older(1, here), Some(p(1, 0)));
    assert_eq!(marks.older(1, here), Some(p(0, 0)));
    assert_eq!(marks.older(1, here), None);
    assert_eq!(marks.newer(1), Some(p(1, 0)));
    assert_eq!(marks.newer(1), Some(p(2, 0)));
    assert_eq!(marks.newer(1), Some(here));
    assert_eq!(marks.newer(1), None);
}

#[test]
fn jumping_from_the_middle_drops_the_abandoned_forward_entries() {
    let mut marks = Marks::default();
    for l in 0..3 {
        marks.push_jump(p(l, 0));
    }
    let _ = marks.older(2, p(9, 0));
    marks.push_jump(p(5, 0));
    assert_eq!(marks.older(1, p(6, 0)), Some(p(5, 0)));
    assert_eq!(marks.newer(1), Some(p(6, 0)));
    assert_eq!(marks.newer(1), None);
}

#[test]
fn ctrl_o_with_a_count_goes_back_several_jumps_and_ctrl_i_forward() {
    let mut v = Vi::new("a\nb\n|c\nd\ne");
    v.keys("G").keys("gg");
    assert_eq!(v.show(), "|a\nb\nc\nd\ne");
    v.keys("2<C-o>");
    assert_eq!(v.show(), "a\nb\n|c\nd\ne");
    v.keys("<C-i>");
    assert_eq!(v.show(), "a\nb\nc\nd\n|e");
}

#[test]
fn past_the_ends_of_the_jump_list_the_view_goes_on_across_files() {
    let mut v = Vi::new("a\n|b\nc");
    v.keys("<C-o>").keys("<C-i>");
    let out = [
        ViEffect::JumpOut { forward: false },
        ViEffect::JumpOut { forward: true },
    ];
    assert_eq!(v.effects, out);
    v.keys("G<C-o>");
    assert_eq!(v.show(), "a\n|b\nc");
    assert_eq!(v.effects, out);
}
