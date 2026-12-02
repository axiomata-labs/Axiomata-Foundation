//! The cases of `cmdmode.test.ts`: search and ex through the machine (the late clipboard's case went with the
//! asynchronous clipboard).

use super::{Vi, table};
use crate::position::{Pos, Range};
use crate::vi::cmdline::CmdlineKind;
use crate::vi::cmdmode::{CmdlineStatus, SearchHighlights};
use crate::vi::machine::{ViEffect, ViMode};
use crate::vi::message::ViMessage;
use crate::vi::options::{SetOption, SetValue};
use crate::vi::shared::{History, SearchMemory};

fn p(line: usize, col: usize) -> Pos {
    Pos::new(line, col)
}

fn highlights(v: &mut Vi, first: usize, last: usize) -> SearchHighlights {
    let Vi { doc, m, shared, .. } = v;
    m.search_highlights(doc, shared, first, last)
}

fn message(v: &Vi) -> Option<ViMessage> {
    v.m.status().message
}

#[test]
fn search_as_a_motion() {
    table(&[
        ("|foo bar foo", "/foo<CR>", "foo bar |foo"),
        ("|foo bar foo", "/foo<CR>n", "|foo bar foo"),
        ("foo bar |foo", "?bar<CR>", "foo |bar foo"),
        ("foo |bar foo bar", "?foo<CR>n", "foo bar |foo bar"),
        ("|a b a b a", "/a<CR>N", "|a b a b a"),
        ("|a b a b a", "3/a<CR>", "|a b a b a"),
        ("|a b a b a", "2/a<CR>", "a b a b |a"),
        ("|x\nFoo\nfoo", "/foo<CR>", "x\n|Foo\nfoo"),
        ("|x\nFoo\nfoo", "/Foo<CR>n", "x\n|Foo\nfoo"),
        ("|x cat concat cat", "/\\<cat\\><CR>n", "x cat concat |cat"),
        // An empty pattern searches for the last one again.
        ("|a a a", "/a<CR>/<CR>", "a a |a"),
        // A count on n/N repeats the search that many times, wrapping if it must.
        ("|a b a b a b a", "/a<CR>3n", "|a b a b a b a"),
        ("|x a y a z", "?a<CR>N", "x |a y a z"),
    ]);
}

#[test]
fn star_and_hash() {
    table(&[
        ("|foo food foo", "*", "foo food |foo"),
        ("foo food |foo", "#", "|foo food foo"),
        ("|foo bar foo", "*n", "|foo bar foo"),
        // Not on a word: the next word on the line.
        ("|  foo x foo", "*", "  foo x |foo"),
        ("|Foo foo Foo", "*", "Foo foo |Foo"),
        ("|a b a c a", "2#", "a b |a c a"),
    ]);
}

#[test]
fn operators_and_visual_with_a_search() {
    table(&[
        ("|one two three", "d/thr<CR>", "|three"),
        ("one two |three", "d?two<CR>", "one |three"),
        ("|a x b x c", "d/x<CR>.", "|x c"),
        ("|one two", "c/two<CR>1 <Esc>", "1| two"),
        ("|a b c", "dn", "|a b c"),
        ("|a b a", "/a<CR>ggdn", "|a"),
        // `.` after a change with a search motion replays the whole thing: the search, then the typed text.
        ("|a x b x c x d", "c/x<CR>ZZ<Esc>.", "ZZ|Zx b x c x d"),
        ("|a b c", "v/c<CR>d", "|"),
    ]);
}

#[test]
fn substitute() {
    table(&[
        ("|a a\na a", ":s/a/b/<CR>", "|b a\na a"),
        ("|a a\na a", ":s/a/b/g<CR>", "|b b\na a"),
        ("|a a\na a", ":%s/a/b/g<CR>", "b b\n|b b"),
        ("|x\n  a\na", ":%s/a/b/<CR>", "x\n  b\n|b"),
        ("|a\na\na\na", ":2,3s/a/b/<CR>", "a\nb\n|b\na"),
        ("|a\na\na", "Vj:s/a/b/<CR>", "b\n|b\na"),
        ("|foo-bar", ":s/\\(foo\\)-\\(bar\\)/x/<CR>", "|foo-bar"),
        ("|foo-bar", ":s/(foo)-(bar)/\\2-\\1/<CR>", "|bar-foo"),
        ("|a,b", ":s/,/\\r/<CR>", "a\n|b"),
        ("|a b", ":s/a/[&]/<CR>", "|[a] b"),
        ("|a\na", ":%s/a/b/<CR>u", "|a\na"),
        ("|a a\na a", ":s/a/b/g<CR>j&", "b b\n|b a"),
        ("|a a\na a", ":s/a/b/g<CR>j:&&<CR>", "b b\n|b b"),
        ("|x foo", "/foo<CR>:s//bar/<CR>", "|x bar"),
        ("|a\nb", ":s/a/X/<CR>j:s/b/~~/<CR>", "X\n|XX"),
        ("|a,b\nc,d", ":%s/,/\\r/<CR>", "a\nb\nc\n|d"),
        // The block's columns do not matter to an ex range: `'<`/`'>` are its first and last line.
        ("|a a\na a\nx x", "<C-v>j:s/a/b/<CR>", "b a\n|b a\nx x"),
    ]);
}

#[test]
fn goto_repeat_ex_and_history() {
    table(&[
        ("|a\nb\nc", ":3<CR>", "a\nb\n|c"),
        ("|a\nb\nc", ":3<CR>``", "|a\nb\nc"),
        ("|a\na\na", ":s/a/b/<CR>j@:", "b\n|b\na"),
        ("|a\na\na", ":s/a/b/<CR>j@:j@@", "b\nb\n|b"),
        ("|a\na", ":s/a/b/<CR>j:<Up><CR>", "b\n|b"),
        ("|ab", ":s/<C-r>=/x/<CR>", "|ab"),
        ("|a\na\na", "qq:s/a/b/<CR>jq@q", "b\nb\n|a"),
        ("|a x\na x", "qqd/x<CR>jq0@q", "x\n|x"),
    ]);
}

#[test]
fn the_command_line_in_the_pill() {
    let mut v = Vi::new("|a");
    v.keys(":se");
    let status = CmdlineStatus {
        kind: CmdlineKind::Ex,
        text: "se".to_owned(),
        cursor: 2,
        register: false,
    };
    assert_eq!(v.m.status().cmdline, Some(status));
    assert!(v.m.in_command_line());
    v.keys("<Esc>");
    assert_eq!(v.m.status().cmdline, None);
    assert!(!v.m.in_command_line());

    let mut v = Vi::new("|a");
    v.keys(":noh<Tab>");
    assert_eq!(
        v.m.status().cmdline.map(|c| c.text).as_deref(),
        Some("nohlsearch")
    );

    let mut v = Vi::new("|foo");
    v.keys("yiw:<C-r>0");
    assert_eq!(v.m.status().cmdline.map(|c| c.text).as_deref(), Some("foo"));
    v.keys("<C-r>");
    assert_eq!(v.m.status().cmdline.map(|c| c.register), Some(true));

    let mut v = Vi::new("|a");
    v.keys("/a<CR>:noh<CR>");
    let shared = &v.shared;
    assert_eq!(
        shared.search.last.as_ref().map(|s| s.pattern.as_str()),
        Some("a")
    );
    assert_eq!(shared.search.last_ex.as_deref(), Some("noh"));
}

#[test]
fn messages() {
    let mut v = Vi::new("|a");
    v.keys("/zzz<CR>");
    assert_eq!(
        message(&v),
        Some(ViMessage::PatternNotFound("zzz".to_owned()))
    );
    assert!(v.bells() > 0);
    v.keys("l");
    assert_eq!(message(&v), None);

    let mut v = Vi::new("a |b a");
    v.keys("/a<CR>/a<CR>");
    assert_eq!(
        message(&v),
        Some(ViMessage::SearchWrapped { backward: false })
    );

    let mut v = Vi::new("|a\na\na");
    v.keys(":%s/a/b/<CR>");
    assert_eq!(
        message(&v),
        Some(ViMessage::SubstitutionsOnLines { count: 3, lines: 3 })
    );

    let mut v = Vi::new("|a");
    v.keys(":bogus<CR>");
    assert_eq!(
        message(&v),
        Some(ViMessage::NotAnEditorCommand("bogus".to_owned()))
    );
    v.keys("n");
    assert_eq!(message(&v), Some(ViMessage::NoPreviousRegex));
}

#[test]
fn effects_for_the_view() {
    let mut v = Vi::new("|a");
    v.keys(":w<CR>:q<CR>:q!<CR>:e!<CR>:x<CR>");
    assert_eq!(
        v.effects,
        [
            ViEffect::Save,
            ViEffect::Quit { force: false },
            ViEffect::Quit { force: true },
            ViEffect::Reload,
            ViEffect::Quit { force: false },
        ]
    );
    let mut v = Vi::new("|a");
    v.keys("x:q<CR>");
    assert_eq!(message(&v), Some(ViMessage::NoWriteSinceChange));
    v.keys(":x<CR>:wq<CR>");
    let shown: Vec<_> = v
        .effects
        .iter()
        .filter(|e| **e != ViEffect::Bell)
        .cloned()
        .collect();
    assert_eq!(shown, [ViEffect::SaveQuit, ViEffect::SaveQuit]);

    let mut v = Vi::new("|a");
    v.keys("x:q!<CR>");
    assert_eq!(message(&v), None);
    assert_eq!(v.effects, [ViEffect::Quit { force: true }]);

    let mut v = Vi::new("|a");
    v.keys(":set nowrap<CR>:set rnu!<CR>");
    assert_eq!(
        v.effects,
        [
            ViEffect::Set {
                option: SetOption::Wrap,
                value: SetValue::Off
            },
            ViEffect::Set {
                option: SetOption::RelativeNumber,
                value: SetValue::Toggle
            },
        ]
    );
}

#[test]
fn incsearch_shows_the_typed_patterns_matches_without_moving() {
    let mut v = Vi::new("|a b a");
    v.keys("/a");
    let drawn = highlights(&mut v, 0, 0);
    assert_eq!(drawn.matches, vec![(0, vec![0..1, 4..5])]);
    assert_eq!(drawn.current, Some(Range::new(p(0, 4), p(0, 5))));
    assert_eq!(v.m.reveal_target(&v.doc), Some(p(0, 4)));
    assert_eq!(v.doc.selection().head, p(0, 0));
    v.keys("<Esc>");
    assert_eq!(v.m.reveal_target(&v.doc), None);
}

#[test]
fn hlsearch_stays_until_noh_and_comes_back_with_n_or_star() {
    let mut v = Vi::new("|a b a");
    v.keys("/b<CR>");
    assert_eq!(highlights(&mut v, 0, 0).matches.len(), 1);
    v.keys(":noh<CR>");
    assert_eq!(
        highlights(&mut v, 0, 0).matches,
        crate::search::LineMarks::new()
    );
    v.keys("n");
    assert_eq!(highlights(&mut v, 0, 0).matches.len(), 1);
    let mut v = Vi::new("|foo bar foo");
    v.keys("/foo<CR>:noh<CR>l");
    assert_eq!(
        highlights(&mut v, 0, 0).matches,
        crate::search::LineMarks::new()
    );
    v.keys("*");
    assert_eq!(highlights(&mut v, 0, 0).matches.len(), 1);
}

#[test]
fn search_memory_caps_moves_repeats_and_ignores_empty_entries() {
    let mut memory = SearchMemory::default();
    for i in 0..105 {
        memory.remember(History::Search, &format!("p{i}"));
    }
    let list = memory.history(History::Search);
    assert_eq!(
        (list.len(), list[0].as_str(), list[99].as_str()),
        (100, "p5", "p104")
    );
    let mut memory = SearchMemory::default();
    for entry in ["w", "s/a/b/", "w", ""] {
        memory.remember(History::Command, entry);
    }
    assert_eq!(memory.history(History::Command), ["s/a/b/", "w"]);
}

#[test]
fn ctrl_o_returns_to_insert_after_a_command_line_or_a_search() {
    let mut v = Vi::new("|a\nb");
    v.keys("i<C-o>:");
    assert_eq!(v.m.mode(), ViMode::Normal);
    v.keys("2<CR>");
    assert_eq!(v.m.mode(), ViMode::Insert);
    v.keys("x<Esc>");
    assert_eq!(v.show(), "a\n|xb");
    let mut v = Vi::new("|a b");
    v.keys("i<C-o>/b<CR>");
    assert_eq!(v.m.mode(), ViMode::Insert);
    assert_eq!(v.doc.selection().head, p(0, 2));
}

#[test]
fn a_read_only_surface_searches_but_refuses_changes_on_the_command_line() {
    let mut v = Vi::new("|a b a");
    v.read_only = true;
    v.keys("/b<CR>");
    assert_eq!(v.doc.selection().head, p(0, 2));
    v.keys(":s/a/x/<CR>");
    assert_eq!(message(&v), Some(ViMessage::NotModifiable));
    v.keys("d/a");
    assert!(!v.m.in_command_line());
    assert_eq!(v.text(), "a b a");
    let mut v = Vi::new("|a");
    v.read_only = true;
    v.keys(":x<CR>");
    assert_eq!(message(&v), Some(ViMessage::ReadOnlyWrite));
    assert_eq!(v.effects, [ViEffect::Bell]);
}

#[test]
fn global_delete_and_normal() {
    table(&[
        ("|a1\nb\na2\nc", ":g/a/d<CR>", "b\n|c"),
        ("|a1\nb\na2\nc", ":v/a/d<CR>", "a1\n|a2"),
        ("|a1\nb\na2\nc", ":g!/a/d<CR>", "a1\n|a2"),
        // Marked first, then visited: deleting one line does not skip the next.
        ("|x\nx\nx\ny", ":g/x/d<CR>", "|y"),
        ("|a1\nb\na2", ":g/a/s/\\d/N/<CR>", "aN\nb\n|aN"),
        ("|a\nb\na", ":g/a/normal Ax<CR>", "ax\nb\na|x"),
        // `:normal` joining lines shrinks the line count as `:g` visits them: the anchors follow.
        (
            "|a1\nx\na2\ny\na3\nz",
            ":g/a/normal J<CR>",
            "a1 x\na2 y\na3| z",
        ),
        // A replacement that puts a real line break in grows the line count as `:g` runs.
        ("|a,b\na,c", ":g/a/s/,/\\r/<CR>", "a\nb\na\n|c"),
        ("|one\ntwo\nthree", ":2,3d<CR>", "|one"),
        ("|one\ntwo\nthree", ":d<CR>", "|two\nthree"),
        ("|one\ntwo", ":%normal I- <CR>", "- one\n-| two"),
        ("|a\nb", ":g/z/d<CR>", "|a\nb"),
        // The one empty line of an empty file is marked, but there is always at least one line left.
        ("|", ":v/x/d<CR>", "|"),
    ]);
}

#[test]
fn substitute_across_lines_and_with_confirmation() {
    table(&[
        ("|a,\nb,\nc", ":%s/,\\n/ /<CR>", "|a b c"),
        ("|x x\nx", ":%s/x/y/gc<CR>yny", "y x\n|y"),
        ("|x x\nx", ":%s/x/y/gc<CR>a", "y y\n|y"),
        ("|x x\nx", ":%s/x/y/gc<CR>yq", "|y x\nx"),
        ("|x x\nx", ":%s/x/y/gc<CR>nl", "|x y\nx"),
        // Without g, one match a line.
        ("|x x\nx", ":%s/x/y/c<CR>yy", "y x\n|y"),
    ]);
}

#[test]
fn global_and_confirmed_substitute_are_one_undo_step() {
    table(&[
        ("|a\nb\na\nb", ":g/a/d<CR>u", "|a\nb\na\nb"),
        ("|x x", ":s/x/y/gc<CR>yyu", "|x x"),
    ]);
    let mut v = Vi::new("|ab ab");
    v.keys(":s/b/Z/gc<CR>");
    assert_eq!(message(&v), Some(ViMessage::ReplaceWith("Z".to_owned())));
    assert_eq!(
        highlights(&mut v, 0, 0).current,
        Some(Range::new(p(0, 1), p(0, 2)))
    );
    let mut v = Vi::new("|a");
    v.keys(":g/a/g/a/d<CR>");
    assert_eq!(v.show(), "|a");
    assert_eq!(message(&v), Some(ViMessage::GlobalRecursive));
}

#[test]
fn confirmed_substitute_edge_cases() {
    let mut v = Vi::new("|x x x x");
    v.keys(":s/x/y/gc<CR>nnay");
    assert_eq!(v.show(), "|x x y y");

    let mut v = Vi::new("|ab\ncd");
    v.keys(":%s/^/> /gc<CR>");
    assert_eq!(message(&v), Some(ViMessage::ReplaceWith("> ".to_owned())));
    v.keys("y");
    assert_eq!(message(&v), Some(ViMessage::ReplaceWith("> ".to_owned())));
    v.keys("y");
    assert_eq!(v.show(), "> ab\n|> cd");
    assert_eq!(message(&v), Some(ViMessage::Substitutions(2)));

    let mut v = Vi::new("|a,\nb,\nc");
    v.keys(":%s/,\\n/ /gc<CR>y");
    assert_eq!(message(&v), Some(ViMessage::ReplaceWith(" ".to_owned())));
    v.keys("y");
    assert_eq!(v.show(), "|a b c");

    let mut v = Vi::new("|x x x");
    v.keys(":s/x/y/gc<CR>y");
    assert_eq!(message(&v), Some(ViMessage::ReplaceWith("y".to_owned())));
    v.keys("<Esc>");
    assert_eq!(v.show(), "|y x x");
    v.keys("u");
    assert_eq!(v.show(), "|x x x");
}

#[test]
fn a_loop_of_normal_is_one_undo_step() {
    table(&[
        ("|a\nb\nc", ":%normal Ax<CR>u", "|a\nb\nc"),
        ("|a\nb\nc", ":g/./normal Ax<CR>u", "|a\nb\nc"),
    ]);
}

#[test]
fn confirming_all_on_text_that_cannot_change_ends_the_round() {
    let mut v = Vi::new("|a a a");
    v.doc.set_read_only(true);
    v.keys(":s/a/b/gc<CR>a");
    assert!(!v.m.in_command_line());
    assert_eq!(v.text(), "a a a");
    assert_eq!(message(&v), Some(ViMessage::NotModifiable));
}

#[test]
fn a_repeated_substitute_keeps_asking_at_each_match() {
    let mut v = Vi::new("|a\na");
    v.keys(":s/a/b/c<CR>yj&");
    assert_eq!(message(&v), Some(ViMessage::ReplaceWith("b".to_owned())));
}

#[test]
fn global_with_bang_as_its_own_delimiter() {
    table(&[("|a1\nb\na2", ":g!x!d<CR>", "|a1\nb\na2")]);
    table(&[("|xa\nb\nxc", ":g!x!d<CR>", "|b")]);
}

#[test]
fn a_failing_key_inside_normal_ends_normal_not_the_macro_around_it() {
    let mut v = Vi::new("|a\nb");
    v.shared.registers.set(
        'q',
        crate::vi::registers::RegisterContent::new(
            ":%normal jx<CR>iZ<Esc>",
            crate::vi::registers::RegisterKind::Char,
        ),
    );
    v.keys("gg@q");
    assert!(v.text().contains('Z'), "{}", v.text());
}
