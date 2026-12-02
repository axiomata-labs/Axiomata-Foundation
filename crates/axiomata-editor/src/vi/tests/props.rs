//! Random tests (`rust-core.md` W7): any keys leave a valid document, undo takes every change back, and a macro
//! does what its keys do.

use proptest::prelude::*;

use super::Vi;
use crate::position::Pos;
use crate::vi::keys::{ViKey, keys_to_text, parse_keys};
use crate::vi::registers::{RegisterContent, RegisterKind};

/// Keys Vi users type: motions, operators, objects, counts, Insert with text, Visual, registers, marks, undo.
const KEYS: &[&str] = &[
    "h",
    "j",
    "k",
    "l",
    "w",
    "b",
    "e",
    "W",
    "B",
    "0",
    "$",
    "^",
    "gg",
    "G",
    "%",
    "}",
    "{",
    ")",
    "(",
    "fa",
    "t ",
    ";",
    "x",
    "X",
    "dd",
    "dw",
    "d$",
    "cw",
    "cc",
    "C",
    "D",
    "s",
    "S",
    "J",
    "gJ",
    "~",
    "rx",
    "yy",
    "yw",
    "p",
    "P",
    "gp",
    "u",
    "<C-r>",
    ".",
    ">>",
    "<<",
    "==",
    "gUiw",
    "guu",
    "g~w",
    "gcc",
    "ysiw)",
    "cs)]",
    "ds]",
    "diw",
    "daw",
    "ci(",
    "da\"",
    "dip",
    "yap",
    "v",
    "V",
    "<C-v>",
    "o",
    "O",
    "iab<Esc>",
    "aä<CR>c<Esc>",
    "A🙂<Esc>",
    "I <Esc>",
    "ox<Esc>",
    "Oy<Esc>",
    "Rzz<BS><Esc>",
    "i<C-w><Esc>",
    "i<C-u><Esc>",
    "<Esc>",
    "2",
    "3",
    "\"a",
    "\"_",
    "ma",
    "'a",
    "`a",
    "<C-o>",
    "<C-i>",
    "<C-a>",
    "<C-x>",
    "zz",
    "<C-d>",
    "<C-u>",
    "gv",
    "vjd",
    "Vjy",
    "<C-v>jlIq<Esc>",
    "<C-v>j$Ab<Esc>",
    "/a<CR>",
    "?b<CR>",
    "n",
    "N",
    "*",
    "#",
    "gn",
    "dgn",
    "cgnz<Esc>",
    ":s/a/b/<CR>",
    ":%s/b/x/g<CR>",
    ":g/a/d<CR>",
    ":v/b/normal Ax<CR>",
    "&",
    "@:",
    ":2<CR>",
    ":%s/a/q/gc<CR>yn",
    ":d<CR>",
];

fn text_strategy() -> impl Strategy<Value = String> {
    "[a-c (){}\"äé🙂\n\t]{0,40}"
}

fn keys_strategy() -> impl Strategy<Value = Vec<&'static str>> {
    prop::collection::vec(prop::sample::select(KEYS), 0..25)
}

/// Whether `p` lies in the text, on a character boundary.
fn valid(v: &Vi, p: Pos) -> bool {
    let rope = v.doc.rope();
    p.line < rope.line_count()
        && rope
            .line(p.line)
            .is_ok_and(|l| p.col <= l.len() && l.is_char_boundary(p.col))
}

proptest! {
    #[test]
    fn any_keys_leave_a_valid_document(text in text_strategy(), keys in keys_strategy()) {
        let mut v = Vi::new(&format!("|{text}"));
        v.keys(&keys.concat());
        let sel = v.doc.selection();
        prop_assert!(valid(&v, sel.anchor) && valid(&v, sel.head), "{:?} at {:?}", keys, sel);
        for extra in v.doc.extra() {
            prop_assert!(valid(&v, extra.head));
        }
    }

    #[test]
    fn undo_takes_every_change_back(text in text_strategy(), keys in keys_strategy()) {
        let mut v = Vi::new(&format!("|{text}"));
        let before = v.text();
        v.keys(&keys.concat()).keys("<Esc><Esc>");
        for _ in 0..200 {
            if !v.doc.can_undo() {
                break;
            }
            v.keys("u");
        }
        prop_assert_eq!(v.text(), before, "{:?}", keys);
    }

    #[test]
    fn a_macro_does_what_its_keys_do(text in text_strategy(), keys in keys_strategy()) {
        let notation = keys.concat();
        // A macro stops at its first failure, as in Vim: the keys typed one by one up to the first bell.
        let mut typed = Vi::new(&format!("|{text}"));
        for key in parse_keys(&notation) {
            typed.feed(key);
            if typed.bells() > 0 {
                break;
            }
        }
        let mut played = Vi::new(&format!("|{text}"));
        let recorded = keys_to_text(&parse_keys(&notation));
        played.shared.registers.set('q', RegisterContent::new(recorded, RegisterKind::Char));
        played.keys("@q");
        prop_assert_eq!(played.show(), typed.show(), "{:?}", keys);
    }
}

#[test]
fn recording_keeps_exactly_the_keys_typed() {
    let keys = "ciwfoo<Esc>w<C-v>jlIq<Esc>";
    let mut v = Vi::new("|ab cd\nef gh");
    v.keys(&format!("qa{keys}q"));
    let recorded = v.register('a');
    assert_eq!(
        recorded.as_deref(),
        Some(keys_to_text(&parse_keys(keys)).as_str())
    );
    assert!(
        parse_keys(keys)
            .iter()
            .all(|k| !matches!(k, ViKey::Text(_) | ViKey::Command(_)))
    );
}

#[test]
fn a_macro_that_calls_itself_stops_at_its_first_failure() {
    // `qqj@qq` is Vim's classic recursive macro: down a line until `j` fails on the last one.
    let mut v = Vi::new("|a\nb\nc");
    v.shared
        .registers
        .set('q', RegisterContent::new("Ax<Esc>j@q", RegisterKind::Char));
    v.keys("@q");
    assert_eq!(v.text(), "ax\nbx\ncx");
}

#[test]
fn a_macro_that_never_fails_is_stopped_by_the_budget() {
    let mut v = Vi::new("|a");
    v.shared
        .registers
        .set('q', RegisterContent::new("@q", RegisterKind::Char));
    v.keys("@q");
    assert!(v.bells() > 0);
    // Keys typed afterwards still run.
    v.keys("x");
    assert_eq!(v.text(), "");
}

#[test]
fn huge_counts_are_clamped_and_huge_puts_refused() {
    // The count is clamped to a million; a million times this line is more than any put may make.
    let line = "abcdefghij".repeat(10);
    let mut v = Vi::new(&format!("|{line}"));
    v.keys("y$99999999999999p");
    assert!(v.bells() > 0);
    assert_eq!(v.text(), line);
    assert_eq!(parse_keys("<<<<<<<<<<<<<<<<").len(), 16);
}
