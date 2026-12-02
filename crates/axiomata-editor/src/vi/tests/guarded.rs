//! The cases of `guarded.test.ts` that do not depend on the worker (searching is synchronous now, Z3), and the
//! command-line cases of `vi.test.ts`, `readonly.test.ts`, `scope.test.ts` and `visualmode.test.ts`.

use super::{Vi, table};
use crate::position::{Pos, Selection};
use crate::vi::cmdline::CmdlineKind;
use crate::vi::machine::{ViEffect, ViMode};
use crate::vi::message::ViMessage;
use crate::vi::regions::VisualMode;

fn p(line: usize, col: usize) -> Pos {
    Pos::new(line, col)
}

#[test]
fn searching_and_gn() {
    table(&[
        ("|foo bar foo", "/foo<CR>", "foo bar |foo"),
        ("|cat concat cat", "*", "cat concat |cat"),
        ("|one two one", "d/two<CR>", "|two one"),
        ("a|b b\nb", ":%s/b/X/g<CR>", "aX X\n|X"),
        // A pattern naming a line break reaches across lines.
        ("|ab\ncd\nab\ncd", "/b\\nc<CR>", "a|b\ncd\nab\ncd"),
        ("|ab\ncd\nab\ncd", "/b\\nc<CR>n", "ab\ncd\na|b\ncd"),
        // `cgn` changes the next match; `.` changes the one after.
        (
            "|foo x foo x foo",
            "/foo<CR>cgnbar<Esc>",
            "foo x ba|r x foo",
        ),
        (
            "|foo x foo x foo",
            "/foo<CR>cgnbar<Esc>.",
            "foo x bar x ba|r",
        ),
        // On a match, gn takes that one.
        ("x f|oo foo", "/foo<CR>Ndgn", "x | foo"),
        ("|a foo b foo", "/foo<CR>ggdgN", "a foo b| "),
        ("|foo bar foo", "/foo<CR>x", "foo bar |oo"),
        ("|a1\na2\na3", ":g/a/s/\\d/N/<CR>", "aN\naN\n|aN"),
    ]);
}

#[test]
fn a_pattern_too_expensive_is_refused_and_the_machine_goes_on() {
    let mut v = Vi::new(&format!("|{}c", "a".repeat(40)));
    v.keys("/(a|aa)+\\1b<CR>");
    assert!(matches!(
        v.m.status().message,
        Some(ViMessage::PatternTooExpensive(_))
    ));
    v.keys("x");
    assert_eq!(v.text(), "a".repeat(39) + "c");
}

#[test]
fn gn_selects_the_match_and_stretches_the_selection() {
    let mut v = Vi::new("|ab foo cd foo");
    v.keys("/foo<CR>gg").keys("gn");
    assert_eq!(v.m.mode(), ViMode::Visual(VisualMode::Char));
    assert_eq!(
        v.doc.selection(),
        Selection {
            anchor: p(0, 3),
            head: p(0, 5)
        }
    );
    v.keys("gn");
    assert_eq!(v.doc.selection().head, p(0, 12));

    let mut v = Vi::new("|ab foo cd foo ef foo");
    v.keys("/foo<CR>$gN");
    assert_eq!(
        v.doc.selection(),
        Selection {
            anchor: p(0, 19),
            head: p(0, 17)
        }
    );
    v.keys("gN");
    assert_eq!(v.doc.selection().head, p(0, 10));

    let mut v = Vi::new("|foo bar foo");
    v.keys("/foo<CR>0llgn");
    assert_eq!(
        v.doc.selection(),
        Selection {
            anchor: p(0, 0),
            head: p(0, 2)
        }
    );

    let mut v = Vi::new("|ab");
    v.keys("/x*<CR>gn");
    assert_eq!(v.m.mode(), ViMode::Visual(VisualMode::Char));
    assert!(v.doc.selection().anchor.col <= 1);
}

#[test]
fn loops_run_straight_through() {
    let mut v = Vi::new("|a\nb");
    v.keys(":g/./normal A!<CR>").keys("2@:");
    assert_eq!(v.text(), "a!!!\nb!!!");
    let mut v = Vi::new("|x a\nx a");
    v.keys("/a<CR>gg").keys(":%normal 0nrA<CR>");
    assert_eq!(v.text(), "x A\nx A");
}

#[test]
fn colon_opens_the_machines_own_command_line_and_visual_seeds_the_range() {
    let mut v = Vi::new("|a\nb");
    v.keys(":");
    assert_eq!(
        v.m.status().cmdline.map(|c| (c.kind, c.text)),
        Some((CmdlineKind::Ex, String::new()))
    );
    let mut v = Vi::new("|a\nb\nc");
    v.keys("Vj:");
    assert_eq!(
        v.m.status().cmdline.map(|c| c.text).as_deref(),
        Some("'<,'>")
    );
    assert_eq!(v.m.mode(), ViMode::Normal);
    assert_eq!(v.effects, []);
    let mut v = Vi::new("|a\nb\nc");
    v.keys("3:");
    assert_eq!(
        v.m.status().cmdline.map(|c| c.text).as_deref(),
        Some(".,.+2")
    );
}

#[test]
fn a_read_only_surface_still_searches_and_opens_the_command_line() {
    let mut v = Vi::new("|a\nb");
    v.read_only = true;
    v.keys(":");
    assert_eq!(v.m.status().cmdline.map(|c| c.kind), Some(CmdlineKind::Ex));
    v.keys("<Esc>/b<CR>");
    assert_eq!(v.bells(), 0);
    assert_eq!(v.doc.selection().head, p(1, 0));
}

#[test]
fn a_read_only_view_refuses_on_the_command_line_and_says_why() {
    for keys in [":q<CR>", ":q!<CR>", ":e!<CR>", ":set nu<CR>", ":x<CR>"] {
        let mut v = Vi::new("|a");
        v.read_only = true;
        v.keys(keys);
        assert_eq!(v.effects, [ViEffect::Bell], "{keys}");
    }
    let mut v = Vi::new("|a");
    v.read_only = true;
    v.keys(":q<CR>");
    assert_eq!(v.m.status().message, Some(ViMessage::NotInReadOnly));
    let mut v = Vi::new("|a\nb");
    v.read_only = true;
    v.keys(":2<CR>");
    assert_eq!(v.doc.selection().head, p(1, 0));
    v.keys("/a<CR>:noh<CR>");
    let Vi { doc, m, shared, .. } = &mut v;
    assert_eq!(
        m.search_highlights(doc, shared, 0, 1).matches,
        crate::search::LineMarks::new()
    );
}

#[test]
fn a_macro_running_normal_keeps_its_own_remaining_keys_out_of_it() {
    // Found by the random macro test: the `h` after `:normal Ax` was typed into the Insert session `:normal` left.
    let mut v = Vi::new("|");
    v.shared.registers.set(
        'q',
        crate::vi::registers::RegisterContent::new(
            ":v/b/normal Ax<CR>h",
            crate::vi::registers::RegisterKind::Char,
        ),
    );
    v.keys("@q");
    assert_eq!(v.show(), "|x");
}
