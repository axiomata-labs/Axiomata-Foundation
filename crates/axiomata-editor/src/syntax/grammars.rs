//! The grammars and their queries, ready to use (Axiomata-OS `editor/syntax/runtime.ts`; `rust-core.md` Y2, Y3, Y9).
//!
//! Every grammar is built into the program, so nothing is fetched: a language is set up the first time a text in it
//! asks — its highlight and injection queries compiled, its capture names turned into colours — and then shared by
//! every highlighter in the process. A query file that does not fit its grammar (a node type the grammar lacks)
//! would make the whole query fail to compile; such a file is left out and the rest still colours the text. A test
//! makes sure every built-in file does compile.

use std::sync::OnceLock;

use tree_sitter::{Language, Query};

use super::tokens::{SyntaxToken, token_for};
use crate::language::{LANGUAGES, QueryFile, spec_index};

/// The bracket tokens a bracket query looks for; a grammar that lacks one leaves it out.
const BRACKETS: [&str; 6] = ["(", ")", "[", "]", "{", "}"];

/// One language, set up.
pub(crate) struct Grammar {
    /// The editor's name for it.
    pub(crate) id: &'static str,
    /// The grammar.
    pub(crate) language: Language,
    /// Its highlight query and the colour of each of its captures, by capture index.
    pub(crate) highlights: Option<(Query, Vec<Option<SyntaxToken>>)>,
    /// The languages it embeds.
    pub(crate) injections: Option<Injections>,
    /// The bracket tokens it has, each captured.
    pub(crate) brackets: Option<Query>,
}

/// An injection query and the captures that name an embedded stretch and its language.
pub(crate) struct Injections {
    pub(crate) query: Query,
    /// `@injection.content`.
    pub(crate) content: Option<u32>,
    /// `@injection.language`, a node whose text names the language.
    pub(crate) language: Option<u32>,
}

/// Each language of [`LANGUAGES`], set up on first use; `None` when its grammar cannot be used.
static LOADED: [OnceLock<Option<Grammar>>; LANGUAGES.len()] =
    [const { OnceLock::new() }; LANGUAGES.len()];

/// The language `id`, set up once per process; `None` when the editor has no grammar for it.
pub(crate) fn grammar(id: &str) -> Option<&'static Grammar> {
    let index = spec_index(id)?;
    LOADED[index].get_or_init(|| load(index)).as_ref()
}

fn load(index: usize) -> Option<Grammar> {
    let spec = &LANGUAGES[index];
    let language = (spec.grammar)();
    // A grammar built for another tree-sitter would fail here, not in the middle of a parse.
    tree_sitter::Parser::new().set_language(&language).ok()?;
    let highlights = compile(&language, spec.highlights).map(|query| {
        let tokens = query
            .capture_names()
            .iter()
            .map(|name| token_for(name))
            .collect();
        (query, tokens)
    });
    let injections = compile(&language, spec.injections).map(|query| Injections {
        content: query.capture_index_for_name("injection.content"),
        language: query.capture_index_for_name("injection.language"),
        query,
    });
    Some(Grammar {
        id: spec.id,
        brackets: bracket_query(&language),
        language,
        highlights,
        injections,
    })
}

/// The query files that compile against `language`, joined in order; `None` if none do.
fn compile(language: &Language, files: &[QueryFile]) -> Option<Query> {
    let parts: Vec<&str> = files
        .iter()
        .filter(|(_, text)| Query::new(language, text).is_ok())
        .map(|(_, text)| *text)
        .collect();
    if parts.is_empty() {
        return None;
    }
    Query::new(language, &parts.join("\n")).ok()
}

/// A query capturing each bracket token `language` has (not every grammar has all six).
fn bracket_query(language: &Language) -> Option<Query> {
    let patterns: Vec<String> = BRACKETS
        .iter()
        .map(|b| format!("\"{b}\" @bracket"))
        .filter(|pattern| Query::new(language, pattern).is_ok())
        .collect();
    if patterns.is_empty() {
        return None;
    }
    Query::new(language, &patterns.join("\n")).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_built_in_query_file_compiles_against_its_grammar() {
        for spec in &LANGUAGES {
            let language = (spec.grammar)();
            for (path, text) in spec.highlights.iter().chain(spec.injections.iter()) {
                if let Err(err) = Query::new(&language, text) {
                    panic!("{} — {path}: {err}", spec.id);
                }
            }
        }
    }

    #[test]
    fn every_language_sets_up_with_highlights_and_brackets_where_it_has_them() {
        for spec in &LANGUAGES {
            let grammar = grammar(spec.id).unwrap_or_else(|| panic!("{} does not load", spec.id));
            assert_eq!(grammar.id, spec.id);
            assert!(
                grammar.highlights.is_some(),
                "{} has no highlights",
                spec.id
            );
            assert_eq!(
                grammar.injections.is_some(),
                !spec.injections.is_empty(),
                "{}",
                spec.id
            );
        }
        assert!(grammar("rust").unwrap().brackets.is_some());
        assert!(grammar("haskell").is_none());
    }

    #[test]
    fn a_language_is_set_up_once_and_shared() {
        assert!(std::ptr::eq(
            grammar("toml").unwrap(),
            grammar("toml").unwrap()
        ));
    }
}
