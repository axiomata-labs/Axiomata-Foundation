//! The cases of `editor/vi/vi.test.ts`.

use super::{Clip, Vi, table, vi};
use crate::commands::Command;
use crate::document::Change;
use crate::position::{Pos, Range};
use crate::snippet::CompletionEdit;
use crate::vi::keys::{Special, ViKey, keys_to_text, parse_keys};
use crate::vi::machine::{CursorShape, LocationKind, ViEffect, ViMode};
use crate::vi::parse::{Body, ParseMode, ParseResult, Target, parse};
use crate::vi::regions::{Region, VisualMode};
use crate::vi::scroll::ScrollTo;
use crate::vi::shared::{FileMark, ViShared};

fn p(line: usize, col: usize) -> Pos {
    Pos::new(line, col)
}

#[test]
fn parses_vim_notation_and_writes_it_back() {
    let ch = ViKey::Char;
    assert_eq!(
        parse_keys("ci(<Esc>"),
        [ch('c'), ch('i'), ch('('), ViKey::Special(Special::Esc)]
    );
    assert_eq!(
        parse_keys("a<lt>b<C-r>a"),
        [ch('a'), ch('<'), ch('b'), ViKey::ctrl('r'), ch('a')]
    );
    assert_eq!(
        parse_keys("<nope>"),
        "<nope>".chars().map(ch).collect::<Vec<_>>()
    );
    let keys = [
        ch('d'),
        ch('<'),
        ViKey::Special(Special::Esc),
        ViKey::Text("x<y".to_owned()),
    ];
    assert_eq!(keys_to_text(&keys), "d<lt><Esc>x<lt>y");
}

fn done(keys: &str) -> Result<crate::vi::parse::Parsed, &'static str> {
    match parse(&parse_keys(keys), ParseMode::Normal, false) {
        ParseResult::Done(cmd) => Ok(cmd),
        ParseResult::Incomplete => Err("incomplete"),
        ParseResult::Invalid => Err("invalid"),
    }
}

#[test]
fn parse_multiplies_counts_and_keeps_the_keys_without_them() {
    let cmd = done("2d3w").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(cmd.count, Some(6));
    assert_eq!(
        cmd.body,
        Body::Operator {
            op: "d",
            target: Target::Motion {
                name: "w",
                ch: None
            },
            ch: None
        }
    );
    assert_eq!(cmd.plain, [ViKey::Char('d'), ViKey::Char('w')]);
    let cmd = done("\"a2yy").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((cmd.register, cmd.count), (Some('a'), Some(2)));
    assert!(matches!(
        cmd.body,
        Body::Operator {
            target: Target::Line,
            ..
        }
    ));
}

#[test]
fn parse_waits_for_what_is_missing_and_refuses_what_cannot_be() {
    for keys in ["d", "g", "gU", "di"] {
        assert_eq!(done(keys).err(), Some("incomplete"), "{keys}");
    }
    assert_eq!(done("dq").err(), Some("invalid"));
    assert_eq!(
        done("0").map(|c| c.body).ok(),
        Some(Body::Motion {
            name: "0",
            ch: None
        })
    );
    assert_eq!(
        done("gUiw").map(|c| c.body).ok(),
        Some(Body::Operator {
            op: "gU",
            target: Target::Object {
                inner: true,
                name: 'w'
            },
            ch: None
        })
    );
    assert!(matches!(
        done("gcc").map(|c| c.body),
        Ok(Body::Operator {
            op: "gc",
            target: Target::Line,
            ..
        })
    ));
    assert!(matches!(
        done("ysiw)").map(|c| c.body),
        Ok(Body::Operator {
            op: "ys",
            ch: Some(')'),
            ..
        })
    ));
    assert_eq!(
        done("cs'\"").map(|c| c.body).ok(),
        Some(Body::Command {
            name: "cs",
            ch: Some('\''),
            ch2: Some('"')
        })
    );
    assert_eq!(
        done("fx").map(|c| c.body).ok(),
        Some(Body::Motion {
            name: "f",
            ch: Some('x')
        })
    );
}

#[test]
fn motions() {
    table(&[
        ("|foo bar baz", "w", "foo |bar baz"),
        ("|foo.bar baz", "w", "foo|.bar baz"),
        ("|foo.bar baz", "W", "foo.bar |baz"),
        ("foo |bar", "w", "foo ba|r"),
        ("foo\n\n|bar", "b", "foo\n|\nbar"),
        ("foo |bar baz", "2w", "foo bar ba|z"),
        ("|foo bar", "e", "fo|o bar"),
        ("fo|o bar", "e", "foo ba|r"),
        ("foo ba|r", "b", "foo |bar"),
        ("foo ba|r", "ge", "fo|o bar"),
        ("  |  foo", "0", "|    foo"),
        ("|    foo", "^", "    |foo"),
        ("|foo bar", "$", "foo ba|r"),
        ("|a\nb\nc", "2j", "a\nb\n|c"),
        ("a\nb\n|c", "gg", "|a\nb\nc"),
        ("|a\nb\nc", "G", "a\nb\n|c"),
        ("|a\nb\nc", "2G", "a\n|b\nc"),
        ("|foo(bar)", "fb", "foo(|bar)"),
        ("|foo(bar)", "t)", "foo(ba|r)"),
        ("foo(ba|r)", "F(", "foo|(bar)"),
        ("|a,b,c", "f,;", "a,b|,c"),
        ("|a,b,c", "f,;,", "a|,b,c"),
        ("|fn a(b(c)) {}", "%", "fn a(b(c)|) {}"),
        ("fn a(b(c)|) {}", "%", "fn a|(b(c)) {}"),
        ("|a\nb\n\nc\nd", "}", "a\nb\n|\nc\nd"),
        ("a\nb\n\nc\n|d", "{", "a\nb\n|\nc\nd"),
        ("|ab\ncdef\ngh", "lljj", "ab\ncdef\ng|h"),
        ("|abcdef\nab\nabcdef", "$jj", "abcdef\nab\nabcde|f"),
        ("one. |two. three.", ")", "one. two. |three."),
        ("|a\n  b", "+", "a\n  |b"),
        ("x|yz", "h", "|xyz"),
        ("|xyz", "3l", "xy|z"),
    ]);
}

#[test]
fn operators_with_motions_and_objects() {
    table(&[
        ("|foo bar baz", "dw", "|bar baz"),
        ("foo |bar", "dw", "foo| "),
        ("|foo bar baz", "d2w", "|baz"),
        ("|foo bar baz", "2dw", "|baz"),
        ("foo |bar baz", "cwqux<Esc>", "foo qu|x baz"),
        ("|foo bar", "d$", "|"),
        ("foo |bar", "D", "foo| "),
        ("|a\nb\nc", "dd", "|b\nc"),
        ("a\nb\n|c", "dd", "a\n|b"),
        ("|a\nb\nc", "2dd", "|c"),
        ("|a\nb\nc", "dj", "|c"),
        ("a\n|b\nc", "dk", "|c"),
        ("|a\nb\nc", "dG", "|"),
        ("foo(|bar, baz)", "di(", "foo(|)"),
        ("foo(|bar, baz)", "da(", "fo|o"),
        ("say \"|hi there\" now", "ci\"yo<Esc>", "say \"y|o\" now"),
        ("say \"|hi\" now", "da\"", "say |now"),
        ("fn f() {\n    |a();\n    b();\n}", "di{", "fn f() {\n|}"),
        ("x = [1, |2]", "ci[3<Esc>", "x = [|3]"),
        ("foo |bar baz", "diw", "foo | baz"),
        ("foo |bar baz", "daw", "foo |baz"),
        ("<a><b>|x</b></a>", "dit", "<a><b>|</b></a>"),
        ("<a><b>|x</b></a>", "d2at", "|"),
        ("|a\nb\n\nc", "dap", "|c"),
        ("|a\nb\n\nc", "yipP", "|a\nb\na\nb\n\nc"),
        ("|foo bar", "gUiw", "|FOO bar"),
        ("|Foo Bar", "g~~", "|fOO bAR"),
        ("|FOO bar", "guw", "|foo bar"),
        ("|a\nb", ">j", "    |a\n    b"),
        ("    |a", "<<", "|a"),
        // The file indents by two, so `>>` does too.
        ("|a\n  b\nc", ">>", "  |a\n  b\nc"),
        ("|a {\nb\n}", "=G", "|a {\n    b\n}"),
        ("|a\nb", "gcj", "|// a\n// b"),
        ("// |a", "gcc", "|a"),
        ("|foo bar", "ysiw)", "|(foo) bar"),
        ("|foo bar", "ysiw(", "|( foo ) bar"),
        ("(|foo) bar", "cs)]", "|[foo] bar"),
        ("'|foo' bar", "cs'\"", "|\"foo\" bar"),
        ("[ |foo ] bar", "ds[", "|foo bar"),
        ("  |foo", "yss\"", "  |\"foo\""),
    ]);
}

#[test]
fn commands() {
    table(&[
        ("|abc", "x", "|bc"),
        ("ab|c", "x", "a|b"),
        ("ab|c", "X", "a|c"),
        ("|abc", "3x", "|"),
        ("|abc", "sX<Esc>", "|Xbc"),
        ("|a\nb", "Sx<Esc>", "|x\nb"),
        ("  |abc", "Cz<Esc>", "  |z"),
        ("|abc", "rx", "|xbc"),
        ("|abc", "3rx", "xx|x"),
        ("|abc", "4rx", "|abc"),
        ("|abc", "~~", "AB|c"),
        ("|a\nb\nc", "J", "a| b\nc"),
        ("|a\n   b", "gJ", "a|   b"),
        ("|a\nb\nc", "3J", "a b| c"),
        ("|x 7 y", "<C-a>", "x |8 y"),
        ("|x 7 y", "10<C-x>", "x -|3 y"),
        ("|x 0x0f", "<C-a>", "x 0x1|0"),
        ("|abc", "ix<Esc>", "|xabc"),
        ("|abc", "ax<Esc>", "a|xbc"),
        ("  a|bc", "Ix<Esc>", "  |xabc"),
        ("a|bc", "Ax<Esc>", "abc|x"),
        ("|abc", "3ix<Esc>", "xx|xabc"),
        ("  |a", "ob<Esc>", "  a\n  |b"),
        ("  |a", "Ob<Esc>", "  |b\n  a"),
        ("|a", "2ob<Esc>", "a\nb\n|b"),
        ("|abcd", "Rxy<Esc>", "x|ycd"),
        ("|abcd", "Rxy<BS><Esc>", "|xbcd"),
        ("|ab", "ifoo<CR>bar<Esc>", "foo\nba|rab"),
        ("foo ba|r", "a baz<C-w><Esc>", "foo bar| "),
        ("|a", "ib<C-t><Esc>", "    |ba"),
    ]);
}

#[test]
fn put_and_registers() {
    table(&[
        ("|foo bar", "yiwP", "fo|ofoo bar"),
        ("|foo bar", "yiwwp", "foo bfo|oar"),
        ("|a\nb", "yyp", "a\n|a\nb"),
        ("|a\nb", "yyP", "|a\na\nb"),
        ("|a\nb", "yy2p", "a\n|a\na\nb"),
        ("|a\nb", "ddp", "b\n|a"),
        ("|foo bar", "\"ayiww\"ap", "foo bfo|oar"),
        ("|foo bar", "\"ayiw\"Ayiww\"aP", "foo foofo|obar"),
        ("|foo bar", "dwP", "foo| bar"),
        ("|one two", "\"_dwP", "|two"),
        ("|a\nb", "yyjgp", "a\nb\n|a"),
        ("|foo bar", "yiwwviwp", "foo fo|o"),
        ("|abc", "xp", "b|ac"),
    ]);
}

#[test]
fn visual() {
    table(&[
        ("|foo bar", "vlld", "| bar"),
        ("foo |bar", "vhd", "foo|ar"),
        ("|a\nb\nc", "Vjd", "|c"),
        ("|foo bar", "veU", "|FOO bar"),
        ("|foo bar", "vey$p", "foo barfo|o"),
        ("|a\nb\nc", "Vj>", "    |a\n    b\nc"),
        ("|a\nb\nc", "VjJ", "a| b\nc"),
        ("|abc\nabc\nabc", "<C-v>jjld", "|c\nc\nc"),
        ("|abc\nabc\nabc", "<C-v>jjIx<Esc>", "|xabc\nxabc\nxabc"),
        ("|abc\nabc\nabc", "<C-v>jj$Ax<Esc>", "abc|x\nabcx\nabcx"),
        ("|abc\nabc", "<C-v>jlcX<Esc>", "|Xc\nXc"),
        ("|abcd", "vllrx", "|xxxd"),
        ("|foo (bar)", "f(vi(d", "foo (|)"),
        ("|foo bar", "vllSx", "|xfoox bar"),
        ("|foo bar", "vll<Esc>gvd", "| bar"),
        ("|foo bar", "vlloh d", "f| bar"),
    ]);
}

#[test]
fn repeat() {
    table(&[
        ("|a b c d", "dw.", "|c d"),
        ("|a b c d", "dw2.", "|d"),
        ("|abc abc", "cwx<Esc>w.", "x |x"),
        ("|a\na\na", "Ax<Esc>j.j.", "ax\nax\na|x"),
        ("|abcdef", "vld.", "|ef"),
        ("|a\nb\nc\nd", "Vjd.", "|"),
        ("|x x x", "rZw.w.", "Z Z |Z"),
    ]);
}

#[test]
fn undo() {
    table(&[
        ("|foo bar", "cwbaz<Esc>u", "|foo bar"),
        ("|foo", "ia<Esc>ib<Esc>u", "|afoo"),
        ("|foo", "xxu<C-r>", "|o"),
        ("|a b", "dwdwuu", "|a b"),
    ]);
}

#[test]
fn macros_record_into_a_register_and_play_back_with_a_count() {
    assert_eq!(
        vi("|a1\na1\na1\na1", "qqA!<Esc>jq2@q"),
        "a1!\na1!\na1!\na|1"
    );
}

#[test]
fn macros_repeat_the_last_one_with_at_at() {
    assert_eq!(vi("|x\nx\nx", "qwix<Esc>jq@w@@"), "xx\nxx\n|xx");
}

#[test]
fn macros_are_stored_as_vim_notation() {
    let mut v = Vi::new("|a");
    v.keys("qqciw<lt>b<Esc>q");
    assert_eq!(v.register('q').as_deref(), Some("ciw<lt>b<Esc>"));
}

#[test]
fn jumps_to_a_mark_by_line_or_exactly() {
    assert_eq!(vi("a\nb|cd\ne", "majj'a"), "a\n|bcd\ne");
    assert_eq!(vi("a\nb|cd\ne", "majj`a"), "a\nb|cd\ne");
}

#[test]
fn goes_back_and_forth_along_the_jump_list() {
    assert_eq!(vi("|a\nb\nc\nd", "G<C-o>"), "|a\nb\nc\nd");
    assert_eq!(vi("|a\nb\nc\nd", "G<C-o><C-i>"), "a\nb\nc\n|d");
    assert_eq!(vi("|a\nb\nc\nd", "G''"), "|a\nb\nc\nd");
}

#[test]
fn keeps_a_mark_on_its_line_when_lines_are_added_above() {
    assert_eq!(vi("a\n|b", "mbggOnew<Esc>'b"), "new\na\n|b");
}

#[test]
fn hands_a_file_mark_in_another_file_to_the_view() {
    let mut shared = ViShared::new(false);
    let mark = FileMark {
        file: "workspace:other.md".to_owned(),
        at: p(3, 0),
    };
    shared.file_marks.insert('A', mark);
    let mut v = Vi::with("|a", shared);
    v.keys("'A");
    assert!(v.effects.contains(&ViEffect::FileMark {
        file: "workspace:other.md".to_owned(),
        at: p(3, 0)
    }));
}

#[test]
fn reports_the_mode_the_pending_keys_and_the_cursor_shape() {
    let mut v = Vi::new("|abc");
    v.keys("\"a2d");
    assert_eq!(
        (v.m.status().mode, v.m.status().pending.as_str()),
        (ViMode::Normal, "\"a2d")
    );
    v.keys("<Esc>i");
    assert_eq!(v.m.status().mode, ViMode::Insert);
    assert_eq!(v.m.cursor_shape(), CursorShape::Bar);
    v.keys("<Esc>v");
    assert_eq!(v.m.status().mode, ViMode::Visual(VisualMode::Char));
    assert_eq!(
        v.m.visual_region(&v.doc, 4),
        Some(Region::Char {
            start: p(0, 0),
            end: p(0, 1)
        })
    );
    v.keys("<Esc>qa");
    assert_eq!(v.m.status().recording, Some('a'));
}

#[test]
fn refuses_changes_on_a_read_only_surface_but_moves_selects_and_yanks() {
    let mut v = Vi::new("|foo bar");
    v.read_only = true;
    v.keys("dwixwyiw");
    assert_eq!(v.show(), "foo |bar");
    assert_eq!(v.register('"').as_deref(), Some("bar"));
    assert!(v.bells() > 0);
}

#[test]
fn hands_hunks_and_scrolling_to_the_view() {
    let mut v = Vi::new("|a\nb");
    v.keys("]c[czz");
    assert_eq!(
        v.effects,
        [
            ViEffect::Hunk { forward: true },
            ViEffect::Hunk { forward: false },
            ViEffect::Scroll {
                line: 0,
                to: ScrollTo::Center
            },
        ]
    );
}

#[test]
fn hands_problems_definition_and_hover_to_the_view() {
    let mut v = Vi::new("|a\nb");
    v.keys("]d[dgdK");
    assert_eq!(
        v.effects,
        [
            ViEffect::Problem { forward: true },
            ViEffect::Problem { forward: false },
            ViEffect::Definition,
            ViEffect::Hover,
        ]
    );
}

#[test]
fn hands_gri_grt_and_grr_to_the_view_one_key_at_a_time() {
    let mut v = Vi::new("|a\nb");
    for key in "grigrtgrr".chars() {
        v.feed(ViKey::Char(key));
    }
    assert_eq!(
        v.effects,
        [
            ViEffect::Locations(LocationKind::Implementation),
            ViEffect::Locations(LocationKind::TypeDefinition),
            ViEffect::Locations(LocationKind::References),
        ]
    );
}

#[test]
fn hands_gra_to_the_view_at_the_cursor_or_with_the_selection() {
    let mut v = Vi::new("a|bc def\nghi");
    v.keys("gra").keys("vlgra").keys("jVgra");
    assert_eq!(
        v.effects,
        [
            ViEffect::CodeAction { range: None },
            ViEffect::CodeAction {
                range: Some(Range::new(p(0, 1), p(0, 3)))
            },
            ViEffect::CodeAction {
                range: Some(Range::new(p(1, 0), p(1, 3)))
            },
        ]
    );
    assert_eq!(v.m.mode(), ViMode::Normal);
}

#[test]
fn takes_a_completion_as_one_change_and_dot_repeats_its_text_without_the_import() {
    let mut v = Vi::new("|x\ny");
    v.keys("jAfo");
    let import = Change {
        range: Range::at(p(0, 0)),
        text: "use foo;\n".to_owned(),
    };
    let edit = CompletionEdit {
        before: 2,
        after: 0,
        text: "foobar".to_owned(),
        cursor: 6,
        stops: Vec::new(),
        extra: vec![import],
    };
    v.feed(ViKey::Command(Command::Complete(edit)));
    v.keys("<Esc>");
    assert_eq!(v.show(), "use foo;\nx\nyfooba|r");
    v.keys("k.");
    assert_eq!(v.show(), "use foo;\nxfooba|r\nyfoobar");
    v.keys("uu");
    assert_eq!(v.text(), "x\ny");
}

#[test]
fn still_takes_a_two_key_g_command_and_rings_for_an_unknown_gr() {
    assert_eq!(vi("|ab", "gvx"), "|b");
    let mut v = Vi::new("|ab");
    v.keys("grx");
    assert!(
        !v.effects
            .iter()
            .any(|e| matches!(e, ViEffect::Locations(_)))
    );
}

#[test]
fn the_clipboard_is_the_unnamed_register_while_shared_and_remembers_its_kind() {
    let clip = Clip::default();
    let mut v = Vi::with("|a\nb", ViShared::new(true));
    v.clip = Some(clip.clone());
    v.keys("yyjp");
    assert_eq!(v.show(), "a\nb\n|a");
    assert_eq!(*clip.0.borrow(), "a\n");
    "pasted".clone_into(&mut clip.0.borrow_mut());
    let mut w = Vi::with("|x", ViShared::new(true));
    w.clip = Some(clip);
    w.keys("p");
    assert_eq!(w.show(), "xpaste|d");
}

#[test]
fn more_insert_keys_and_commands() {
    table(&[
        ("|abc", "ix<C-o>$y<Esc>", "xab|yc"),
        ("|foo bar", "yiwA <C-r>\"<Esc>", "foo bar fo|o"),
        ("    ab|c", "a d<C-u><Esc>", "   | "),
        ("|abc\nxyz", "ifoo<Esc>jgibar<Esc>", "fooba|rabc\nxyz"),
        ("  |x = 1", "ccy<Esc>", "  |y"),
        ("|ab", "ix<Esc>3.", "xx|xxab"),
        ("|aaa", "3~", "AA|A"),
        ("|foo", "gUU", "|FOO"),
        ("|abc\nabc", "<C-v>jly$p", "abc|ab\nabcab"),
        ("|abc\nabcd", "<C-v>j$d", "|\n"),
        ("a|b \"cd\" e", "ci\"x<Esc>", "ab \"|x\" e"),
    ]);
}

fn thirty_lines() -> String {
    (0..30)
        .map(|i| format!("l{i}"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn moves_to_the_top_middle_and_bottom_of_the_screen() {
    let lines = thirty_lines();
    let line_of = |keys: &str, n: usize| {
        vi(&format!("|{lines}"), keys)
            .split('\n')
            .nth(n)
            .map(str::to_owned)
    };
    assert_eq!(line_of("L", 9).as_deref(), Some("|l9"));
    assert_eq!(line_of("M", 4).as_deref(), Some("|l4"));
    assert_eq!(line_of("3H", 2).as_deref(), Some("|l2"));
}

#[test]
fn moves_half_a_screen_with_ctrl_d_and_asks_the_view_to_scroll_with_it() {
    let mut v = Vi::new(&format!("|{}", thirty_lines()));
    v.keys("<C-d>");
    assert_eq!(v.doc.selection().head.line, 5);
    assert!(v.effects.contains(&ViEffect::ScrollLines { delta: 5 }));
}

#[test]
fn a_paste_inside_a_recorded_macro_replays() {
    let clip = Clip::default();
    "Z".clone_into(&mut clip.0.borrow_mut());
    let mut v = Vi::with("|a\nb", ViShared::new(true));
    v.clip = Some(clip);
    v.keys("qqpjq");
    assert_eq!(v.register('q').as_deref(), Some("pj"));
    assert_eq!(v.show(), "aZ\n|b");
    v.keys("@q");
    assert_eq!(v.show(), "aZ\nb|Z");
}

#[test]
fn close_ends_an_undo_group_an_insert_session_left_open() {
    let mut v = Vi::new("|foo");
    // "iX" without an Escape: the Insert session's undo group is never closed.
    v.keys("iX");
    assert_eq!(v.show(), "X|foo");
    assert!(v.doc.in_undo_group());
    let Vi {
        mut doc, m, shared, ..
    } = v;
    m.close(&mut doc);
    assert!(!doc.in_undo_group());
    // A fresh machine on the same document: its own edit must not join the abandoned group.
    let mut w = Vi::with("|", shared);
    w.m.close(&mut w.doc);
    w.doc = doc;
    w.m = crate::vi::ViMachine::new(&mut w.doc);
    w.keys("x");
    assert_eq!(w.show(), "X|oo");
    assert_eq!(w.doc.undo(), Ok(true));
    assert_eq!(w.show(), "X|foo");
    assert_eq!(w.doc.undo(), Ok(true));
    assert_eq!(w.show(), "|foo");
}
