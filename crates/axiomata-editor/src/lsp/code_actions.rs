//! Code actions as the editor shows them (Axiomata-OS `editor/lsp/codeActions.ts`; ED6.7, L18–L24): what a
//! `textDocument/codeAction` answer offers, in the order the menu lists it, narrowed by what is typed.
//!
//! An answer holds `CodeAction`s (a title, a kind, an `edit`, a `command`, or both) and bare `Command`s (only a
//! command to run). Either may be taken; a command runs only because the host saw the server offer it (L18), so it is
//! echoed back exactly as offered — arguments left out stay left out.

use serde_json::Value;

use super::completion::match_score;

/// A command to run on the server (`workspace/executeCommand`), as the server offered it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerCommand {
    /// What the menu shows.
    pub title: String,
    /// The command.
    pub command: String,
    /// Its arguments; `None` when the server gave none — the echo the host checks must match (L18).
    pub arguments: Option<Vec<Value>>,
}

/// One entry of the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeActionItem {
    /// What the menu shows, as the server wrote it.
    pub title: String,
    /// The protocol's kind (`quickfix`, `refactor.extract`, `source.organizeImports` …); empty for none.
    pub kind: String,
    /// The server's pick for the place (`isPreferred`): chosen when the menu opens.
    pub preferred: bool,
    /// Why it cannot be taken now (L24's greyed entry), as the server says — empty when it gives no reason; `None`
    /// when it can be taken.
    pub disabled: Option<String>,
    /// Whether it answers one of the diagnostics asked about (the "Fix…" button's list, L21).
    pub fixes: bool,
    /// The `WorkspaceEdit` it makes, raw; `None` when it has none (yet — `codeAction/resolve`).
    pub edit: Option<Value>,
    /// The command it runs.
    pub command: Option<ServerCommand>,
    /// The server's object, for `codeAction/resolve`; `None` for a bare `Command` (nothing to resolve).
    pub raw: Option<Value>,
}

/// The short tag beside an action (L19): what kind of change it is. The surface puts it into words.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ActionTag {
    /// A bare command.
    Command,
    /// A fix.
    Fix,
    /// An extraction.
    Extract,
    /// An inlining.
    Inline,
    /// A rewrite.
    Rewrite,
    /// Another refactoring.
    Refactor,
    /// Organizing imports.
    OrganizeImports,
    /// Fixing everything.
    FixAll,
    /// Another whole-file action.
    Source,
    /// A kind the protocol does not name: its first part, as the server wrote it.
    Other(String),
}

/// The tag for `kind`.
#[must_use]
pub fn action_tag(kind: &str) -> ActionTag {
    let tags = [
        ("quickfix", ActionTag::Fix),
        ("refactor.extract", ActionTag::Extract),
        ("refactor.inline", ActionTag::Inline),
        ("refactor.rewrite", ActionTag::Rewrite),
        ("refactor", ActionTag::Refactor),
        ("source.organizeImports", ActionTag::OrganizeImports),
        ("source.fixAll", ActionTag::FixAll),
        ("source", ActionTag::Source),
    ];
    if kind.is_empty() {
        return ActionTag::Command;
    }
    tags.into_iter()
        .find(|(prefix, _)| kind.starts_with(prefix))
        .map_or_else(
            || ActionTag::Other(kind.split('.').next().unwrap_or(kind).to_owned()),
            |(_, tag)| tag,
        )
}

/// The kinds the client names in its capabilities (L19: every kind is shown).
pub const CODE_ACTION_KINDS: [&str; 9] = [
    "",
    "quickfix",
    "refactor",
    "refactor.extract",
    "refactor.inline",
    "refactor.rewrite",
    "source",
    "source.organizeImports",
    "source.fixAll",
];

/// A server `Command`, or `None` when it is not one.
fn parse_command(raw: &Value) -> Option<ServerCommand> {
    let command = raw.get("command")?.as_str()?.to_owned();
    Some(ServerCommand {
        title: raw
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or(&command)
            .to_owned(),
        arguments: raw.get("arguments").and_then(Value::as_array).cloned(),
        command,
    })
}

/// One entry of a code-action answer, or `None` when it is malformed.
#[must_use]
pub fn parse_code_action(raw: &Value) -> Option<CodeActionItem> {
    let title = raw.get("title")?.as_str()?.to_owned();
    // A bare `Command` names its command as a string.
    if raw.get("command").is_some_and(Value::is_string) {
        return Some(CodeActionItem {
            title,
            kind: String::new(),
            preferred: false,
            disabled: None,
            fixes: false,
            edit: None,
            command: Some(parse_command(raw)?),
            raw: None,
        });
    }
    Some(CodeActionItem {
        title,
        kind: raw
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        preferred: raw.get("isPreferred") == Some(&Value::Bool(true)),
        disabled: raw.get("disabled").filter(|d| d.is_object()).map(|d| {
            d.get("reason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        }),
        fixes: raw
            .get("diagnostics")
            .and_then(Value::as_array)
            .is_some_and(|d| !d.is_empty()),
        edit: raw.get("edit").filter(|e| !e.is_null()).cloned(),
        command: raw.get("command").and_then(parse_command),
        raw: Some(raw.clone()),
    })
}

/// The most entries one code-action answer is read with.
pub const MAX_ACTIONS: usize = 1000;

/// A code-action answer's entries, malformed ones skipped. At most [`MAX_ACTIONS`].
#[must_use]
pub fn parse_code_actions(result: &Value) -> Vec<CodeActionItem> {
    result.as_array().map_or_else(Vec::new, |list| {
        list.iter()
            .take(MAX_ACTIONS)
            .filter_map(parse_code_action)
            .collect()
    })
}

/// The order of the kinds in the menu (L19): fixes first, then refactorings, then whole-file actions.
const KIND_ORDER: [&str; 3] = ["quickfix", "refactor", "source"];

/// Where `kind` goes in the menu: its family's place in [`KIND_ORDER`], unknown ones after.
fn kind_rank(kind: &str) -> usize {
    let family = kind.split('.').next().unwrap_or(kind);
    KIND_ORDER
        .iter()
        .position(|k| *k == family)
        .unwrap_or(KIND_ORDER.len())
}

/// The menu's order (L19): by kind — fixes, refactorings, whole-file actions, the rest — the preferred ones first
/// within a kind, what cannot be taken last; otherwise the server's order.
#[must_use]
pub fn order_actions(items: &[CodeActionItem]) -> Vec<CodeActionItem> {
    let mut ordered = items.to_vec();
    // A stable sort keeps the server's order among equals.
    ordered.sort_by_key(|item| {
        (
            item.disabled.is_some(),
            kind_rank(&item.kind),
            !item.preferred,
        )
    });
    ordered
}

/// The actions for the "Fix…" button (L21): the ones tied to the diagnostic, else every fix.
#[must_use]
pub fn fixes_only(items: &[CodeActionItem]) -> Vec<CodeActionItem> {
    let tied: Vec<CodeActionItem> = items.iter().filter(|i| i.fixes).cloned().collect();
    if tied.is_empty() {
        items
            .iter()
            .filter(|i| kind_rank(&i.kind) == 0)
            .cloned()
            .collect()
    } else {
        tied
    }
}

/// The actions whose title matches `query` loosely (L20), best first; an empty `query` keeps the order.
#[must_use]
pub fn filter_actions(items: &[CodeActionItem], query: &str) -> Vec<CodeActionItem> {
    if query.is_empty() {
        return items.to_vec();
    }
    let mut scored: Vec<(i32, usize, &CodeActionItem)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| Some((match_score(query, &item.title)?, i, item)))
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored
        .into_iter()
        .map(|(_, _, item)| item.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn action(title: &str, kind: &str) -> CodeActionItem {
        CodeActionItem {
            title: title.to_owned(),
            kind: kind.to_owned(),
            preferred: false,
            disabled: None,
            fixes: false,
            edit: None,
            command: None,
            raw: Some(json!({ "title": title })),
        }
    }

    #[test]
    fn reads_code_actions_and_bare_commands_skipping_malformed_entries() {
        let edit = json!({ "changes": {} });
        let items = parse_code_actions(&json!([
            { "title": "Add import", "kind": "quickfix", "isPreferred": true, "diagnostics": [{}], "edit": edit },
            { "title": "Organize", "command": "organize", "arguments": [1, "x"] },
            { "title": "Extract", "kind": "refactor.extract", "command": { "title": "Extract", "command": "extract" } },
            { "title": "Inline", "kind": "refactor.inline", "disabled": { "reason": "no selection" } },
            { "kind": "quickfix" },
            "nonsense",
        ]));
        let titles: Vec<&str> = items.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(titles, ["Add import", "Organize", "Extract", "Inline"]);
        let fix = &items[0];
        assert_eq!(
            (
                fix.kind.as_str(),
                fix.preferred,
                fix.fixes,
                fix.edit.as_ref(),
                fix.command.is_none()
            ),
            ("quickfix", true, true, Some(&edit), true)
        );
        let bare = &items[1];
        assert_eq!((bare.kind.as_str(), bare.raw.is_none()), ("", true));
        assert_eq!(
            bare.command,
            Some(ServerCommand {
                title: "Organize".to_owned(),
                command: "organize".to_owned(),
                arguments: Some(vec![json!(1), json!("x")]),
            })
        );
        // No `arguments` from the server: none echoed back (the host compares exactly, L18).
        assert_eq!(
            items[2].command,
            Some(ServerCommand {
                title: "Extract".to_owned(),
                command: "extract".to_owned(),
                arguments: None,
            })
        );
        assert_eq!(items[3].disabled.as_deref(), Some("no selection"));
        assert_eq!(parse_code_actions(&Value::Null), []);
    }

    #[test]
    fn puts_fixes_first_the_preferred_one_first_among_them_and_what_cannot_be_taken_last() {
        let items = [
            action("source", "source.organizeImports"),
            CodeActionItem {
                disabled: Some("no".to_owned()),
                ..action("off", "quickfix")
            },
            action("refactor", "refactor.rewrite"),
            action("fix", "quickfix"),
            CodeActionItem {
                preferred: true,
                ..action("best", "quickfix")
            },
            action("cmd", ""),
        ];
        let titles: Vec<String> = order_actions(&items).into_iter().map(|i| i.title).collect();
        assert_eq!(titles, ["best", "fix", "refactor", "source", "cmd", "off"]);
    }

    #[test]
    fn keeps_the_actions_tied_to_the_problem_else_every_fix() {
        let tied = CodeActionItem {
            fixes: true,
            ..action("tied", "quickfix")
        };
        let loose = action("loose", "quickfix");
        let refactor = action("refactor", "refactor");
        assert_eq!(
            fixes_only(&[tied.clone(), loose.clone(), refactor.clone()]),
            [tied]
        );
        assert_eq!(fixes_only(&[loose.clone(), refactor]), [loose]);
    }

    #[test]
    fn narrows_by_title_loosely_best_first_and_keeps_the_order_for_no_query() {
        let items = [
            action("Extract into function", ""),
            action("Add missing import", ""),
            action("Inline variable", ""),
        ];
        let titles =
            |found: Vec<CodeActionItem>| found.into_iter().map(|i| i.title).collect::<Vec<_>>();
        assert_eq!(
            titles(filter_actions(&items, "")),
            [
                "Extract into function",
                "Add missing import",
                "Inline variable"
            ]
        );
        assert_eq!(
            titles(filter_actions(&items, "imp")),
            ["Add missing import"]
        );
        assert_eq!(
            titles(filter_actions(&items, "if")),
            ["Extract into function"]
        );
        assert_eq!(filter_actions(&items, "zzz"), []);
    }

    #[test]
    fn tags_each_kind() {
        assert_eq!(action_tag("quickfix"), ActionTag::Fix);
        assert_eq!(action_tag("refactor.extract.function"), ActionTag::Extract);
        assert_eq!(
            action_tag("source.organizeImports"),
            ActionTag::OrganizeImports
        );
        assert_eq!(action_tag("source.fixAll.ruff"), ActionTag::FixAll);
        assert_eq!(action_tag(""), ActionTag::Command);
        assert_eq!(
            action_tag("notebook.format"),
            ActionTag::Other("notebook".to_owned())
        );
    }
}
