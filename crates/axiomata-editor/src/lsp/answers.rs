//! The shapes a server answers in, read leniently (Axiomata-OS `editor/lsp/client.ts` `hoverMarkdown`,
//! `parseLocations`, `parseWorkspaceEdit`, `parseTextEdits`): what is malformed is skipped, never a reason to fail a
//! whole answer — a server's quirk must not cost the owner the rest of what it said.
//!
//! Places in another file stay as the protocol has them (P11): their text is not the editor's to read. A place in an
//! open document comes in bytes as well, converted against the text the server answered about.

use std::collections::HashMap;

use serde_json::Value;

use super::encoding::{LspPos, LspRange, PositionEncoding, range_from_protocol};
use crate::position::Range;
use crate::rope::Rope;
use crate::text_edits::TextEdit;

/// The text a request was asked about, and how the server counts its columns: what turns the protocol's positions
/// into bytes.
#[derive(Debug, Clone, Copy)]
pub struct Coords<'a> {
    /// The text the server answered about.
    pub rope: &'a Rope,
    /// How it counts columns.
    pub encoding: PositionEncoding,
}

impl Coords<'_> {
    /// `r` in bytes of this text.
    #[must_use]
    pub fn range(&self, r: LspRange) -> Range {
        range_from_protocol(self.rope, r, self.encoding)
    }
}

/// A position of a message, if it is one.
pub(crate) fn lsp_pos(v: &Value) -> Option<LspPos> {
    let number = |key: &str| {
        v.get(key)?
            .as_u64()
            .map(|n| u32::try_from(n).unwrap_or(u32::MAX))
    };
    Some(LspPos {
        line: number("line")?,
        character: number("character")?,
    })
}

/// A range of a message, if it is one.
pub(crate) fn lsp_range(v: &Value) -> Option<LspRange> {
    Some(LspRange {
        start: lsp_pos(v.get("start")?)?,
        end: lsp_pos(v.get("end")?)?,
    })
}

/// A position as the protocol writes it.
pub(crate) fn pos_json(p: LspPos) -> Value {
    serde_json::json!({ "line": p.line, "character": p.character })
}

/// A range as the protocol writes it.
pub(crate) fn range_json(r: LspRange) -> Value {
    serde_json::json!({ "start": pos_json(r.start), "end": pos_json(r.end) })
}

/// Plain text as Markdown that shows it as it is: every character Markdown would read as markup escaped.
pub(crate) fn escape_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if "\\`*_{}[]()#+-.!<>".contains(ch) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// A `MarkupContent` or a string as Markdown; plain text escaped so it is not read as Markdown; `None` when empty.
pub(crate) fn doc_text(raw: Option<&Value>) -> Option<String> {
    match raw? {
        Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
        Value::Object(o) => {
            let value = o.get("value")?.as_str()?;
            if value.trim().is_empty() {
                return None;
            }
            Some(
                if o.get("kind").and_then(Value::as_str) == Some("plaintext") {
                    escape_markdown(value)
                } else {
                    value.to_owned()
                },
            )
        }
        _ => None,
    }
}

/// A hover's `contents` as Markdown: `MarkupContent` (`{kind, value}`), a `MarkedString` (a string, or
/// `{language, value}` — a code block), or a list of them.
#[must_use]
pub fn hover_markdown(contents: &Value) -> String {
    match contents {
        Value::String(s) => s.clone(),
        Value::Array(list) => list
            .iter()
            .map(hover_markdown)
            .filter(|t| !t.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        Value::Object(o) => {
            let Some(value) = o.get("value").and_then(Value::as_str) else {
                return String::new();
            };
            if let Some(language) = o.get("language").and_then(Value::as_str) {
                // A fence longer than any backtick run inside, so the code cannot close it early.
                let longest = value.split(|c| c != '`').map(str::len).max().unwrap_or(0);
                let fence = "`".repeat(3.max(longest + 1));
                return format!("{fence}{language}\n{value}\n{fence}");
            }
            if o.get("kind").and_then(Value::as_str) == Some("plaintext") {
                escape_markdown(value)
            } else {
                value.to_owned()
            }
        }
        _ => String::new(),
    }
}

/// A place a server names: a file and a range in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    /// The file.
    pub uri: String,
    /// Where, as the server counts.
    pub range: LspRange,
    /// Where, in bytes — when the file is open, so its text is known.
    pub bytes: Option<Range>,
}

impl Location {
    /// Where, in bytes of `rope` (the file's text, read by the caller).
    #[must_use]
    pub fn range_in(&self, rope: &Rope, encoding: PositionEncoding) -> Range {
        range_from_protocol(rope, self.range, encoding)
    }
}

/// The places of a location answer — a `Location`, a list of them, or `LocationLink`s — malformed ones skipped;
/// without the bytes, which the client fills in for open files.
#[must_use]
pub fn parse_locations(result: &Value) -> Vec<Location> {
    let items: Vec<&Value> = match result {
        Value::Array(list) => list.iter().collect(),
        Value::Null => Vec::new(),
        one => vec![one],
    };
    items
        .into_iter()
        .filter_map(|item| {
            let (uri, range) = match item.get("uri").and_then(Value::as_str) {
                Some(uri) => (uri, item.get("range")),
                None => (
                    item.get("targetUri")?.as_str()?,
                    item.get("targetSelectionRange"),
                ),
            };
            let range = range?;
            let start = lsp_pos(range.get("start")?)?;
            // A place without an end is the spot itself.
            let end = range.get("end").and_then(lsp_pos).unwrap_or(start);
            Some(Location {
                uri: uri.to_owned(),
                range: LspRange { start, end },
                bytes: None,
            })
        })
        .collect()
}

/// One of a server's text edits, as it counts.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProtocolEdit {
    /// What it replaces.
    pub range: LspRange,
    /// What goes there.
    pub text: String,
}

/// A server's `TextEdit[]`, malformed ones skipped.
#[must_use]
pub fn parse_protocol_edits(raw: &[Value]) -> Vec<ProtocolEdit> {
    raw.iter()
        .filter_map(|e| {
            Some(ProtocolEdit {
                range: lsp_range(e.get("range")?)?,
                text: e.get("newText")?.as_str()?.to_owned(),
            })
        })
        .collect()
}

/// `edits` in bytes of `rope` — the file's text as the server was given it (P11), with its line breaks as `\n`.
#[must_use]
pub fn to_bytes(edits: &[ProtocolEdit], rope: &Rope, encoding: PositionEncoding) -> Vec<TextEdit> {
    edits
        .iter()
        .map(|e| TextEdit {
            range: range_from_protocol(rope, e.range, encoding),
            text: e.text.replace("\r\n", "\n").replace('\r', "\n"),
        })
        .collect()
}

/// The edits of one file in a workspace edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEdits {
    /// The file.
    pub uri: String,
    /// The edits as the server counts.
    pub edits: Vec<ProtocolEdit>,
    /// The edits in bytes — when the file is open and the server has its text as it is now.
    pub bytes: Option<Vec<TextEdit>>,
    /// The version of the file the server made them for, when it says (`documentChanges`).
    pub version: Option<i64>,
}

/// A server's `WorkspaceEdit`: the text edits per file, in the order the server gave them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkspaceEdit {
    /// Per file, each file once.
    pub files: Vec<FileEdits>,
}

/// Why a workspace edit is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RefusedEdit {
    /// It would create, move or delete a file: not offered (L16).
    #[error("the edit would create, move or delete files")]
    FileOperations,
    /// It changes one file in several steps (`documentChanges` naming it twice).
    #[error("the edit changes one file in several steps")]
    RepeatedFile,
    /// It names more files than [`MAX_EDIT_FILES`]: no project's rename does, and half of one is no rename.
    #[error("the edit names too many files")]
    TooManyFiles,
}

/// The most files one workspace edit may change.
pub const MAX_EDIT_FILES: usize = 4096;

/// A `WorkspaceEdit` as the text edits per file — from `documentChanges` or `changes`; without the bytes, which the
/// client fills in for open files.
///
/// # Errors
/// [`RefusedEdit`] when it would create, move or delete a file, or names too many files.
pub fn parse_workspace_edit(raw: &Value) -> Result<WorkspaceEdit, RefusedEdit> {
    let mut out = WorkspaceEdit::default();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut add = |uri: Option<&str>, version: Option<i64>, edits: Option<&Value>| {
        let (Some(uri), Some(Value::Array(edits))) = (uri, edits) else {
            return Ok(());
        };
        let edits = parse_protocol_edits(edits);
        // `documentChanges` apply one after the other, each on the text the one before left; two for one file are not
        // one set of edits, and the editor applies a set at once.
        if index.contains_key(uri) {
            return Err(RefusedEdit::RepeatedFile);
        }
        if out.files.len() >= MAX_EDIT_FILES {
            return Err(RefusedEdit::TooManyFiles);
        }
        index.insert(uri.to_owned(), out.files.len());
        out.files.push(FileEdits {
            uri: uri.to_owned(),
            edits,
            bytes: None,
            version,
        });
        Ok(())
    };
    if let Some(Value::Array(changes)) = raw.get("documentChanges") {
        for change in changes {
            if change.get("kind").is_some() {
                return Err(RefusedEdit::FileOperations);
            }
            let document = change.get("textDocument");
            add(
                document.and_then(|d| d.get("uri")).and_then(Value::as_str),
                document
                    .and_then(|d| d.get("version"))
                    .and_then(Value::as_i64),
                change.get("edits"),
            )?;
        }
    } else if let Some(Value::Object(changes)) = raw.get("changes") {
        for (uri, edits) in changes {
            add(Some(uri), None, Some(edits))?;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::position::Pos;

    #[test]
    fn turns_every_shape_of_hover_contents_into_markdown() {
        assert_eq!(
            hover_markdown(&json!({ "kind": "markdown", "value": "**x**" })),
            "**x**"
        );
        assert_eq!(
            hover_markdown(&json!({ "kind": "plaintext", "value": "a*b" })),
            "a\\*b"
        );
        assert_eq!(
            hover_markdown(&json!({ "language": "rust", "value": "fn f()" })),
            "```rust\nfn f()\n```"
        );
        assert_eq!(
            hover_markdown(&json!(["one", { "language": "ts", "value": "x: number" }, ""])),
            "one\n\n```ts\nx: number\n```"
        );
        assert_eq!(hover_markdown(&Value::Null), "");
    }

    #[test]
    fn fences_code_longer_than_any_backtick_run_inside_it() {
        assert_eq!(
            hover_markdown(&json!({ "language": "md", "value": "a ``` b" })),
            "````md\na ``` b\n````"
        );
    }

    fn place(line: u32, from: u32, to: u32) -> LspRange {
        LspRange {
            start: LspPos {
                line,
                character: from,
            },
            end: LspPos {
                line,
                character: to,
            },
        }
    }

    #[test]
    fn reads_every_place_of_any_location_answer() {
        let range =
            json!({ "start": { "line": 4, "character": 2 }, "end": { "line": 4, "character": 9 } });
        assert_eq!(
            parse_locations(&json!({ "uri": "file:///a.rs", "range": range })),
            [Location {
                uri: "file:///a.rs".to_owned(),
                range: place(4, 2, 9),
                bytes: None,
            }]
        );
        let two = parse_locations(
            &json!([{ "uri": "file:///b.rs", "range": range }, { "uri": "file:///c.rs", "range": range }]),
        );
        assert_eq!(
            two.iter().map(|l| l.uri.as_str()).collect::<Vec<_>>(),
            ["file:///b.rs", "file:///c.rs"]
        );
        let link = parse_locations(
            &json!([{ "targetUri": "file:///d.rs", "targetRange": range, "targetSelectionRange": range }]),
        );
        assert_eq!(link[0].range, place(4, 2, 9));
        assert_eq!(
            parse_locations(&json!([{ "uri": "file:///e.rs" }, 3, null])),
            []
        );
        assert_eq!(parse_locations(&Value::Null), []);
        let rope = Rope::new("x\n\n\n\nab🙂cdefgh");
        assert_eq!(
            link[0].range_in(&rope, PositionEncoding::Utf16),
            Range::new(Pos::new(4, 2), Pos::new(4, 11))
        );
    }

    #[test]
    fn reads_a_workspace_edit_and_refuses_file_operations() {
        let edit = |text: &str| {
            json!({
                "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 1 } },
                "newText": text,
            })
        };
        let changes =
            parse_workspace_edit(&json!({ "changes": { "file:///a": [edit("x"), { "bad": 1 }] } }))
                .expect("text only");
        assert_eq!(changes.files.len(), 1);
        assert_eq!(changes.files[0].edits.len(), 1);
        let documents = parse_workspace_edit(&json!({ "documentChanges": [
            { "textDocument": { "uri": "file:///a", "version": 3 }, "edits": [edit("y"), edit("z")] },
            { "textDocument": { "uri": "file:///b", "version": 1 }, "edits": [edit("w")] },
        ] }))
        .expect("text only");
        assert_eq!(
            documents.files[0]
                .edits
                .iter()
                .map(|e| e.text.as_str())
                .collect::<Vec<_>>(),
            ["y", "z"]
        );
        assert_eq!(
            parse_workspace_edit(
                &json!({ "documentChanges": [{ "kind": "rename", "oldUri": "a", "newUri": "b" }] })
            ),
            Err(RefusedEdit::FileOperations)
        );
        let rope = Rope::new("ü");
        assert_eq!(
            to_bytes(&documents.files[0].edits, &rope, PositionEncoding::Utf16)[0],
            TextEdit {
                range: Range::new(Pos::new(0, 0), Pos::new(0, 2)),
                text: "y".to_owned(),
            }
        );
    }

    #[test]
    fn refuses_an_edit_naming_more_files_than_any_rename_does() {
        let edits: serde_json::Map<String, Value> = (0..=MAX_EDIT_FILES)
            .map(|i| (format!("file:///f{i}"), json!([])))
            .collect();
        assert_eq!(
            parse_workspace_edit(&json!({ "changes": edits })),
            Err(RefusedEdit::TooManyFiles)
        );
        let version = parse_workspace_edit(&json!({ "documentChanges": [
            { "textDocument": { "uri": "file:///a", "version": 4 }, "edits": [] },
        ] }))
        .expect("text only");
        assert_eq!(version.files[0].version, Some(4));
        let twice = json!({ "documentChanges": [
            { "textDocument": { "uri": "file:///a", "version": 4 }, "edits": [] },
            { "textDocument": { "uri": "file:///a", "version": 4 }, "edits": [] },
        ] });
        assert_eq!(parse_workspace_edit(&twice), Err(RefusedEdit::RepeatedFile));
    }
}
