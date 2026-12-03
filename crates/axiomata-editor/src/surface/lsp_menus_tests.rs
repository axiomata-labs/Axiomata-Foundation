#![allow(
    clippy::assert_is_empty,
    clippy::single_range_in_vec_init,
    clippy::map_unwrap_or,
    reason = "the cases read best as they compare: ranges of hits, lists that are empty"
)]

use serde_json::Value;

use super::*;

fn item(label: &str) -> CompletionItem {
    CompletionItem {
        label: label.to_owned(),
        detail: String::new(),
        kind: None,
        filter_text: label.to_owned(),
        sort_text: label.to_owned(),
        insert_text: label.to_owned(),
        snippet: false,
        range: None,
        additional_edits: Vec::new(),
        documentation: None,
        preselect: false,
        from_file: false,
        raw: Value::Null,
    }
}

fn caret(line: &str, col: usize) -> Caret<'_> {
    Caret {
        sel: Selection::cursor(Pos::new(0, col)),
        several: false,
        line,
    }
}

fn answer(labels: &[&str]) -> CompletionAnswer {
    CompletionAnswer {
        items: labels.iter().map(|l| item(l)).collect(),
        incomplete: false,
    }
}

fn labels(menu: &CompletionMenu) -> Vec<String> {
    menu.view()
        .map(|(_, items, _)| items.iter().map(|i| i.label.clone()).collect())
        .unwrap_or_default()
}

#[test]
fn a_word_starts_after_the_last_non_word_character() {
    assert_eq!(word_start("let foo_bar", 11), 4);
    assert_eq!(word_start("x.", 2), 2);
    assert_eq!(word_start("$el", 3), 0);
    assert_eq!(word_start("é", 2), 0);
}

#[test]
fn a_word_character_asks_from_the_word_start_and_a_trigger_from_the_cursor() {
    let mut menu = CompletionMenu::default();
    let ask = menu.typed(caret("let fo", 6), "o", &[]).unwrap();
    assert_eq!(ask.anchor, Pos::new(0, 4));
    assert_eq!(ask.trigger, None);
    let ask = menu.typed(caret("self.", 5), ".", &[".".into()]).unwrap();
    assert_eq!(ask.anchor, Pos::new(0, 5));
    assert_eq!(ask.trigger.as_deref(), Some("."));
    assert!(menu.typed(caret("a ", 2), " ", &[".".into()]).is_none());
}

#[test]
fn the_list_narrows_as_the_word_grows_and_closes_when_the_cursor_leaves_it() {
    let mut menu = CompletionMenu::default();
    let ask = menu.typed(caret("f", 1), "f", &[]).unwrap();
    menu.answered(&ask, answer(&["foo", "far", "bar"]), caret("f", 1));
    assert_eq!(labels(&menu), ["far", "foo"]);
    assert!(menu.typed(caret("fo", 2), "o", &[]).is_none());
    assert_eq!(labels(&menu), ["foo"]);
    assert!(menu.typed(caret("fo ", 3), " ", &[]).is_none());
    assert!(!menu.is_open());
}

#[test]
fn an_incomplete_list_asks_again_with_the_same_anchor() {
    let mut menu = CompletionMenu::default();
    let ask = menu.typed(caret("f", 1), "f", &[]).unwrap();
    let mut more = answer(&["foo"]);
    more.incomplete = true;
    menu.answered(&ask, more, caret("f", 1));
    let again = menu.typed(caret("fo", 2), "o", &[]).unwrap();
    assert!(again.again);
    assert_eq!(again.anchor, Pos::new(0, 0));
}

#[test]
fn taking_replaces_the_typed_word_and_moving_goes_round() {
    let mut menu = CompletionMenu::default();
    let ask = menu.typed(caret("    fo", 6), "o", &[]).unwrap();
    menu.answered(&ask, answer(&["foo", "for"]), caret("    fo", 6));
    menu.move_by(-1);
    assert_eq!(menu.selected().unwrap().label, "for");
    let edit = menu.take(caret("    fo", 6)).unwrap();
    assert_eq!(edit.before, 2);
    assert!(!menu.is_open());
}

#[test]
fn no_menu_with_several_cursors() {
    let mut menu = CompletionMenu::default();
    let several = Caret {
        several: true,
        ..caret("f", 1)
    };
    assert!(menu.typed(several, "f", &[]).is_none());
    assert!(menu.invoke(several).is_none());
}

#[test]
fn the_preselected_item_is_lit_while_nothing_is_typed() {
    let mut menu = CompletionMenu::default();
    let ask = menu.invoke(caret("", 0)).unwrap();
    let mut items = answer(&["a", "b"]);
    items.items[1].preselect = true;
    menu.answered(&ask, items, caret("", 0));
    assert_eq!(menu.selected().unwrap().label, "b");
}

fn signature(active: &str) -> SignatureView {
    SignatureView {
        before: "f(".into(),
        active: active.into(),
        after: ")".into(),
        documentation: None,
        overloads: None,
    }
}

#[test]
fn a_trigger_opens_the_signature_and_leaving_the_line_closes_it() {
    let mut hint = SignatureHint::default();
    assert!(hint.typed(caret("f", 1), "x", &["(".into()], &[]).is_none());
    let ask = hint.typed(caret("f(", 2), "(", &["(".into()], &[]).unwrap();
    assert!(!ask.retrigger);
    hint.answered(&ask, Some(signature("a")), caret("f(", 2));
    assert!(hint.is_open());
    let again = hint
        .typed(caret("f(a,", 4), ",", &["(".into()], &[",".into()])
        .unwrap();
    assert!(again.retrigger);
    assert_eq!(again.trigger.as_deref(), Some(","));
    let elsewhere = Caret {
        sel: Selection::cursor(Pos::new(1, 0)),
        ..caret("", 0)
    };
    assert!(hint.follow(elsewhere).is_none());
    assert!(!hint.is_open());
}

fn action(title: &str, preferred: bool, disabled: bool) -> CodeActionItem {
    CodeActionItem {
        title: title.into(),
        kind: "quickfix".into(),
        preferred,
        disabled: disabled.then(|| "not here".into()),
        fixes: true,
        edit: None,
        command: None,
        raw: None,
    }
}

#[test]
fn the_preferred_action_is_lit_typing_narrows_and_a_disabled_one_is_not_taken() {
    let mut menu = ActionMenu::default();
    assert!(menu.show(
        Pos::new(0, 0),
        &[
            action("Add import", false, false),
            action("Fix it", true, false),
            action("Nope", false, true)
        ]
    ));
    let (_, items, selected, _) = menu.view().unwrap();
    assert_eq!(items[selected].title, "Fix it");
    assert!(menu.take(Some(3)).is_none());
    menu.narrow(Some('a'));
    menu.narrow(Some('d'));
    let (_, items, selected, query) = menu.view().unwrap();
    assert_eq!(query, "ad");
    assert_eq!(items[selected].title, "Add import");
    menu.narrow(None);
    assert_eq!(menu.view().unwrap().3, "a");
    assert_eq!(menu.take(None).unwrap().title, "Add import");
    assert!(!menu.is_open());
}

#[test]
fn nothing_to_offer_opens_no_menu() {
    let mut menu = ActionMenu::default();
    assert!(!menu.show(Pos::new(0, 0), &[]));
    assert!(!menu.is_open());
}
