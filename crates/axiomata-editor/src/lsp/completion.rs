//! Completion (Axiomata-OS `editor/lsp/completion.ts`; ED6.4, L7, L9, S1): what a server's
//! `textDocument/completion` answer offers, and that list filtered and ranked against what is typed. What taking an
//! item does to the text is [`crate::snippet::completion_edit`] (step 2), fed by [`CompletionItem::insertion`].
//!
//! **Filtering is the editor's**, not the server's: an answer is asked for once where a word begins and narrowed as
//! the word grows — unless the server says its list is incomplete, then it is asked again.

use std::cmp::Ordering;

use serde_json::Value;

use super::answers::{Coords, doc_text, lsp_range};
use crate::document::Change;
use crate::position::Range;
use crate::snippet::Insertion;

/// What an item is, as the protocol numbers it; the surface shows its own short tag for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(missing_docs, reason = "the protocol's own names, one per number")]
pub enum CompletionKind {
    Text,
    Method,
    Function,
    Constructor,
    Field,
    Variable,
    Class,
    Interface,
    Module,
    Property,
    Unit,
    Value,
    Enum,
    Keyword,
    Snippet,
    Color,
    File,
    Reference,
    Folder,
    EnumMember,
    Constant,
    Struct,
    Event,
    Operator,
    TypeParameter,
}

impl CompletionKind {
    /// The kind the protocol numbers `n`; `None` for a number it does not know.
    #[must_use]
    pub fn from_number(n: u64) -> Option<Self> {
        use CompletionKind::{
            Class, Color, Constant, Constructor, Enum, EnumMember, Event, Field, File, Folder,
            Function, Interface, Keyword, Method, Module, Operator, Property, Reference, Snippet,
            Struct, Text, TypeParameter, Unit, Value, Variable,
        };
        const KINDS: [CompletionKind; 25] = [
            Text,
            Method,
            Function,
            Constructor,
            Field,
            Variable,
            Class,
            Interface,
            Module,
            Property,
            Unit,
            Value,
            Enum,
            Keyword,
            Snippet,
            Color,
            File,
            Reference,
            Folder,
            EnumMember,
            Constant,
            Struct,
            Event,
            Operator,
            TypeParameter,
        ];
        let index = usize::try_from(n.checked_sub(1)?).ok()?;
        KINDS.get(index).copied()
    }
}

/// One offer, as the menu needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct CompletionItem {
    /// What the menu shows.
    pub label: String,
    /// Beside the label (a signature, a module), from `labelDetails` or `detail`.
    pub detail: String,
    /// What it is.
    pub kind: Option<CompletionKind>,
    /// What the typed word is matched against.
    pub filter_text: String,
    /// The server's order.
    pub sort_text: String,
    /// What goes in: plain text, or a snippet's text.
    pub insert_text: String,
    /// Whether `insert_text` is a snippet with tab stops.
    pub snippet: bool,
    /// The range to replace, from the server's `textEdit`, when it gave one — in bytes of the text asked about.
    pub range: Option<Range>,
    /// Edits elsewhere (an auto-import), in bytes of the text asked about.
    pub additional_edits: Vec<Change>,
    /// What the server says about it, as Markdown.
    pub documentation: Option<String>,
    /// The server's pick.
    pub preselect: bool,
    /// A word of the open file rather than the server's offer (board card #36): it ranks below a server item of the
    /// same match.
    pub from_file: bool,
    /// The server's own item, for `completionItem/resolve`.
    pub raw: Value,
}

impl CompletionItem {
    /// A word of the open file, offered beside the server's items.
    #[must_use]
    pub fn file_word(word: &str) -> Self {
        Self {
            label: word.to_owned(),
            detail: String::new(),
            kind: Some(CompletionKind::Text),
            filter_text: word.to_owned(),
            sort_text: word.to_owned(),
            insert_text: word.to_owned(),
            snippet: false,
            range: None,
            additional_edits: Vec::new(),
            documentation: None,
            preselect: false,
            from_file: true,
            raw: Value::Null,
        }
    }

    /// What taking it inserts, for [`crate::snippet::completion_edit`].
    #[must_use]
    pub fn insertion(&self) -> Insertion {
        Insertion {
            text: self.insert_text.clone(),
            snippet: self.snippet,
            range: self.range,
            additional_edits: self.additional_edits.clone(),
        }
    }

    /// The item with what a `completionItem/resolve` filled in: documentation, a detail it lacked, an auto-import's
    /// edits. The edit decided when the list came stays.
    #[must_use]
    pub fn resolved_with(&self, resolved: Self) -> Self {
        Self {
            detail: if self.detail.is_empty() {
                resolved.detail
            } else {
                self.detail.clone()
            },
            documentation: resolved
                .documentation
                .or_else(|| self.documentation.clone()),
            additional_edits: if resolved.additional_edits.is_empty() {
                self.additional_edits.clone()
            } else {
                resolved.additional_edits
            },
            ..self.clone()
        }
    }
}

/// A completion answer.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CompletionAnswer {
    /// The items, in the server's order.
    pub items: Vec<CompletionItem>,
    /// The server may have more: ask again as the word grows.
    pub incomplete: bool,
}

/// `insertTextFormat` 2 is a snippet.
const SNIPPET_FORMAT: u64 = 2;

/// Reads one item; `None` for one without a label. `defaults` is the list's `itemDefaults`.
#[must_use]
pub fn parse_item(
    raw: &Value,
    defaults: Option<&Value>,
    coords: Coords<'_>,
) -> Option<CompletionItem> {
    let label = raw.get("label")?.as_str()?.to_owned();
    let text = |key: &str| raw.get(key).and_then(Value::as_str);
    let edit = raw.get("textEdit");
    let default_range = defaults.and_then(|d| d.get("editRange"));
    // An `InsertReplaceEdit` names two ranges; the editor inserts (it replaces only the typed word).
    let range = edit
        .and_then(|e| e.get("range").or_else(|| e.get("insert")))
        .and_then(lsp_range)
        .or_else(|| {
            let d = default_range?;
            lsp_range(d.get("insert").unwrap_or(d))
        })
        .map(|r| coords.range(r));
    let insert_text = edit
        .and_then(|e| e.get("newText"))
        .and_then(Value::as_str)
        .or_else(|| text("textEditText"))
        .or_else(|| text("insertText"))
        .unwrap_or(&label)
        .to_owned();
    let format = raw
        .get("insertTextFormat")
        .or_else(|| defaults.and_then(|d| d.get("insertTextFormat")))
        .and_then(Value::as_u64);
    let label_details = raw.get("labelDetails");
    let label_detail = ["detail", "description"]
        .iter()
        .filter_map(|key| {
            label_details
                .and_then(|d| d.get(*key))
                .and_then(Value::as_str)
        })
        .filter(|d| !d.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let additional_edits = raw
        .get("additionalTextEdits")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |edits| {
            edits
                .iter()
                .filter_map(|e| {
                    Some(Change {
                        range: coords.range(lsp_range(e.get("range")?)?),
                        text: e.get("newText")?.as_str()?.to_owned(),
                    })
                })
                .collect()
        });
    Some(CompletionItem {
        detail: if label_detail.is_empty() {
            text("detail").unwrap_or("").to_owned()
        } else {
            label_detail
        },
        kind: raw
            .get("kind")
            .and_then(Value::as_u64)
            .and_then(CompletionKind::from_number),
        filter_text: text("filterText").unwrap_or(&label).to_owned(),
        sort_text: text("sortText").unwrap_or(&label).to_owned(),
        insert_text,
        snippet: format == Some(SNIPPET_FORMAT),
        range,
        additional_edits,
        documentation: doc_text(raw.get("documentation")),
        preselect: raw.get("preselect") == Some(&Value::Bool(true)),
        from_file: false,
        raw: raw.clone(),
        label,
    })
}

/// The most items one answer is read with: no menu shows more, and a server must not make the editor parse millions.
pub const MAX_ITEMS: usize = 10_000;

/// Reads a completion answer: a `CompletionList`, a bare list of items, or nothing. At most [`MAX_ITEMS`].
#[must_use]
pub fn parse_completion(result: &Value, coords: Coords<'_>) -> CompletionAnswer {
    match result {
        Value::Array(items) => CompletionAnswer {
            items: items
                .iter()
                .take(MAX_ITEMS)
                .filter_map(|i| parse_item(i, None, coords))
                .collect(),
            incomplete: false,
        },
        Value::Object(_) => {
            let defaults = result.get("itemDefaults");
            CompletionAnswer {
                items: result.get("items").and_then(Value::as_array).map_or_else(
                    Vec::new,
                    |items| {
                        items
                            .iter()
                            .take(MAX_ITEMS)
                            .filter_map(|i| parse_item(i, defaults, coords))
                            .collect()
                    },
                ),
                incomplete: result.get("isIncomplete") == Some(&Value::Bool(true)),
            }
        }
        _ => CompletionAnswer::default(),
    }
}

/// How much a file word's match counts less than a server item's — about one character matched at a word start (in
/// [`match_score`]'s doubled units).
const FILE_WORD_PENALTY: i32 = 12;

/// Whether two characters are the same, case aside.
fn same_letter(a: char, b: char) -> bool {
    a == b || a.to_lowercase().eq(b.to_lowercase())
}

/// How well `query` matches `candidate` — `None` when it does not: every character of the query in order, case
/// aside. Higher is better: a match at the start, at word starts (after a non-alphanumeric character, a capital
/// after a small letter) and in one run scores more; the exact case adds a little. (The TS's scores, doubled, so
/// they stay whole numbers.)
#[must_use]
pub fn match_score(query: &str, candidate: &str) -> Option<i32> {
    let chars: Vec<char> = candidate.chars().collect();
    let mut score = 0i32;
    let mut at = 0usize;
    let mut previous: Option<usize> = None;
    for q in query.chars() {
        let found = at
            + chars[at.min(chars.len())..]
                .iter()
                .position(|&c| same_letter(c, q))?;
        let c = chars[found];
        let before = found.checked_sub(1).map(|i| chars[i]);
        let boundary = match before {
            None => true,
            Some(b) => !b.is_ascii_alphanumeric() || (c.is_uppercase() && !b.is_uppercase()),
        };
        if found == 0 {
            score += 16;
        } else if boundary {
            score += 10;
        }
        if previous.is_some_and(|p| p + 1 == found) {
            score += 6;
        }
        if c == q {
            score += 2;
        }
        score -= i32::try_from((found - at).min(5)).unwrap_or(5);
        previous = Some(found);
        at = found + 1;
    }
    Some(score)
}

/// The items that match `query`, best first; ties keep the server's `sort_text` order. With nothing typed yet (after
/// `.`), the server's order is the order.
#[must_use]
pub fn filter_items<'a>(items: &'a [CompletionItem], query: &str) -> Vec<&'a CompletionItem> {
    let mut scored: Vec<(&CompletionItem, i32)> = items
        .iter()
        .filter_map(|item| {
            let score = match_score(query, &item.filter_text)?;
            Some((
                item,
                if item.from_file {
                    score - FILE_WORD_PENALTY
                } else {
                    score
                },
            ))
        })
        .collect();
    if query.is_empty() {
        scored.sort_by(|a, b| a.0.sort_text.cmp(&b.0.sort_text));
    } else {
        scored.sort_by(|a, b| match b.1.cmp(&a.1) {
            Ordering::Equal => a.0.sort_text.cmp(&b.0.sort_text),
            other => other,
        });
    }
    scored.into_iter().map(|(item, _)| item).collect()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;
    use crate::lsp::encoding::PositionEncoding;
    use crate::position::Pos;
    use crate::rope::Rope;

    fn coords(rope: &Rope) -> Coords<'_> {
        Coords {
            rope,
            encoding: PositionEncoding::Utf16,
        }
    }

    fn r(l1: u32, c1: u32, l2: u32, c2: u32) -> Value {
        json!({ "start": { "line": l1, "character": c1 }, "end": { "line": l2, "character": c2 } })
    }

    fn range(l1: usize, c1: usize, l2: usize, c2: usize) -> Range {
        Range::new(Pos::new(l1, c1), Pos::new(l2, c2))
    }

    fn text_rope() -> Rope {
        Rope::new("abcdefghijklmnop\nabcdefghijklmnop\nabcdefghijklmnop\nabcdefghijklmnop")
    }

    #[test]
    fn reads_a_list_with_defaults_a_bare_array_and_nothing() {
        let rope = text_rope();
        let list = parse_completion(
            &json!({
                "isIncomplete": true,
                "itemDefaults": { "editRange": r(0, 2, 0, 4), "insertTextFormat": 2 },
                "items": [
                    {
                        "label": "push",
                        "kind": 2,
                        "labelDetails": { "detail": "(value)" },
                        "insertText": "push(${1:value})",
                    },
                    { "label": "len", "detail": "fn len(&self) -> usize", "insertTextFormat": 1 },
                    { "nope": true },
                ],
            }),
            coords(&rope),
        );
        assert!(list.incomplete);
        assert_eq!(list.items.len(), 2);
        let push = &list.items[0];
        assert_eq!(
            (
                push.detail.as_str(),
                push.kind,
                push.snippet,
                push.insert_text.as_str()
            ),
            (
                "(value)",
                Some(CompletionKind::Method),
                true,
                "push(${1:value})"
            )
        );
        assert_eq!(push.range, Some(range(0, 2, 0, 4)));
        assert_eq!(
            (list.items[1].detail.as_str(), list.items[1].snippet),
            ("fn len(&self) -> usize", false)
        );
        let bare = parse_completion(&json!([{ "label": "a" }]), coords(&rope));
        assert_eq!(
            bare.items
                .iter()
                .map(|i| i.label.as_str())
                .collect::<Vec<_>>(),
            ["a"]
        );
        assert_eq!(
            parse_completion(&Value::Null, coords(&rope)),
            CompletionAnswer::default()
        );
    }

    #[test]
    fn takes_a_text_edit_the_insert_range_of_an_insert_replace_edit_and_extra_edits() {
        let rope = text_rope();
        let parsed = parse_item(
            &json!({
                "label": "HashMap",
                "textEdit": { "insert": r(3, 4, 3, 7), "replace": r(3, 4, 3, 12), "newText": "HashMap" },
                "additionalTextEdits": [
                    { "range": r(0, 0, 0, 0), "newText": "use std::collections::HashMap;\n" },
                    { "bad": 1 },
                ],
                "documentation": { "kind": "markdown", "value": "A **map**." },
            }),
            None,
            coords(&rope),
        )
        .expect("an item");
        assert_eq!(parsed.range, Some(range(3, 4, 3, 7)));
        assert_eq!(
            parsed.additional_edits,
            [Change {
                range: range(0, 0, 0, 0),
                text: "use std::collections::HashMap;\n".to_owned(),
            }]
        );
        assert_eq!(parsed.documentation.as_deref(), Some("A **map**."));
        let plain = parse_item(
            &json!({ "label": "x", "documentation": { "kind": "plaintext", "value": "a*b" } }),
            None,
            coords(&rope),
        );
        assert_eq!(
            plain.and_then(|i| i.documentation).as_deref(),
            Some("a\\*b")
        );
    }

    #[test]
    fn converts_an_items_range_from_utf16_into_bytes() {
        let rope = Rope::new("let ü = sel");
        let parsed = parse_item(
            &json!({ "label": "self", "textEdit": { "range": r(0, 8, 0, 11), "newText": "self" } }),
            None,
            coords(&rope),
        );
        // "ü" is one UTF-16 unit and two bytes: columns 8..11 are bytes 9..12.
        assert_eq!(parsed.and_then(|i| i.range), Some(range(0, 9, 0, 12)));
    }

    #[test]
    fn numbers_kinds_as_the_protocol_does() {
        assert_eq!(
            CompletionKind::from_number(3),
            Some(CompletionKind::Function)
        );
        assert_eq!(
            CompletionKind::from_number(25),
            Some(CompletionKind::TypeParameter)
        );
        assert_eq!(CompletionKind::from_number(0), None);
        assert_eq!(CompletionKind::from_number(99), None);
    }

    fn item(label: &str, sort: &str) -> CompletionItem {
        CompletionItem {
            sort_text: sort.to_owned(),
            from_file: false,
            ..CompletionItem::file_word(label)
        }
    }

    #[test]
    fn needs_every_character_in_order_and_prefers_starts_word_starts_and_runs() {
        assert!(match_score("psh", "push").is_some());
        assert!(match_score("hsp", "push").is_none());
        assert!(match_score("hm", "HashMap") > match_score("hm", "thumb"));
        assert!(match_score("to_s", "to_string") > match_score("to_s", "top_ups"));
        assert_eq!(match_score("", "anything"), Some(0));
    }

    #[test]
    fn ranks_by_score_then_the_servers_sort_text_nothing_typed_keeps_the_servers_order() {
        let items = [
            item("into_iter", "b"),
            item("iter", "c"),
            item("is_empty", "a"),
        ];
        let labels =
            |found: Vec<&CompletionItem>| found.iter().map(|i| i.label.clone()).collect::<Vec<_>>();
        assert_eq!(labels(filter_items(&items, "iter")), ["iter", "into_iter"]);
        assert_eq!(
            labels(filter_items(&items, "")),
            ["is_empty", "into_iter", "iter"]
        );
    }

    #[test]
    fn ranks_a_word_of_the_file_below_the_servers_item_of_the_same_match() {
        let items = [CompletionItem::file_word("count"), item("count", "z")];
        let found = filter_items(&items, "count");
        assert!(!found[0].from_file);
    }

    #[test]
    fn keeps_what_a_resolve_adds_and_the_edit_decided_with_the_list() {
        let rope = text_rope();
        let listed = parse_item(
            &json!({ "label": "x", "textEdit": { "range": r(0, 0, 0, 1), "newText": "x" } }),
            None,
            coords(&rope),
        )
        .expect("an item");
        let resolved = parse_item(
            &json!({
                "label": "x",
                "detail": "fn x()",
                "documentation": "Does x.",
                "additionalTextEdits": [{ "range": r(1, 0, 1, 0), "newText": "use x;\n" }],
            }),
            None,
            coords(&rope),
        )
        .expect("an item");
        let merged = listed.resolved_with(resolved);
        assert_eq!(merged.range, Some(range(0, 0, 0, 1)));
        assert_eq!(
            (merged.detail.as_str(), merged.documentation.as_deref()),
            ("fn x()", Some("Does x."))
        );
        assert_eq!(merged.additional_edits.len(), 1);
    }

    /// Whether `query`'s characters occur in `candidate` in order, case aside.
    fn in_order(query: &str, candidate: &str) -> bool {
        let mut rest = candidate.chars();
        query.chars().all(|q| rest.any(|c| same_letter(c, q)))
    }

    proptest! {
        /// P7: the filter keeps exactly the items whose letters occur in the order typed.
        #[test]
        fn the_filter_keeps_exactly_the_items_that_contain_the_query_in_order(
            query in "[a-cA-C_]{0,4}",
            labels in prop::collection::vec("[a-cA-C_ü]{0,8}", 0..12),
        ) {
            let items: Vec<CompletionItem> = labels.iter().map(|l| item(l, l)).collect();
            let kept = filter_items(&items, &query);
            let expected = labels.iter().filter(|l| in_order(&query, l)).count();
            prop_assert_eq!(kept.len(), expected);
            prop_assert!(kept.iter().all(|i| in_order(&query, &i.filter_text)));
        }
    }
}
