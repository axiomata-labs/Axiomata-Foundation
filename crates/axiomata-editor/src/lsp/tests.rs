//! The client's cases from Axiomata-OS `editor/lsp/lsp.test.ts`, the new ones of P3–P14, and the random checks of P7:
//! what the client sends, applied to a server's copy, is the text as it would be saved.

use proptest::prelude::*;
use serde_json::{Value, json};

use super::*;
use crate::detect::{Indent, IndentKind};
use crate::document::{Change, Document, EditKind, Millis};
use crate::position::{Pos, Range, Selection};

const FOUR: Indent = Indent {
    kind: IndentKind::Spaces,
    size: 4,
};

/// The server's end: what the client sent, read, and a way to answer.
struct Fake {
    client: LspClient,
    sent: Vec<Value>,
}

impl Fake {
    fn new(root: &str) -> Self {
        let mut fake = Self {
            client: LspClient::new(root),
            sent: Vec::new(),
        };
        fake.drain();
        fake
    }

    /// A client past the handshake, with these capabilities.
    fn ready(capabilities: &Value) -> Self {
        let mut fake = Self::new("/r");
        let id = fake.of("initialize")[0]["id"].clone();
        let events = fake.push(
            &json!({ "jsonrpc": "2.0", "id": id, "result": { "capabilities": capabilities } }),
        );
        assert_eq!(events, [LspEvent::Ready]);
        fake
    }

    fn drain(&mut self) {
        for message in self.client.take_outgoing() {
            self.sent
                .push(serde_json::from_str(&message).expect("the client sends JSON"));
        }
    }

    fn push_at(&mut self, message: &Value, now: u64) -> Vec<LspEvent> {
        let events = self.client.receive(&message.to_string(), Millis(now));
        self.drain();
        events
    }

    fn push(&mut self, message: &Value) -> Vec<LspEvent> {
        self.push_at(message, 0)
    }

    fn reply(&mut self, id: RequestId, result: &Value) -> Vec<LspEvent> {
        self.push(&json!({ "jsonrpc": "2.0", "id": id.0, "result": result }))
    }

    fn of(&mut self, method: &str) -> Vec<Value> {
        self.drain();
        self.sent
            .iter()
            .filter(|m| m["method"] == method)
            .cloned()
            .collect()
    }

    /// The client's answer to the server's request `id`.
    fn answer_to(&mut self, id: &str) -> Option<Value> {
        self.drain();
        self.sent
            .iter()
            .find(|m| m["id"] == id && m.get("method").is_none())
            .cloned()
    }
}

fn doc(text: &str) -> Document {
    Document::new(text, FOUR)
}

fn p(line: usize, col: usize) -> Pos {
    Pos::new(line, col)
}

/// Replaces `from..to` with `text`, the way a keystroke does.
fn type_at(d: &mut Document, from: Pos, to: Pos, text: &str) {
    let range = Range::new(from, to);
    d.edit(
        &[Change {
            range,
            text: text.to_owned(),
        }],
        Selection::cursor(from),
        EditKind::Other,
        Millis(0),
    )
    .expect("an edit inside the text");
}

fn incremental() -> Value {
    json!({ "textDocumentSync": 2 })
}

fn answer_of(events: &[LspEvent]) -> &Answer {
    match events {
        [LspEvent::Answer { answer, .. }] => answer,
        other => panic!("one answer expected, got {other:?}"),
    }
}

// ------------------------------------------------------------------------------------------------- the handshake

#[test]
fn initializes_against_the_root_and_opens_a_document_with_its_text() {
    let mut fake = Fake::new("/Users/me/My Project");
    let init = fake.of("initialize")[0]["params"].clone();
    assert_eq!(init["rootUri"], "file:///Users/me/My%20Project");
    assert_eq!(init["workspaceFolders"][0]["name"], "My Project");
    assert_eq!(
        init["capabilities"]["general"]["positionEncodings"],
        json!(["utf-8", "utf-16"])
    );
    assert_eq!(fake.client.state(), ClientState::Starting);
    let id = fake.of("initialize")[0]["id"].clone();
    fake.push(&json!({ "jsonrpc": "2.0", "id": id, "result": { "capabilities": { "textDocumentSync": 2 } } }));
    assert_eq!(fake.client.state(), ClientState::Ready);
    assert_eq!(fake.of("initialized").len(), 1);

    let mut d = doc("fn main() {}\n");
    let uri = document_uri("/Users/me/My Project", "src/main.rs");
    fake.client.open(&uri, "rust", &mut d);
    let opened = fake.of("textDocument/didOpen")[0]["params"]["textDocument"].clone();
    assert_eq!(
        opened,
        json!({
            "uri": "file:///Users/me/My%20Project/src/main.rs",
            "languageId": "rust",
            "version": 1,
            "text": "fn main() {}\n",
        })
    );
}

#[test]
fn opens_a_document_opened_before_the_handshake_once_the_server_is_ready() {
    let mut fake = Fake::new("/r");
    let mut d = doc("x");
    fake.client.open("file:///r/a", "rust", &mut d);
    assert_eq!(fake.of("textDocument/didOpen"), Vec::<Value>::new());
    type_at(&mut d, p(0, 1), p(0, 1), "y");
    fake.client.changed("file:///r/a", &mut d, Millis(0));
    let id = fake.of("initialize")[0]["id"].clone();
    fake.push(&json!({ "jsonrpc": "2.0", "id": id, "result": { "capabilities": { "textDocumentSync": 2 } } }));
    let opened = fake.of("textDocument/didOpen");
    assert_eq!(opened[0]["params"]["textDocument"]["text"], "xy");
    fake.client.tick(Millis(1000));
    assert!(
        fake.of("textDocument/didChange").is_empty(),
        "what came before is in the opened text"
    );
}

#[test]
fn reports_a_server_whose_initialize_fails() {
    let mut fake = Fake::new("/r");
    let id = fake.of("initialize")[0]["id"].clone();
    let events = fake.push(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": -32603, "message": "no workspace" },
    }));
    assert_eq!(events, [LspEvent::Failed("no workspace".to_owned())]);
    assert_eq!(fake.client.state(), ClientState::Failed);
    assert_eq!(fake.client.failure(), Some("no workspace"));
    let mut d = doc("x");
    fake.client.open("file:///r/a", "rust", &mut d);
    assert_eq!(
        fake.client.hover("file:///r/a", &mut d, p(0, 0)),
        Err(LspError::Gone)
    );
}

#[test]
fn reads_what_the_server_can_do() {
    let fake = Fake::ready(&json!({
        "textDocumentSync": { "openClose": true, "change": 2 },
        "positionEncoding": "utf-8",
        "completionProvider": { "triggerCharacters": [".", ":", 3], "resolveProvider": true },
        "renameProvider": { "prepareProvider": true },
        "signatureHelpProvider": { "triggerCharacters": ["("], "retriggerCharacters": [","] },
        "codeActionProvider": true,
    }));
    let caps = fake.client.capabilities();
    assert_eq!(
        (caps.sync, caps.encoding),
        (SyncKind::Incremental, PositionEncoding::Utf8)
    );
    assert_eq!(caps.completion_triggers, [".", ":"]);
    assert!(caps.completes && caps.resolves_completion && caps.renames && caps.prepares_rename);
    assert_eq!(caps.signature_triggers, ["("]);
    assert_eq!(caps.signature_retriggers, [","]);
    assert!(caps.code_actions && !caps.resolves_code_action);
    let none = Fake::ready(&json!({ "textDocumentSync": { "openClose": true } }));
    assert_eq!(none.client.capabilities().sync, SyncKind::None);
}

// ------------------------------------------------------------------------------------------------- sync

#[test]
fn sends_edits_as_ranges_after_a_pause_in_order_with_a_rising_version() {
    let mut fake = Fake::ready(&json!({ "textDocumentSync": { "openClose": true, "change": 2 } }));
    let mut d = doc("abc\ndef");
    fake.client.open("file:///r/a", "rust", &mut d);
    type_at(&mut d, p(0, 1), p(0, 2), "XY");
    type_at(&mut d, p(1, 0), p(1, 0), "!");
    fake.client.changed("file:///r/a", &mut d, Millis(1000));
    fake.client.tick(Millis(1149));
    assert_eq!(fake.of("textDocument/didChange"), Vec::<Value>::new());
    fake.client.tick(Millis(1150));
    let change = fake.of("textDocument/didChange")[0]["params"].clone();
    assert_eq!(change["textDocument"]["version"], 2);
    assert_eq!(
        change["contentChanges"],
        json!([
            { "range": { "start": { "line": 0, "character": 1 }, "end": { "line": 0, "character": 2 } }, "text": "XY" },
            { "range": { "start": { "line": 1, "character": 0 }, "end": { "line": 1, "character": 0 } }, "text": "!" },
        ])
    );
}

#[test]
fn sends_the_whole_text_to_a_server_that_only_takes_full_sync() {
    let mut fake = Fake::ready(&json!({ "textDocumentSync": 1 }));
    let mut d = doc("one");
    fake.client.open("file:///r/a", "rust", &mut d);
    type_at(&mut d, p(0, 3), p(0, 3), " two");
    fake.client.changed("file:///r/a", &mut d, Millis(0));
    fake.client.tick(Millis(150));
    assert_eq!(
        fake.of("textDocument/didChange")[0]["params"]["contentChanges"],
        json!([{ "text": "one two" }])
    );
}

#[test]
fn flushes_pending_edits_before_a_request_and_closes_with_did_close() {
    let mut fake = Fake::ready(&incremental());
    let mut d = doc("x");
    fake.client.open("file:///r/a", "rust", &mut d);
    type_at(&mut d, p(0, 1), p(0, 1), "y");
    // Not even read yet: the request reads it first.
    fake.client
        .hover("file:///r/a", &mut d, p(0, 0))
        .expect("a request");
    assert_eq!(fake.of("textDocument/didChange").len(), 1);
    fake.client.close("file:///r/a", &mut d);
    assert_eq!(fake.of("textDocument/didClose").len(), 1);
}

#[test]
fn counts_two_editors_on_one_file_and_tells_the_server_only_when_the_last_one_closes() {
    let mut fake = Fake::ready(&incremental());
    let mut d = doc("x");
    fake.client.open("file:///r/a", "rust", &mut d);
    fake.client.open("file:///r/a", "rust", &mut d);
    assert_eq!(fake.of("textDocument/didOpen").len(), 1);
    fake.client.close("file:///r/a", &mut d);
    assert_eq!(fake.of("textDocument/didClose"), Vec::<Value>::new());
    type_at(&mut d, p(0, 1), p(0, 1), "y");
    fake.client.changed("file:///r/a", &mut d, Millis(0));
    fake.client.tick(Millis(150));
    assert_eq!(fake.of("textDocument/didChange").len(), 1);
    fake.client.close("file:///r/a", &mut d);
    assert_eq!(fake.of("textDocument/didClose").len(), 1);
    fake.client.close("file:///r/a", &mut d);
    assert_eq!(
        fake.of("textDocument/didClose").len(),
        1,
        "a third close changes nothing"
    );
}

#[test]
fn sends_a_crlf_files_text_and_line_breaks_as_they_would_be_saved() {
    let mut fake = Fake::ready(&incremental());
    let mut d = doc("a\r\nb\r\n");
    fake.client.open("file:///r/a", "rust", &mut d);
    assert_eq!(
        fake.of("textDocument/didOpen")[0]["params"]["textDocument"]["text"],
        "a\r\nb\r\n"
    );
    type_at(&mut d, p(0, 1), p(0, 1), "\nc");
    fake.client.changed("file:///r/a", &mut d, Millis(0));
    fake.client.tick(Millis(150));
    assert_eq!(
        fake.of("textDocument/didChange")[0]["params"]["contentChanges"][0]["text"],
        "\r\nc"
    );
}

#[test]
fn counts_columns_in_utf16_or_in_bytes_as_agreed() {
    // After "let ü": UTF-16 column 5, byte 6.
    for (encoding, column) in [("utf-16", 5), ("utf-8", 6)] {
        let mut fake = Fake::ready(&json!({ "textDocumentSync": 2, "positionEncoding": encoding }));
        let mut d = doc("let ü = 1;");
        fake.client.open("file:///r/a", "rust", &mut d);
        type_at(&mut d, p(0, 6), p(0, 6), "x");
        fake.client
            .hover("file:///r/a", &mut d, p(0, 7))
            .expect("a request");
        let change = fake.of("textDocument/didChange")[0]["params"]["contentChanges"][0].clone();
        let change = change["range"]["start"]["character"].clone();
        assert_eq!(change, json!(column), "{encoding}");
        assert_eq!(
            fake.of("textDocument/hover")[0]["params"]["position"]["character"],
            json!(column + 1),
            "{encoding}"
        );
    }
}

// ------------------------------------------------------------------------------------------------- answers

#[test]
fn asks_the_server_with_the_document_and_position_and_reads_the_answer() {
    let mut fake = Fake::ready(&incremental());
    let mut d = doc("fn main() {}\nfn x() {}");
    fake.client.open("file:///r/a", "rust", &mut d);
    let hovering = fake
        .client
        .hover("file:///r/a", &mut d, p(1, 3))
        .expect("a request");
    let asked = fake.of("textDocument/hover")[0].clone();
    assert_eq!(
        asked["params"],
        json!({ "textDocument": { "uri": "file:///r/a" }, "position": { "line": 1, "character": 3 } })
    );
    let events = fake.reply(
        hovering,
        &json!({ "contents": { "kind": "markdown", "value": "fn main()" } }),
    );
    assert_eq!(
        events,
        [LspEvent::Answer {
            id: hovering,
            revision: d.revision(),
            answer: Answer::Hover(Some("fn main()".to_owned())),
        }]
    );
    let defining = fake
        .client
        .locations(LocationKind::Definition, "file:///r/a", &mut d, p(0, 0))
        .expect("a request");
    let events = fake.push(&json!({
        "jsonrpc": "2.0",
        "id": defining.0,
        "error": { "code": -32603, "message": "no" },
    }));
    assert!(
        matches!(&events[..], [LspEvent::AnswerFailed { error: LspError::Rpc(e), .. }] if e.message == "no")
    );
}

#[test]
fn asks_for_uses_with_the_declaration_and_for_implementations_and_type_definitions() {
    let mut fake = Fake::ready(&incremental());
    let mut d = doc("abc\nabc\nabcdef");
    fake.client.open("file:///r/a", "rust", &mut d);
    let mut other = doc("ü-line\nxyz");
    fake.client.open("file:///r/b", "rust", &mut other);
    let range =
        json!({ "start": { "line": 0, "character": 1 }, "end": { "line": 0, "character": 3 } });
    for (kind, method) in [
        (LocationKind::References, "textDocument/references"),
        (LocationKind::Implementation, "textDocument/implementation"),
        (LocationKind::TypeDefinition, "textDocument/typeDefinition"),
    ] {
        let asking = fake
            .client
            .locations(kind, "file:///r/a", &mut d, p(2, 5))
            .expect("a request");
        let params = fake.of(method)[0]["params"].clone();
        assert_eq!(params["position"], json!({ "line": 2, "character": 5 }));
        let context =
            (kind == LocationKind::References).then(|| json!({ "includeDeclaration": true }));
        assert_eq!(params.get("context").cloned(), context);
        let events = fake.reply(
            asking,
            &json!([
                { "uri": "file:///r/b", "range": range },
                { "uri": "file:///elsewhere", "range": range },
            ]),
        );
        let Answer::Locations(found) = answer_of(&events) else {
            panic!("locations");
        };
        // The open file in bytes ("ü" is two), the other one only as the server counted.
        assert_eq!(found[0].bytes, Some(Range::new(p(0, 2), p(0, 4))));
        assert_eq!(found[1].bytes, None);
    }
}

#[test]
fn converts_an_answer_against_the_text_it_was_asked_about() {
    let mut fake = Fake::ready(&json!({ "textDocumentSync": 2, "completionProvider": {} }));
    let mut d = doc("let ü = se");
    fake.client.open("file:///r/a", "rust", &mut d);
    let asked_at = d.revision();
    let asking = fake
        .client
        .completion("file:///r/a", &mut d, p(0, 11), None, false)
        .expect("a request");
    // Typing goes on before the answer arrives: a line above shifts everything.
    type_at(&mut d, p(0, 0), p(0, 0), "// note\n");
    fake.client.changed("file:///r/a", &mut d, Millis(0));
    let item = json!({
        "label": "self",
        "textEdit": {
            "range": { "start": { "line": 0, "character": 8 }, "end": { "line": 0, "character": 10 } },
            "newText": "self",
        },
    });
    let events = fake.reply(asking, &json!([item]));
    let LspEvent::Answer {
        revision,
        answer: Answer::Completion(list),
        ..
    } = &events[0]
    else {
        panic!("a completion");
    };
    assert_eq!(*revision, asked_at);
    assert_ne!(*revision, d.revision(), "the caller sees it is behind");
    // Bytes of the text asked about: "ü" is two bytes.
    assert_eq!(list.items[0].range, Some(Range::new(p(0, 9), p(0, 11))));
}

#[test]
fn answers_prepare_rename_itself_when_the_server_does_not_check_and_reads_a_rename() {
    let mut fake = Fake::ready(&json!({ "textDocumentSync": 2, "renameProvider": true }));
    let mut d = doc("let a = a;");
    fake.client.open("file:///r/a", "rust", &mut d);
    assert_eq!(
        fake.client
            .prepare_rename("file:///r/a", &mut d, p(0, 4), "a"),
        Ok(Asked::Answered(Answer::PrepareRename(Some("a".to_owned()))))
    );
    let renaming = fake
        .client
        .rename("file:///r/a", &mut d, p(0, 4), "b")
        .expect("a request");
    assert_eq!(fake.of("textDocument/rename")[0]["params"]["newName"], "b");
    let edit = |c: u32| {
        json!({
            "range": { "start": { "line": 0, "character": c }, "end": { "line": 0, "character": c + 1 } },
            "newText": "b",
        })
    };
    let events = fake.reply(
        renaming,
        &json!({ "changes": { "file:///r/a": [edit(4), edit(8)], "file:///r/other": [edit(0)] } }),
    );
    let Answer::Rename(rename) = answer_of(&events) else {
        panic!("a rename");
    };
    let here = rename
        .files
        .iter()
        .find(|f| f.uri == "file:///r/a")
        .expect("this file");
    assert_eq!(here.bytes.as_ref().map(Vec::len), Some(2));
    assert!(
        rename
            .files
            .iter()
            .any(|f| f.uri == "file:///r/other" && f.bytes.is_none())
    );
    let moving = fake
        .client
        .rename("file:///r/a", &mut d, p(0, 4), "c")
        .expect("a request");
    let events = fake.reply(
        moving,
        &json!({ "documentChanges": [{ "kind": "create", "uri": "file:///r/new" }] }),
    );
    assert!(matches!(
        &events[..],
        [LspEvent::AnswerFailed {
            error: LspError::RefusedEdit(RefusedEdit::FileOperations),
            ..
        }]
    ));
}

#[test]
fn reads_a_formatting_in_bytes() {
    let mut fake = Fake::ready(&incremental());
    let mut d = doc("ü=1");
    fake.client.open("file:///r/a", "rust", &mut d);
    let formatting = fake
        .client
        .formatting("file:///r/a", &mut d, 4, true)
        .expect("a request");
    assert_eq!(
        fake.of("textDocument/formatting")[0]["params"]["options"],
        json!({ "tabSize": 4, "insertSpaces": true })
    );
    let edit = json!({
        "range": { "start": { "line": 0, "character": 1 }, "end": { "line": 0, "character": 2 } },
        "newText": " = ",
    });
    let events = fake.reply(formatting, &json!([edit]));
    let Answer::Formatting(Some(edits)) = answer_of(&events) else {
        panic!("edits");
    };
    assert_eq!(edits[0].range, Range::new(p(0, 2), p(0, 3)));
    let again = fake
        .client
        .formatting("file:///r/a", &mut d, 4, true)
        .expect("a request");
    assert_eq!(
        answer_of(&fake.reply(again, &Value::Null)),
        &Answer::Formatting(None)
    );
}

#[test]
fn refuses_requests_before_the_handshake_and_for_a_document_not_open() {
    let mut fake = Fake::new("/r");
    let mut d = doc("x");
    fake.client.open("file:///r/a", "rust", &mut d);
    assert_eq!(
        fake.client.hover("file:///r/a", &mut d, p(0, 0)),
        Err(LspError::NotReady)
    );
    let mut fake = Fake::ready(&incremental());
    assert_eq!(
        fake.client.hover("file:///r/b", &mut d, p(0, 0)),
        Err(LspError::NotOpen("file:///r/b".to_owned()))
    );
}

// ------------------------------------------------------------------------------------------------- diagnostics

fn publish(uri: &str, version: Option<i64>, diagnostics: &Value) -> Value {
    let mut params = json!({ "uri": uri, "diagnostics": diagnostics });
    if let Some(v) = version {
        params["version"] = json!(v);
    }
    json!({ "jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": params })
}

fn problem(line: u32, from: u32, to: u32) -> Value {
    json!({
        "range": { "start": { "line": line, "character": from }, "end": { "line": line, "character": to } },
        "severity": 1,
        "message": "e",
    })
}

#[test]
fn keeps_published_diagnostics_per_document_and_forgets_them_when_the_server_exits() {
    let mut fake = Fake::ready(&incremental());
    let mut d = doc("abc");
    fake.client.open("file:///r/a", "rust", &mut d);
    let events = fake.push(&publish("file:///r/a", None, &json!([problem(0, 0, 1)])));
    assert_eq!(
        events,
        [LspEvent::Diagnostics {
            uri: "file:///r/a".to_owned()
        }]
    );
    assert_eq!(
        fake.client
            .diagnostics("file:///r/a")
            .map(DiagnosticSet::len),
        Some(1)
    );
    fake.push(&publish(
        "file:///r/elsewhere",
        None,
        &json!([problem(0, 0, 1)]),
    ));
    assert_eq!(fake.client.published("file:///r/elsewhere").len(), 1);
    let hovering = fake
        .client
        .hover("file:///r/a", &mut d, p(0, 0))
        .expect("a request");
    let events = fake.push(&json!({ "jsonrpc": "2.0", "method": EXITED_METHOD, "params": {} }));
    assert_eq!(fake.client.state(), ClientState::Exited);
    assert_eq!(
        fake.client
            .diagnostics("file:///r/a")
            .map(DiagnosticSet::len),
        Some(0)
    );
    assert_eq!(fake.client.published("file:///r/elsewhere"), []);
    assert_eq!(events[0], LspEvent::Exited);
    assert!(events.contains(&LspEvent::Diagnostics {
        uri: "file:///r/a".to_owned()
    }));
    // A request still waiting ends, so nobody waits forever (P13).
    assert!(events.contains(&LspEvent::AnswerFailed {
        id: hovering,
        error: LspError::Gone,
    }));
}

#[test]
fn carries_diagnostics_of_an_older_version_onto_the_current_text() {
    let mut fake = Fake::ready(&incremental());
    let mut d = doc("let ü = 1;");
    fake.client.open("file:///r/a", "rust", &mut d);
    // Typing at the start: version 2 is sent, a third change is still pending.
    type_at(&mut d, p(0, 0), p(0, 0), "x");
    fake.client.changed("file:///r/a", &mut d, Millis(0));
    fake.client.tick(Millis(150));
    type_at(&mut d, p(0, 0), p(0, 0), "yy");
    fake.client.changed("file:///r/a", &mut d, Millis(200));
    // The server judged version 1: "1" at UTF-16 columns 8..9, bytes 9..10 then; now three bytes further.
    fake.push(&publish("file:///r/a", Some(1), &json!([problem(0, 8, 9)])));
    let set = fake.client.diagnostics("file:///r/a").expect("open");
    assert_eq!(set.all()[0].range, Range::new(p(0, 12), p(0, 13)));
    // And it moves on with the next keystroke.
    type_at(&mut d, p(0, 0), p(0, 0), "z");
    fake.client.changed("file:///r/a", &mut d, Millis(300));
    assert_eq!(
        fake.client.diagnostics("file:///r/a").expect("open").all()[0].range,
        Range::new(p(0, 13), p(0, 14))
    );
}

#[test]
fn converts_what_was_published_before_a_document_opened() {
    let mut fake = Fake::ready(&incremental());
    fake.push(&publish("file:///r/a", None, &json!([problem(0, 1, 2)])));
    let mut d = doc("üx");
    fake.client.open("file:///r/a", "rust", &mut d);
    assert_eq!(
        fake.client.diagnostics("file:///r/a").expect("open").all()[0].range,
        Range::new(p(0, 2), p(0, 3))
    );
}

// ------------------------------------------------------------------------------------------------- code actions

#[test]
fn asks_for_a_range_with_the_problems_as_context_and_resolves_a_chosen_actions_edit() {
    let mut fake = Fake::ready(
        &json!({ "textDocumentSync": 2, "codeActionProvider": { "resolveProvider": true } }),
    );
    assert!(fake.client.capabilities().code_actions);
    let init = fake.of("initialize")[0]["params"]["capabilities"]["workspace"]["applyEdit"].clone();
    assert_eq!(init, json!(true));
    let mut d = doc("ab\ncd");
    fake.client.open("file:///r/a", "rust", &mut d);
    let problem = json!({
        "range": { "start": { "line": 1, "character": 0 }, "end": { "line": 1, "character": 2 } },
        "message": "m",
    });
    let asking = fake
        .client
        .code_actions(
            "file:///r/a",
            &mut d,
            Range::new(p(1, 0), p(1, 2)),
            std::slice::from_ref(&problem),
        )
        .expect("a request");
    assert_eq!(
        fake.of("textDocument/codeAction")[0]["params"],
        json!({
            "textDocument": { "uri": "file:///r/a" },
            "range": { "start": { "line": 1, "character": 0 }, "end": { "line": 1, "character": 2 } },
            "context": { "diagnostics": [problem], "triggerKind": 1 },
        })
    );
    let events = fake.reply(
        asking,
        &json!([{ "title": "Fix it", "kind": "quickfix", "data": 7 }]),
    );
    let Answer::CodeActions(items) = answer_of(&events) else {
        panic!("actions");
    };
    assert_eq!(items[0].edit, None);
    let Ok(Asked::Sent(resolving)) =
        fake.client
            .resolve_code_action("file:///r/a", &mut d, &items[0])
    else {
        panic!("a resolve");
    };
    assert_eq!(
        fake.of("codeAction/resolve")[0]["params"],
        json!({ "title": "Fix it", "kind": "quickfix", "data": 7 })
    );
    let events = fake.reply(
        resolving,
        &json!({ "title": "Fix it", "kind": "quickfix", "edit": { "changes": {} } }),
    );
    let Answer::ResolvedCodeAction(resolved) = answer_of(&events) else {
        panic!("resolved");
    };
    assert_eq!(resolved.edit, Some(json!({ "changes": {} })));
}

#[test]
fn applies_a_servers_edit_only_while_a_command_of_ours_runs_and_a_moment_after() {
    let mut fake = Fake::ready(&json!({ "textDocumentSync": 2, "codeActionProvider": true }));
    let mut d = doc("abc");
    fake.client.open("file:///r/a", "rust", &mut d);
    let apply_edit = |id: &str| {
        let edit = json!({
            "changes": { "file:///r/a": [{
                "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 1 } },
                "newText": "x",
            }] },
        });
        json!({ "jsonrpc": "2.0", "id": id, "method": "workspace/applyEdit", "params": { "edit": edit } })
    };
    // Unasked: refused by the client itself.
    assert_eq!(fake.push_at(&apply_edit("before"), 1000), []);
    assert_eq!(
        fake.answer_to("before").expect("an answer")["result"]["applied"],
        json!(false)
    );

    let command = ServerCommand {
        title: "Organize".to_owned(),
        command: "organize".to_owned(),
        arguments: None,
    };
    let running = fake
        .client
        .execute_command(&command, Millis(1000))
        .expect("a command");
    // No arguments offered, none sent: the host compares the echo exactly (L18).
    assert_eq!(
        fake.of("workspace/executeCommand")[0]["params"],
        json!({ "command": "organize" })
    );
    let events = fake.push_at(&apply_edit("during"), 1000);
    let [LspEvent::ApplyEdit { id, edit }] = &events[..] else {
        panic!("an edit to apply: {events:?}");
    };
    assert_eq!(edit.files[0].bytes.as_ref().map(Vec::len), Some(1));
    fake.client.answer_apply_edit(id, true, None);
    assert_eq!(
        fake.answer_to("during").expect("an answer")["result"],
        json!({ "applied": true })
    );
    // A second command meanwhile would not know whose edit is whose.
    assert_eq!(
        fake.client.execute_command(&command, Millis(1000)),
        Err(LspError::CommandRunning)
    );
    assert_eq!(fake.of("workspace/executeCommand").len(), 1);
    fake.push_at(
        &json!({ "jsonrpc": "2.0", "id": running.0, "result": null }),
        1000,
    );

    assert_eq!(
        fake.push_at(&apply_edit("grace"), 1000 + APPLY_EDIT_GRACE.0)
            .len(),
        1
    );
    assert_eq!(
        fake.push_at(&apply_edit("late"), 1001 + APPLY_EDIT_GRACE.0),
        []
    );
    assert_eq!(
        fake.answer_to("late").expect("an answer")["result"]["applied"],
        json!(false)
    );
}

#[test]
fn reports_a_failed_command_with_the_servers_reason() {
    let mut fake = Fake::ready(&json!({ "textDocumentSync": 2, "codeActionProvider": true }));
    let command = ServerCommand {
        title: "x".to_owned(),
        command: "x".to_owned(),
        arguments: Some(vec![json!(1)]),
    };
    let running = fake
        .client
        .execute_command(&command, Millis(1000))
        .expect("a command");
    assert_eq!(
        fake.of("workspace/executeCommand")[0]["params"],
        json!({ "command": "x", "arguments": [1] })
    );
    let events = fake.push(&json!({
        "jsonrpc": "2.0",
        "id": running.0,
        "error": { "code": -32603, "message": "refused by the host" },
    }));
    assert!(matches!(
        &events[..],
        [LspEvent::AnswerFailed { error: LspError::Rpc(e), .. }] if e.message == "refused by the host"
    ));
}

#[test]
fn answers_the_servers_other_requests_as_the_protocol_allows() {
    let mut fake = Fake::ready(&incremental());
    fake.push(&json!({ "jsonrpc": "2.0", "id": 11, "method": "window/workDoneProgress/create", "params": {} }));
    fake.push(&json!({
        "jsonrpc": "2.0",
        "id": 12,
        "method": "workspace/configuration",
        "params": { "items": [{}, {}] },
    }));
    fake.push(&json!({ "jsonrpc": "2.0", "id": 13, "method": "made/up" }));
    let by_id = |fake: &Fake, id: i64| {
        fake.sent
            .iter()
            .find(|m| m["id"] == id && m.get("method").is_none())
            .cloned()
    };
    assert_eq!(
        by_id(&fake, 11).map(|m| m["result"].clone()),
        Some(Value::Null)
    );
    assert_eq!(
        by_id(&fake, 12).map(|m| m["result"].clone()),
        Some(json!([null, null]))
    );
    assert_eq!(
        by_id(&fake, 13).map(|m| m["error"]["code"].clone()),
        Some(json!(-32601))
    );
    // Junk and answers nobody waits for change nothing.
    assert_eq!(fake.client.receive("not json", Millis(0)), []);
    assert_eq!(
        fake.push(&json!({ "jsonrpc": "2.0", "id": 999, "result": 1 })),
        []
    );
}

// ------------------------------------------------------------------------------------------------- the edit window

fn apply_edit_request(id: &str, version: Option<i64>) -> Value {
    let range =
        json!({ "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 1 } });
    let edit = json!({ "documentChanges": [{
        "textDocument": { "uri": "file:///r/a", "version": version },
        "edits": [{ "range": range, "newText": "x" }],
    }] });
    json!({ "jsonrpc": "2.0", "id": id, "method": "workspace/applyEdit", "params": { "edit": edit } })
}

fn organize() -> ServerCommand {
    ServerCommand {
        title: "Organize".to_owned(),
        command: "organize".to_owned(),
        arguments: None,
    }
}

#[test]
fn gives_up_on_a_command_that_never_answers_and_closes_the_window() {
    let mut fake = Fake::ready(&json!({ "textDocumentSync": 2, "codeActionProvider": true }));
    let mut d = doc("abc");
    fake.client.open("file:///r/a", "rust", &mut d);
    let running = fake
        .client
        .execute_command(&organize(), Millis(1000))
        .expect("a command");
    assert_eq!(fake.client.tick(Millis(1000 + COMMAND_LIMIT.0)), []);
    assert_eq!(
        fake.client.tick(Millis(1001 + COMMAND_LIMIT.0)),
        [LspEvent::AnswerFailed {
            id: running,
            error: LspError::TimedOut,
        }]
    );
    assert_eq!(
        fake.push_at(&apply_edit_request("late", None), 1002 + COMMAND_LIMIT.0),
        []
    );
    assert_eq!(
        fake.answer_to("late").expect("an answer")["result"]["applied"],
        json!(false)
    );
    // The answer coming after all opens nothing.
    fake.push_at(
        &json!({ "jsonrpc": "2.0", "id": running.0, "result": null }),
        1003 + COMMAND_LIMIT.0,
    );
    assert_eq!(
        fake.push_at(&apply_edit_request("later", None), 1004 + COMMAND_LIMIT.0),
        []
    );
    assert!(
        fake.client
            .execute_command(&organize(), Millis(1005 + COMMAND_LIMIT.0))
            .is_ok()
    );
}

#[test]
fn closes_the_window_for_a_command_the_host_refused_to_send_and_for_a_server_that_is_gone() {
    let mut fake = Fake::ready(&json!({ "textDocumentSync": 2, "codeActionProvider": true }));
    let mut d = doc("abc");
    fake.client.open("file:///r/a", "rust", &mut d);
    let refused = fake
        .client
        .execute_command(&organize(), Millis(0))
        .expect("a command");
    fake.client.abort_command(refused);
    assert_eq!(
        fake.push_at(&apply_edit_request("after-abort", None), 1),
        []
    );
    fake.client
        .execute_command(&organize(), Millis(2))
        .expect("another command may run");
    fake.push(&json!({ "jsonrpc": "2.0", "method": EXITED_METHOD, "params": {} }));
    assert_eq!(fake.push_at(&apply_edit_request("after-exit", None), 3), []);
}

#[test]
fn refuses_an_edit_about_a_text_the_server_has_not_got() {
    let mut fake = Fake::ready(&json!({ "textDocumentSync": 2, "codeActionProvider": true }));
    let mut d = doc("abc");
    fake.client.open("file:///r/a", "rust", &mut d);
    fake.client
        .execute_command(&organize(), Millis(0))
        .expect("a command");
    // An older version than the one sent.
    assert_eq!(fake.push_at(&apply_edit_request("old", Some(0)), 1), []);
    assert_eq!(
        fake.answer_to("old").expect("an answer")["result"]["applied"],
        json!(false)
    );
    // Typing not yet sent.
    type_at(&mut d, p(0, 3), p(0, 3), "d");
    fake.client.changed("file:///r/a", &mut d, Millis(2));
    assert_eq!(fake.push_at(&apply_edit_request("pending", Some(1)), 3), []);
    // Sent, and the edit names that version: taken.
    fake.client.tick(Millis(1000));
    let events = fake.push_at(&apply_edit_request("current", Some(2)), 1001);
    assert!(
        matches!(&events[..], [LspEvent::ApplyEdit { edit, .. }] if edit.files[0].bytes.is_some())
    );
}

#[test]
fn answers_which_workspace_folder_it_has_and_forgets_an_empty_publish() {
    let mut fake = Fake::ready(&incremental());
    fake.push(&json!({ "jsonrpc": "2.0", "id": 21, "method": "workspace/workspaceFolders" }));
    let answer = fake
        .sent
        .iter()
        .find(|m| m["id"] == 21)
        .cloned()
        .expect("an answer");
    assert_eq!(
        answer["result"],
        json!([{ "uri": "file:///r", "name": "r" }])
    );
    fake.push(&publish(
        "file:///r/elsewhere",
        None,
        &json!([problem(0, 0, 1)]),
    ));
    fake.push(&publish("file:///r/elsewhere", None, &json!([])));
    assert_eq!(fake.client.published("file:///r/elsewhere"), []);
}

// ------------------------------------------------------------------------------------------------- from the review

#[test]
fn knows_a_document_however_the_server_spells_its_uri() {
    let mut fake = Fake::ready(&incremental());
    let mut d = doc("abc");
    let uri = document_uri("/r", "c++/a@b.rs");
    assert_eq!(uri, "file:///r/c%2B%2B/a%40b.rs");
    fake.client.open(&uri, "rust", &mut d);
    // rust-analyzer writes `+` and `@` as they are.
    fake.push(&publish(
        "file:///r/c++/a@b.rs",
        None,
        &json!([problem(0, 0, 1)]),
    ));
    assert_eq!(
        fake.client.diagnostics(&uri).map(DiagnosticSet::len),
        Some(1)
    );
    assert_eq!(fake.client.published("file:///r/c++/a@b.rs"), []);
}

#[test]
fn ends_only_the_callers_requests_when_the_server_goes_during_the_handshake() {
    let mut fake = Fake::new("/r");
    let events = fake.push(&json!({ "jsonrpc": "2.0", "method": EXITED_METHOD, "params": {} }));
    assert_eq!(events, [LspEvent::Exited]);
}

#[test]
fn reads_a_place_in_another_open_file_only_while_the_server_has_its_text() {
    let mut fake = Fake::ready(&incremental());
    let mut a = doc("abc");
    let mut b = doc("üxyz");
    fake.client.open("file:///r/a", "rust", &mut a);
    fake.client.open("file:///r/b", "rust", &mut b);
    let asking = fake
        .client
        .locations(LocationKind::References, "file:///r/a", &mut a, p(0, 0))
        .expect("a request");
    // The other file changes, and is sent, before the answer arrives.
    type_at(&mut b, p(0, 0), p(0, 0), "new ");
    fake.client.changed("file:///r/b", &mut b, Millis(0));
    fake.client.tick(Millis(1000));
    let range =
        json!({ "start": { "line": 0, "character": 1 }, "end": { "line": 0, "character": 2 } });
    let events = fake.reply(asking, &json!([{ "uri": "file:///r/b", "range": range }]));
    let Answer::Locations(found) = answer_of(&events) else {
        panic!("locations");
    };
    assert_eq!(found[0].bytes, None, "the place was about the text before");
}

#[test]
fn keeps_converting_diagnostics_after_many_versions_without_one() {
    let mut fake = Fake::ready(&incremental());
    let mut d = doc("ü");
    fake.client.open("file:///r/a", "rust", &mut d);
    for i in 0..100 {
        type_at(&mut d, p(0, 0), p(0, 0), "x");
        fake.client.changed("file:///r/a", &mut d, Millis(i * 1000));
        fake.client.tick(Millis(i * 1000 + 500));
    }
    // Unversioned: about the latest text sent — "ü" after 100 x, UTF-16 column 100.
    fake.push(&publish(
        "file:///r/a",
        None,
        &json!([problem(0, 100, 101)]),
    ));
    assert_eq!(
        fake.client.diagnostics("file:///r/a").expect("open").all()[0].range,
        Range::new(p(0, 100), p(0, 102))
    );
    // A version long dropped: read against the current text rather than a wrong old one.
    fake.push(&publish(
        "file:///r/a",
        Some(2),
        &json!([problem(0, 100, 101)]),
    ));
    assert_eq!(
        fake.client.diagnostics("file:///r/a").expect("open").all()[0].range,
        Range::new(p(0, 100), p(0, 102))
    );
}

#[test]
fn hands_a_diagnostic_back_as_context_with_its_carried_range() {
    let mut fake = Fake::ready(&incremental());
    let mut d = doc("abc");
    fake.client.open("file:///r/a", "rust", &mut d);
    fake.push(&publish("file:///r/a", None, &json!([problem(0, 1, 2)])));
    type_at(&mut d, p(0, 0), p(0, 0), "zz");
    fake.client.changed("file:///r/a", &mut d, Millis(0));
    let raw = fake.client.diagnostics("file:///r/a").expect("open").all()[0]
        .raw
        .clone();
    assert_eq!(raw["range"]["start"]["character"], json!(3));
}

// ------------------------------------------------------------------------------------------------- P7, at random

/// The byte offset in the server's `text` of a protocol position: lines end at `\r\n`, `\n` or `\r`.
fn server_offset(text: &str, line: usize, character: u32, encoding: PositionEncoding) -> usize {
    let mut starts = vec![0];
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\r' if bytes.get(i + 1) == Some(&b'\n') => {
                starts.push(i + 2);
                i += 2;
                continue;
            }
            b'\r' | b'\n' => starts.push(i + 1),
            _ => {}
        }
        i += 1;
    }
    let Some(&start) = starts.get(line) else {
        return text.len();
    };
    let end = starts.get(line + 1).map_or(text.len(), |&next| {
        let mut end = next;
        while end > start && matches!(bytes[end - 1], b'\n' | b'\r') {
            end -= 1;
        }
        end
    });
    start + byte_col(&text[start..end], character, encoding)
}

/// A server's copy of a document, kept by applying what the client sends.
fn apply_did_change(text: &mut String, params: &Value, encoding: PositionEncoding) {
    for change in params["contentChanges"].as_array().expect("changes") {
        let new_text = change["text"].as_str().expect("text");
        let Some(range) = change.get("range") else {
            *text = new_text.to_owned();
            continue;
        };
        let at = |p: &Value| {
            let line = usize::try_from(p["line"].as_u64().expect("a line")).expect("a small line");
            let character =
                u32::try_from(p["character"].as_u64().expect("a column")).expect("a small column");
            server_offset(text, line, character, encoding)
        };
        let (from, to) = (at(&range["start"]), at(&range["end"]));
        text.replace_range(from..to, new_text);
    }
}

#[derive(Debug, Clone)]
struct Edit {
    line: usize,
    col: usize,
    len: usize,
    text: String,
    flush: bool,
    /// 0 undoes, 1 redoes, 2 reloads the text (as a file changed outside), anything else edits.
    kind: u8,
}

fn edits() -> impl Strategy<Value = Vec<Edit>> {
    prop::collection::vec(
        (
            0usize..6,
            0usize..12,
            0usize..6,
            "[aü🙂 \n]{0,3}",
            any::<bool>(),
            0u8..12,
        )
            .prop_map(|(line, col, len, text, flush, kind)| Edit {
                line,
                col,
                len,
                text,
                flush,
                kind,
            }),
        0..12,
    )
}

/// The edit at a place the text has: line and column taken onto it, the length onto the text after it. Or an undo, a
/// redo, or a reload — with CRLF and a final line break by turns, so the file's shape changes too.
fn apply_edit(d: &mut Document, e: &Edit) {
    match e.kind {
        0 => {
            d.undo().expect("an editable document");
            return;
        }
        1 => {
            d.redo().expect("an editable document");
            return;
        }
        2 => {
            let eol = if e.col.is_multiple_of(2) {
                "\n"
            } else {
                "\r\n"
            };
            let mut text = e.text.replace('\n', eol);
            if e.len.is_multiple_of(2) {
                text.push_str(eol);
            }
            d.reset(&text).expect("an editable document");
            return;
        }
        _ => {}
    }
    let rope = d.rope().clone();
    let start = rope.clamp(Pos::new(e.line % rope.line_count(), e.col));
    let from = rope.offset_at(start).expect("a clamped place");
    let mut to = (from + e.len).min(rope.len());
    while !rope.text().is_char_boundary(to) {
        to += 1;
    }
    type_at(d, start, rope.pos_at(to), &e.text);
}

proptest! {
    /// P7, P8: whatever is typed, what the client sends — ranges or whole texts, in either encoding — applied to the
    /// server's copy gives the text as it would be saved.
    #[test]
    fn what_the_client_sends_keeps_the_servers_copy_equal_to_the_saved_text(
        start in "[aü🙂\n]{0,8}",
        crlf in any::<bool>(),
        final_newline in any::<bool>(),
        utf8 in any::<bool>(),
        full in any::<bool>(),
        steps in edits(),
    ) {
        let eol = if crlf { "\r\n" } else { "\n" };
        let mut text = start.replace('\n', eol);
        if final_newline {
            text.push_str(eol);
        }
        let encoding = if utf8 { PositionEncoding::Utf8 } else { PositionEncoding::Utf16 };
        let mut fake = Fake::ready(&json!({
            "textDocumentSync": if full { 1 } else { 2 },
            "positionEncoding": encoding.name(),
        }));
        let mut d = doc(&text);
        fake.client.open("file:///r/a", "rust", &mut d);
        let opened = fake.of("textDocument/didOpen")[0]["params"]["textDocument"]["text"].clone();
        let mut server = opened.as_str().expect("text").to_owned();
        for (i, e) in steps.iter().enumerate() {
            apply_edit(&mut d, e);
            fake.client.changed("file:///r/a", &mut d, Millis(i as u64 * 10));
            if e.flush {
                fake.client.tick(Millis(10_000));
            }
        }
        fake.client.tick(Millis(10_000));
        for change in &fake.of("textDocument/didChange") {
            apply_did_change(&mut server, &change["params"], encoding);
        }
        prop_assert_eq!(server, d.text_for_save());
    }

    /// P14: however the text changes after a publish, every diagnostic lies on the current text's characters.
    #[test]
    fn carried_diagnostics_stay_on_the_current_texts_characters(
        start in "[aü🙂\n]{1,8}",
        from in 0u32..10,
        len in 0u32..6,
        steps in edits(),
    ) {
        let mut fake = Fake::ready(&incremental());
        let mut d = doc(&start);
        fake.client.open("file:///r/a", "rust", &mut d);
        fake.push(&publish("file:///r/a", Some(1), &json!([problem(0, from, from + len), problem(1, 0, 3)])));
        for (i, e) in steps.iter().enumerate() {
            apply_edit(&mut d, e);
            fake.client.changed("file:///r/a", &mut d, Millis(i as u64 * 10));
            if e.flush {
                fake.client.tick(Millis(10_000));
            }
        }
        for diagnostic in fake.client.diagnostics("file:///r/a").expect("open").all() {
            prop_assert_eq!(d.rope().check_range(diagnostic.range), Ok(()));
        }
    }
}

#[test]
fn a_save_sends_what_changed_first_and_then_did_save() {
    let mut fake = Fake::ready(
        &json!({ "textDocumentSync": { "openClose": true, "change": 2, "save": true } }),
    );
    let mut d = doc("abc");
    fake.client.open("file:///r/a", "rust", &mut d);
    type_at(&mut d, p(0, 0), p(0, 0), "X");
    fake.client.changed("file:///r/a", &mut d, Millis(1000));
    // No pause waited for: the change goes out with the save, before it.
    fake.client.saved("file:///r/a", &mut d);
    fake.drain();
    let methods: Vec<&str> = fake
        .sent
        .iter()
        .filter_map(|m| m["method"].as_str())
        .filter(|m| m.starts_with("textDocument/did"))
        .collect();
    assert_eq!(
        methods,
        [
            "textDocument/didOpen",
            "textDocument/didChange",
            "textDocument/didSave"
        ]
    );
    assert_eq!(
        fake.of("textDocument/didSave")[0]["params"]["textDocument"]["uri"],
        "file:///r/a"
    );
}
