//! The cases of `textobjects.test.ts`.

use crate::position::{Pos, Range};
use crate::testing::doc_from;
use crate::vi::textobjects::{ObjectRange, text_object};

fn object(
    text: &str,
    at: (usize, usize),
    name: char,
    inner: bool,
    count: usize,
) -> Option<(String, bool)> {
    let doc = doc_from(text);
    let ObjectRange {
        start,
        end,
        linewise,
    } = text_object(doc.rope(), Pos::new(at.0, at.1), name, inner, count)?;
    Some((
        doc.rope().slice(Range::new(start, end)).unwrap_or_default(),
        linewise,
    ))
}

fn covers(text: &str, at: (usize, usize), name: char, inner: bool, count: usize) -> Option<String> {
    object(text, at, name, inner, count).map(|(t, _)| t)
}

#[test]
fn sentences() {
    let text = "One. Two three. Four.";
    assert_eq!(
        covers(text, (0, 6), 's', true, 1).as_deref(),
        Some("Two three.")
    );
    assert_eq!(
        covers(text, (0, 6), 's', false, 1).as_deref(),
        Some("Two three. ")
    );
    assert_eq!(covers("", (0, 0), 's', true, 1), None);
}

#[test]
fn paragraphs_with_a_count() {
    let text = "a\nb\n\nc\nd\n\ne\nf";
    assert_eq!(covers(text, (3, 0), 'p', true, 1).as_deref(), Some("c\nd"));
    // A higher count reaches one further block — the blank run after it, not the next paragraph.
    assert_eq!(
        covers(text, (0, 0), 'p', true, 2).as_deref(),
        Some("a\nb\n")
    );
    // `2ap` counts paragraph and blank-run blocks together: two of each.
    assert_eq!(
        covers(text, (0, 0), 'p', false, 2).as_deref(),
        Some("a\nb\n\nc\nd\n")
    );
}

#[test]
fn quotes_take_blanks_after_or_else_before() {
    assert_eq!(
        covers("say 'hi'  now", (0, 6), '\'', false, 1).as_deref(),
        Some("'hi'  ")
    );
    assert_eq!(
        covers("say  'hi'now", (0, 7), '\'', false, 1).as_deref(),
        Some("  'hi'")
    );
    assert_eq!(covers("no quotes here", (0, 0), '\'', true, 1), None);
}

#[test]
fn brackets_across_lines() {
    assert_eq!(
        object("fn f() {\n    a();\n    b();\n}", (1, 4), '{', true, 1),
        Some(("    a();\n    b();".to_owned(), true))
    );
    assert_eq!(
        object("fn f() {\n}", (0, 7), '{', true, 1),
        Some((String::new(), false))
    );
    assert_eq!(
        covers("call(a,\n     b)", (0, 6), '(', true, 1).as_deref(),
        Some("a,\n     b")
    );
    assert_eq!(
        covers("(a (b) c)", (0, 4), '(', true, 2).as_deref(),
        Some("a (b) c")
    );
    assert_eq!(covers("no brackets here", (0, 0), '(', true, 1), None);
    assert_eq!(covers("(a) b", (0, 4), '(', true, 1), None);
}

#[test]
fn nested_tags() {
    let text = "<a><b>x</b></a>";
    assert_eq!(covers(text, (0, 7), 't', true, 1).as_deref(), Some("x"));
    assert_eq!(
        covers(text, (0, 7), 't', true, 2).as_deref(),
        Some("<b>x</b>")
    );
    assert_eq!(
        covers(text, (0, 7), 't', false, 1).as_deref(),
        Some("<b>x</b>")
    );
    assert_eq!(covers(text, (0, 7), 't', true, 3), None);
    assert_eq!(covers("plain text", (0, 0), 't', true, 1), None);
}

#[test]
fn words_with_umlauts_and_emoji_stay_on_character_boundaries() {
    assert_eq!(
        covers("grüße 🙂 da", (0, 1), 'w', true, 1).as_deref(),
        Some("grüße")
    );
    assert_eq!(
        covers("grüße 🙂 da", (0, 8), 'w', false, 1).as_deref(),
        Some("🙂 ")
    );
}
