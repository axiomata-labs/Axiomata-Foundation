//! Finding every match of a pattern (Axiomata-OS `editor/search/matches.ts`): line by line, or — for a pattern that
//! names a line break — over the whole joined text.
//!
//! Matches are byte spans into [`crate::Rope::text`] (lines joined with `\n`). An empty match counts once per position,
//! and the next one is looked for a whole character further on, as JavaScript's `exec` loop did: `x*` on `ab` matches
//! at 0, 1 and 2, and `a*` on `ba` at 0, then `a`, then at 2.

use fancy_regex::Regex;

use super::pattern::Pattern;
use crate::text::is_word_char;

/// Most matches a search keeps; a search beyond them still counts them, and jumping past them runs it again.
pub const MAX_REPORTED: usize = 100_000;

/// One match, as `[start, end)` byte offsets into the text searched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MatchSpan {
    /// Where the match starts.
    pub start: usize,
    /// Where it ends, exclusive.
    pub end: usize,
}

impl MatchSpan {
    /// The span `[start, end)`.
    #[must_use]
    pub const fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    /// Whether it matched nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.start == self.end
    }
}

/// A search the engine gave up on: a pattern with backreferences or lookaround ran past its backtracking limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SearchError {
    /// The pattern is too expensive on this text.
    TooExpensive,
}

impl std::fmt::Display for SearchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("pattern too expensive")
    }
}

impl std::error::Error for SearchError {}

/// The matches found: the first ones in text order, how many there are in all, and whether that is more than `spans`
/// holds.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AllMatches {
    /// The first matches, sorted by start.
    pub spans: Vec<MatchSpan>,
    /// Every match in the text, kept or not.
    pub count: usize,
    /// More matches exist than `spans` holds.
    pub truncated: bool,
}

/// Every match of `pattern` in `line`, as byte spans of it, at most `limit`.
///
/// # Errors
/// [`SearchError::TooExpensive`] when the engine gave up.
pub fn line_matches(
    line: &str,
    pattern: &Pattern,
    limit: usize,
) -> Result<Vec<MatchSpan>, SearchError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    each_match(line, pattern, |span| {
        out.push(span);
        out.len() < limit
    })?;
    Ok(out)
}

/// Calls `found` with every match of `pattern` in `text`, in order, until it returns `false`.
fn each_match(
    text: &str,
    pattern: &Pattern,
    found: impl FnMut(MatchSpan) -> bool,
) -> Result<(), SearchError> {
    match pattern.word() {
        Some(word) => {
            each_word(text, word, found);
            Ok(())
        }
        None => each_regex_match(text, pattern.regex(), found),
    }
}

/// Calls `found` with every match of `regex` in `text`, in order, until it returns `false`.
fn each_regex_match(
    text: &str,
    regex: &Regex,
    mut found: impl FnMut(MatchSpan) -> bool,
) -> Result<(), SearchError> {
    let mut at = 0;
    loop {
        let Some(m) = regex
            .find_from_pos(text, at)
            .map_err(|_| SearchError::TooExpensive)?
        else {
            return Ok(());
        };
        let span = MatchSpan::new(m.start(), m.end());
        if !found(span) {
            return Ok(());
        }
        at = if span.is_empty() {
            // An empty match must not match at the same place forever: on to the next character.
            match text[span.end..].chars().next() {
                Some(ch) => span.end + ch.len_utf8(),
                None => return Ok(()),
            }
        } else {
            span.end
        };
    }
}

/// [`each_regex_match`] for a whole word of plain text: `word` finds the text, and a place counts only where it starts
/// and ends a word, as `\<`…`\>` require. A place that does not is passed by one character, since the next match may
/// start inside it; the text is never empty, and holds no line break, so `regex` never gives up on it.
fn each_word(text: &str, word: &Regex, mut found: impl FnMut(MatchSpan) -> bool) {
    let mut at = 0;
    while let Ok(Some(m)) = word.find_from_pos(text, at) {
        let span = MatchSpan::new(m.start(), m.end());
        if starts_word(text, span.start) && ends_word(text, span.end) {
            if !found(span) {
                return;
            }
            at = span.end;
        } else {
            at = span.start + text[span.start..].chars().next().map_or(1, char::len_utf8);
        }
    }
}

/// Whether a word starts at `at`: a word character there, none before it.
fn starts_word(text: &str, at: usize) -> bool {
    text[at..].chars().next().is_some_and(is_word_char)
        && !text[..at].chars().next_back().is_some_and(is_word_char)
}

/// Whether a word ends at `at`: a word character before it, none there.
fn ends_word(text: &str, at: usize) -> bool {
    text[..at].chars().next_back().is_some_and(is_word_char)
        && !text[at..].chars().next().is_some_and(is_word_char)
}

/// Every match of `pattern` in `text` (lines joined with `\n`): over the whole text if the pattern
/// [spans lines](Pattern::spans_lines), else line by line so a match never reaches across a break. Only the first
/// `limit` are kept, but the count runs to the end.
///
/// # Errors
/// [`SearchError::TooExpensive`] when the engine gave up on some line (or the text).
pub fn all_matches(text: &str, pattern: &Pattern, limit: usize) -> Result<AllMatches, SearchError> {
    let mut out = AllMatches::default();
    let mut add = |span: MatchSpan| {
        if out.count < limit {
            out.spans.push(span);
        }
        out.count += 1;
        true
    };
    // A whole word of plain text holds no line break, and a line break is no word character: over the whole text it
    // finds what it finds line by line, in one pass.
    if pattern.spans_lines() || pattern.word().is_some() {
        each_match(text, pattern, &mut add)?;
    } else {
        let mut line_start = 0;
        for line in text.split('\n') {
            each_match(line, pattern, |s| {
                add(MatchSpan::new(line_start + s.start, line_start + s.end))
            })?;
            line_start += line.len() + 1;
        }
    }
    out.truncated = out.count > limit;
    Ok(out)
}
