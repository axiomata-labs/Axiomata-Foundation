//! The syntax module against the real grammars (Axiomata-OS `editor/syntax/*.test.ts`, the tree part of
//! `editor/fold/ranges.test.ts`; `rust-core.md` Y5): every TypeScript case, and a random test that the tree a
//! highlighter keeps up to date is the tree a fresh parse gives.

use proptest::prelude::*;

use super::*;
use crate::commands::{Command, Motion, run};
use crate::diff::{DiffModel, DiffSides, DiffSource, diff_spans, side_rope, unified_pane};
use crate::document::{Change, EditKind, Millis};
use crate::fold::{FoldRange, FoldRanges};
use crate::position::Selection;
use crate::testing::{FOUR, ctx, doc_from};
use crate::{Document, Rope};

fn token_name(token: PaintToken) -> String {
    match token {
        PaintToken::Syntax(t) => t.name().to_owned(),
        PaintToken::Bracket(BracketDepth::One) => "bracket-1".to_owned(),
        PaintToken::Bracket(BracketDepth::Two) => "bracket-2".to_owned(),
        PaintToken::Bracket(BracketDepth::Three) => "bracket-3".to_owned(),
        PaintToken::Overlay(o) => format!("{o:?}"),
    }
}

/// The spans of `line` as `text:token` pairs.
fn tokens_on(h: &mut Highlighter, line: usize, options: SpanOptions) -> Vec<String> {
    let text = h.rope().line(line).unwrap_or_default().to_owned();
    h.spans(line, line, options)
        .lines
        .iter()
        .find(|(l, _)| *l == line)
        .map_or_else(Vec::new, |(_, spans)| {
            spans
                .iter()
                .map(|s| format!("{}:{}", &text[s.from..s.to], token_name(s.token)))
                .collect()
        })
}

fn tokens(h: &mut Highlighter, line: usize) -> Vec<String> {
    tokens_on(h, line, SpanOptions::default())
}

fn has(found: &[String], wanted: &str) -> bool {
    found.iter().any(|t| t == wanted)
}

/// A highlighter of a fixed text.
fn fixed(language: &str, text: &str) -> Highlighter {
    Highlighter::new(language, Rope::new(text))
        .unwrap_or_else(|| panic!("no grammar for {language}"))
}

/// The tree of `text` in `language`, as an S-expression.
fn fresh_sexp(language: &str, text: &str) -> String {
    fixed(language, text)
        .tree()
        .expect("parses")
        .root_node()
        .to_sexp()
}

#[test]
fn colours_rust_by_its_own_grammar_and_queries() {
    let mut h = fixed("rust", "fn main() {\n    let s = \"hi\"; // hello\n}");
    assert!(has(&tokens(&mut h, 0), "fn:keyword"));
    assert!(has(&tokens(&mut h, 0), "main:function"));
    let second = tokens(&mut h, 1);
    assert!(has(&second, "\"hi\":string"), "{second:?}");
    assert!(has(&second, "// hello:comment"), "{second:?}");
}

#[test]
fn colours_c_and_cpp_with_cpp_adding_its_queries_to_cs() {
    let mut c = fixed(
        "c",
        "#include <stdio.h>\nint add(int a) { return a; } // sum\n",
    );
    let line = tokens(&mut c, 1);
    assert!(
        has(&line, "int:type") && has(&line, "return:keyword") && has(&line, "// sum:comment"),
        "{line:?}"
    );
    let mut cpp = fixed(
        "cpp",
        "class Counter {\n  long add(long n) { return n; }\n};\n",
    );
    assert!(has(&tokens(&mut cpp, 0), "class:keyword"));
    assert!(has(&tokens(&mut cpp, 1), "long:type"));
}

/// The followed tree equals a fresh parse of the document's text, and covers all of it.
fn matches_fresh(h: &mut Highlighter, doc: &mut Document) {
    h.update(doc);
    let text = doc.rope().text().to_owned();
    let tree = h.tree().expect("parses").root_node();
    assert_eq!(tree.to_sexp(), fresh_sexp("rust", &text));
    assert_eq!(tree.end_byte(), text.len());
}

#[test]
fn follows_edits_incrementally_so_the_tree_always_matches_the_text() {
    let mut doc = doc_from("fn a() {}\n|");
    let mut h = Highlighter::follow("rust", &mut doc).expect("rust");
    h.spans(0, 1, SpanOptions::default());
    let c = ctx();
    let to_end = Command::Move {
        motion: Motion::DocEnd,
        extend: false,
    };
    run(&mut doc, &to_end, &c).unwrap();
    run(&mut doc, &Command::Newline, &c).unwrap();
    for piece in ["let x", " = ", "\"é😀\"", ";"] {
        let typed = Command::Insert {
            text: piece.into(),
            kind: EditKind::Typing,
        };
        run(&mut doc, &typed, &c).unwrap();
    }
    run(&mut doc, &Command::Newline, &c).unwrap();
    let comment = Command::Insert {
        text: "// done".into(),
        kind: EditKind::Other,
    };
    run(&mut doc, &comment, &c).unwrap();
    matches_fresh(&mut h, &mut doc);
    let line = tokens(&mut h, 1);
    assert!(has(&line, "\"é😀\":string"), "{line:?}");
    assert!(has(&tokens(&mut h, 2), "// done:comment"));
    doc.undo().unwrap();
    doc.undo().unwrap();
    matches_fresh(&mut h, &mut doc);
    doc.reset("struct S;\n").unwrap();
    matches_fresh(&mut h, &mut doc);
    assert!(has(&tokens(&mut h, 0), "struct:keyword"));
    assert_eq!(
        h.spans(0, 0, SpanOptions::default()).revision,
        doc.revision()
    );
    h.close(&mut doc);
}

#[test]
fn builds_typescript_on_javascripts_queries() {
    let mut h = fixed(
        "typescript",
        "const n: number = 1;\ninterface A { b: string }",
    );
    assert!(has(&tokens(&mut h, 0), "const:keyword"));
    assert!(has(&tokens(&mut h, 1), "interface:keyword"));
}

#[test]
fn colours_a_markdown_code_fence_in_its_own_language_at_once() {
    let mut h = fixed("markdown", "# Title\n\n```rust\nfn main() {}\n```\n");
    let title = tokens(&mut h, 0);
    assert!(title.iter().any(|t| t.ends_with(":heading")), "{title:?}");
    let code = tokens(&mut h, 3);
    assert!(has(&code, "fn:keyword"), "{code:?}");
}

#[test]
fn an_embedded_snippet_lands_at_its_column_in_the_host() {
    // Svelte's `<script>` holds JavaScript on lines of its own, indented.
    let mut h = fixed("svelte", "<script>\n  let count = 0;\n</script>\n");
    let line = tokens(&mut h, 1);
    assert!(has(&line, "let:keyword"), "{line:?}");
}

#[test]
fn every_built_in_language_loads_and_parses() {
    for id in crate::grammar_languages() {
        let mut h = Highlighter::new(id, Rope::new("x")).unwrap_or_else(|| panic!("{id}"));
        assert!(h.tree().is_some(), "{id}");
        assert_eq!(h.language(), id);
    }
}

#[test]
fn colours_bracket_pairs_by_depth_ignoring_brackets_inside_strings() {
    let text = "fn f() { g((1), \"(\") }";
    let mut h = fixed("rust", text);
    let spans = h.spans(0, 0, SpanOptions { brackets: true });
    let line = &spans.lines[0].1;
    let brackets: Vec<String> = line
        .iter()
        .filter(|s| matches!(s.token, PaintToken::Bracket(_)))
        .map(|s| {
            let name = token_name(s.token);
            format!("{}{}", &text[s.from..s.to], &name[name.len() - 1..])
        })
        .collect();
    // f's () and the body's { }: depth 0 (siblings, not nested; adjacent brackets of one colour form one span); g's
    // ( ): 1; the inner ( ): 2.
    assert_eq!(brackets, ["()1", "{1", "(2", "(3", ")3", ")2", "}1"]);
    assert!(
        line.iter()
            .any(|s| &text[s.from..s.to] == "\"(\"" && s.token == SyntaxToken::String.into())
    );
}

#[test]
fn answers_a_request_past_the_end_with_no_colours() {
    let mut h = fixed("rust", "fn a() {}");
    assert_eq!(h.spans(40, 60, SpanOptions::default()).lines, Vec::new());
    assert_eq!(h.spans(0, 60, SpanOptions::default()).lines.len(), 1);
}

#[test]
fn has_no_grammar_for_plain_text() {
    assert!(Highlighter::new("haskell", Rope::new("x")).is_none());
    let mut doc = doc_from("|x");
    assert!(Highlighter::follow("haskell", &mut doc).is_none());
}

#[test]
fn a_highlighter_may_move_to_another_thread_to_parse() {
    let mut h = fixed("rust", "fn a() {}");
    let handle = std::thread::spawn(move || {
        h.parse();
        h
    });
    let mut h = handle.join().expect("the thread finishes");
    assert!(has(&tokens(&mut h, 0), "fn:keyword"));
}

#[test]
fn spans_are_byte_columns_after_multibyte_text() {
    let mut h = fixed("rust", "let größe = 1u32;");
    let found = tokens(&mut h, 0);
    assert!(
        has(&found, "let:keyword") && has(&found, "1u32:constant"),
        "{found:?}"
    );
}

#[test]
fn knows_fence_names_and_aliases_of_built_in_languages_only() {
    use crate::language_for_name;
    assert_eq!(language_for_name("rs"), Some("rust"));
    assert_eq!(language_for_name(" TS "), Some("typescript"));
    assert_eq!(language_for_name("sh"), Some("bash"));
    assert_eq!(
        language_for_name("markdown_inline"),
        Some("markdown_inline")
    );
    assert_eq!(language_for_name("haskell"), None);
    let ids: Vec<&str> = crate::grammar_languages().collect();
    for id in [
        "rust",
        "typescript",
        "javascript",
        "svelte",
        "markdown",
        "json",
        "toml",
        "yaml",
        "css",
        "html",
        "python",
        "bash",
        "swift",
        "lua",
        "sql",
        "c",
        "cpp",
        "tsx",
    ] {
        assert!(ids.contains(&id), "{id}");
    }
}

// Folds (`editor/fold/ranges.test.ts`, treeRanges).

/// The tree's ranges of `text` in `language`, as `start-end` strings in order.
fn tree_folds(language: &str, text: &str) -> Vec<String> {
    fixed(language, text)
        .fold_ranges()
        .iter()
        .map(|r| format!("{}-{}", r.start, r.end))
        .collect()
}

#[test]
fn folds_functions_classes_and_bracketed_blocks_leaving_the_closing_line_visible() {
    let text = [
        "impl Point {",
        "    fn add(&self) -> i32 {",
        "        if x {",
        "            1",
        "        } else {",
        "            2",
        "        }",
        "    }",
        "}",
    ]
    .join("\n");
    assert_eq!(tree_folds("rust", &text), ["0-7", "1-6", "2-3", "4-5"]);
}

#[test]
fn does_not_fold_a_line_comment_that_takes_its_line_break() {
    let text = ["//! Crate doc.", "", "/// Step.", "fn f() {", "    1", "}"].join("\n");
    assert_eq!(tree_folds("rust", &text), ["3-4"]);
}

#[test]
fn folds_a_multi_line_comment_whole() {
    assert_eq!(tree_folds("rust", "/**\n * Doc.\n */\nfn f() {}"), ["0-2"]);
}

#[test]
fn folds_an_object_literal_inside_a_call_from_the_line_it_opens_on() {
    assert_eq!(tree_folds("typescript", "call(a, {\n  b: 1,\n});"), ["0-1"]);
}

#[test]
fn folds_in_other_languages() {
    let ts = [
        "class A {",
        "  m(): void {",
        "    if (x) {",
        "      y();",
        "    } else {",
        "      z();",
        "    }",
        "  }",
        "}",
    ]
    .join("\n");
    assert_eq!(tree_folds("typescript", &ts), ["0-7", "1-6", "2-3", "4-5"]);
    let doc_and_array = "/**\n * Doc.\n */\nconst a = [\n  1,\n  2,\n];";
    assert_eq!(tree_folds("typescript", doc_and_array), ["0-2", "3-5"]);
    let python = "class A:\n    def m(self):\n        return 1\n\nx = 2";
    assert_eq!(tree_folds("python", python), ["0-2", "1-2"]);
    assert_eq!(tree_folds("lua", "function f()\n  return 1\nend"), ["0-1"]);
    assert_eq!(
        tree_folds("typescript", "function f() { return 1; }"),
        Vec::<String>::new()
    );
}

#[test]
fn fold_ranges_prefer_the_tree_on_a_line_and_keep_indentation_where_it_has_none() {
    let text = "def f():\n    if x:\n        y\n    z";
    let doc = Document::new(text, FOUR);
    let mut ranges = FoldRanges::new(4, false);
    ranges.set_block_ranges(fixed("python", text).fold_ranges());
    assert_eq!(
        ranges.all(&doc),
        [FoldRange::new(0, 3), FoldRange::new(1, 2)]
    );
}

#[test]
fn a_deeply_nested_text_neither_overflows_nor_hangs() {
    let text = format!("{}{}", "[".repeat(20_000), "]".repeat(20_000));
    let mut h = fixed("json", &text);
    assert_eq!(h.fold_ranges(), Vec::new());
    assert_eq!(h.outline(), Vec::new());
}

// Outline (`editor/syntax/outline.test.ts`).

/// `kind name` for every symbol, children indented two spaces.
fn shape(symbols: &[OutlineSymbol], depth: usize) -> Vec<String> {
    symbols
        .iter()
        .flat_map(|s| {
            let kind = format!("{:?}", s.kind).to_lowercase();
            let mut out = vec![format!("{}{kind} {}", "  ".repeat(depth), s.name)];
            out.extend(shape(&s.children, depth + 1));
            out
        })
        .collect()
}

fn outline(language: &str, text: &str) -> Vec<String> {
    shape(&fixed(language, text).outline(), 0)
}

#[test]
fn outlines_rust_items_impl_blocks_with_methods_and_nothing_inside_function_bodies() {
    let text = [
        "const LIMIT: usize = 3;",
        "struct Point { x: i32 }",
        "enum Kind { A, B }",
        "trait Shape { fn area(&self) -> f64; }",
        "impl Point {",
        "    fn new() -> Self { Point { x: 0 } }",
        "    fn norm(&self) -> i32 { fn helper() {} 1 }",
        "}",
        "impl Shape for Point {",
        "    fn area(&self) -> f64 { 0.0 }",
        "}",
        "mod util { pub fn run() {} }",
        "fn main() { let f = || 1; }",
    ]
    .join("\n");
    assert_eq!(
        outline("rust", &text),
        [
            "constant LIMIT",
            "struct Point",
            "enum Kind",
            "trait Shape",
            "  method area",
            "impl Point",
            "  method new",
            "  method norm",
            "impl Shape for Point",
            "  method area",
            "module util",
            "  function run",
            "function main",
        ]
    );
}

#[test]
fn outlines_typescript_classes_interfaces_and_named_arrow_functions() {
    let text = [
        "export interface Options { a: number }",
        "export type Id = string;",
        "export class Store {",
        "  load() {}",
        "  save = () => 1;",
        "}",
        "export function make() { function inner() {} }",
        "const run = () => 1;",
        "const plain = 3;",
        "enum Color { Red }",
    ]
    .join("\n");
    assert_eq!(
        outline("typescript", &text),
        [
            "interface Options",
            "type Id",
            "class Store",
            "  method load",
            "function make",
            "function run",
            "enum Color",
        ]
    );
}

#[test]
fn outlines_python_lua_and_bash() {
    let python = "class A:\n    def m(self):\n        pass\n\ndef f():\n    pass\n";
    assert_eq!(
        outline("python", python),
        ["class A", "  method m", "function f"]
    );
    assert_eq!(
        outline("bash", "greet() {\n  echo hi\n}\n"),
        ["function greet"]
    );
    assert_eq!(
        outline("lua", "function helper()\nend\n"),
        ["function helper"]
    );
}

#[test]
fn an_outline_symbol_covers_its_lines_and_points_at_its_name() {
    let found = fixed("rust", "fn alpha() {\n    1;\n}\n\nfn beta() {}\n").outline();
    let rows: Vec<_> = found
        .iter()
        .map(|s| (s.name.as_str(), s.line, s.end_line, s.name_line, s.name_col))
        .collect();
    assert_eq!(rows, [("alpha", 0, 2, 0, 3), ("beta", 4, 4, 4, 3)]);
}

#[test]
fn outlines_markdown_by_its_headings_outside_fences() {
    let rope = Rope::new("# One\ntext\n## Two ##\n```\n# not a heading\n```\n## Three\n# Four");
    let out = outline_from_markdown(&rope);
    assert_eq!(
        shape(&out, 0),
        [
            "heading One",
            "  heading Two",
            "  heading Three",
            "heading Four"
        ]
    );
    assert_eq!(out[0].end_line, 6);
    assert_eq!(out[1].line, 7);
    assert_eq!(out[0].level, Some(1));
}

#[test]
fn path_at_and_filter_outline() {
    let out = outline_from_markdown(&Rope::new("# A\n## B\nx\n## C\ny\n# D"));
    let names = |line| {
        path_at(&out, line)
            .iter()
            .map(|s| s.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(2), ["A", "B"]);
    assert_eq!(names(4), ["A", "C"]);
    assert_eq!(names(5), ["D"]);
    assert_eq!(
        shape(&filter_outline(&out, "c"), 0),
        ["heading A", "  heading C"]
    );
    assert_eq!(shape(&filter_outline(&out, "  "), 0).len(), 4);
    assert_eq!(filter_outline(&out, "zzz"), Vec::new());
}

// Text objects (`editor/syntax/objects.test.ts`).

/// The object `name` at the `|` in `marked`, as the text it covers (`L:` in front when linewise).
fn object(language: &str, marked: &str, name: char, inner: bool, count: usize) -> Option<String> {
    let doc = doc_from(marked);
    let mut h = fixed(language, doc.rope().text());
    let name = SyntaxObjectName::from_letter(name)?;
    let found = h.object(doc.selection().head, name, inner, count)?;
    let text = doc
        .rope()
        .slice(crate::Range::new(found.start, found.end))
        .expect("a stretch of the text");
    Some(if found.linewise {
        format!("L:{text}")
    } else {
        text
    })
}

const RUST: &str = concat!(
    "impl Point {\n",
    "    fn add(&self, a: i32, b: i32) -> i32 {\n",
    "        let s = a + b;\n",
    "        s\n",
    "    }\n",
    "}",
);

fn rust_at(line: usize, col: usize) -> String {
    let mut lines: Vec<String> = RUST.lines().map(str::to_owned).collect();
    lines[line].insert(col, '|');
    lines.join("\n")
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "compared with what `object` returns"
)]
fn some(text: &str) -> Option<String> {
    Some(text.to_owned())
}

#[test]
fn rust_function_class_and_argument_objects() {
    let lines: Vec<&str> = RUST.lines().collect();
    let function = format!("L:{}", lines[1..5].join("\n"));
    assert_eq!(
        object("rust", &rust_at(2, 10), 'f', false, 1),
        Some(function.clone())
    );
    assert_eq!(
        object("rust", &rust_at(2, 10), 'f', true, 1),
        some("L:        let s = a + b;\n        s")
    );
    assert_eq!(
        object("rust", &rust_at(2, 10), 'c', false, 1),
        Some(format!("L:{RUST}"))
    );
    assert_eq!(
        object("rust", &rust_at(2, 10), 'c', true, 1),
        Some(function)
    );
    assert_eq!(
        object("rust", &rust_at(1, 22), 'a', true, 1),
        some("a: i32")
    );
    assert_eq!(
        object("rust", &rust_at(1, 22), 'a', false, 1),
        some("a: i32, ")
    );
    assert_eq!(
        object("rust", &rust_at(1, 30), 'a', false, 1),
        some(", b: i32")
    );
    assert_eq!(object("rust", "|use std::io;", 'f', false, 1), None);
    assert_eq!(object("rust", "|use std::io;", 'a', true, 1), None);
}

#[test]
fn typescript_and_python_objects() {
    let text = "function outer() {\n  const f = (x) => x + |1;\n}";
    assert_eq!(
        object("typescript", text, 'f', false, 1),
        some("(x) => x + 1")
    );
    assert_eq!(
        object("typescript", text, 'f', false, 2),
        some("L:function outer() {\n  const f = (x) => x + 1;\n}")
    );
    let arrow = "const f = (a: number) => a |+ 1;";
    assert_eq!(object("typescript", arrow, 'f', true, 1), some("a + 1"));
    let one_line = "function f() { return |1; }";
    assert_eq!(
        object("typescript", one_line, 'f', true, 1),
        some(" return 1; ")
    );
    assert_eq!(
        object("typescript", "function f() {|}", 'f', true, 1),
        some("")
    );
    assert_eq!(
        object("typescript", "f(a, g(|b, c))", 'a', true, 1),
        some("b")
    );
    assert_eq!(
        object("typescript", "f(a, g(|b, c))", 'a', true, 2),
        some("g(b, c)")
    );
    let class = "class A {\n  x = |1;\n}";
    assert_eq!(
        object("typescript", class, 'c', false, 1),
        some("L:class A {\n  x = 1;\n}")
    );
    let py = "def f(a):\n    b = |a\n    return b\n";
    assert_eq!(
        object("python", py, 'f', true, 1),
        some("L:    b = a\n    return b")
    );
    assert_eq!(
        object("python", py, 'f', false, 1),
        some("L:def f(a):\n    b = a\n    return b")
    );
}

#[test]
fn further_rust_objects() {
    let st = "struct S {\n    |x: i32,\n    y: i32,\n}\n";
    assert_eq!(
        object("rust", st, 'c', true, 1),
        some("L:    x: i32,\n    y: i32,")
    );
    assert_eq!(
        object("rust", st, 'c', false, 1),
        some("L:struct S {\n    x: i32,\n    y: i32,\n}")
    );
    let tr = "trait T {\n    fn f(&self) {\n        |let x = 1;\n    }\n}\n";
    assert_eq!(
        object("rust", tr, 'c', true, 1),
        some("L:    fn f(&self) {\n        let x = 1;\n    }")
    );
    let sole = "fn f(|a: i32) -> i32 { a }\n";
    assert_eq!(object("rust", sole, 'a', true, 1), some("a: i32"));
    assert_eq!(object("rust", sole, 'a', false, 1), some("a: i32"));
    let comma = "fn f(a: i32|, b: i32) {}\n";
    assert_eq!(object("rust", comma, 'a', true, 1), None);
    assert_eq!(object("rust", comma, 'a', false, 1), None);
    assert_eq!(object("rust", "fn f() {|}\n", 'f', true, 1), some(""));
    let nested = "fn outer() {\n    fn inner() {\n        |1;\n    }\n}\n";
    assert!(object("rust", nested, 'f', false, 1).is_some());
    assert!(object("rust", nested, 'f', false, 2).is_some());
    assert_eq!(object("rust", nested, 'f', false, 3), None);
}

#[test]
fn javascript_and_type_parameter_objects() {
    let js = "function outer() {\n  |return 1;\n}\n";
    assert_eq!(
        object("javascript", js, 'f', false, 1),
        some("L:function outer() {\n  return 1;\n}")
    );
    assert_eq!(
        object("javascript", js, 'f', true, 1),
        some("L:  return 1;")
    );
    let cls = "class A {\n  method(a, b) {\n    return |a;\n  }\n}\n";
    assert_eq!(
        object("javascript", cls, 'c', false, 1),
        some("L:class A {\n  method(a, b) {\n    return a;\n  }\n}")
    );
    assert_eq!(
        object("javascript", cls, 'c', true, 1),
        some("L:  method(a, b) {\n    return a;\n  }")
    );
    assert_eq!(
        object("javascript", "const f = (a, b) => |a + b;\n", 'f', true, 1),
        some("a + b")
    );
    assert_eq!(
        object("javascript", "f(|a, b);\n", 'a', false, 1),
        some("a, ")
    );
    let generic = "function outer<|T, U>(a: T, b: U): void {}\n";
    assert_eq!(object("typescript", generic, 'a', true, 1), some("T"));
    assert_eq!(object("typescript", generic, 'a', false, 1), some("T, "));
}

#[test]
fn lua_and_bash_objects() {
    let lua = "function outer(a, b)\n  local x = |a + b\n  return x\nend\n";
    assert_eq!(
        object("lua", lua, 'f', false, 1),
        some("L:function outer(a, b)\n  local x = a + b\n  return x\nend")
    );
    assert_eq!(
        object("lua", lua, 'f', true, 1),
        some("L:  local x = a + b\n  return x")
    );
    assert_eq!(
        object("lua", "function f(a, |b) end\n", 'a', false, 1),
        some(", b")
    );
    let sh = "function foo() {\n  |echo hi\n}\n";
    assert_eq!(
        object("bash", sh, 'f', false, 1),
        some("L:function foo() {\n  echo hi\n}")
    );
    assert_eq!(object("bash", sh, 'f', true, 1), some("L:  echo hi"));
}

#[test]
fn swift_objects() {
    let swift = "class A {\n  func f(a: Int, b: Int) -> Int {\n    return |a + b\n  }\n}\n";
    let method = "  func f(a: Int, b: Int) -> Int {\n    return a + b\n  }";
    assert_eq!(
        object("swift", swift, 'f', false, 1),
        Some(format!("L:{method}"))
    );
    assert_eq!(
        object("swift", swift, 'f', true, 1),
        some("L:    return a + b")
    );
    assert_eq!(
        object("swift", swift, 'c', false, 1),
        Some(format!("L:class A {{\n{method}\n}}"))
    );
    assert_eq!(
        object("swift", swift, 'c', true, 1),
        Some(format!("L:{method}"))
    );
    assert_eq!(
        object("swift", "let f = { (x: Int) in x |+ 1 }\n", 'f', true, 1),
        some("x + 1")
    );
    // tree-sitter-swift wraps parameters in no list node, unlike every other built-in grammar.
    assert_eq!(
        object("swift", "func f(a: Int, |b: Int) {}\n", 'a', true, 1),
        some("b: Int")
    );
    assert_eq!(
        object("swift", "func f(a: Int, |b: Int) {}\n", 'a', false, 1),
        some(", b: Int")
    );
    assert_eq!(
        object("swift", "func f(|a: Int, b: Int) {}\n", 'a', false, 1),
        some("a: Int, ")
    );
}

#[test]
fn an_unclosed_body_is_taken_as_the_parser_ends_it() {
    // The closing brace is missing (the parser puts a zero-wide one at the end): the body is taken as it is, its end
    // on a character boundary (the slice in `object` would fail otherwise).
    let ts = "function f() {\n  let é = |1;\n";
    assert_eq!(
        object("typescript", ts, 'f', true, 1),
        some("{\n  let é = 1;")
    );
    let rust = "impl A {\n    fn f() {\n        let é = |1;\n    }\n";
    assert!(object("rust", rust, 'c', true, 1).is_some());
    // Without even that, the parser finds no function at all.
    assert_eq!(
        object("rust", "fn f() {\n    let é = |1;\n", 'f', true, 1),
        None
    );
}

// Diff colours (`editor/diff/highlight.ts`).

#[test]
fn a_diff_pane_takes_each_rows_colours_from_its_side() {
    let old = side_rope("fn a() {}\nlet x = 1;\n");
    let new = side_rope("fn a() {}\nconst Y: u8 = 2;\n");
    let model = DiffModel::new(DiffSource::compare(&old, &new));
    let pane = unified_pane(&model, None);
    let mut old_h = Highlighter::new("rust", old).expect("rust");
    let mut new_h = Highlighter::new("rust", new).expect("rust");
    let rope = pane.document().rope();
    let line_of = |needle: &str| {
        (0..pane.line_count()).find(|l| rope.line(*l).unwrap_or_default().contains(needle))
    };
    let removed = line_of("let x").expect("the removed line");
    let added = line_of("const Y").expect("the added line");
    let coloured = |spans: &paint::LineSpanList| -> Vec<String> {
        spans
            .iter()
            .flat_map(|(line, spans)| {
                let text = rope.line(*line).unwrap_or_default();
                spans
                    .iter()
                    .map(move |s| format!("{line}:{}:{}", &text[s.from..s.to], token_name(s.token)))
            })
            .collect()
    };
    let mut sides = DiffSides {
        old: Some(&mut old_h),
        new: Some(&mut new_h),
    };
    let found = coloured(&diff_spans(
        &pane,
        &mut sides,
        0,
        pane.line_count(),
        SpanOptions::default(),
    ));
    assert!(
        found.contains(&format!("{removed}:let:keyword")),
        "{found:?}"
    );
    assert!(
        found.contains(&format!("{added}:const:keyword")),
        "{found:?}"
    );
    // A side without a highlighter stays plain.
    let mut only_new = DiffSides {
        old: None,
        new: Some(&mut new_h),
    };
    let spans = diff_spans(
        &pane,
        &mut only_new,
        0,
        pane.line_count(),
        SpanOptions::default(),
    );
    assert!(spans.iter().all(|(line, _)| *line != removed));
    assert!(spans.iter().any(|(line, _)| *line == added));
}

// The tree a highlighter keeps up to date is the tree a fresh parse gives.

#[derive(Debug, Clone)]
enum Act {
    Edit { at: usize, len: usize, text: String },
    Undo,
    Redo,
    Reset(String),
}

fn piece() -> impl Strategy<Value = String> {
    prop::sample::select(vec![
        "fn ", "x", "{", "}", "(", ")", "\n", "\r\n", "\"", "é", "😀", "// c\n", "/*", "*/",
        "let ", ";", " ", "1",
    ])
    .prop_map(str::to_owned)
}

fn act() -> impl Strategy<Value = Act> {
    prop_oneof![
        6 => (0usize..400, 0usize..6, prop::collection::vec(piece(), 0..4))
            .prop_map(|(at, len, parts)| Act::Edit { at, len, text: parts.concat() }),
        1 => Just(Act::Undo),
        1 => Just(Act::Redo),
        1 => prop::collection::vec(piece(), 0..8).prop_map(|parts| Act::Reset(parts.concat())),
    ]
}

/// The position of character `n` (counted in chars) of `doc`, clamped to its end.
fn char_pos(doc: &Document, n: usize) -> crate::Pos {
    let text = doc.rope().text();
    let offset = text.char_indices().nth(n).map_or(text.len(), |(i, _)| i);
    doc.rope().pos_at(offset)
}

fn apply(doc: &mut Document, act: Act) {
    match act {
        Act::Edit { at, len, text } => {
            let start = char_pos(doc, at);
            let end = char_pos(doc, at + len);
            let change = Change {
                range: crate::Range::new(start, end),
                text,
            };
            doc.edit(
                &[change],
                Selection::cursor(start),
                EditKind::Other,
                Millis(0),
            )
            .unwrap();
        }
        Act::Undo => {
            doc.undo().unwrap();
        }
        Act::Redo => {
            doc.redo().unwrap();
        }
        Act::Reset(text) => doc.reset(&text).unwrap(),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn the_followed_tree_equals_a_fresh_parse(acts in prop::collection::vec(act(), 1..25), parse_every in 1usize..4) {
        let mut doc = Document::new("fn main() {\n    let s = \"é\";\n}\n", FOUR);
        let mut h = Highlighter::follow("rust", &mut doc).expect("rust");
        for (k, act) in acts.into_iter().enumerate() {
            apply(&mut doc, act);
            // Update at once (cheap), parse only now and then: edits pile up on an older tree.
            h.update(&mut doc);
            if k % parse_every == 0 {
                h.parse();
            }
        }
        h.update(&mut doc);
        let text = doc.rope().text().to_owned();
        let root = h.tree().expect("parses").root_node();
        prop_assert_eq!(root.to_sexp(), fresh_sexp("rust", &text));
        prop_assert_eq!(root.end_byte(), text.len());
        prop_assert_eq!(h.revision(), doc.revision());
        h.close(&mut doc);
    }
}

// Gaps the review found.

#[test]
fn a_capture_starting_above_the_requested_lines_still_colours_them() {
    let mut h = fixed("rust", "/* a\n b\n c */\nfn f() {}");
    assert_eq!(tokens(&mut h, 1), [" b:comment"]);
}

#[test]
fn svelte_styles_are_css_and_typescript_scripts_typescript() {
    let mut style = fixed("svelte", "<style>\n  a { color: red; }\n</style>\n");
    let line = tokens(&mut style, 1);
    assert!(has(&line, "color:property"), "{line:?}");
    let mut ts = fixed(
        "svelte",
        "<script lang=\"ts\">\n  let x: number = 1;\n</script>\n",
    );
    let line = tokens(&mut ts, 1);
    assert!(has(&line, "number:type"), "{line:?}");
    let mut html = fixed("html", "<style>\n  a { color: red; }\n</style>\n");
    let line = tokens(&mut html, 1);
    assert!(has(&line, "color:property"), "{line:?}");
}

#[test]
fn a_fence_inside_a_list_item_lands_after_its_indent() {
    let mut h = fixed("markdown", "- item\n\n  ```rust\n  fn f() {}\n  ```\n");
    let line = tokens(&mut h, 3);
    assert!(has(&line, "fn:keyword"), "{line:?}");
}

#[test]
fn a_followed_markdown_file_recolours_its_fence_after_edits_and_undo() {
    let mut doc = doc_from("# T\n\n```rust\n|\n```\n");
    let mut h = Highlighter::follow("markdown", &mut doc).expect("markdown");
    let c = ctx();
    let typed = Command::Insert {
        text: "let x = 1;".into(),
        kind: EditKind::Other,
    };
    run(&mut doc, &typed, &c).unwrap();
    h.update(&mut doc);
    assert!(has(&tokens(&mut h, 3), "let:keyword"));
    doc.undo().unwrap();
    h.update(&mut doc);
    assert_eq!(tokens(&mut h, 3), Vec::<String>::new());
    assert!(tokens(&mut h, 0).iter().any(|t| t.ends_with(":heading")));
    h.close(&mut doc);
}

#[test]
fn fence_names_cover_the_c_family() {
    use crate::language_for_name;
    assert_eq!(language_for_name("c++"), Some("cpp"));
    assert_eq!(language_for_name("hpp"), Some("cpp"));
    assert_eq!(language_for_name("h"), Some("c"));
    assert_eq!(language_for_name("tsx"), Some("tsx"));
}

#[test]
fn a_markdown_heading_keeps_a_hash_that_belongs_to_its_name() {
    let out = outline_from_markdown(&Rope::new("# C#\n## Title ##\n# x #"));
    assert_eq!(
        shape(&out, 0),
        ["heading C#", "  heading Title", "heading x"]
    );
}

#[test]
fn an_outline_stops_at_its_limit() {
    let text = (0..outline::MAX_SYMBOLS + 100)
        .map(|i| format!("fn f{i}() {{}}\n"))
        .collect::<Vec<_>>()
        .concat();
    assert_eq!(fixed("rust", &text).outline().len(), outline::MAX_SYMBOLS);
}

#[test]
fn diff_spans_of_an_empty_request_or_of_one_side_only() {
    let old = side_rope("let a = 1;\n");
    let new = side_rope("let b = 2;\n");
    let model = DiffModel::new(DiffSource::compare(&old, &new));
    let pane = unified_pane(&model, None);
    let mut old_h = Highlighter::new("rust", old).expect("rust");
    let mut sides = DiffSides {
        old: Some(&mut old_h),
        new: None,
    };
    assert_eq!(
        diff_spans(&pane, &mut sides, 5, 2, SpanOptions::default()),
        Vec::new()
    );
    let spans = diff_spans(
        &pane,
        &mut sides,
        0,
        pane.line_count(),
        SpanOptions::default(),
    );
    let rope = pane.document().rope();
    assert_ne!(spans, Vec::new());
    assert!(
        spans
            .iter()
            .all(|(line, _)| rope.line(*line).unwrap_or_default().contains("let a"))
    );
}

#[test]
fn closing_a_highlighter_gives_its_bookmark_back() {
    let mut doc = doc_from("fn a() {}|");
    let h = Highlighter::follow("rust", &mut doc).expect("rust");
    h.close(&mut doc);
    // A new follower starts at the end: nothing of the closed one's past is kept for it.
    let c = ctx();
    let typed = Command::Insert {
        text: "x".into(),
        kind: EditKind::Other,
    };
    run(&mut doc, &typed, &c).unwrap();
    let follower = doc.follow();
    assert_eq!(doc.changes_since(&follower), Vec::new());
    doc.unfollow(follower);
}
