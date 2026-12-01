//! The outline of a document (Axiomata-OS `editor/syntax/outline.ts`, #49; `rust-core.md` Y1): its named symbols as a
//! tree — functions, types, modules, and in Markdown the headings — for the outline view and the breadcrumbs.
//!
//! Like the text objects and the folds, it reads the syntax tree with a small table of node types across the built-in
//! grammars rather than a query file per language; a language whose node types are not in the table has no outline.
//! Names are sliced from the rope.
//!
//! * **What becomes a symbol**: declarations with a name. A `const f = () => …` or `const f = function …` counts as a
//!   function; other `const`s do not.
//! * **What does not**: anything inside a function body — closures and local helpers are not part of a file's shape.
//! * **Kinds** only pick the icon and the sort of label: a function inside a class, impl, trait or interface is a
//!   method.

use std::sync::LazyLock;

use regex::Regex;
use tree_sitter::{Node, Tree};

use super::walk;
use crate::rope::Rope;

/// Symbols kept at most; a generated file of hundreds of thousands of items is not an outline.
pub const MAX_SYMBOLS: usize = 5000;

/// What a symbol is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(missing_docs, reason = "each is what its name says")]
pub enum SymbolKind {
    Function,
    Method,
    Class,
    Struct,
    Enum,
    Interface,
    Trait,
    Impl,
    Module,
    Constant,
    Type,
    Macro,
    Heading,
}

impl SymbolKind {
    /// Kinds that hold members: a function inside one is a method.
    fn holds_members(self) -> bool {
        matches!(
            self,
            Self::Class | Self::Struct | Self::Impl | Self::Trait | Self::Interface | Self::Enum
        )
    }

    /// Kinds whose insides are not part of the outline.
    fn is_opaque(self) -> bool {
        matches!(
            self,
            Self::Function | Self::Method | Self::Constant | Self::Type | Self::Macro
        )
    }
}

/// One symbol and the ones declared inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineSymbol {
    /// Its name as written.
    pub name: String,
    /// What it is.
    pub kind: SymbolKind,
    /// The line the declaration starts on.
    pub line: usize,
    /// The last line it covers.
    pub end_line: usize,
    /// The line its name is on: where a jump puts the cursor.
    pub name_line: usize,
    /// The byte column its name starts at.
    pub name_col: usize,
    /// Markdown only: the heading level (1–6).
    pub level: Option<u8>,
    /// What is declared inside it, in source order.
    pub children: Vec<OutlineSymbol>,
}

/// Node type → kind, across the grammars (they agree on most names).
const SYMBOLS: [(&str, SymbolKind); 25] = [
    // Rust
    ("function_item", SymbolKind::Function),
    ("function_signature_item", SymbolKind::Function),
    ("struct_item", SymbolKind::Struct),
    ("enum_item", SymbolKind::Enum),
    ("union_item", SymbolKind::Struct),
    ("trait_item", SymbolKind::Trait),
    ("impl_item", SymbolKind::Impl),
    ("mod_item", SymbolKind::Module),
    ("const_item", SymbolKind::Constant),
    ("static_item", SymbolKind::Constant),
    ("type_item", SymbolKind::Type),
    ("macro_definition", SymbolKind::Macro),
    // JavaScript, TypeScript
    ("function_declaration", SymbolKind::Function),
    ("generator_function_declaration", SymbolKind::Function),
    ("method_definition", SymbolKind::Method),
    ("method_signature", SymbolKind::Method),
    ("class_declaration", SymbolKind::Class),
    ("abstract_class_declaration", SymbolKind::Class),
    ("interface_declaration", SymbolKind::Interface),
    ("enum_declaration", SymbolKind::Enum),
    ("type_alias_declaration", SymbolKind::Type),
    ("internal_module", SymbolKind::Module),
    // Python, Bash, Lua
    ("function_definition", SymbolKind::Function),
    ("class_definition", SymbolKind::Class),
    // Swift
    ("protocol_declaration", SymbolKind::Interface),
];

fn kind_of(node_type: &str) -> Option<SymbolKind> {
    SYMBOLS
        .iter()
        .find(|(name, _)| *name == node_type)
        .map(|(_, kind)| *kind)
}

/// A name node's text: its first line, trimmed.
fn text_of(rope: &Rope, node: Node<'_>) -> String {
    let row = node.start_position().row;
    let line = rope.line(row).unwrap_or_default();
    let end = if node.end_position().row == row {
        node.end_position().column
    } else {
        line.len()
    };
    line.get(node.start_position().column..end.min(line.len()))
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// A Rust `impl` has no `name`: `impl Type` or `impl Trait for Type`.
fn impl_name<'t>(rope: &Rope, node: Node<'t>) -> Option<(String, Node<'t>)> {
    let ty = node.child_by_field_name("type")?;
    Some(match node.child_by_field_name("trait") {
        Some(t) => (format!("{} for {}", text_of(rope, t), text_of(rope, ty)), t),
        None => (text_of(rope, ty), ty),
    })
}

/// `const f = () => …`, `const f = function …`: the declarator's name if its value is a function.
fn declared_function<'t>(rope: &Rope, node: Node<'t>) -> Option<(String, Node<'t>)> {
    if node.kind() != "variable_declarator" {
        return None;
    }
    let value = node.child_by_field_name("value")?;
    let name = node.child_by_field_name("name")?;
    matches!(
        value.kind(),
        "arrow_function" | "function_expression" | "function"
    )
    .then(|| (text_of(rope, name), name))
}

/// The symbol `node` declares, if any, given the kind of the symbol it sits in.
fn symbol_of(rope: &Rope, node: Node<'_>, parent: Option<SymbolKind>) -> Option<OutlineSymbol> {
    let (mut kind, (name, at)) = match kind_of(node.kind()) {
        Some(kind) if node.kind() == "impl_item" => (kind, impl_name(rope, node)?),
        Some(kind) => {
            let name = node.child_by_field_name("name")?;
            (kind, (text_of(rope, name), name))
        }
        None => (SymbolKind::Function, declared_function(rope, node)?),
    };
    if name.is_empty() {
        return None;
    }
    let in_container = parent.is_some_and(SymbolKind::holds_members);
    if matches!(kind, SymbolKind::Function | SymbolKind::Method) {
        kind = if in_container {
            SymbolKind::Method
        } else {
            SymbolKind::Function
        };
    }
    let start = node.start_position().row;
    let end = node.end_position();
    let last = if end.column == 0 {
        end.row.saturating_sub(1)
    } else {
        end.row
    };
    Some(OutlineSymbol {
        name,
        kind,
        line: start,
        end_line: last.max(start),
        name_line: at.start_position().row,
        name_col: at.start_position().column,
        level: None,
        children: Vec::new(),
    })
}

/// Symbols found in source order, each with the index of the one it sits in; turned into a tree at the end.
struct Flat {
    symbols: Vec<(OutlineSymbol, Option<usize>)>,
}

impl Flat {
    fn into_tree(self) -> Vec<OutlineSymbol> {
        let mut slots: Vec<Option<OutlineSymbol>> = Vec::with_capacity(self.symbols.len());
        let mut parents = Vec::with_capacity(self.symbols.len());
        for (symbol, parent) in self.symbols {
            slots.push(Some(symbol));
            parents.push(parent);
        }
        // From the last to the first: every child is complete before it moves into its parent, and comes before its
        // later siblings once the lists are turned round.
        let mut top = Vec::new();
        for i in (0..slots.len()).rev() {
            let Some(mut symbol) = slots[i].take() else {
                continue;
            };
            symbol.children.reverse();
            match parents[i].and_then(|p| slots[p].as_mut()) {
                Some(parent) => parent.children.push(symbol),
                None => top.push(symbol),
            }
        }
        top.reverse();
        top
    }
}

/// The outline of a syntax tree parsed from `rope`: nested symbols in source order, at most [`MAX_SYMBOLS`].
#[must_use]
pub fn outline_from_tree(tree: &Tree, rope: &Rope) -> Vec<OutlineSymbol> {
    let mut flat = Flat {
        symbols: Vec::new(),
    };
    // The symbols the walk is inside of: their depth in the tree and their index.
    let mut open: Vec<(usize, usize)> = Vec::new();
    walk(tree, |node, depth| {
        if flat.symbols.len() >= MAX_SYMBOLS {
            return false;
        }
        while open.last().is_some_and(|(d, _)| *d >= depth) {
            open.pop();
        }
        let parent = open.last().map(|(_, i)| *i);
        let Some(symbol) = symbol_of(rope, node, parent.map(|i| flat.symbols[i].0.kind)) else {
            return true;
        };
        let opaque = symbol.kind.is_opaque();
        flat.symbols.push((symbol, parent));
        open.push((depth, flat.symbols.len() - 1));
        !opaque
    });
    flat.into_tree()
}

/// An ATX heading and its name. A closing run of `#` goes only after a blank, so `# C#` is named `C#`.
static ATX_HEADING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(#{1,6})\s+(.*?)(?:\s+#+)?\s*$").expect("a fixed pattern compiles")
});
static FENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s{0,3}(```|~~~)").expect("a fixed pattern compiles"));

/// The outline of a Markdown text: its headings outside code fences, nested by level, at most [`MAX_SYMBOLS`].
#[must_use]
pub fn outline_from_markdown(rope: &Rope) -> Vec<OutlineSymbol> {
    let mut flat = Flat {
        symbols: Vec::new(),
    };
    // Open headings: index and level.
    let mut open: Vec<(usize, u8)> = Vec::new();
    let mut fence: Option<&str> = None;
    let mut last_text: Option<usize> = None;
    let close = |symbol: &mut OutlineSymbol, last_text: Option<usize>| {
        symbol.end_line = symbol.line.max(last_text.unwrap_or(0));
    };
    for (line, text) in rope.lines(0, rope.line_count() - 1).into_iter().enumerate() {
        let marker = FENCE
            .captures(text)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str());
        if let Some(marker) = marker {
            fence = match fence {
                None => Some(marker),
                Some(open) if open == marker => None,
                still => still,
            };
        }
        let heading = (fence.is_none() && marker.is_none())
            .then(|| ATX_HEADING.captures(text))
            .flatten();
        if let Some(caps) = heading
            && let (Some(hashes), Some(name)) = (caps.get(1), caps.get(2))
            && !name.as_str().is_empty()
            && flat.symbols.len() < MAX_SYMBOLS
        {
            let level = u8::try_from(hashes.as_str().len()).unwrap_or(6);
            while let Some(&(i, l)) = open.last()
                && l >= level
            {
                close(&mut flat.symbols[i].0, last_text);
                open.pop();
            }
            let parent = open.last().map(|(i, _)| *i);
            flat.symbols.push((
                OutlineSymbol {
                    name: name.as_str().to_owned(),
                    kind: SymbolKind::Heading,
                    line,
                    end_line: line,
                    name_line: line,
                    name_col: name.start(),
                    level: Some(level),
                    children: Vec::new(),
                },
                parent,
            ));
            open.push((flat.symbols.len() - 1, level));
        }
        if !text.trim().is_empty() {
            last_text = Some(line);
        }
    }
    for (i, _) in open {
        close(&mut flat.symbols[i].0, last_text);
    }
    flat.into_tree()
}

/// The symbols holding `line`, outermost first: the cursor's place in the outline and the breadcrumbs.
#[must_use]
pub fn path_at(outline: &[OutlineSymbol], line: usize) -> Vec<&OutlineSymbol> {
    let mut path = Vec::new();
    let mut level = outline;
    // The last symbol that starts at or above `line` and still covers it.
    while let Some(next) = level
        .iter()
        .rev()
        .find(|s| s.line <= line && line <= s.end_line)
    {
        path.push(next);
        level = &next.children;
    }
    path
}

/// The symbols whose name holds `query` (in any case), each with its ancestors; all of them for an empty query.
#[must_use]
pub fn filter_outline(outline: &[OutlineSymbol], query: &str) -> Vec<OutlineSymbol> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return outline.to_vec();
    }
    outline.iter().filter_map(|s| kept(s, &q)).collect()
}

/// `s` with only the children that match `q` (lower case) or hold a match; `None` when neither it nor any of them
/// does.
fn kept(s: &OutlineSymbol, q: &str) -> Option<OutlineSymbol> {
    let children: Vec<OutlineSymbol> = s.children.iter().filter_map(|c| kept(c, q)).collect();
    (s.name.to_lowercase().contains(q) || !children.is_empty()).then(|| OutlineSymbol {
        children,
        ..s.clone()
    })
}
