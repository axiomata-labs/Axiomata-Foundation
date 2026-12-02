//! What Vi remembers across restarts (Axiomata-OS `fileapp/viPersist.ts`, `rust-core.md` W4), as the JSON of
//! `~/.axiomata/editor-vi.json`: the named registers `a`–`z` (and so the macros in them), the file marks `A`–`Z`, the
//! search and command-line histories and the last search.
//!
//! Reading and writing the file is the host's; this is its format. Everything read back is checked field by field — a
//! hand-edited or half-broken file loses what is wrong with it, never the rest — and held to the same limits the
//! writing side keeps, so the file never outgrows what loads back. A file mark keeps its file key even after that
//! project or worktree is gone; it then simply never matches an open file again. Opening the file a mark names is the
//! host's too, and only through `axiomata-files` (W8): the key comes from a file anyone could edit.
//!
//! Sizes are counted as the JSON text writes them (a control character takes six bytes there), since the file's size
//! is what the host's limit reads. A file the TypeScript editor wrote counts columns in UTF-16 units; read back here
//! they are taken as bytes, and the machine clamps a mark onto its line, so a mark after non-ASCII text lands a little
//! early.

use serde_json::{Map, Value, json};

use crate::position::Pos;

use super::registers::{RegisterContent, RegisterKind};
use super::shared::{FileMark, History, SearchState, ViShared};

/// The version written into the file; a file of a later version is left alone.
pub const VI_STATE_VERSION: u64 = 1;

/// A register larger than this (in bytes of JSON) is neither written to the file nor read back from it.
pub const MAX_PERSISTED_REGISTER: usize = 256 * 1024;

/// All registers together, at most (in bytes of JSON). With the histories and marks the file stays well under the
/// host's 4 MiB limit for state files, or the next start would set it aside as corrupt and forget everything in it.
pub const MAX_PERSISTED_REGISTERS_TOTAL: usize = 2 * 1024 * 1024;

/// How many entries of each history are kept in the file.
pub const HISTORY_KEPT: usize = 100;

/// How long one history entry — and the last search — may be, in bytes of JSON.
pub const MAX_HISTORY_ENTRY: usize = 4 * 1024;

/// How long a file mark's file key may be, in bytes of JSON.
pub const MAX_FILE_KEY: usize = 4 * 1024;

/// `text`'s size as a JSON string, quotes and escapes included.
fn json_len(text: &str) -> usize {
    serde_json::to_string(text).map_or(usize::MAX, |s| s.len())
}

fn kind_name(kind: RegisterKind) -> &'static str {
    match kind {
        RegisterKind::Char => "char",
        RegisterKind::Line => "line",
        RegisterKind::Block => "block",
    }
}

fn kind_of(name: &str) -> Option<RegisterKind> {
    Some(match name {
        "char" => RegisterKind::Char,
        "line" => RegisterKind::Line,
        "block" => RegisterKind::Block,
        _ => return None,
    })
}

/// Whether a file key is one the app would write: not empty, within the limit.
fn file_key_ok(file: &str) -> bool {
    !file.is_empty() && json_len(file) <= MAX_FILE_KEY
}

/// The newest `HISTORY_KEPT` entries of `list` that are within the limit, oldest first.
fn kept_entries<'a>(list: impl DoubleEndedIterator<Item = &'a str>) -> Vec<&'a str> {
    let mut kept: Vec<&str> = list
        .rev()
        .filter(|entry| json_len(entry) <= MAX_HISTORY_ENTRY)
        .take(HISTORY_KEPT)
        .collect();
    kept.reverse();
    kept
}

/// What `shared` holds that is worth keeping, as the file's JSON.
#[must_use]
pub fn snapshot(shared: &ViShared) -> Value {
    let mut registers = Map::new();
    let mut total = 0;
    for (name, content) in shared.registers.named() {
        let size = json_len(&content.text);
        if size > MAX_PERSISTED_REGISTER || total + size > MAX_PERSISTED_REGISTERS_TOTAL {
            continue;
        }
        registers.insert(
            name.to_string(),
            json!({ "text": content.text, "kind": kind_name(content.kind) }),
        );
        total += size;
    }
    let mut file_marks = Map::new();
    for (name, mark) in shared
        .file_marks
        .iter()
        .filter(|(_, m)| file_key_ok(&m.file))
    {
        file_marks.insert(
            name.to_string(),
            json!({ "file": mark.file, "line": mark.at.line, "col": mark.at.col }),
        );
    }
    let history = |which| kept_entries(shared.search.history(which).iter().map(String::as_str));
    let last_search = shared
        .search
        .last
        .as_ref()
        .filter(|last| json_len(&last.pattern) <= MAX_HISTORY_ENTRY)
        .map_or(
            Value::Null,
            |last| json!({ "pattern": last.pattern, "backward": last.backward }),
        );
    json!({
        "version": VI_STATE_VERSION,
        "registers": registers,
        "fileMarks": file_marks,
        "history": { "cmd": history(History::Command), "search": history(History::Search) },
        "lastSearch": last_search,
    })
}

/// A single character name of the form `test` accepts.
fn single(name: &str, test: fn(char) -> bool) -> Option<char> {
    let mut chars = name.chars();
    let ch = chars.next()?;
    (chars.next().is_none() && test(ch)).then_some(ch)
}

/// The named registers `raw` validly holds, within the limits the writing side keeps.
fn restored_registers(raw: &Map<String, Value>) -> Vec<(char, RegisterContent)> {
    let mut named: Vec<(char, RegisterContent)> = raw
        .iter()
        .filter_map(|(name, value)| {
            let name = single(name, |c| c.is_ascii_lowercase())?;
            let text = value.get("text")?.as_str()?;
            let kind = kind_of(value.get("kind")?.as_str()?)?;
            // What the app would never have written (a hand-edited file) is not taken either.
            (json_len(text) <= MAX_PERSISTED_REGISTER)
                .then(|| (name, RegisterContent::new(text, kind)))
        })
        .collect();
    named.sort_by_key(|(name, _)| *name);
    let mut total = 0;
    named.retain(|(_, content)| {
        let size = json_len(&content.text);
        total += size;
        total <= MAX_PERSISTED_REGISTERS_TOTAL
    });
    named
}

/// Puts what `raw` (the parsed file) validly holds back into `shared`; anything malformed is skipped, and a file of a
/// later version is left alone.
pub fn restore(shared: &mut ViShared, raw: &Value) {
    let Some(raw) = raw.as_object() else {
        return;
    };
    if raw
        .get("version")
        .and_then(Value::as_u64)
        .is_some_and(|v| v > VI_STATE_VERSION)
    {
        return;
    }
    if let Some(registers) = raw.get("registers").and_then(Value::as_object) {
        shared
            .registers
            .restore_named(restored_registers(registers));
    }
    if let Some(marks) = raw.get("fileMarks").and_then(Value::as_object) {
        for (name, value) in marks {
            let Some(name) = single(name, |c| c.is_ascii_uppercase()) else {
                continue;
            };
            let file = value
                .get("file")
                .and_then(Value::as_str)
                .filter(|f| file_key_ok(f));
            let line = value
                .get("line")
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok());
            let col = value
                .get("col")
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok());
            if let (Some(file), Some(line), Some(col)) = (file, line, col) {
                let mark = FileMark {
                    file: file.to_owned(),
                    at: Pos::new(line, col),
                };
                shared.file_marks.insert(name, mark);
            }
        }
    }
    if let Some(history) = raw.get("history").and_then(Value::as_object) {
        for (key, which) in [("cmd", History::Command), ("search", History::Search)] {
            let Some(list) = history.get(key).and_then(Value::as_array) else {
                continue;
            };
            for entry in kept_entries(list.iter().filter_map(Value::as_str)) {
                shared.search.remember(which, entry);
            }
        }
    }
    if let Some(last) = raw.get("lastSearch").and_then(Value::as_object) {
        let pattern = last
            .get("pattern")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty() && json_len(p) <= MAX_HISTORY_ENTRY);
        let backward = last.get("backward").and_then(Value::as_bool);
        if let (Some(pattern), Some(backward)) = (pattern, backward) {
            shared.search.last = Some(SearchState {
                pattern: pattern.to_owned(),
                backward,
            });
            // As after `:noh`: `n` finds it again, but nothing lights up just from opening a file.
            shared.search.highlight = false;
        }
    }
}
