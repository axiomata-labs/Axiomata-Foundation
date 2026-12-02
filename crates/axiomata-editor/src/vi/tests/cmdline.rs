//! The cases of `cmdline.test.ts` and `ex.test.ts`.

use crate::commands::{BackUnit, Command, Motion};
use crate::vi::cmdline::{CmdlineKind, CmdlineResult, CommandLine};
use crate::vi::ex::{ExCommand, ExContext, LineRange, complete_ex, parse_ex};
use crate::vi::keys::{ViKey, parse_keys};
use crate::vi::message::ViMessage;
use crate::vi::options::{SetOption, SetValue};

fn typed(line: &mut CommandLine, notation: &str) -> Option<CmdlineResult> {
    let mut last = None;
    for key in parse_keys(notation) {
        last = Some(line.key(&key));
    }
    last
}

fn line(kind: CmdlineKind, initial: &str) -> CommandLine {
    CommandLine::new(kind, initial, Vec::new(), None)
}

#[test]
fn types_moves_and_deletes_like_a_one_line_field() {
    let mut l = line(CmdlineKind::Ex, "");
    typed(&mut l, "abc<Left><Left>X<End>Y<Home>Z");
    assert_eq!((l.text.as_str(), l.cursor), ("ZaXbcY", 1));
    typed(&mut l, "<Del>");
    assert_eq!(l.text, "ZXbcY");
}

#[test]
fn deletes_a_word_and_everything_before_the_cursor() {
    let mut l = line(CmdlineKind::Ex, "s/foo bar");
    typed(&mut l, "<C-w>");
    assert_eq!(l.text, "s/foo ");
    typed(&mut l, "<C-u>");
    assert_eq!(l.text, "");
}

#[test]
fn submits_cancels_and_leaves_on_backspace_in_an_empty_line() {
    let result = |notation| typed(&mut line(CmdlineKind::Forward, "x"), notation);
    assert_eq!(result("<CR>"), Some(CmdlineResult::Submit("x".to_owned())));
    assert_eq!(result("<Esc>"), Some(CmdlineResult::Cancel));
    assert_eq!(result("<BS>"), Some(CmdlineResult::Edited));
    assert_eq!(result("<BS><BS>"), Some(CmdlineResult::Cancel));
}

#[test]
fn takes_typed_text_and_mac_commands() {
    let mut l = line(CmdlineKind::Ex, "");
    l.key(&ViKey::Text("grüße welt".to_owned()));
    l.key(&ViKey::Command(Command::DeleteBackward(BackUnit::Word)));
    assert_eq!(l.text, "grüße ");
    let home = Command::Move {
        motion: Motion::LineStart,
        extend: false,
    };
    l.key(&ViKey::Command(home));
    assert_eq!(l.cursor, 0);
}

#[test]
fn walks_the_history_among_entries_that_begin_with_what_was_typed() {
    let history = ["s/a/b/", "w", "set wrap"].map(str::to_owned).to_vec();
    let mut l = CommandLine::new(CmdlineKind::Ex, "", history, None);
    typed(&mut l, "s<Up>");
    assert_eq!(l.text, "set wrap");
    typed(&mut l, "<Up>");
    assert_eq!(l.text, "s/a/b/");
    typed(&mut l, "<Up>");
    assert_eq!(l.text, "s/a/b/");
    typed(&mut l, "<Down><Down>");
    assert_eq!(l.text, "s");
    let mut empty = line(CmdlineKind::Ex, "abc");
    typed(&mut empty, "<Up><Down>");
    assert_eq!(empty.text, "abc");
}

fn write_or_wq(_: &str) -> Vec<String> {
    vec!["write".to_owned(), "wq".to_owned()]
}

#[test]
fn cycles_completions_and_back_to_what_was_typed() {
    let mut l = CommandLine::new(CmdlineKind::Ex, "w", Vec::new(), Some(write_or_wq));
    for want in ["write", "wq", "w"] {
        typed(&mut l, "<Tab>");
        assert_eq!(l.text, want);
    }
    typed(&mut l, "<S-Tab>");
    assert_eq!(l.text, "wq");
}

#[test]
fn asks_for_a_register_and_flattens_line_breaks_and_ignores_other_keys() {
    let mut l = line(CmdlineKind::Ex, "");
    assert_eq!(typed(&mut l, "<C-r>a"), Some(CmdlineResult::Register('a')));
    l.insert("x\ny");
    assert_eq!(l.text, "x y");
    let mut l = line(CmdlineKind::Ex, "a");
    typed(&mut l, "<C-x><PageUp>");
    assert_eq!(l.text, "a");
}

fn ex(text: &str) -> Result<ExCommand, Option<ViMessage>> {
    let mark = |name: char| match name {
        'a' => Some(1),
        '<' => Some(2),
        '>' => Some(5),
        _ => None,
    };
    let ctx = ExContext {
        line: 4,
        line_count: 10,
        mark: &mark,
    };
    parse_ex(text, &ctx)
}

fn lines(first: usize, last: usize) -> LineRange {
    LineRange { first, last }
}

#[test]
fn parses_the_simple_commands() {
    let write = |quit, only_if_changed| {
        Ok(ExCommand::Write {
            quit,
            only_if_changed,
        })
    };
    assert_eq!(ex("w"), write(false, false));
    assert_eq!(ex("write"), write(false, false));
    assert_eq!(ex("wq"), write(true, false));
    assert_eq!(ex("x"), write(true, true));
    assert_eq!(ex("q"), Ok(ExCommand::Quit { force: false }));
    assert_eq!(ex("q!"), Ok(ExCommand::Quit { force: true }));
    assert_eq!(ex("e!"), Ok(ExCommand::Reload));
    assert_eq!(ex("noh"), Ok(ExCommand::NoHighlight));
    assert_eq!(ex("nohlsearch"), Ok(ExCommand::NoHighlight));
    assert_eq!(ex("format"), Ok(ExCommand::Format));
    assert_eq!(ex("for"), Ok(ExCommand::Format));
    assert_eq!(
        ex("rename new_name"),
        Ok(ExCommand::Rename("new_name".to_owned()))
    );
    assert_eq!(ex("ren  x "), Ok(ExCommand::Rename("x".to_owned())));
    assert_eq!(ex("rename"), Err(Some(ViMessage::ArgumentRequired)));
    assert_eq!(ex("action"), Ok(ExCommand::Action));
    assert_eq!(ex("act"), Ok(ExCommand::Action));
    assert_eq!(
        ex("action x"),
        Err(Some(ViMessage::TrailingCharacters("x".to_owned())))
    );
}

#[test]
fn goes_to_a_line_clamping_past_the_end_with_dot_dollar_and_offsets() {
    for (text, want) in [
        ("3", 2),
        ("999", 9),
        ("$", 9),
        (".+2", 6),
        ("-", 3),
        ("'a+1", 2),
        ("'>-1", 4),
    ] {
        assert_eq!(ex(text), Ok(ExCommand::Goto(want)), "{text}");
    }
}

fn range_of(text: &str) -> Option<LineRange> {
    match ex(text) {
        Ok(ExCommand::Substitute { range, .. } | ExCommand::RepeatSubstitute { range, .. }) => {
            Some(range)
        }
        _ => None,
    }
}

#[test]
fn gives_substitute_its_range() {
    assert_eq!(
        ex("s/a/b/"),
        Ok(ExCommand::Substitute {
            range: lines(4, 4),
            args: "/a/b/".to_owned()
        })
    );
    assert_eq!(range_of("%s/a/b/g"), Some(lines(0, 9)));
    assert_eq!(range_of("2,3s#a#b#"), Some(lines(1, 2)));
    assert_eq!(range_of("'<,'>s/a/b/"), Some(lines(2, 5)));
    assert!(
        matches!(ex("substitute/a/b/"), Ok(ExCommand::Substitute { ref args, .. }) if args == "/a/b/")
    );
    // In order, counted from the first after `;` and from the cursor after `,`.
    assert_eq!(range_of("5,2s/a/b/"), Some(lines(1, 4)));
    assert_eq!(range_of("'a;+2s/x/y/"), Some(lines(1, 3)));
    assert_eq!(range_of("'a,+2s/x/y/"), Some(lines(1, 6)));
    assert_eq!(range_of("2;3s/a/b/"), Some(lines(1, 2)));
}

#[test]
fn reads_repeat_substitute_and_set() {
    assert_eq!(
        ex("&"),
        Ok(ExCommand::RepeatSubstitute {
            range: lines(4, 4),
            keep_flags: false
        })
    );
    assert!(matches!(
        ex("%&&"),
        Ok(ExCommand::RepeatSubstitute {
            keep_flags: true,
            ..
        })
    ));
    let set = |option, value| Ok(ExCommand::Set { option, value });
    assert_eq!(ex("set wrap"), set(SetOption::Wrap, SetValue::On));
    assert_eq!(ex("se nowrap"), set(SetOption::Wrap, SetValue::Off));
    assert_eq!(ex("set nu"), set(SetOption::Number, SetValue::On));
    assert_eq!(
        ex("set nornu"),
        set(SetOption::RelativeNumber, SetValue::Off)
    );
    assert_eq!(ex("set list!"), set(SetOption::List, SetValue::Toggle));
    assert_eq!(ex("set invwrap"), set(SetOption::Wrap, SetValue::Toggle));
}

#[test]
fn explains_what_it_cannot_do() {
    let err = |m| Err(Some(m));
    assert_eq!(
        ex("frobnicate"),
        err(ViMessage::NotAnEditorCommand("frobnicate".to_owned()))
    );
    assert_eq!(ex("2,3w"), err(ViMessage::NoRangeAllowed));
    assert_eq!(ex("'z,.s/a/b/"), err(ViMessage::MarkNotSet));
    assert_eq!(ex("2,99s/a/b/"), err(ViMessage::InvalidRange));
    assert_eq!(
        ex("set bogus"),
        err(ViMessage::UnknownOption("bogus".to_owned()))
    );
    assert_eq!(ex("set"), err(ViMessage::ArgumentRequired));
    assert_eq!(
        ex("w other.txt"),
        err(ViMessage::TrailingCharacters("other.txt".to_owned()))
    );
    assert!(ex("e foo").is_err());
    assert_eq!(ex(""), Err(None));
}

#[test]
fn reads_global_with_any_delimiter_over_the_whole_file_unless_given_a_range() {
    assert_eq!(
        ex("g/a/d"),
        Ok(ExCommand::Global {
            range: lines(0, 9),
            pattern: "a".to_owned(),
            invert: false,
            command: "d".to_owned()
        })
    );
    assert!(
        matches!(ex("g!#a#d"), Ok(ExCommand::Global { invert: true, ref pattern, .. }) if pattern == "a")
    );
    assert!(matches!(
        ex("v/a/d"),
        Ok(ExCommand::Global { invert: true, .. })
    ));
    assert_eq!(
        ex("2,3global/x\\/y/s//z/"),
        Ok(ExCommand::Global {
            range: lines(1, 2),
            pattern: "x/y".to_owned(),
            invert: false,
            command: "s//z/".to_owned()
        })
    );
    assert_eq!(ex("g/a/"), Err(Some(ViMessage::GlobalNeedsCommand)));
}

#[test]
fn reads_delete_with_a_register_and_normal_keeping_its_trailing_space() {
    assert_eq!(
        ex("2,3d a"),
        Ok(ExCommand::Delete {
            range: lines(1, 2),
            register: Some('a')
        })
    );
    assert_eq!(
        ex("d"),
        Ok(ExCommand::Delete {
            range: lines(4, 4),
            register: None
        })
    );
    assert_eq!(
        ex("%norm A; "),
        Ok(ExCommand::Normal {
            range: Some(lines(0, 9)),
            keys: "A; ".to_owned()
        })
    );
    assert_eq!(ex("normal"), Err(Some(ViMessage::ArgumentRequired)));
}

#[test]
fn completes_command_names_and_options() {
    assert_eq!(complete_ex("no"), ["nohlsearch", "normal"]);
    assert_eq!(complete_ex("%su"), ["%substitute"]);
    assert_eq!(complete_ex("w"), ["write", "wq"]);
    assert_eq!(complete_ex("set w"), ["set wrap"]);
    assert_eq!(
        complete_ex("set nor"),
        ["set norelativenumber", "set nornu"]
    );
    assert_eq!(complete_ex("set wrap"), Vec::<String>::new());
    assert_eq!(complete_ex("s/a"), Vec::<String>::new());
}
