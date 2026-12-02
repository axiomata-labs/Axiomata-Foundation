//! The cases of `dotrepeat.test.ts`, `motions.test.ts`, `regions.test.ts` and `visualmode.test.ts`.

use super::{Vi, table, vi};
use crate::position::Pos;
use crate::testing::doc_from;
use crate::vi::machine::{ViEffect, ViMode};
use crate::vi::regions::{
    Region, VisualMode, VisualSize, head_for_size, prev_char, region_end, region_lines,
    region_start, visual_region, visual_size, whole_lines,
};

const TAB: usize = 4;

fn p(line: usize, col: usize) -> Pos {
    Pos::new(line, col)
}

#[test]
fn dot_repeats_ciw_shift_and_a_visual_shift() {
    table(&[
        ("|foo bar baz", "ciwX<Esc>w.", "X |X baz"),
        ("|a\nb\nc", ">>j.", "    a\n    |b\nc"),
        // `Vj>` shifts lines 0-1 once; `j` moves to line 1; `.` reselects two lines from there and shifts lines 1-2.
        ("|a\nb\nc\nd", "Vj>j.", "    a\n        |b\n    c\nd"),
    ]);
}

#[test]
fn more_motions() {
    let ten = "|l0\nl1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9";
    table(&[
        // `ge`: the end of the previous word, crossing a line break.
        ("foo\nba|r", "ge", "fo|o\nbar"),
        ("foo\n|bar", "ge", "fo|o\nbar"),
        // `%` with a count: the line `count` percent into the text.
        (ten, "50%", "l0\nl1\nl2\nl3\n|l4\nl5\nl6\nl7\nl8\nl9"),
        (ten, "100%", "l0\nl1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\n|l9"),
        // `|`: to the display column, counting from 1.
        ("|abcdef", "4|", "abc|def"),
        ("abc|def", "1|", "|abcdef"),
        // `g_`: the last non-blank of the line.
        ("|abc   ", "g_", "ab|c   "),
        ("   |abc", "2g_", "   ab|c"),
        // `(`: back to the start of the current sentence, then the one before it.
        ("One. Two. Thre|e.", "(", "One. Two. |Three."),
        ("One. Two. Thre|e.", "((", "One. |Two. Three."),
        // `gj`/`gk` on an unwrapped layout move as `j`/`k`, keeping the display column.
        ("|a\nb\nc", "gj", "a\n|b\nc"),
        ("a\n|b\nc", "gk", "|a\nb\nc"),
        ("ab|c\na\nabc", "2gj", "abc\na\nab|c"),
    ]);
}

#[test]
fn a_failed_find_cancels_its_operator() {
    let mut v = Vi::new("|foo bar");
    v.keys("dfz");
    assert_eq!(v.show(), "|foo bar");
    assert!(v.bells() > 0);

    let mut v = Vi::new("foo |bar");
    v.keys("cFz");
    assert_eq!(v.show(), "foo |bar");
    assert_eq!(v.m.mode(), ViMode::Normal);

    let mut v = Vi::new("|foo bar");
    v.keys("d;");
    assert_eq!(v.show(), "|foo bar");
    assert!(v.bells() > 0);
}

#[test]
fn a_characterwise_selection_includes_the_character_under_the_head_either_way() {
    let doc = doc_from("abcdef");
    let want = Region::Char {
        start: p(0, 1),
        end: p(0, 4),
    };
    assert_eq!(
        visual_region(doc.rope(), VisualMode::Char, p(0, 1), p(0, 3), false, TAB),
        want
    );
    assert_eq!(
        visual_region(doc.rope(), VisualMode::Char, p(0, 3), p(0, 1), false, TAB),
        want
    );
}

#[test]
fn line_and_block_selections() {
    let doc = doc_from("a\nb\nc\nd");
    assert_eq!(
        visual_region(doc.rope(), VisualMode::Line, p(2, 0), p(0, 0), false, TAB),
        Region::Line { first: 0, last: 2 }
    );
    let doc = doc_from("abcdef\nabcdef");
    assert_eq!(
        visual_region(doc.rope(), VisualMode::Block, p(0, 3), p(1, 1), false, TAB),
        Region::Block {
            first: 0,
            last: 1,
            left: 1,
            right: Some(3)
        }
    );
    let doc = doc_from("ab\nabcdef");
    assert_eq!(
        visual_region(doc.rope(), VisualMode::Block, p(0, 0), p(1, 0), true, TAB),
        Region::Block {
            first: 0,
            last: 1,
            left: 0,
            right: None
        }
    );
}

#[test]
fn region_lines_and_whole_lines() {
    let ends_at_start = Region::Char {
        start: p(0, 2),
        end: p(2, 0),
    };
    assert_eq!(region_lines(&ends_at_start), (0, 1));
    let mid = Region::Char {
        start: p(0, 2),
        end: p(2, 3),
    };
    assert_eq!(region_lines(&mid), (0, 2));
    let region = Region::Char {
        start: p(1, 2),
        end: p(3, 1),
    };
    assert_eq!(whole_lines(&region), Region::Line { first: 1, last: 3 });
}

#[test]
fn region_start_and_end() {
    let doc = doc_from("aaa\nbb\nc");
    let lines = Region::Line { first: 0, last: 2 };
    assert_eq!(region_start(doc.rope(), &lines, TAB), p(0, 0));
    assert_eq!(region_end(doc.rope(), &lines), p(2, 1));
    let doc = doc_from("abcdef");
    let block = Region::Block {
        first: 0,
        last: 0,
        left: 2,
        right: Some(4),
    };
    assert_eq!(region_start(doc.rope(), &block, TAB), p(0, 2));
}

#[test]
fn visual_size_and_head_for_size() {
    let one = Region::Char {
        start: p(0, 1),
        end: p(0, 4),
    };
    let size = |mode, lines, width| VisualSize { mode, lines, width };
    assert_eq!(
        visual_size(
            doc_from("abcdef\nabcdef\nabcdef").rope(),
            VisualMode::Char,
            &one
        ),
        size(VisualMode::Char, 1, 3)
    );
    let three = Region::Char {
        start: p(0, 1),
        end: p(2, 5),
    };
    assert_eq!(
        visual_size(
            doc_from("abcdef\nabcdef\nabcdef").rope(),
            VisualMode::Char,
            &three
        ),
        size(VisualMode::Char, 3, 5)
    );
    let doc = doc_from("abcdefgh");
    assert_eq!(
        head_for_size(doc.rope(), p(0, 2), size(VisualMode::Char, 1, 3), TAB),
        p(0, 4)
    );
    let doc = doc_from("ab\nxyz");
    assert_eq!(
        head_for_size(doc.rope(), p(0, 0), size(VisualMode::Char, 1, 10), TAB),
        p(0, 1)
    );
    let doc = doc_from("a\nb\nc\nd\ne");
    assert_eq!(
        head_for_size(doc.rope(), p(1, 0), size(VisualMode::Line, 3, 0), TAB),
        p(3, 0)
    );
}

#[test]
fn prev_char_steps_left_crosses_lines_and_stays_at_the_start() {
    let doc = doc_from("abc\nxyz");
    assert_eq!(prev_char(doc.rope(), p(0, 2)), p(0, 1));
    assert_eq!(prev_char(doc.rope(), p(1, 0)), p(0, 2));
    assert_eq!(prev_char(doc.rope(), p(0, 0)), p(0, 0));
}

#[test]
fn o_in_visual_block_swaps_the_head_to_the_opposite_corner() {
    let mut v = Vi::new("abcdef\nabcdef\nabcdef");
    v.keys("ll<C-v>jjllo");
    assert_eq!(
        v.m.visual_region(&v.doc, TAB),
        Some(Region::Block {
            first: 0,
            last: 2,
            left: 2,
            right: Some(4)
        })
    );
    assert_eq!(v.doc.selection().head, p(0, 2));
}

#[test]
fn capital_o_in_visual_block_swaps_only_the_column() {
    let mut v = Vi::new("abcdef\nabcdef\nabcdef");
    v.keys("ll<C-v>jjllO");
    assert_eq!(v.doc.selection().head, p(2, 2));
    assert_eq!(vi("|foo bar", "vllOd"), vi("|foo bar", "vlld"));
}

#[test]
fn gv_reselects_the_last_visual_selection() {
    let mut v = Vi::new("|foo bar");
    v.keys("vll<Esc>gv");
    assert_eq!(v.m.mode(), ViMode::Visual(VisualMode::Char));
    assert_eq!(
        v.m.visual_region(&v.doc, TAB),
        Some(Region::Char {
            start: p(0, 0),
            end: p(0, 3)
        })
    );
    let mut v = Vi::new("|foo bar baz");
    v.keys("vlld").keys("wgv");
    assert_eq!(v.m.mode(), ViMode::Visual(VisualMode::Char));
    assert!(v.show().contains('^'));

    let mut v = Vi::new("|foo");
    v.keys("gv");
    assert!(v.bells() > 0);
    assert_eq!(v.m.mode(), ViMode::Normal);

    let mut v = Vi::new("|foo bar");
    v.keys("vllgv");
    assert_eq!(v.m.mode(), ViMode::Visual(VisualMode::Char));
    assert!(!v.effects.contains(&ViEffect::Bell));
}

#[test]
fn visual_join_and_shift_with_a_count() {
    table(&[
        ("|a\nb\nc\nd", "VjJ", "a| b\nc\nd"),
        ("|a\n   b\nc", "VjgJ", "a|   b\nc"),
        ("|a\nb", "Vj2>", "        |a\n        b"),
        ("        |a\n        b", "Vj2<", "|a\nb"),
    ]);
}
