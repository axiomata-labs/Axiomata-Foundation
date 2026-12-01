//! The ranges a syntax tree folds (Axiomata-OS `editor/fold/ranges.ts` `treeRanges`, ED5.5, T7; `rust-core.md` L8,
//! Y9): functions, classes, multi-line comments and bracketed blocks. [`crate::FoldRanges`] takes them as a list and
//! lays them over the indentation; it knows no tree.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;
use tree_sitter::{Node, Tree};

use super::highlighter::is_bracketed;
use super::objects::{CLASSES, FUNCTIONS};
use super::walk;
use crate::fold::FoldRange;
use crate::rope::Rope;

/// A line that only closes what a fold opened (`}`, `)`, `]`, Lua's `end`): it stays visible under a closed fold.
static CLOSING_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*([)\]}]|end\b)").expect("a fixed pattern compiles"));

/// Whether `node` is a fold of its own; asked only of nodes that span lines.
fn folds(node: Node<'_>) -> bool {
    let kind = node.kind();
    FUNCTIONS.contains(&kind)
        || CLASSES.contains(&kind)
        || kind.contains("comment")
        || is_bracketed(node)
}

/// The tree's ranges: per start line the outermost node that folds (the function, not its body block that starts on
/// the same line), its closing line left visible. Only nodes spanning several lines are walked into — the rest cannot
/// hold a fold.
#[must_use]
pub fn tree_fold_ranges(tree: &Tree, rope: &Rope) -> Vec<FoldRange> {
    let mut out: BTreeMap<usize, usize> = BTreeMap::new();
    walk(tree, |node, _| {
        let start = node.start_position().row;
        let end = node.end_position();
        // A node that ends at a line's very start (a line comment takes its line break) ends the line before.
        let last = if end.column == 0 {
            end.row.saturating_sub(1)
        } else {
            end.row
        };
        if last <= start {
            return false;
        }
        if !out.contains_key(&start) && folds(node) {
            let keeps_last = !node.kind().contains("comment")
                && rope
                    .line(last)
                    .is_ok_and(|line| CLOSING_LINE.is_match(line));
            let end = if keeps_last { last - 1 } else { last };
            if end > start {
                out.insert(start, end);
            }
        }
        true
    });
    out.into_iter()
        .map(|(start, end)| FoldRange::new(start, end))
        .collect()
}
