//! The pattern language of the find bar and Vi's `/` (Axiomata-OS `editor/vi/search.ts` `compilePattern` and
//! `editor/search/find.ts`): a regular expression plus the handful of Vim atoms people type without thinking — `\<`
//! `\>` (word edges), `\c` `\C` (ignore / match case) — with smartcase: a pattern in lower case matches either case,
//! one with a capital matches exactly.
//!
//! The regular expression is `fancy-regex`'s (`rust-core.md` Z2), which keeps backreferences and lookaround; a
//! pattern without them runs on `regex` underneath, in time proportional to the text. Where Rust and JavaScript read
//! the same pattern differently, Rust's meaning holds (Z5): `\d`, `\w` and `\b` are Unicode, so a pattern matches at
//! most more than it did. `\<` and `\>` follow [`crate::text::is_word_char`], the words of ⌥→ and `*`.
//!
//! The find bar's three options (regular expression, match case, whole word) are a way of writing such a pattern, so
//! the last search goes back and forth between the bar and Vi unchanged ([`vi_pattern_for`], [`from_vi_pattern`]).

use std::fmt::{self, Write as _};
use std::sync::LazyLock;

use fancy_regex::{Regex, RegexBuilder};

use crate::text::is_word_char;

/// A capital letter (Unicode's `Lu`), as the find bar has always told a capital in a pattern Vi searched for — not
/// `char::is_uppercase`, which also counts uppercase signs such as `Ⅰ` or `Ⓐ`.
static CAPITAL: LazyLock<regex::Regex> = LazyLock::new(|| {
    // A fixed pattern, checked by the tests: it always compiles.
    regex::Regex::new(r"\p{Lu}")
        .unwrap_or_else(|e| unreachable!("the capital pattern compiles: {e}"))
});

/// The start of a word (`\<`): a word character next, none before — [`is_word_char`] (a letter, a digit, a combining
/// mark or `_`) as character classes.
const WORD_START: &str = r"(?<![\p{L}\p{N}\p{M}_])(?=[\p{L}\p{N}\p{M}_])";

/// The end of a word (`\>`): a word character before, none next.
const WORD_END: &str = r"(?<=[\p{L}\p{N}\p{M}_])(?![\p{L}\p{N}\p{M}_])";

/// Characters a pattern gives a meaning; escaping one of them makes it literal.
const SYNTAX: &str = r"\^$.*+?()[]{}|/";

/// How case is matched: smartcase (Vi's default), or as `:s`'s `i`/`I` flags and the bar's option force it. `\c` or
/// `\C` anywhere in the pattern beat every mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CaseMode {
    /// Without a capital the pattern ignores case; with one it matches case.
    #[default]
    Smart,
    /// Case never matters.
    Ignore,
    /// Case always matters.
    Match,
}

/// A pattern that does not compile, with the regex engine's own message (English, as the JavaScript engine's was).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatternError {
    message: String,
}

impl PatternError {
    /// What the engine said is wrong.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for PatternError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PatternError {}

/// A pattern ready to search with. Cheap to clone and safe to hand to another thread with a rope snapshot.
#[derive(Debug, Clone)]
pub struct Pattern {
    source: String,
    regex: Regex,
    spans_lines: bool,
    key: String,
    /// For a whole word of plain text (`\<foo\>`, the bar's "whole word" on a literal query, Vi's `*`): the text
    /// alone, so the search runs on `regex` and checks the word edges itself instead of backtracking through them.
    word: Option<Regex>,
}

impl Pattern {
    /// The pattern as typed, for `"/`, the history and messages.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The compiled expression.
    #[must_use]
    pub fn regex(&self) -> &Regex {
        &self.regex
    }

    /// Whether the pattern names a line break (`\n`) and is therefore searched over the whole text; any other pattern
    /// is searched line by line, so a match never reaches across a break — `\s` included, as with Vim's `/`.
    #[must_use]
    pub fn spans_lines(&self) -> bool {
        self.spans_lines
    }

    /// What tells two patterns apart: the expression as compiled and its case. Equal keys find equal matches.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The text of a whole-word pattern of plain text, compiled alone; the caller checks the word edges.
    pub(crate) fn word(&self) -> Option<&Regex> {
        self.word.as_ref()
    }

    /// The same pattern searched through its word edges by the engine, for the tests that hold the two ways equal.
    #[cfg(test)]
    pub(crate) fn without_word(mut self) -> Self {
        self.word = None;
        self
    }
}

/// Compiles a Vim-flavoured pattern, or says why it cannot be compiled.
///
/// # Errors
/// [`PatternError`] with the engine's message when the expression is not valid.
pub fn compile_pattern(pattern: &str, mode: CaseMode) -> Result<Pattern, PatternError> {
    let translated = translate(pattern);
    let insensitive = translated.caseless.unwrap_or(match mode {
        CaseMode::Ignore => true,
        CaseMode::Match => false,
        CaseMode::Smart => !translated.has_upper,
    });
    let regex = RegexBuilder::new(&translated.body)
        .case_insensitive(insensitive)
        .build()
        .map_err(|e| PatternError {
            message: e.to_string(),
        })?;
    let key = format!("{}\0{}", u8::from(insensitive), translated.body);
    let word = plain_word(pattern).and_then(|text| {
        RegexBuilder::new(&fancy_regex::escape(&text))
            .case_insensitive(insensitive)
            .build()
            .ok()
    });
    Ok(Pattern {
        source: pattern.to_owned(),
        regex,
        spans_lines: translated.spans_lines,
        key,
        word,
    })
}

/// The text of a pattern that is one whole word of plain text — `\<`, ordinary or escaped characters, `\>`, maybe
/// inside `(?:…)` and with `\c`/`\C` after it — or `None` for any other pattern.
fn plain_word(pattern: &str) -> Option<String> {
    let mut rest = pattern;
    while let Some(head) = rest
        .strip_suffix(r"\c")
        .or_else(|| rest.strip_suffix(r"\C"))
    {
        rest = head;
    }
    let inner = rest.strip_prefix(r"\<")?.strip_suffix(r"\>")?;
    let inner = inner
        .strip_prefix("(?:")
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(inner);
    let mut text = String::new();
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => match chars.next() {
                Some(escaped) if SYNTAX.contains(escaped) => text.push(escaped),
                _ => return None,
            },
            '\n' => return None,
            _ if SYNTAX.contains(ch) => return None,
            _ => text.push(ch),
        }
    }
    (!text.is_empty()).then_some(text)
}

/// A pattern rewritten into `fancy-regex`'s syntax, and what the rewrite learned about it.
struct Translated {
    body: String,
    /// `\c` (`Some(true)`) or `\C` (`Some(false)`), the last one written.
    caseless: Option<bool>,
    /// A capital outside an escape: smartcase then matches case.
    has_upper: bool,
    spans_lines: bool,
}

fn translate(pattern: &str) -> Translated {
    let mut out = Translated {
        body: String::with_capacity(pattern.len() + 16),
        caseless: None,
        has_upper: false,
        spans_lines: false,
    };
    let mut in_class = false;
    let mut chars = pattern.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\'
            && let Some(next) = chars.next()
        {
            match next {
                '<' if !in_class => out.body.push_str(WORD_START),
                '>' if !in_class => out.body.push_str(WORD_END),
                'c' => out.caseless = Some(true),
                'C' => out.caseless = Some(false),
                'n' => {
                    out.spans_lines = true;
                    out.body.push_str(r"\n");
                }
                _ if next.is_ascii_alphanumeric() => {
                    out.body.push('\\');
                    out.body.push(next);
                }
                // Any other escaped character means itself (`\.`, `\/`, Vim's `\=`, `\<` in a class). Written as its
                // code point, it is literal everywhere, inside a class too, whatever the engine makes of punctuation.
                _ => {
                    out.spans_lines |= next == '\n';
                    let _ = write!(out.body, r"\x{{{:x}}}", u32::from(next));
                }
            }
            continue;
        }
        if ch == '[' && !in_class {
            in_class = true;
        } else if ch == ']' && in_class {
            in_class = false;
        }
        out.has_upper |= !ch.to_lowercase().eq(std::iter::once(ch));
        out.spans_lines |= ch == '\n';
        out.body.push(ch);
    }
    out
}

/// The pattern `*` and `#` search for: the word itself, as a whole word, matching case exactly.
#[must_use]
pub fn word_pattern(word: &str) -> String {
    let escaped = escape_pattern(word);
    if word.chars().next().is_some_and(is_word_char) {
        format!(r"\<{escaped}\>\C")
    } else {
        format!(r"{escaped}\C")
    }
}

/// What a query and the find bar's options mean as a pattern, and how a replacement is made.
#[allow(
    clippy::struct_excessive_bools,
    reason = "the bar's four independent switches, each a checkbox of its own"
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FindOptions {
    /// The query is a regular expression; otherwise it is literal text.
    pub regex: bool,
    /// Case matters.
    pub case_sensitive: bool,
    /// Only whole words match.
    pub whole_word: bool,
    /// A replacement keeps the case shape of what it replaces (`foo`→`bar`, `Foo`→`Bar`, `FOO`→`BAR`).
    pub preserve_case: bool,
}

/// `text` with every character a pattern gives a meaning escaped.
#[must_use]
pub fn escape_pattern(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if SYNTAX.contains(ch) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// The query as a pattern in Vi's language, case left to whoever compiles it.
#[must_use]
pub fn find_pattern(query: &str, options: FindOptions) -> String {
    let body = if options.regex {
        query.to_owned()
    } else {
        escape_pattern(query)
    };
    if options.whole_word {
        format!(r"\<(?:{body})\>")
    } else {
        body
    }
}

/// The query compiled as the bar means it — no smartcase, the case option decides; `None` for an empty query.
#[must_use]
pub fn compile_find(query: &str, options: FindOptions) -> Option<Result<Pattern, PatternError>> {
    if query.is_empty() {
        return None;
    }
    let mode = if options.case_sensitive {
        CaseMode::Match
    } else {
        CaseMode::Ignore
    };
    Some(compile_pattern(&find_pattern(query, options), mode))
}

/// The same search as Vi writes it (for `n`, `N` and `/`'s history): the pattern with its case spelled out, since Vi
/// would otherwise apply smartcase.
#[must_use]
pub fn vi_pattern_for(query: &str, options: FindOptions) -> String {
    let case = if options.case_sensitive { r"\C" } else { r"\c" };
    format!("{}{case}", find_pattern(query, options))
}

/// A search Vi made, as the bar shows it: `options` with the pattern taken as a regular expression (not as whole
/// words) whose case follows Vi's smartcase — a capital anywhere matches case. `\c`/`\C` inside it keep working, since
/// the bar compiles the same language. The bar's replacement option stays as it was.
#[must_use]
pub fn from_vi_pattern(pattern: &str, options: FindOptions) -> (String, FindOptions) {
    let options = FindOptions {
        regex: true,
        whole_word: false,
        case_sensitive: CAPITAL.is_match(pattern),
        ..options
    };
    (pattern.to_owned(), options)
}
