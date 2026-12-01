//! Vi's text objects from the syntax tree (Axiomata-OS `editor/syntax/objects.ts`, ED3, V9, D4; `rust-core.md` Y1):
//! `if`/`af` a function, `ic`/`ac` a class (struct, impl, trait, interface, enum …), `ia`/`aa` an argument or
//! parameter. Pure functions that give a stretch of text; the Vi keys bind them later.
//!
//! Which node is which is a small table of tree-sitter node types across the built-in grammars — the grammars agree
//! on most names (`function_declaration`, `class_declaration`, `arguments` …), so one table per object reads better
//! than a query file per language. A language whose node types are not in the table simply has no such object.
//!
//! * **around** is the whole node — as whole lines when it starts at its line's first non-blank and ends its last
//!   line, like Vim's `ap`;
//! * **inner** is its body: between the braces (whole lines when they sit on their own lines), or the body block
//!   itself (Python, Lua);
//! * **an argument's around** takes one separating comma with it — the one after it, or the one before it for the
//!   last argument.

use tree_sitter::Node;

use super::pos_of;
use crate::position::Pos;
use crate::rope::Rope;

/// Function-like nodes: `if`/`af`, and the folds of ED5.5 (T7).
pub const FUNCTIONS: [&str; 11] = [
    // Rust
    "function_item",
    "closure_expression",
    // JavaScript, TypeScript, Swift, Lua
    "function_declaration",
    "function_expression",
    "generator_function_declaration",
    "arrow_function",
    "method_definition",
    "function_signature",
    "lambda_literal",
    // Python, Bash, Lua
    "function_definition",
    "lambda",
];

/// Class-like nodes: `ic`/`ac`, and the folds of ED5.5 (T7).
pub const CLASSES: [&str; 13] = [
    "class_declaration",
    "abstract_class_declaration",
    "class_definition",
    "class",
    "interface_declaration",
    "enum_declaration",
    "protocol_declaration",
    "struct_item",
    "enum_item",
    "union_item",
    "impl_item",
    "trait_item",
    "mod_item",
];

/// Nodes whose named children are arguments or parameters. Swift has no such list: its `parameter` nodes hang
/// straight off the function ([`is_argument`]).
const ARGUMENT_LISTS: [&str; 10] = [
    "arguments",
    "argument_list",
    "formal_parameters",
    "parameters",
    "parameter_list",
    "closure_parameters",
    "lambda_parameters",
    "type_arguments",
    "type_parameters",
    "value_arguments",
];

/// The objects the tree knows: the letter after `i`/`a` (V9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyntaxObjectName {
    /// `f`: a function.
    Function,
    /// `c`: a class, struct, impl, trait, interface, enum, module.
    Class,
    /// `a`: an argument or parameter.
    Argument,
}

impl SyntaxObjectName {
    /// The object a letter after `i`/`a` names (`f`, `c`, `a`); `None` for the classic objects.
    #[must_use]
    pub const fn from_letter(letter: char) -> Option<Self> {
        match letter {
            'f' => Some(Self::Function),
            'c' => Some(Self::Class),
            'a' => Some(Self::Argument),
            _ => None,
        }
    }
}

/// A text object's stretch, the shape Vi's classic objects have too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyntaxObjectRange {
    /// Where it starts.
    pub start: Pos,
    /// Where it ends, exclusive.
    pub end: Pos,
    /// Whole lines: an operator takes the line breaks with it.
    pub linewise: bool,
}

/// An argument or parameter: a named child of an argument list, or Swift's bare `parameter`.
fn is_argument(n: Node<'_>) -> bool {
    let Some(parent) = n.parent() else {
        return false;
    };
    n.is_named()
        && (ARGUMENT_LISTS.contains(&parent.kind())
            || (n.kind() == "parameter" && FUNCTIONS.contains(&parent.kind())))
}

/// The `count`-th node (1 = innermost) around `at` that `matches`: the innermost node at `at`, then its ancestors.
fn enclosing<'t>(
    root: Node<'t>,
    at: Pos,
    count: usize,
    matches: impl Fn(Node<'t>) -> bool,
) -> Option<Node<'t>> {
    let point = tree_sitter::Point::new(at.line, at.col);
    let mut node = root.descendant_for_point_range(point, point);
    let mut seen = 0;
    while let Some(n) = node {
        if matches(n) {
            seen += 1;
            if seen == count {
                return Some(n);
            }
        }
        node = n.parent();
    }
    None
}

fn line_of(rope: &Rope, line: usize) -> &str {
    rope.line(line).unwrap_or_default()
}

/// The byte column of the first non-blank character of `text`, or its length.
fn first_non_blank(text: &str) -> usize {
    text.char_indices()
        .find(|(_, c)| !c.is_whitespace())
        .map_or(text.len(), |(i, _)| i)
}

/// Whether nothing but blanks follows `col` on `text`.
fn blank_after(text: &str, col: usize) -> bool {
    text.get(col..).is_none_or(|rest| rest.trim().is_empty())
}

/// `start`–`end` as whole lines if nothing else shares their first and last line, else as characters.
fn as_lines_if_whole(rope: &Rope, start: Pos, end: Pos) -> SyntaxObjectRange {
    let starts_line = start.col <= first_non_blank(line_of(rope, start.line));
    let ends_line = blank_after(line_of(rope, end.line), end.col);
    if !starts_line || !ends_line {
        return SyntaxObjectRange {
            start,
            end,
            linewise: false,
        };
    }
    SyntaxObjectRange {
        start: Pos::new(start.line, 0),
        end: Pos::new(end.line, line_of(rope, end.line).len()),
        linewise: true,
    }
}

/// A body between braces: its inside, as whole lines when the braces sit alone at its ends.
fn inside_braces(rope: &Rope, open: Pos, close: Pos) -> SyntaxObjectRange {
    // `{` and `}` are one byte each: the inside starts after the one and ends before the other.
    let first = Pos::new(open.line, open.col + 1);
    let last = Pos::new(close.line, close.col - 1);
    let open_ends_line = blank_after(line_of(rope, open.line), first.col);
    let close_starts_line = last.col <= first_non_blank(line_of(rope, close.line));
    if open_ends_line && close_starts_line && close.line - open.line >= 2 {
        return SyntaxObjectRange {
            start: Pos::new(open.line + 1, 0),
            end: Pos::new(close.line - 1, line_of(rope, close.line - 1).len()),
            linewise: true,
        };
    }
    // `{}`: nothing inside, an empty stretch just after the brace.
    let end = if last.line == first.line && last.col < first.col {
        first
    } else {
        last
    };
    SyntaxObjectRange {
        start: first,
        end,
        linewise: false,
    }
}

/// A function's or class's body: inside `{ … }`, or a block (Python) or an expression (`x => x + 1`) as it is.
fn inner_of(rope: &Rope, node: Node<'_>) -> Option<SyntaxObjectRange> {
    // Swift's closure has no `body` field; its statements are a child of their own.
    let body = node.child_by_field_name("body").or_else(|| {
        let mut cursor = node.walk();
        node.named_children(&mut cursor)
            .find(|c| c.kind() == "statements")
    })?;
    let (open, close) = (pos_of(body.start_position()), pos_of(body.end_position()));
    let byte_at = |p: Pos| line_of(rope, p.line).as_bytes().get(p.col).copied();
    // A body missing its closing brace (a text still being typed) is taken as it is, never cut inside a character.
    let braced = byte_at(open) == Some(b'{')
        && close.col > 0
        && byte_at(Pos::new(close.line, close.col - 1)) == Some(b'}');
    if braced && (close.line, close.col) > (open.line, open.col) {
        return Some(inside_braces(rope, open, close));
    }
    Some(as_lines_if_whole(rope, open, close))
}

fn argument_range(node: Node<'_>, around: bool) -> SyntaxObjectRange {
    let start = pos_of(node.start_position());
    let end = pos_of(node.end_position());
    let chars = |start, end| SyntaxObjectRange {
        start,
        end,
        linewise: false,
    };
    if !around {
        return chars(start, end);
    }
    // Around: the comma after it and the space up to the next argument; for the last one, the comma before.
    let is_comma = |n: Option<Node<'_>>| n.is_some_and(|n| n.kind() == ",");
    if let Some(next) = node.next_named_sibling()
        && is_comma(node.next_sibling())
    {
        return chars(start, pos_of(next.start_position()));
    }
    if let Some(prev) = node.prev_named_sibling()
        && is_comma(node.prev_sibling())
    {
        return chars(pos_of(prev.end_position()), end);
    }
    chars(start, end)
}

/// The text object `name` around `at` in the tree under `root`, parsed from `rope` (`inner` for `i…`, else `a…`),
/// the `count`-th one outwards (0 counts as 1); `None` if there is none.
#[must_use]
pub fn syntax_object(
    root: Node<'_>,
    rope: &Rope,
    at: Pos,
    name: SyntaxObjectName,
    inner: bool,
    count: usize,
) -> Option<SyntaxObjectRange> {
    let count = count.max(1);
    let kinds: &[&str] = match name {
        SyntaxObjectName::Argument => {
            let arg = enclosing(root, at, count, is_argument)?;
            return Some(argument_range(arg, !inner));
        }
        SyntaxObjectName::Function => &FUNCTIONS,
        SyntaxObjectName::Class => &CLASSES,
    };
    let node = enclosing(root, at, count, |n| kinds.contains(&n.kind()))?;
    if inner {
        return inner_of(rope, node);
    }
    Some(as_lines_if_whole(
        rope,
        pos_of(node.start_position()),
        pos_of(node.end_position()),
    ))
}
