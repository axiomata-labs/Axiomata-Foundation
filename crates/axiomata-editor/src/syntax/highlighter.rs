//! Syntax highlighting for one text (Axiomata-OS `editor/syntax/highlighter.ts`, D4, G4, G10; `rust-core.md` Y4, Y6,
//! Y7): a tree-sitter tree that follows every change, and the coloured spans of whichever lines are asked for.
//!
//! * **Incremental.** [`Highlighter::update`] reads the document's changes since its bookmark (S3) and edits the tree
//!   at once; it is parsed again only when something reads it, straight from the rope line by line — no copy of the
//!   whole text per keystroke.
//! * **Its own snapshot.** The highlighter keeps the rope of the version it follows (R4), so it may be handed to
//!   another thread between `update`s and parse there; whether it does is the host's choice. It has no threads of
//!   its own. A parse after one keystroke takes about 2 ms in 10 000 lines of Rust and 25–30 ms in 100 000
//!   (tree-sitter moves every reused top-level item along one by one; `examples/bench.rs`): a host showing such files
//!   parses off the thread that draws.
//! * **Only what is asked for is queried.** Captures are looked for on the requested lines, so the cost per frame
//!   does not grow with the file.
//! * **Embedded languages** (a Markdown code fence's Rust, Svelte's `<script>`) are parsed on their own and kept by
//!   language and text: an unchanged fence is never parsed twice.

use std::collections::HashMap;
use std::sync::Arc;

use tree_sitter::{
    InputEdit, Node, Parser, Point, Query, QueryCursor, StreamingIterator, Tree, TreeCursor,
};

use super::folds::tree_fold_ranges;
use super::grammars::{Grammar, Injections, grammar};
use super::node_text;
use super::objects::{SyntaxObjectName, SyntaxObjectRange, syntax_object};
use super::outline::{OutlineSymbol, outline_from_tree};
use super::paint::{BracketDepth, Capture, LineSpanList, PaintToken, paint_lines};
use super::tokens::SyntaxToken;
use crate::document::{Document, Follower, TextChange};
use crate::fold::FoldRange;
use crate::language::language_for_name;
use crate::position::Pos;
use crate::rope::Rope;

/// Embedded snippets kept parsed at most; the store is emptied whole when a new one would go past this.
const INJECTION_CACHE_LIMIT: usize = 2000;

/// Opening bracket tokens: a node with one among its first children is bracketed.
const OPENING: [&str; 3] = ["(", "[", "{"];
/// How far into a node's children an opening bracket is looked for.
const BRACKET_CHILD_SCAN: u32 = 3;

/// What else [`Highlighter::spans`] colours.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpanOptions {
    /// Colour bracket pairs by their depth (D8).
    pub brackets: bool,
}

/// The coloured spans of some lines, and the document revision they belong to (`rust-core.md` Y6).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LineSpans {
    /// The revision of the text they were worked out on ([`Document::revision`]; 0 for a fixed text).
    pub revision: u64,
    /// Each coloured line and its spans, in line order.
    pub lines: LineSpanList,
}

/// A syntax tree of one text, kept up to date, and everything read from it.
///
/// One that follows a document ([`Highlighter::follow`]) holds a bookmark in its changes: give it back with
/// [`Highlighter::close`], or the document keeps every change from then on. [`Highlighter::update`] takes that
/// document only; another one reads as unchanged.
pub struct Highlighter {
    grammar: &'static Grammar,
    parser: Parser,
    tree: Option<Tree>,
    /// The text the tree belongs to once parsed.
    rope: Rope,
    revision: u64,
    /// The text changed since the last parse.
    stale: bool,
    follower: Option<Follower>,
    injected: HashMap<(&'static str, String), Arc<[Capture]>>,
    snippet_parser: Option<Parser>,
    /// Readers parse a stale text first; off when another thread parses ([`Highlighter::parse_elsewhere`]).
    parse_on_read: bool,
}

impl std::fmt::Debug for Highlighter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Highlighter")
            .field("language", &self.grammar.id)
            .field("revision", &self.revision)
            .field("stale", &self.stale)
            .finish_non_exhaustive()
    }
}

impl Highlighter {
    /// A highlighter for a text that does not change (a side of a diff), in `language`; `None` when the editor has
    /// no grammar for it.
    #[must_use]
    pub fn new(language: &str, rope: Rope) -> Option<Self> {
        let grammar = grammar(language)?;
        let mut parser = Parser::new();
        parser.set_language(&grammar.language).ok()?;
        Some(Self {
            grammar,
            parser,
            tree: None,
            rope,
            revision: 0,
            stale: true,
            follower: None,
            injected: HashMap::new(),
            snippet_parser: None,
            parse_on_read: true,
        })
    }

    /// From now on another thread parses (Lohe L3d-11: a parse of a large file costs more than a frame): readers
    /// take the tree as it is — edited along every change, so its places still fit the text — until
    /// [`Highlighter::install`] brings a fresh one. Until the first, nothing is coloured.
    pub fn parse_elsewhere(&mut self) {
        self.parse_on_read = false;
    }

    /// A tree parsed elsewhere of the text at the revision it is now (the host edits it along the changes made since
    /// the parse began, as it does with its own).
    pub fn install(&mut self, tree: Tree) {
        self.tree = Some(tree);
        self.stale = false;
    }

    /// `changes` made to the text, now `rope` at `revision`: for a highlighter that follows no document (another
    /// thread's). Edits the tree (cheap); the parse waits for a reader or [`Highlighter::parse`].
    pub fn edit(&mut self, changes: &[TextChange], rope: Rope, revision: u64) {
        if let Some(tree) = &mut self.tree {
            for change in changes {
                tree.edit(&input_edit(change));
            }
        }
        if !changes.is_empty() {
            self.stale = true;
            self.rope = rope;
        }
        self.revision = revision;
    }

    /// Parses before reading, unless another thread does.
    fn read_parse(&mut self) {
        if self.parse_on_read {
            self.parse();
        }
    }

    /// A highlighter following `doc`, in `language`; `None` when the editor has no grammar for it (plain text).
    /// It holds a bookmark in the document's changes until [`Highlighter::close`].
    #[must_use]
    pub fn follow(language: &str, doc: &mut Document) -> Option<Self> {
        let mut highlighter = Self::new(language, doc.rope().clone())?;
        highlighter.revision = doc.revision();
        highlighter.follower = Some(doc.follow());
        Some(highlighter)
    }

    /// Gives the bookmark back to `doc`, the document it follows.
    pub fn close(mut self, doc: &mut Document) {
        if let Some(follower) = self.follower.take() {
            doc.unfollow(follower);
        }
    }

    /// The language it colours.
    #[must_use]
    pub fn language(&self) -> &'static str {
        self.grammar.id
    }

    /// The revision of the text it holds.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The text it holds.
    #[must_use]
    pub fn rope(&self) -> &Rope {
        &self.rope
    }

    /// Catches up with `doc`, the document it follows: every change since the last update edits the tree (cheap);
    /// the parse waits until something reads the tree. A highlighter of a fixed text ignores this.
    pub fn update(&mut self, doc: &mut Document) {
        let Some(follower) = &self.follower else {
            return;
        };
        let changes = doc.changes_since(follower);
        self.edit(&changes, doc.rope().clone(), doc.revision());
    }

    /// Parses the text if it changed since the last parse, reusing the old tree. Every reader calls it; a host that
    /// parses on another thread calls it there.
    pub fn parse(&mut self) {
        if !self.stale {
            return;
        }
        let rope = &self.rope;
        let mut read = |_byte: usize, at: Point| chunk(rope, at);
        let next = self
            .parser
            .parse_with_options(&mut read, self.tree.as_ref(), None);
        // A parse fails only when cancelled, which nothing here does; should it, the edited old tree stays and the next
        // reader tries again, still reusing it.
        if let Some(next) = next {
            self.tree = Some(next);
            self.stale = false;
        }
    }

    /// The current tree, parsed if needed; `None` only if the parse failed.
    pub fn tree(&mut self) -> Option<&Tree> {
        self.read_parse();
        self.tree.as_ref()
    }

    /// The spans of lines `first..=last`; lines past the end of the text have none.
    pub fn spans(&mut self, first: usize, last: usize, options: SpanOptions) -> LineSpans {
        self.read_parse();
        let mut out = LineSpans {
            revision: self.revision,
            lines: Vec::new(),
        };
        let Self {
            grammar,
            tree,
            rope,
            injected,
            snippet_parser,
            ..
        } = self;
        let (Some(tree), Some((highlights, tokens))) = (tree.as_ref(), grammar.highlights.as_ref())
        else {
            return out;
        };
        let last = last.min(rope.line_count() - 1);
        if first > last {
            return out;
        }
        let rows = Some((first, last));
        let mut layers = vec![captures(highlights, tokens, tree.root_node(), rope, rows)];
        if let Some(injections) = &grammar.injections {
            let mut snippets = Snippets {
                cache: injected,
                parser: snippet_parser,
            };
            layers.push(injected_captures(
                injections,
                tree,
                rope,
                first,
                last,
                &mut snippets,
            ));
        }
        if options.brackets
            && let Some(query) = &grammar.brackets
        {
            layers.push(bracket_captures(query, tree, rope, first, last));
        }
        out.lines = paint_lines(&layers, first, last, |line| {
            rope.line(line).map_or(0, str::len)
        });
        out
    }

    /// The outline of the text (functions, types, modules …); empty when the parse failed. A Markdown file's outline
    /// comes from its headings instead ([`super::outline_from_markdown`]).
    pub fn outline(&mut self) -> Vec<OutlineSymbol> {
        self.read_parse();
        self.tree
            .as_ref()
            .map_or_else(Vec::new, |tree| outline_from_tree(tree, &self.rope))
    }

    /// The ranges the tree folds, for [`crate::FoldRanges::set_block_ranges`].
    pub fn fold_ranges(&mut self) -> Vec<FoldRange> {
        self.read_parse();
        self.tree
            .as_ref()
            .map_or_else(Vec::new, |tree| tree_fold_ranges(tree, &self.rope))
    }

    /// The text object `name` around `at` (`inner` for `i…`, else `a…`), the `count`-th one outwards; `None` if
    /// there is none.
    pub fn object(
        &mut self,
        at: Pos,
        name: SyntaxObjectName,
        inner: bool,
        count: usize,
    ) -> Option<SyntaxObjectRange> {
        self.read_parse();
        let tree = self.tree.as_ref()?;
        syntax_object(tree.root_node(), &self.rope, at, name, inner, count)
    }
}

/// `tree` edited along `changes` made since it was parsed, so its places fit the text as it is now.
pub fn edit_tree(tree: &mut Tree, changes: &[TextChange]) {
    for change in changes {
        tree.edit(&input_edit(change));
    }
}

/// A change as tree-sitter's edit: the same two coordinate systems.
fn input_edit(change: &TextChange) -> InputEdit {
    let point = |p: Pos| Point::new(p.line, p.col);
    InputEdit {
        start_byte: change.start_byte,
        old_end_byte: change.old_end_byte,
        new_end_byte: change.new_end_byte,
        start_position: point(change.start),
        old_end_position: point(change.old_end),
        new_end_position: point(change.new_end),
    }
}

/// The text from `at` on, as the parser reads it: the rest of the line, then its line break on its own, then the next
/// line. Answered by position, which tree-sitter always passes along with the byte.
fn chunk(rope: &Rope, at: Point) -> &[u8] {
    let Ok(line) = rope.line(at.row) else {
        return b"";
    };
    if at.column < line.len() {
        return &line.as_bytes()[at.column..];
    }
    if at.row + 1 < rope.line_count() {
        b"\n"
    } else {
        b""
    }
}

/// A node's extent as a capture's position fields, with its colour.
fn capture_of(node: Node<'_>, token: PaintToken, priority: usize) -> Capture {
    let (start, end) = (node.start_position(), node.end_position());
    Capture {
        start_row: start.row,
        start_col: start.column,
        end_row: end.row,
        end_col: end.column,
        token,
        priority,
    }
}

/// A cursor limited to lines `first..=last`, if given.
fn cursor_for(rows: Option<(usize, usize)>) -> QueryCursor {
    let mut cursor = QueryCursor::new();
    if let Some((first, last)) = rows {
        cursor.set_point_range(Point::new(first, 0)..Point::new(last + 1, 0));
    }
    cursor
}

/// A query's coloured captures under `node`, on lines `rows` if given; predicates read their text from `rope`.
fn captures(
    query: &Query,
    tokens: &[Option<SyntaxToken>],
    node: Node<'_>,
    rope: &Rope,
    rows: Option<(usize, usize)>,
) -> Vec<Capture> {
    let mut cursor = cursor_for(rows);
    let text = |n: Node<'_>| std::iter::once(node_text(rope, n).into_bytes());
    let mut found = cursor.captures(query, node, text);
    let mut out = Vec::new();
    while let Some((m, index)) = found.next() {
        let capture = m.captures()[*index];
        if let Some(Some(token)) = tokens.get(capture.index as usize) {
            out.push(capture_of(
                capture.node,
                PaintToken::Syntax(*token),
                m.pattern_index,
            ));
        }
    }
    out
}

/// A snippet's coloured captures relative to its own start; text predicates read from the snippet.
fn snippet_captures(
    query: &Query,
    tokens: &[Option<SyntaxToken>],
    tree: &Tree,
    text: &str,
) -> Vec<Capture> {
    let mut cursor = QueryCursor::new();
    let mut found = cursor.captures(query, tree.root_node(), text.as_bytes());
    let mut out = Vec::new();
    while let Some((m, index)) = found.next() {
        let capture = m.captures()[*index];
        if let Some(Some(token)) = tokens.get(capture.index as usize) {
            out.push(capture_of(
                capture.node,
                PaintToken::Syntax(*token),
                m.pattern_index,
            ));
        }
    }
    out
}

/// The parsed snippets and the parser for new ones.
struct Snippets<'a> {
    cache: &'a mut HashMap<(&'static str, String), Arc<[Capture]>>,
    parser: &'a mut Option<Parser>,
}

impl Snippets<'_> {
    /// A snippet's captures in `grammar`'s language, parsed once per text.
    fn captures(&mut self, grammar: &'static Grammar, text: String) -> Arc<[Capture]> {
        let key = (grammar.id, text);
        if let Some(hit) = self.cache.get(&key) {
            return Arc::clone(hit);
        }
        if self.cache.len() >= INJECTION_CACHE_LIMIT {
            self.cache.clear();
        }
        let parser = self.parser.get_or_insert_with(Parser::new);
        let found: Arc<[Capture]> =
            match (&grammar.highlights, parser.set_language(&grammar.language)) {
                (Some((query, tokens)), Ok(())) => parser
                    .parse(&key.1, None)
                    .map_or_else(Vec::new, |tree| {
                        snippet_captures(query, tokens, &tree, &key.1)
                    })
                    .into(),
                _ => Arc::from([]),
            };
        self.cache.insert(key, Arc::clone(&found));
        found
    }
}

/// An embedded snippet's capture, moved into its host: only the first row's columns move.
fn shift(c: &Capture, start: Point) -> Capture {
    Capture {
        start_row: start.row + c.start_row,
        start_col: if c.start_row == 0 {
            start.column + c.start_col
        } else {
            c.start_col
        },
        end_row: start.row + c.end_row,
        end_col: if c.end_row == 0 {
            start.column + c.end_col
        } else {
            c.end_col
        },
        ..*c
    }
}

/// One stretch of the host in another language, as one injection pattern sees it.
struct Embedded<'t> {
    content: Node<'t>,
    grammar: &'static Grammar,
    /// How many nodes the pattern named: one that looks at an attribute too is more specific.
    captures: usize,
    pattern: usize,
}

impl Embedded<'_> {
    /// Whether this reading of a stretch beats `other`: the more specific pattern, then the earlier one — so a base
    /// file's rule (HTML's `<style>` is CSS) beats the catch-all of the file that adds to it (Svelte's "any raw text is
    /// JavaScript"), and Svelte's `<script lang="ts">` beats both.
    fn beats(&self, other: &Self) -> bool {
        (self.captures, std::cmp::Reverse(self.pattern))
            > (other.captures, std::cmp::Reverse(other.pattern))
    }
}

/// The captures of every embedded snippet on lines `first..=last`, moved into the host. Where several patterns read
/// the same stretch, one reading wins ([`Embedded::beats`]); two layers of one stretch would paint over each other.
fn injected_captures(
    injections: &Injections,
    tree: &Tree,
    rope: &Rope,
    first: usize,
    last: usize,
    snippets: &mut Snippets<'_>,
) -> Vec<Capture> {
    let mut out = Vec::new();
    for embedded in embedded_stretches(injections, tree, rope, first, last) {
        let start = embedded.content.start_position();
        let found = snippets.captures(embedded.grammar, node_text(rope, embedded.content));
        out.extend(found.iter().map(|c| shift(c, start)));
    }
    out
}

/// The embedded stretches on lines `first..=last` in a language the editor has, one reading each, in the order
/// tree-sitter found them.
fn embedded_stretches<'t>(
    injections: &Injections,
    tree: &'t Tree,
    rope: &Rope,
    first: usize,
    last: usize,
) -> Vec<Embedded<'t>> {
    let mut cursor = cursor_for(Some((first, last)));
    let text = |n: Node<'_>| std::iter::once(node_text(rope, n).into_bytes());
    let mut matches = cursor.matches(&injections.query, tree.root_node(), text);
    let mut out: Vec<Embedded<'t>> = Vec::new();
    while let Some(m) = matches.next() {
        let node_of = |index: Option<u32>| {
            index.and_then(|i| m.captures().iter().find(|c| c.index == i).map(|c| c.node))
        };
        let Some(content) = node_of(injections.content) else {
            continue;
        };
        // The name a `#set!` gives wins over the one a node of the text gives.
        let set = injections
            .query
            .property_settings(m.pattern_index)
            .iter()
            .find(|p| &*p.key == "injection.language")
            .and_then(|p| p.value.as_deref().map(str::to_owned));
        let Some(name) = set.or_else(|| node_of(injections.language).map(|n| node_text(rope, n)))
        else {
            continue;
        };
        let Some(grammar) = language_for_name(&name).and_then(grammar) else {
            continue;
        };
        let reading = Embedded {
            content,
            grammar,
            captures: m.captures().len(),
            pattern: m.pattern_index,
        };
        match out.iter_mut().find(|e| e.content.id() == content.id()) {
            Some(known) if reading.beats(known) => *known = reading,
            Some(_) => {}
            None => out.push(reading),
        }
    }
    out
}

/// Whether `node` itself is bracketed: an opening bracket among its first children.
pub(super) fn is_bracketed(node: Node<'_>) -> bool {
    (0..node.child_count().min(BRACKET_CHILD_SCAN))
        .filter_map(|i| node.child(i))
        .any(|child| OPENING.contains(&child.kind()))
}

/// Brackets' colours: how many bracketed nodes enclose the pair a bracket belongs to.
///
/// Asked for the brackets of a stretch in text order, it walks one cursor through the tree and keeps, for each node on
/// the cursor's path, whether it is bracketed. `Node::parent` cannot serve here: tree-sitter finds a parent by walking
/// down from the root through every child before it, so in a file of thousands of top-level items one bracket's depth
/// cost seconds (Lohe L3d-11, a frame in the middle of 100 000 lines took over a minute).
struct BracketDepths<'t> {
    cursor: TreeCursor<'t>,
    /// For each node above the cursor's, root first: whether it is bracketed.
    above: Vec<bool>,
}

/// Steps after which a walk gives up and colours the bracket as unnested — never reached in a well-formed tree.
const DEPTH_WALK_LIMIT: usize = 1 << 20;

impl<'t> BracketDepths<'t> {
    fn new(tree: &'t Tree) -> Self {
        Self {
            cursor: tree.walk(),
            above: Vec::new(),
        }
    }

    fn contains(node: Node<'_>, start: usize, end: usize) -> bool {
        node.start_byte() <= start && end <= node.end_byte()
    }

    /// The colour of `bracket`; `bracket` must not lie before the one asked last.
    fn of(&mut self, bracket: Node<'t>) -> BracketDepth {
        let (start, end) = (bracket.start_byte(), bracket.end_byte());
        if start == end {
            // A bracket the parser put in for a missing one: at its place the node before it and the one around it
            // both end, and the walk cannot tell which to leave. Rare (only in broken text), so the slow way.
            return depth_by_parents(bracket);
        }
        for _ in 0..DEPTH_WALK_LIMIT {
            let node = self.cursor.node();
            if node.id() == bracket.id() {
                // `above` ends with the pair the bracket belongs to, which does not count.
                let enclosing = self.above.len().saturating_sub(1);
                let depth = self.above[..enclosing].iter().filter(|b| **b).count();
                return BracketDepth::of(depth);
            }
            if Self::contains(node, start, end) {
                let bracketed = is_bracketed(node);
                // Straight to the first child reaching past its start: tree-sitter skips the ones before in one call,
                // where stepping sibling by sibling cost the file's thousands of top-level items each frame.
                if self.cursor.goto_first_child_for_byte(start).is_none() {
                    break;
                }
                self.above.push(bracketed);
                continue;
            }
            if node.end_byte() <= start && self.cursor.goto_next_sibling() {
                continue;
            }
            if !self.cursor.goto_parent() {
                break;
            }
            self.above.pop();
        }
        BracketDepth::of(0)
    }
}

/// Every bracket on lines `first..=last`, coloured by depth; painted over everything else.
fn bracket_captures(
    query: &Query,
    tree: &Tree,
    rope: &Rope,
    first: usize,
    last: usize,
) -> Vec<Capture> {
    let mut cursor = cursor_for(Some((first, last)));
    let text = |n: Node<'_>| std::iter::once(node_text(rope, n).into_bytes());
    let mut found = cursor.captures(query, tree.root_node(), text);
    let mut brackets = Vec::new();
    while let Some((m, index)) = found.next() {
        brackets.push(m.captures()[*index].node);
    }
    // In text order for the one walk through the tree.
    brackets.sort_by_key(|n| (n.start_byte(), n.end_byte()));
    let mut depths = BracketDepths::new(tree);
    brackets
        .into_iter()
        .map(|node| capture_of(node, PaintToken::Bracket(depths.of(node)), 0))
        .collect()
}

/// A bracket's depth by asking each node for its parent: plainly right, but each `parent` walks down from the root.
fn depth_by_parents(bracket: Node<'_>) -> BracketDepth {
    let mut depth = 0;
    let mut around = bracket.parent().and_then(|pair| pair.parent());
    while let Some(node) = around {
        depth += usize::from(is_bracketed(node));
        around = node.parent();
    }
    BracketDepth::of(depth)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_one_walk_colours_every_bracket_as_asking_for_parents_does() {
        let text = "fn a(x: (u8, [u8; 2])) -> Vec<u8> { if x.0 > 1 { vec![(1), {2}] } else { g(h(i(j()))) } }\n\
                    struct S { f: [(u8, u8); 3] }\n\
                    fn b() { let s = \"(not a bracket)\"; let c = |y| { [y, (y)] }; }\n";
        let mut text = text.repeat(40);
        text.push_str("fn last() { ((([[{{}}]]))) }\n");
        // Broken text: the parser puts in brackets of no width for the missing ones.
        text.push_str("fn a( { let x = (1; }\nfn b() { [1, 2 }\n");
        let mut h = Highlighter::new("rust", Rope::new(&text)).expect("rust");
        let tree = h.tree().expect("tree").clone();
        let grammar = grammar("rust").expect("rust");
        let query = grammar.brackets.as_ref().expect("bracket query");
        let rope = Rope::new(&text);
        // A stretch in the middle, as a frame asks for it, and the whole text.
        for (first, last) in [(57, 83), (0, rope.line_count() - 1)] {
            let walked = bracket_captures(query, &tree, &rope, first, last);
            assert!(walked.len() > 50);
            let mut cursor = cursor_for(Some((first, last)));
            let node_text = |n: Node<'_>| std::iter::once(node_text(&rope, n).into_bytes());
            let mut found = cursor.captures(query, tree.root_node(), node_text);
            let mut asked = Vec::new();
            while let Some((m, index)) = found.next() {
                let node = m.captures()[*index].node;
                asked.push(capture_of(
                    node,
                    PaintToken::Bracket(depth_by_parents(node)),
                    0,
                ));
            }
            asked.sort_by_key(|c| (c.start_row, c.start_col, c.end_row, c.end_col));
            assert_eq!(walked, asked);
        }
    }

    #[test]
    fn the_snippet_store_empties_when_full_and_still_answers_right() {
        let rust = grammar("rust").expect("rust");
        let mut cache = HashMap::new();
        let mut parser = None;
        let mut snippets = Snippets {
            cache: &mut cache,
            parser: &mut parser,
        };
        for i in 0..INJECTION_CACHE_LIMIT {
            let _ = snippets.captures(rust, format!("let x{i} = 1;"));
        }
        assert_eq!(snippets.cache.len(), INJECTION_CACHE_LIMIT);
        let found = snippets.captures(rust, "fn f() {}".to_owned());
        assert_eq!(snippets.cache.len(), 1);
        assert!(
            found
                .iter()
                .any(|c| c.token == PaintToken::Syntax(SyntaxToken::Keyword) && c.end_col == 2)
        );
        // Asked again, it comes from the store.
        let again = snippets.captures(rust, "fn f() {}".to_owned());
        assert!(Arc::ptr_eq(&found, &again));
    }
}
