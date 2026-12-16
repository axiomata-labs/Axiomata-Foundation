#![allow(
    clippy::assert_is_empty,
    clippy::single_range_in_vec_init,
    clippy::map_unwrap_or,
    reason = "the cases read best as they compare: ranges of hits, lists that are empty"
)]

use serde_json::{Value, json};

use super::*;
use crate::surface::{Metrics, Mouse, MouseKind, PaneOptions, TextInput};
use crate::{Indent, IndentKind};

const SPACES: Indent = Indent {
    kind: IndentKind::Spaces,
    size: 4,
};

const URI: &str = "file:///r/a.rs";

/// A client and what it sent, with a server played by the test.
struct Fake {
    client: LspClient,
    sent: Vec<Value>,
}

impl Fake {
    fn ready(capabilities: &Value) -> Self {
        let mut fake = Self {
            client: LspClient::new("/r"),
            sent: Vec::new(),
        };
        fake.drain();
        let id = fake.last("initialize")["id"].clone();
        let events = fake.push(
            &json!({ "jsonrpc": "2.0", "id": id, "result": { "capabilities": capabilities } }),
        );
        assert_eq!(events, [LspEvent::Ready]);
        fake
    }

    fn drain(&mut self) {
        for message in self.client.take_outgoing() {
            self.sent
                .push(serde_json::from_str(&message).expect("JSON"));
        }
    }

    fn push(&mut self, message: &Value) -> Vec<LspEvent> {
        let events = self.client.receive(&message.to_string(), Millis(0));
        self.drain();
        events
    }

    /// The last message of `method` sent.
    fn last(&mut self, method: &str) -> Value {
        self.drain();
        self.sent
            .iter()
            .rev()
            .find(|m| m["method"] == method)
            .cloned()
            .unwrap_or_else(|| panic!("no {method} sent"))
    }

    fn sent_any(&mut self, method: &str) -> bool {
        self.drain();
        self.sent.iter().any(|m| m["method"] == method)
    }

    /// Answers the last request of `method` with `result`.
    fn answer(&mut self, method: &str, result: &Value) -> Vec<LspEvent> {
        let id = self.last(method)["id"].clone();
        self.push(&json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }
}

/// A file open on a ready server, and a pane on it 10 rows high.
fn open(text: &str, capabilities: &Value) -> (Fake, OpenFile, Pane) {
    let mut fake = Fake::ready(capabilities);
    let mut file = OpenFile::new("a.rs", text, SPACES);
    file.lsp_attach(&mut fake.client, URI, "rust");
    let mut pane = file.open_pane(PaneOptions::default());
    pane.resize(
        &mut file,
        Metrics {
            rows: 10,
            shown: 11,
            cells: 80,
            cell_width: 8.0,
            row_height: 20.0,
            minimap_height: 0.0,
        },
    );
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(0));
    (fake, file, pane)
}

/// Hands every event to the pane.
fn deliver(
    fake: &mut Fake,
    file: &mut OpenFile,
    pane: &mut Pane,
    events: &[LspEvent],
) -> Vec<LspDo> {
    let mut out = Vec::new();
    for event in events {
        out.extend(pane.lsp_event(file, &mut fake.client, event, Millis(0)));
    }
    out.extend(pane.lsp(file, &mut fake.client, Millis(0)));
    out
}

fn key(name: &str) -> KeyInput {
    KeyInput::new(name)
}

fn typed(text: &str) -> TextInput {
    TextInput {
        text: text.into(),
        replace: None,
    }
}

fn range(l1: u32, c1: u32, l2: u32, c2: u32) -> Value {
    json!({ "start": { "line": l1, "character": c1 }, "end": { "line": l2, "character": c2 } })
}

fn publish(fake: &mut Fake, problems: &Value) -> Vec<LspEvent> {
    fake.push(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/publishDiagnostics",
        "params": { "uri": URI, "diagnostics": problems },
    }))
}

#[test]
fn the_typed_characters_stand_out_in_the_label() {
    assert_eq!(hit_ranges("fb", "FooBar"), [0..1, 3..4]);
    assert_eq!(hit_ranges("foo", "foo_bar"), [0..3]);
    assert!(hit_ranges("xyz", "foo").is_empty());
    assert!(hit_ranges("", "foo").is_empty());
}

#[test]
fn problems_are_waved_under_marked_in_the_gutter_counted_and_f8_goes_to_them() {
    let (mut fake, mut file, mut pane) = open("let a = 1;\nlet b = 2;\nlet c = 3;", &json!({}));
    let events = publish(
        &mut fake,
        &json!([
            { "range": range(1, 4, 1, 5), "severity": 1, "message": "bad b\nmore" },
            { "range": range(2, 4, 2, 5), "severity": 2, "message": "odd c" },
        ]),
    );
    deliver(&mut fake, &mut file, &mut pane, &events);
    let mut options = pane.options();
    options.inline_problems = true;
    pane.set_options(options);
    let frame = pane.frame(&mut file);
    assert_eq!(frame.rows[1].problem, Some(Severity::Error));
    assert_eq!(frame.rows[2].problem, Some(Severity::Warning));
    assert_eq!(frame.rows[0].problem, None);
    assert_eq!(
        frame.rows[1].note,
        Some((Severity::Error, "bad b".to_owned()))
    );
    assert!(
        frame
            .marks
            .iter()
            .any(|m| m.kind == MarkKind::Error && m.run.row == 1)
    );
    assert!(
        frame
            .marks
            .iter()
            .any(|m| m.kind == MarkKind::Warning && m.run.row == 2)
    );
    let counts = frame.status.problems.expect("counted");
    assert_eq!((counts.errors, counts.warnings), (1, 1));
    pane.key(&mut file, &key("F8"), Millis(0)).unwrap();
    assert_eq!(pane.selection(), Selection::cursor(Pos::new(1, 4)));
    pane.key(&mut file, &key("F8"), Millis(0)).unwrap();
    assert_eq!(pane.selection(), Selection::cursor(Pos::new(2, 4)));
    // One severity alone: round at the end, past the others; none of it leaves the cursor where it is.
    pane.go_to_next_of(&mut file, Severity::Error);
    assert_eq!(pane.selection(), Selection::cursor(Pos::new(1, 4)));
    pane.go_to_next_of(&mut file, Severity::Error);
    assert_eq!(pane.selection(), Selection::cursor(Pos::new(1, 4)));
    pane.go_to_next_of(&mut file, Severity::Hint);
    assert_eq!(pane.selection(), Selection::cursor(Pos::new(1, 4)));
    file.close_pane(pane);
}

#[test]
fn the_pointer_resting_on_a_symbol_shows_its_problems_and_what_the_server_says() {
    let (mut fake, mut file, mut pane) = open("let value = 1;", &json!({ "hoverProvider": true }));
    let events = publish(
        &mut fake,
        &json!([{ "range": range(0, 4, 0, 9), "severity": 2, "message": "unused" }]),
    );
    deliver(&mut fake, &mut file, &mut pane, &events);
    let rest = Mouse {
        kind: MouseKind::Move,
        row: 0,
        cell: 6.0,
        clicks: 0,
        shift: false,
        alt: false,
        primary: false,
    };
    pane.mouse(&mut file, rest);
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(1000));
    assert_eq!(pane.lsp_wake(), Some(Millis(1000 + HOVER_MS)));
    assert!(!fake.sent_any("textDocument/hover"));
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(1000 + HOVER_MS));
    let events = fake.answer(
        "textDocument/hover",
        &json!({ "contents": { "kind": "markdown", "value": "`i32`" } }),
    );
    deliver(&mut fake, &mut file, &mut pane, &events);
    let frame = pane.frame(&mut file);
    let [popup] = frame.popups.as_slice() else {
        panic!("one card: {:?}", frame.popups);
    };
    let PopupBody::Hover {
        problems, markdown, ..
    } = &popup.body
    else {
        panic!("a hover card");
    };
    assert_eq!(problems[0].message, "unused");
    assert_eq!(markdown.as_deref(), Some("`i32`"));
    // Moving off it takes it away after a moment (the pointer might be on its way to it).
    pane.mouse(&mut file, Mouse { cell: 0.0, ..rest });
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(2000));
    assert_eq!(pane.frame(&mut file).popups.len(), 1);
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(2000 + HOVER_GRACE_MS));
    assert!(pane.frame(&mut file).popups.is_empty());
    file.close_pane(pane);
}

fn location(uri: &str, line: u32, col: u32) -> Value {
    json!({ "uri": uri, "range": range(line, col, line, col + 1) })
}

#[test]
fn f12_goes_to_a_definition_here_or_asks_the_host_and_uses_are_listed() {
    let (mut fake, mut file, mut pane) = open(
        "fn a() {}\nfn b() { a(); }",
        &json!({ "definitionProvider": true, "referencesProvider": true }),
    );
    pane.key(&mut file, &key("F12"), Millis(0)).unwrap();
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(0));
    let events = fake.answer("textDocument/definition", &location(URI, 1, 9));
    assert!(deliver(&mut fake, &mut file, &mut pane, &events).is_empty());
    assert_eq!(pane.selection(), Selection::cursor(Pos::new(1, 9)));
    pane.key(&mut file, &key("F12"), Millis(0)).unwrap();
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(0));
    let events = fake.answer(
        "textDocument/definition",
        &location("file:///r/other.rs", 3, 0),
    );
    let out = deliver(&mut fake, &mut file, &mut pane, &events);
    assert!(matches!(out.as_slice(), [LspDo::Open(place)] if place.uri.ends_with("other.rs")));
    let mut uses = key("F12");
    uses.shift = true;
    pane.key(&mut file, &uses, Millis(0)).unwrap();
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(0));
    let events = fake.answer(
        "textDocument/references",
        &json!([location(URI, 0, 3), location(URI, 1, 9)]),
    );
    deliver(&mut fake, &mut file, &mut pane, &events);
    assert!(
        matches!(&pane.frame(&mut file).popups[0].body, PopupBody::Places { items, .. } if items.len() == 2)
    );
    pane.key(&mut file, &key("ArrowDown"), Millis(0)).unwrap();
    pane.key(&mut file, &key("Enter"), Millis(0)).unwrap();
    assert_eq!(pane.selection(), Selection::cursor(Pos::new(1, 9)));
    assert!(pane.frame(&mut file).popups.is_empty());
    // Nothing found is said.
    pane.key(&mut file, &key("F12"), Millis(0)).unwrap();
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(0));
    let events = fake.answer("textDocument/definition", &Value::Null);
    deliver(&mut fake, &mut file, &mut pane, &events);
    assert_eq!(
        pane.frame(&mut file).status.lsp_note,
        Some(LspNote::NothingFound(LocationKind::Definition))
    );
    file.close_pane(pane);
}

#[test]
fn typing_a_word_asks_for_completions_which_narrow_and_enter_takes_one() {
    let (mut fake, mut file, mut pane) = open("", &json!({ "completionProvider": {} }));
    pane.type_text(&mut file, &typed("fo"), Millis(0)).unwrap();
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(0));
    let events = fake.answer(
        "textDocument/completion",
        &json!([{ "label": "format" }, { "label": "for_each", "detail": "fn" }, { "label": "bar" }]),
    );
    deliver(&mut fake, &mut file, &mut pane, &events);
    let frame = pane.frame(&mut file);
    let PopupBody::Completion {
        items, selected, ..
    } = &frame.popups[0].body
    else {
        panic!("a completion list");
    };
    assert_eq!(items.len(), 2);
    assert_eq!(*selected, 0);
    assert_eq!(items[0].hits, [0..2]);
    pane.key(&mut file, &key("ArrowDown"), Millis(0)).unwrap();
    let lit = match &pane.frame(&mut file).popups[0].body {
        PopupBody::Completion {
            items, selected, ..
        } => items[*selected].label.clone(),
        other => panic!("{other:?}"),
    };
    pane.key(&mut file, &key("Enter"), Millis(0)).unwrap();
    assert_eq!(file.document().rope().text(), lit);
    assert!(pane.frame(&mut file).popups.is_empty());
    file.close_pane(pane);
}

#[test]
fn escape_closes_the_completions() {
    let (mut fake, mut file, mut pane) = open("", &json!({ "completionProvider": {} }));
    pane.type_text(&mut file, &typed("f"), Millis(0)).unwrap();
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(0));
    let events = fake.answer("textDocument/completion", &json!([{ "label": "foo" }]));
    deliver(&mut fake, &mut file, &mut pane, &events);
    assert!(!pane.frame(&mut file).popups.is_empty());
    pane.key(&mut file, &key("Escape"), Millis(0)).unwrap();
    assert!(pane.frame(&mut file).popups.is_empty());
    file.close_pane(pane);
}

#[test]
fn an_open_paren_shows_the_signature_and_escape_hides_it() {
    let (mut fake, mut file, mut pane) = open(
        "",
        &json!({ "signatureHelpProvider": { "triggerCharacters": ["("] } }),
    );
    pane.type_text(&mut file, &typed("f("), Millis(0)).unwrap();
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(0));
    let events = fake.answer(
        "textDocument/signatureHelp",
        &json!({
            "signatures": [{ "label": "f(a: i32)", "parameters": [{ "label": "a: i32" }] }],
            "activeParameter": 0,
        }),
    );
    deliver(&mut fake, &mut file, &mut pane, &events);
    let frame = pane.frame(&mut file);
    let PopupBody::Signature(line) = &frame.popups[0].body else {
        panic!("a signature");
    };
    assert_eq!(line.label, "f(a: i32)");
    assert_eq!(line.active.clone().map(|r| &line.label[r]), Some("a: i32"));
    pane.key(&mut file, &key("Escape"), Millis(0)).unwrap();
    assert!(pane.frame(&mut file).popups.is_empty());
    file.close_pane(pane);
}

#[test]
fn a_code_action_with_an_edit_is_applied_when_taken() {
    let (mut fake, mut file, mut pane) = open("let x = 1;", &json!({ "codeActionProvider": true }));
    let mut dot = key(".");
    dot.meta = true;
    pane.key(&mut file, &dot, Millis(0)).unwrap();
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(0));
    let edit = json!({ "changes": { URI: [{ "range": range(0, 4, 0, 5), "newText": "_x" }] } });
    let events = fake.answer(
        "textDocument/codeAction",
        &json!([
            { "title": "Prefix with _", "kind": "quickfix", "isPreferred": true, "edit": edit },
            { "title": "Other", "kind": "refactor" },
        ]),
    );
    deliver(&mut fake, &mut file, &mut pane, &events);
    let PopupBody::Actions {
        items, selected, ..
    } = &pane.frame(&mut file).popups[0].body
    else {
        panic!("the actions");
    };
    assert_eq!(items[*selected].title, "Prefix with _");
    pane.key(&mut file, &key("Enter"), Millis(0)).unwrap();
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(0));
    assert_eq!(file.document().rope().text(), "let _x = 1;");
    file.close_pane(pane);
}

#[test]
fn without_a_server_its_keys_say_so_and_command_l_selects_the_line() {
    let mut file = OpenFile::new("a.rs", "one\ntwo", SPACES);
    let mut pane = file.open_pane(PaneOptions::default());
    pane.key(&mut file, &key("F12"), Millis(0)).unwrap();
    assert_eq!(
        pane.frame(&mut file).status.lsp_note,
        Some(LspNote::NoServer)
    );
    let mut line = key("l");
    line.meta = true;
    pane.key(&mut file, &line, Millis(0)).unwrap();
    assert_eq!(
        pane.selection(),
        Selection {
            anchor: Pos::new(0, 0),
            head: Pos::new(1, 0)
        }
    );
    file.close_pane(pane);
}

#[test]
fn command_click_asks_for_the_definition_and_command_over_a_word_makes_it_a_link() {
    let (mut fake, mut file, mut pane) =
        open("fn alpha() {}", &json!({ "definitionProvider": true }));
    let over = Mouse {
        kind: MouseKind::Move,
        row: 0,
        cell: 4.0,
        clicks: 0,
        shift: false,
        alt: false,
        primary: true,
    };
    pane.mouse(&mut file, over);
    let frame = pane.frame(&mut file);
    assert!(frame.pointer_link);
    assert!(
        frame
            .marks
            .iter()
            .any(|m| m.kind == MarkKind::Link && (m.run.from, m.run.to) == (3, 8))
    );
    pane.mouse(
        &mut file,
        Mouse {
            kind: MouseKind::Down,
            clicks: 1,
            ..over
        },
    );
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(0));
    assert!(fake.sent_any("textDocument/definition"));
    assert_eq!(pane.selection(), Selection::cursor(Pos::new(0, 4)));
    file.close_pane(pane);
}

/// Runs a code action whose command makes the server send `edit`; the events go to `panes`.
fn run_command(
    fake: &mut Fake,
    file: &mut OpenFile,
    panes: &mut [&mut Pane],
    edit: &Value,
) -> Vec<LspDo> {
    let mut dot = key(".");
    dot.meta = true;
    panes[0].key(file, &dot, Millis(0)).unwrap();
    let _ = panes[0].lsp(file, &mut fake.client, Millis(0));
    let events = fake.answer(
        "textDocument/codeAction",
        &json!([{ "title": "Do", "command": { "title": "Do", "command": "do.it" } }]),
    );
    for event in &events {
        let _ = panes[0].lsp_event(file, &mut fake.client, event, Millis(0));
    }
    panes[0].key(file, &key("Enter"), Millis(0)).unwrap();
    let _ = panes[0].lsp(file, &mut fake.client, Millis(0));
    assert!(fake.sent_any("workspace/executeCommand"));
    let events = fake.push(&json!({
        "jsonrpc": "2.0", "id": 900, "method": "workspace/applyEdit", "params": { "edit": edit },
    }));
    let mut out = Vec::new();
    for pane in panes.iter_mut() {
        for event in &events {
            out.extend(pane.lsp_event(file, &mut fake.client, event, Millis(10)));
            fake.drain();
        }
    }
    out
}

#[test]
fn a_commands_edit_is_applied_once_though_two_panes_hear_it() {
    let (mut fake, mut file, mut a) = open(
        "let x = 1;",
        &json!({ "codeActionProvider": true, "executeCommandProvider": { "commands": ["do.it"] } }),
    );
    let mut b = file.open_pane(PaneOptions::default());
    let edit = json!({ "changes": { URI: [{ "range": range(0, 0, 0, 0), "newText": "X" }] } });
    run_command(&mut fake, &mut file, &mut [&mut a, &mut b], &edit);
    assert_eq!(file.document().rope().text(), "Xlet x = 1;");
    let answers: Vec<&Value> = fake.sent.iter().filter(|m| m["id"] == 900).collect();
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0]["result"]["applied"], true);
    file.close_pane(a);
    file.close_pane(b);
}

#[test]
fn a_servers_edit_of_other_files_is_refused() {
    let (mut fake, mut file, mut pane) = open(
        "let x = 1;",
        &json!({ "codeActionProvider": true, "executeCommandProvider": { "commands": ["do.it"] } }),
    );
    let edit = json!({ "changes": {
        URI: [{ "range": range(0, 0, 0, 0), "newText": "X" }],
        "file:///r/other.rs": [{ "range": range(0, 0, 0, 0), "newText": "Y" }],
    } });
    let out = run_command(&mut fake, &mut file, &mut [&mut pane], &edit);
    assert!(out.is_empty());
    assert_eq!(file.document().rope().text(), "let x = 1;");
    let answer = fake.sent.iter().find(|m| m["id"] == 900).expect("answered");
    assert_eq!(answer["result"]["applied"], false);
    assert_eq!(
        pane.frame(&mut file).status.lsp_note,
        Some(LspNote::OtherFilesNotEdited)
    );
    file.close_pane(pane);
}

#[test]
fn a_late_answer_does_not_reopen_a_menu_closed_with_escape() {
    let (mut fake, mut file, mut pane) = open(
        "",
        &json!({ "completionProvider": {}, "signatureHelpProvider": { "triggerCharacters": ["("] } }),
    );
    pane.type_text(&mut file, &typed("f("), Millis(0)).unwrap();
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(0));
    pane.key(&mut file, &key("Escape"), Millis(0)).unwrap();
    let events = fake.answer(
        "textDocument/signatureHelp",
        &json!({ "signatures": [{ "label": "f(a: i32)" }] }),
    );
    deliver(&mut fake, &mut file, &mut pane, &events);
    assert!(pane.frame(&mut file).popups.is_empty());
    file.close_pane(pane);
}

#[test]
fn without_a_server_typing_keeps_nothing_for_it() {
    let mut file = OpenFile::new("a.rs", "", SPACES);
    let mut pane = file.open_pane(PaneOptions::default());
    for _ in 0..50 {
        pane.type_text(&mut file, &typed("a"), Millis(0)).unwrap();
    }
    assert!(pane.lsp.typed.is_empty());
    file.close_pane(pane);
}

#[test]
fn a_completion_is_filled_in_before_it_is_taken_with_its_auto_import() {
    let (mut fake, mut file, mut pane) = open(
        "fn main() {}\n\n",
        &json!({ "completionProvider": { "resolveProvider": true } }),
    );
    let mut down = key("ArrowDown");
    down.meta = true;
    pane.key(&mut file, &down, Millis(0)).unwrap();
    pane.type_text(&mut file, &typed("Ha"), Millis(0)).unwrap();
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(0));
    let events = fake.answer("textDocument/completion", &json!([{ "label": "HashMap" }]));
    deliver(&mut fake, &mut file, &mut pane, &events);
    pane.key(&mut file, &key("Enter"), Millis(100)).unwrap();
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(100));
    // Nothing goes in before the server filled it in.
    assert_eq!(file.document().rope().text(), "fn main() {}\nHa");
    let events = fake.answer(
        "completionItem/resolve",
        &json!({
            "label": "HashMap",
            "additionalTextEdits": [{ "range": range(0, 0, 0, 0), "newText": "use std::collections::HashMap;\n" }],
        }),
    );
    deliver(&mut fake, &mut file, &mut pane, &events);
    assert_eq!(
        file.document().rope().text(),
        "use std::collections::HashMap;\nfn main() {}\nHashMap"
    );
    file.close_pane(pane);
}

#[test]
fn a_completion_the_server_does_not_fill_in_goes_in_after_a_moment() {
    let (mut fake, mut file, mut pane) = open(
        "",
        &json!({ "completionProvider": { "resolveProvider": true } }),
    );
    pane.type_text(&mut file, &typed("fo"), Millis(0)).unwrap();
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(0));
    let events = fake.answer("textDocument/completion", &json!([{ "label": "foo" }]));
    deliver(&mut fake, &mut file, &mut pane, &events);
    pane.key(&mut file, &key("Enter"), Millis(100)).unwrap();
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(100));
    assert_eq!(pane.lsp_wake(), Some(Millis(100 + RESOLVE_WAIT_MS)));
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(100 + RESOLVE_WAIT_MS));
    assert_eq!(file.document().rope().text(), "foo");
    file.close_pane(pane);
}

#[test]
fn a_place_that_is_no_file_is_not_handed_to_the_host() {
    let (mut fake, mut file, mut pane) = open("fn a() {}", &json!({ "definitionProvider": true }));
    pane.key(&mut file, &key("F12"), Millis(0)).unwrap();
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(0));
    let events = fake.answer(
        "textDocument/definition",
        &location("https://evil.example/x", 0, 0),
    );
    assert!(deliver(&mut fake, &mut file, &mut pane, &events).is_empty());
    assert_eq!(
        pane.frame(&mut file).status.lsp_note,
        Some(LspNote::NotAFile)
    );
    file.close_pane(pane);
}

#[test]
fn a_new_card_after_leaving_one_with_fix_stays() {
    let (mut fake, mut file, mut pane) = open(
        "let alpha = beta;",
        &json!({ "hoverProvider": true, "codeActionProvider": true }),
    );
    let events = publish(
        &mut fake,
        &json!([{ "range": range(0, 4, 0, 9), "severity": 2, "message": "unused" }]),
    );
    deliver(&mut fake, &mut file, &mut pane, &events);
    let rest = |cell: f32| Mouse {
        kind: MouseKind::Move,
        row: 0,
        cell,
        clicks: 0,
        shift: false,
        alt: false,
        primary: false,
    };
    let hover_at = |pane: &mut Pane, file: &mut OpenFile, fake: &mut Fake, cell: f32, t: u64| {
        pane.mouse(file, rest(cell));
        let _ = pane.lsp(file, &mut fake.client, Millis(t));
        let _ = pane.lsp(file, &mut fake.client, Millis(t + HOVER_MS));
        let events = fake.answer("textDocument/hover", &json!({ "contents": "note" }));
        for event in &events {
            let _ = pane.lsp_event(file, &mut fake.client, event, Millis(t + HOVER_MS));
        }
    };
    hover_at(&mut pane, &mut file, &mut fake, 6.0, 0);
    assert!(matches!(
        &pane.frame(&mut file).popups[0].body,
        PopupBody::Hover { fix: true, .. }
    ));
    // On the way to "Fix…" the pointer rests on other text: no new card takes the old one's place meanwhile.
    let asked = |fake: &mut Fake| {
        fake.drain();
        fake.sent
            .iter()
            .filter(|m| m["method"] == "textDocument/hover")
            .count()
    };
    let before = asked(&mut fake);
    pane.mouse(&mut file, rest(13.0));
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(1000));
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(1000 + HOVER_MS));
    assert_eq!(asked(&mut fake), before);
    assert_eq!(pane.frame(&mut file).popups.len(), 1);
    // The pointer reaches the card (it left the text for it): the card stays past its grace.
    pane.pointer_left();
    pane.pointer_on_card(true);
    let _ = pane.lsp(
        &mut file,
        &mut fake.client,
        Millis(1000 + HOVER_GRACE_MS * 3),
    );
    assert!(matches!(
        &pane.frame(&mut file).popups[0].body,
        PopupBody::Hover { fix: true, .. }
    ));
    // It leaves the card for good: gone after the grace, and resting on text asks again.
    pane.pointer_on_card(false);
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(5000));
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(5000 + HOVER_GRACE_MS));
    assert!(pane.frame(&mut file).popups.is_empty());
    hover_at(&mut pane, &mut file, &mut fake, 13.0, 6000);
    assert_eq!(pane.frame(&mut file).popups.len(), 1);
    file.close_pane(pane);
}

#[test]
fn reaching_the_card_keeps_it_whichever_report_comes_first() {
    let (mut fake, mut file, mut pane) = open(
        "let alpha = beta;",
        &json!({ "hoverProvider": true, "codeActionProvider": true }),
    );
    let events = publish(
        &mut fake,
        &json!([{ "range": range(0, 4, 0, 9), "severity": 2, "message": "unused" }]),
    );
    deliver(&mut fake, &mut file, &mut pane, &events);
    pane.mouse(
        &mut file,
        Mouse {
            kind: MouseKind::Move,
            row: 0,
            cell: 6.0,
            clicks: 0,
            shift: false,
            alt: false,
            primary: false,
        },
    );
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(0));
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(HOVER_MS));
    let events = fake.answer("textDocument/hover", &json!({ "contents": "note" }));
    deliver(&mut fake, &mut file, &mut pane, &events);
    // The card says the pointer is on it before the text says it left.
    pane.pointer_on_card(true);
    pane.pointer_left();
    let _ = pane.lsp(
        &mut file,
        &mut fake.client,
        Millis(HOVER_MS + HOVER_GRACE_MS * 5),
    );
    assert_eq!(pane.frame(&mut file).popups.len(), 1);
    file.close_pane(pane);
}

#[test]
fn over_the_card_the_text_below_is_no_move_and_a_closed_card_forgets_the_pointer() {
    let (mut fake, mut file, mut pane) =
        open("let alpha = beta;", &json!({ "hoverProvider": true }));
    let rest = |cell: f32| Mouse {
        kind: MouseKind::Move,
        row: 0,
        cell,
        clicks: 0,
        shift: false,
        alt: false,
        primary: false,
    };
    pane.mouse(&mut file, rest(6.0));
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(0));
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(HOVER_MS));
    let events = fake.answer("textDocument/hover", &json!({ "contents": "note" }));
    deliver(&mut fake, &mut file, &mut pane, &events);
    pane.pointer_on_card(true);
    // The text under the card's key still hears the pointer at other cells: nothing changes, nothing is asked.
    let asked = |fake: &mut Fake| {
        fake.drain();
        fake.sent
            .iter()
            .filter(|m| m["method"] == "textDocument/hover")
            .count()
    };
    let before = asked(&mut fake);
    pane.mouse(&mut file, rest(13.0));
    let _ = pane.lsp(&mut file, &mut fake.client, Millis(1000));
    let _ = pane.lsp(
        &mut file,
        &mut fake.client,
        Millis(1000 + HOVER_MS + HOVER_GRACE_MS),
    );
    assert_eq!(asked(&mut fake), before);
    assert_eq!(pane.frame(&mut file).popups.len(), 1);
    // Escape takes no pointer card; the card going another way (the server leaves) must not leave the pointer
    // "on" it: leaving the text then starts no grace for a card that is not there, and later cards close again.
    let _ = pane.lsp_event(&mut file, &mut fake.client, &LspEvent::Exited, Millis(2000));
    pane.pointer_left();
    assert!(!pane.lsp.on_card);
    file.close_pane(pane);
}
