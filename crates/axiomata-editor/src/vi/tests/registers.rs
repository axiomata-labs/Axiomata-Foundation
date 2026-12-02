//! The cases of `registers.test.ts` (the late clipboard's case went with the asynchronous clipboard, W2).

use super::Clip;
use crate::vi::registers::{
    Clipboard, ReadOnly, RegisterContent, RegisterKind, Registers, Store, is_register_name,
};

fn chars(text: &str) -> RegisterContent {
    RegisterContent::new(text, RegisterKind::Char)
}

fn lines(text: &str) -> RegisterContent {
    RegisterContent::new(text, RegisterKind::Line)
}

fn get(registers: &Registers, name: char) -> Option<RegisterContent> {
    registers.get(name, None, &ReadOnly::default())
}

fn text(registers: &Registers, name: char) -> Option<String> {
    get(registers, name).map(|c| c.text)
}

fn put(registers: &mut Registers, name: Option<char>, content: RegisterContent, how: Store) {
    registers.put(name, content, how, None);
}

#[test]
fn shifts_multi_line_deletes_down_through_the_numbered_registers() {
    let mut r = Registers::new(false);
    for t in ["a\n", "b\n", "c\n"] {
        put(&mut r, None, lines(t), Store::Delete);
    }
    assert_eq!(text(&r, '1').as_deref(), Some("c\n"));
    assert_eq!(text(&r, '2').as_deref(), Some("b\n"));
    assert_eq!(text(&r, '3').as_deref(), Some("a\n"));
    let mut r = Registers::new(false);
    for i in 0..10 {
        put(&mut r, None, lines(&format!("d{i}\n")), Store::Delete);
    }
    assert_eq!(text(&r, '1').as_deref(), Some("d9\n"));
    assert_eq!(text(&r, '9').as_deref(), Some("d1\n"));
}

#[test]
fn keeps_a_small_delete_in_minus_and_sets_zero_only_for_a_yank() {
    let mut r = Registers::new(false);
    put(&mut r, None, chars("word"), Store::Delete);
    assert_eq!(text(&r, '-').as_deref(), Some("word"));
    assert_eq!(text(&r, '1'), None);
    assert_eq!(text(&r, '0'), None);
    put(&mut r, None, chars("yanked"), Store::Yank);
    assert_eq!(text(&r, '0').as_deref(), Some("yanked"));
    put(&mut r, None, chars("word"), Store::Delete);
    assert_eq!(text(&r, '0').as_deref(), Some("yanked"));
}

#[test]
fn always_sets_the_unnamed_register_too() {
    let mut r = Registers::new(false);
    put(&mut r, None, lines("a\n"), Store::Delete);
    assert_eq!(text(&r, '"').as_deref(), Some("a\n"));
    put(&mut r, None, chars("yanked"), Store::Yank);
    assert_eq!(text(&r, '"').as_deref(), Some("yanked"));
}

#[test]
fn appends_with_a_capital_as_lines_or_characters() {
    let mut r = Registers::new(false);
    put(&mut r, Some('a'), chars("foo"), Store::Yank);
    put(&mut r, Some('A'), chars("bar"), Store::Yank);
    assert_eq!(get(&r, 'a'), Some(chars("foobar")));
    assert_eq!(text(&r, '"').as_deref(), Some("foobar"));
    let mut r = Registers::new(false);
    put(&mut r, Some('a'), lines("foo\n"), Store::Yank);
    put(&mut r, Some('A'), chars("bar"), Store::Yank);
    assert_eq!(get(&r, 'a'), Some(lines("foo\nbar\n")));
}

#[test]
fn round_trips_only_the_named_registers() {
    let mut r = Registers::new(false);
    put(&mut r, Some('a'), chars("foo"), Store::Yank);
    put(&mut r, None, chars("unnamed"), Store::Yank);
    let saved = r.named();
    assert_eq!(saved.keys().copied().collect::<Vec<_>>(), ['a']);
    let mut restored = Registers::new(false);
    restored.restore_named(saved);
    assert_eq!(text(&restored, 'a').as_deref(), Some("foo"));
    assert_eq!(text(&restored, '0'), None);
}

#[test]
fn sends_nothing_to_the_black_hole_or_a_read_only_register() {
    let mut r = Registers::new(false);
    put(&mut r, Some('_'), chars("gone"), Store::Delete);
    assert_eq!(text(&r, '"'), None);
    assert_eq!(text(&r, '1'), None);
    put(&mut r, Some('.'), chars("hi"), Store::Yank);
    assert_eq!(text(&r, '.'), None);
    assert_eq!(text(&r, '0'), None);
    assert_eq!(text(&r, '"'), None);
}

#[test]
fn reads_the_read_only_registers_from_their_owners() {
    let r = Registers::new(false);
    let owners = ReadOnly {
        file_name: "notes.md",
        ..ReadOnly::default()
    };
    assert_eq!(r.get('%', None, &owners), Some(chars("notes.md")));
    for name in ['.', ':', '/'] {
        assert_eq!(r.get(name, None, &owners), None);
    }
}

#[test]
fn clipboard_text_is_lines_when_it_ends_with_a_break_and_keeps_the_kind_it_was_written_with() {
    let clip = Clip::default();
    let mut port = clip.clone();
    let mut r = Registers::new(true);
    "one\ntwo\n".clone_into(&mut clip.0.borrow_mut());
    assert_eq!(
        r.get('"', Some(&mut port), &ReadOnly::default()),
        Some(lines("one\ntwo\n"))
    );
    "one two".clone_into(&mut clip.0.borrow_mut());
    assert_eq!(
        r.get('"', Some(&mut port), &ReadOnly::default()),
        Some(chars("one two"))
    );
    let block = RegisterContent::new("ab\ncd", RegisterKind::Block);
    r.put(None, block.clone(), Store::Yank, Some(&mut port));
    assert_eq!(*clip.0.borrow(), "ab\ncd");
    assert_eq!(
        r.get('"', Some(&mut port), &ReadOnly::default()),
        Some(block)
    );
}

#[test]
fn plus_and_star_always_reach_the_clipboard() {
    let clip = Clip::default();
    "from the Mac".clone_into(&mut clip.0.borrow_mut());
    let mut port = clip.clone();
    let mut r = Registers::new(false);
    for name in ['+', '*'] {
        assert_eq!(
            r.get(name, Some(&mut port), &ReadOnly::default())
                .map(|c| c.text)
                .as_deref(),
            Some("from the Mac")
        );
    }
    assert_eq!(r.get('"', Some(&mut port), &ReadOnly::default()), None);
    r.put(
        Some('+'),
        chars("to the Mac"),
        Store::Yank,
        Some(&mut port as &mut dyn Clipboard),
    );
    assert_eq!(*clip.0.borrow(), "to the Mac");
}

#[test]
fn knows_the_register_names() {
    for ch in ['a', 'Z', '5', '"', '-', '_', '+', '*', '.', '%', ':', '/'] {
        assert!(is_register_name(ch), "{ch}");
    }
    assert!(!is_register_name('!'));
}
