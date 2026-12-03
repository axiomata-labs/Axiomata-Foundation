//! Syntax (Axiomata-OS `editor/syntax/`, `docs/plans/rust-core.md` E4 step 6, Y1–Y10): a tree-sitter tree that
//! follows a document's every change ([`Highlighter`]), the coloured spans of the lines on screen with embedded
//! languages and bracket colours ([`paint`], [`tokens`]), and what else reads the tree — the outline ([`outline`]),
//! the ranges a tree folds ([`tree_fold_ranges`]) and the text objects function, class and argument ([`objects`]).
//!
//! Every grammar is built into the program ([`crate::grammar_languages`] lists them); nothing is loaded at run time.
//! Columns are bytes, as everywhere in the editor, so tree-sitter's own positions need no conversion.

mod folds;
mod grammars;
mod highlighter;
pub mod objects;
pub mod outline;
pub mod paint;
pub mod tokens;

#[cfg(test)]
mod tests;

use tree_sitter::{Node, Point, Tree};

use crate::position::{Pos, Range};
use crate::rope::Rope;

pub use folds::tree_fold_ranges;
pub use highlighter::{Highlighter, LineSpans, SpanOptions, edit_tree};
pub use objects::{SyntaxObjectName, SyntaxObjectRange, syntax_object};
pub use outline::{
    OutlineSymbol, SymbolKind, filter_outline, outline_from_markdown, outline_from_tree, path_at,
};
pub use paint::{
    BracketDepth, Capture, OverlayToken, PaintToken, Segment, Span, overlay_spans, paint_lines,
    row_segments,
};
pub use tokens::{SyntaxToken, token_for};

/// A tree-sitter point as a position: both count lines and bytes.
pub(crate) fn pos_of(p: Point) -> Pos {
    Pos::new(p.row, p.column)
}

/// A node's text, sliced from the rope it was parsed from; empty when the rope no longer has it.
pub(crate) fn node_text(rope: &Rope, node: Node<'_>) -> String {
    rope.slice(Range::new(
        pos_of(node.start_position()),
        pos_of(node.end_position()),
    ))
    .unwrap_or_default()
}

/// Walks `tree` in source order without recursion — a deeply nested text cannot overflow the stack. `visit` gets each
/// node and its depth (the root is 0) and says whether to walk into its children.
pub(crate) fn walk(tree: &Tree, mut visit: impl FnMut(Node<'_>, usize) -> bool) {
    let mut cursor = tree.walk();
    let mut depth = 0;
    loop {
        if visit(cursor.node(), depth) && cursor.goto_first_child() {
            depth += 1;
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if depth == 0 || !cursor.goto_parent() {
                return;
            }
            depth -= 1;
        }
    }
}
