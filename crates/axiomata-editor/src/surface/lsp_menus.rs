//! The language server's menus as states, without the server (Lohe L3d-3 d4; Axiomata-OS `completionMenu.ts`,
//! `signatureHint.ts`, `codeActionMenu.ts`): what typing asks for, what an answer opens, what a key moves. The pane
//! sends the requests and hands the answers in (`pane_lsp.rs`); the menus only decide.

use crate::lsp::{
    CodeActionItem, CompletionAnswer, CompletionItem, SignatureView, filter_actions, filter_items,
    order_actions,
};
use crate::position::{Pos, Selection};
use crate::snippet::{CompletionEdit, completion_edit};

/// At most this many completions are shown: the server may send thousands.
pub const MAX_SHOWN: usize = 200;

/// How many code actions are numbered: 1–9 take one at once.
pub const NUMBERED: usize = 9;

/// Whether `c` belongs to a word a completion filters by.
fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Where the word that ends at `col` of `line` begins.
#[must_use]
pub fn word_start(line: &str, col: usize) -> usize {
    let col = col.min(line.len());
    line[..col]
        .char_indices()
        .rev()
        .take_while(|(_, c)| word_char(*c))
        .last()
        .map_or(col, |(i, _)| i)
}

/// A completion request to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionAsk {
    /// Where the cursor stands.
    pub at: Pos,
    /// The trigger character just typed, when it is one.
    pub trigger: Option<String>,
    /// Whether the last list was incomplete and this asks for the rest.
    pub again: bool,
    /// Where the typed word starts: what the list filters by runs from here to the cursor.
    pub anchor: Pos,
}

/// The completion list as shown.
#[derive(Debug, Clone)]
struct Open {
    anchor: Pos,
    all: Vec<CompletionItem>,
    /// Indexes into `all`, best first.
    shown: Vec<usize>,
    selected: usize,
    incomplete: bool,
}

/// The completion menu: a list under the typed word that narrows as more is typed.
#[derive(Debug, Clone, Default)]
pub struct CompletionMenu {
    open: Option<Open>,
}

/// What the main cursor's line and selections are, as a menu reads them.
#[derive(Debug, Clone, Copy)]
pub struct Caret<'a> {
    /// The main selection.
    pub sel: Selection,
    /// Whether there are other cursors: no menu then.
    pub several: bool,
    /// The main cursor's line.
    pub line: &'a str,
}

impl CompletionMenu {
    /// Whether the list shows.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// The items shown, best first, and the one lit.
    #[must_use]
    pub fn view(&self) -> Option<(Pos, Vec<&CompletionItem>, usize)> {
        let o = self.open.as_ref()?;
        Some((
            o.anchor,
            o.shown.iter().map(|&i| &o.all[i]).collect(),
            o.selected,
        ))
    }

    /// The item lit.
    #[must_use]
    pub fn selected(&self) -> Option<&CompletionItem> {
        let o = self.open.as_ref()?;
        o.shown.get(o.selected).map(|&i| &o.all[i])
    }

    /// Puts the server's fuller version of the lit item in its place (documentation, an auto-import's edits).
    pub fn resolved(&mut self, item: CompletionItem) {
        if let Some(o) = &mut self.open
            && let Some(&i) = o.shown.get(o.selected)
            && o.all[i].label == item.label
        {
            o.all[i] = item;
        }
    }

    /// Text was typed (`text`, the cursor after it): the list follows, or a list is asked for — after a word
    /// character, or after one of the server's `triggers`.
    #[must_use]
    pub fn typed(
        &mut self,
        caret: Caret<'_>,
        text: &str,
        triggers: &[String],
    ) -> Option<CompletionAsk> {
        if self.open.is_some() {
            let ask = self.follow(caret);
            if self.open.is_some() || ask.is_some() {
                return ask;
            }
        }
        let last = text.chars().last()?;
        if caret.several {
            return None;
        }
        let at = caret.sel.head;
        let before = &caret.line[..at.col.min(caret.line.len())];
        if word_char(last) {
            return Some(CompletionAsk {
                at,
                trigger: None,
                again: false,
                anchor: Pos::new(at.line, word_start(caret.line, at.col)),
            });
        }
        let trigger = triggers
            .iter()
            .find(|t| !t.is_empty() && before.ends_with(t.as_str()))?;
        Some(CompletionAsk {
            at,
            trigger: Some(trigger.clone()),
            again: false,
            anchor: at,
        })
    }

    /// ⌃Space: a list for the word at the cursor, whatever was typed.
    #[must_use]
    pub fn invoke(&self, caret: Caret<'_>) -> Option<CompletionAsk> {
        if caret.several {
            return None;
        }
        let at = caret.sel.head;
        Some(CompletionAsk {
            at,
            trigger: None,
            again: false,
            anchor: Pos::new(at.line, word_start(caret.line, at.col)),
        })
    }

    /// The cursor moved or the text changed: the list narrows, closes when the cursor left the word, or asks again
    /// when it was incomplete.
    pub fn follow(&mut self, caret: Caret<'_>) -> Option<CompletionAsk> {
        let o = self.open.as_ref()?;
        let Some(query) = query_at(caret, o.anchor) else {
            self.close();
            return None;
        };
        if o.incomplete {
            return Some(CompletionAsk {
                at: caret.sel.head,
                trigger: None,
                again: true,
                anchor: o.anchor,
            });
        }
        let query = query.to_owned();
        self.show(&query);
        None
    }

    /// The server's answer to `ask`, with the cursor as it is now.
    pub fn answered(&mut self, ask: &CompletionAsk, answer: CompletionAnswer, caret: Caret<'_>) {
        let Some(query) = query_at(caret, ask.anchor) else {
            self.close();
            return;
        };
        if answer.items.is_empty() {
            self.close();
            return;
        }
        let query = query.to_owned();
        self.open = Some(Open {
            anchor: ask.anchor,
            all: answer.items,
            shown: Vec::new(),
            selected: 0,
            incomplete: answer.incomplete,
        });
        self.show(&query);
    }

    /// Lights the item `delta` further down (up when negative), going round.
    pub fn move_by(&mut self, delta: isize) {
        if let Some(o) = &mut self.open
            && !o.shown.is_empty()
        {
            let n = o.shown.len().cast_signed();
            o.selected = (o.selected.cast_signed() + delta)
                .rem_euclid(n)
                .cast_unsigned();
        }
    }

    /// Lights item `index` (a click).
    pub fn select(&mut self, index: usize) {
        if let Some(o) = &mut self.open
            && index < o.shown.len()
        {
            o.selected = index;
        }
    }

    /// Closes the list.
    pub fn close(&mut self) {
        self.open = None;
    }

    /// Takes the lit item: what to insert at the cursor; the list closes. Nothing when the cursor left the word.
    pub fn take(&mut self, caret: Caret<'_>) -> Option<CompletionEdit> {
        let o = self.open.take()?;
        let item = o.shown.get(o.selected).map(|&i| &o.all[i])?;
        let at = caret.sel.head;
        if caret.several || at.line != o.anchor.line || at.col < o.anchor.col {
            return None;
        }
        let indent: String = caret
            .line
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        Some(completion_edit(
            &item.insertion(),
            at,
            o.anchor.col,
            &indent,
        ))
    }

    fn show(&mut self, query: &str) {
        let Some(o) = &mut self.open else {
            return;
        };
        let shown: Vec<usize> = filter_items(&o.all, query)
            .into_iter()
            .take(MAX_SHOWN)
            .map(|item| {
                o.all
                    .iter()
                    .position(|candidate| std::ptr::eq(candidate, item))
                    .unwrap_or_default()
            })
            .collect();
        if shown.is_empty() {
            self.open = None;
            return;
        }
        let preselected = if query.is_empty() {
            shown.iter().position(|&i| o.all[i].preselect)
        } else {
            None
        };
        o.shown = shown;
        o.selected = preselected.unwrap_or(0);
    }
}

/// What was typed from `anchor` to the cursor, while it is one word on the cursor's line and nothing is selected.
fn query_at(caret: Caret<'_>, anchor: Pos) -> Option<&str> {
    let at = caret.sel.head;
    if caret.several || at.line != anchor.line || at.col < anchor.col || !caret.sel.is_cursor() {
        return None;
    }
    let typed = caret.line.get(anchor.col..at.col)?;
    typed.chars().all(word_char).then_some(typed)
}

/// A signature request to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureAsk {
    /// Where the cursor stands.
    pub at: Pos,
    /// The trigger character just typed, when it is one.
    pub trigger: Option<String>,
    /// Whether a signature shows already.
    pub retrigger: bool,
}

/// The call's signature over the cursor while it types the arguments.
#[derive(Debug, Clone, Default)]
pub struct SignatureHint {
    open: Option<(SignatureView, Pos)>,
}

impl SignatureHint {
    /// What shows, and where it was asked.
    #[must_use]
    pub fn view(&self) -> Option<(&SignatureView, Pos)> {
        self.open.as_ref().map(|(view, at)| (view, *at))
    }

    /// Whether it shows.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Text was typed: a trigger asks, a retrigger asks again, anything else asks again while it shows.
    #[must_use]
    pub fn typed(
        &self,
        caret: Caret<'_>,
        text: &str,
        triggers: &[String],
        retriggers: &[String],
    ) -> Option<SignatureAsk> {
        let last = text.chars().last()?.to_string();
        if caret.several {
            return None;
        }
        let at = caret.sel.head;
        if triggers.contains(&last) {
            return Some(SignatureAsk {
                at,
                trigger: Some(last),
                retrigger: self.is_open(),
            });
        }
        self.is_open().then(|| SignatureAsk {
            at,
            trigger: retriggers.contains(&last).then_some(last),
            retrigger: true,
        })
    }

    /// ⇧⌘Space.
    #[must_use]
    pub fn invoke(&self, caret: Caret<'_>) -> Option<SignatureAsk> {
        (!caret.several).then(|| SignatureAsk {
            at: caret.sel.head,
            trigger: None,
            retrigger: self.is_open(),
        })
    }

    /// The cursor moved: off the line it closes, else it asks again.
    pub fn follow(&mut self, caret: Caret<'_>) -> Option<SignatureAsk> {
        let (_, at) = self.open.as_ref()?;
        if caret.sel.head.line != at.line || caret.several {
            self.close();
            return None;
        }
        Some(SignatureAsk {
            at: caret.sel.head,
            trigger: None,
            retrigger: true,
        })
    }

    /// The server's answer to `ask`, the cursor as it is now.
    pub fn answered(&mut self, ask: &SignatureAsk, view: Option<SignatureView>, caret: Caret<'_>) {
        self.open = view
            .filter(|_| caret.sel.head.line == ask.at.line && !caret.several)
            .map(|v| (v, caret.sel.head));
    }

    /// Closes it.
    pub fn close(&mut self) {
        self.open = None;
    }
}

/// The code actions' menu: numbered, narrowed by typing, the preferred one lit.
#[derive(Debug, Clone, Default)]
pub struct ActionMenu {
    open: Option<ActionsOpen>,
}

#[derive(Debug, Clone)]
struct ActionsOpen {
    anchor: Pos,
    all: Vec<CodeActionItem>,
    shown: Vec<CodeActionItem>,
    selected: usize,
    query: String,
}

/// The action lit when a list opens: the preferred one, else the first that can run.
#[must_use]
pub fn initial_choice(items: &[CodeActionItem]) -> usize {
    items
        .iter()
        .position(|i| i.preferred && i.disabled.is_none())
        .or_else(|| items.iter().position(|i| i.disabled.is_none()))
        .unwrap_or(0)
}

impl ActionMenu {
    /// Whether it shows.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Where it hangs, what it shows, the lit one and what was typed.
    #[must_use]
    pub fn view(&self) -> Option<(Pos, &[CodeActionItem], usize, &str)> {
        self.open
            .as_ref()
            .map(|o| (o.anchor, o.shown.as_slice(), o.selected, o.query.as_str()))
    }

    /// Opens on `items` at `anchor`, in the menu's order; nothing to show closes it. Whether it opened.
    pub fn show(&mut self, anchor: Pos, items: &[CodeActionItem]) -> bool {
        let all = order_actions(items);
        if all.is_empty() {
            self.open = None;
            return false;
        }
        let selected = initial_choice(&all);
        self.open = Some(ActionsOpen {
            anchor,
            shown: all.clone(),
            all,
            selected,
            query: String::new(),
        });
        true
    }

    /// Lights the action `delta` further down, going round.
    pub fn move_by(&mut self, delta: isize) {
        if let Some(o) = &mut self.open
            && !o.shown.is_empty()
        {
            let n = o.shown.len().cast_signed();
            o.selected = (o.selected.cast_signed() + delta)
                .rem_euclid(n)
                .cast_unsigned();
        }
    }

    /// Lights action `index` (the pointer).
    pub fn select(&mut self, index: usize) {
        if let Some(o) = &mut self.open
            && index < o.shown.len()
        {
            o.selected = index;
        }
    }

    /// A character typed narrows the list; `None` (⌫) takes the last one back.
    pub fn narrow(&mut self, typed: Option<char>) {
        let Some(o) = &mut self.open else {
            return;
        };
        let mut query = o.query.clone();
        match typed {
            Some(c) => query.push(c),
            None => {
                query.pop();
            }
        }
        if query == o.query {
            return;
        }
        o.shown = filter_actions(&o.all, &query);
        o.selected = if query.is_empty() {
            initial_choice(&o.shown)
        } else {
            o.shown
                .iter()
                .position(|i| i.disabled.is_none())
                .unwrap_or(0)
        };
        o.query = query;
    }

    /// Takes the lit action, or number `number` (1-based); one that cannot run is not taken. The menu closes when
    /// one is.
    pub fn take(&mut self, number: Option<usize>) -> Option<CodeActionItem> {
        let o = self.open.as_ref()?;
        let index = number.map_or(o.selected, |n| n.wrapping_sub(1));
        let item = o.shown.get(index).filter(|i| i.disabled.is_none())?.clone();
        self.open = None;
        Some(item)
    }

    /// Closes it.
    pub fn close(&mut self) {
        self.open = None;
    }
}

#[cfg(test)]
#[path = "lsp_menus_tests.rs"]
mod tests;
