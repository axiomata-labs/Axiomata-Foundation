//! `:s` (Axiomata-OS `editor/vi/substitute.ts`): `:[range]s/pattern/replacement/[g i I & c]`.
//!
//! * Any non-letter, non-digit delimiter works (`:s#a#b#`); `\` before it makes it literal. An empty pattern reuses
//!   the last search.
//! * The replacement knows Vim's atoms: `&` and `\0` (the match), `\1`–`\9`, `~` (the previous replacement), `\r`/`\n`
//!   (a line break), `\t`, `\u` `\l` (next character's case), `\U` `\L` … `\E`/`\e` (case until the end).
//! * `:s` alone repeats the last substitution without its flags; `&` as the first flag keeps them. `c` asks at every
//!   match.
//! * A pattern that names a line break (`\n`) is matched over the range's joined text, so a replacement can join
//!   lines.
//!
//! All of it computes the new text; the machine applies it.

use crate::position::{Pos, Range};
use crate::rope::Rope;
use crate::search::{
    CaseMode, MatchSpan, Pattern, SearchError, all_matches, compile_pattern, line_matches,
};

use super::ex::LineRange;
use super::message::ViMessage;
use super::scan::line;

/// A substitution as typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubstituteSpec {
    /// Empty: the last search pattern.
    pub pattern: String,
    /// The replacement, in Vim's language.
    pub replacement: String,
    /// `g`: every match on a line, not only the first.
    pub global: bool,
    /// Smartcase, or `i`/`I`.
    pub case: CaseMode,
    /// `c`: ask at every match.
    pub confirm: bool,
}

/// The text after `:s`, parsed; for a bare `:s`, the last one again without its flags.
///
/// # Errors
/// [`ViMessage::NoPreviousRegex`] for a bare `:s` with none before, [`ViMessage::LetterDelimiter`], or
/// [`ViMessage::TrailingCharacters`] for an unknown flag.
pub fn parse_substitute(
    args: &str,
    last: Option<&SubstituteSpec>,
) -> Result<SubstituteSpec, ViMessage> {
    let text = args.trim_start();
    if text.chars().all(|c| "&giI".contains(c)) {
        let last = last.ok_or(ViMessage::NoPreviousRegex)?;
        let base = SubstituteSpec {
            global: false,
            case: CaseMode::Smart,
            // Asking at each match stays, as the editor always did.
            ..last.clone()
        };
        return with_flags(base, text, Some(last));
    }
    let Some(delim) = text.chars().next() else {
        return Err(ViMessage::NoPreviousRegex);
    };
    if delim.is_ascii_alphanumeric() || "\\\"|".contains(delim) || delim.is_whitespace() {
        return Err(ViMessage::LetterDelimiter);
    }
    let (pattern, after_pattern) = read_part(text, delim.len_utf8(), delim);
    let spec = |pattern: String, replacement: String| SubstituteSpec {
        pattern,
        replacement,
        global: false,
        case: CaseMode::Smart,
        confirm: false,
    };
    if after_pattern >= text.len() {
        return Ok(spec(pattern, String::new()));
    }
    let (replacement, after_replacement) = read_part(text, after_pattern + delim.len_utf8(), delim);
    let flags = text
        .get(after_replacement + delim.len_utf8()..)
        .unwrap_or("")
        .trim();
    with_flags(spec(pattern, replacement), flags, last)
}

fn with_flags(
    spec: SubstituteSpec,
    flags: &str,
    last: Option<&SubstituteSpec>,
) -> Result<SubstituteSpec, ViMessage> {
    let mut out = spec;
    for (i, flag) in flags.char_indices() {
        match flag {
            '&' if i == 0 => {
                if let Some(last) = last {
                    out.global = last.global;
                    out.case = last.case;
                }
            }
            'g' => out.global = !out.global,
            'i' => out.case = CaseMode::Ignore,
            'I' => out.case = CaseMode::Match,
            'c' => out.confirm = true,
            _ => return Err(ViMessage::TrailingCharacters(flags[i..].to_owned())),
        }
    }
    Ok(out)
}

/// One part of `/pat/rep/` from `start` up to the next unescaped `delim`, and where it ended: `\{delim}` becomes the
/// delimiter itself (escaped again if the pattern language needs it), every other escape is kept for the next stage.
fn read_part(text: &str, start: usize, delim: char) -> (String, usize) {
    let mut out = String::new();
    let mut chars = text[start.min(text.len())..].char_indices();
    while let Some((i, ch)) = chars.next() {
        if ch == delim {
            return (out, start + i);
        }
        if ch == '\\'
            && let Some((_, next)) = chars.next()
        {
            if next == delim {
                if r"\^$.*+?()[]{}|/".contains(delim) {
                    out.push('\\');
                }
                out.push(delim);
            } else {
                out.push('\\');
                out.push(next);
            }
            continue;
        }
        out.push(ch);
    }
    (out, text.len())
}

/// The case `\u` `\l` `\U` `\L` set for what follows.
#[derive(Default)]
struct CaseState {
    one: Option<bool>,
    all: Option<bool>,
}

impl CaseState {
    /// `text` in the case set so far: the whole-run case, and the next character's own once.
    fn apply(&mut self, text: &str, out: &mut String) {
        for ch in text.chars() {
            let upper = self.one.take().or(self.all);
            match upper {
                Some(true) => out.extend(ch.to_uppercase()),
                Some(false) => out.extend(ch.to_lowercase()),
                None => out.push(ch),
            }
        }
    }
}

/// The replacement for one match, whose groups are `groups` (`groups[0]` the whole match), with `~` standing for
/// `previous`.
#[must_use]
pub fn expand_vim_replacement(
    replacement: &str,
    groups: &[Option<&str>],
    previous: &str,
) -> String {
    let mut state = CaseState::default();
    let mut out = String::new();
    let mut chars = replacement.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '&' => state.apply(groups.first().copied().flatten().unwrap_or(""), &mut out),
            '~' => state.apply(previous, &mut out),
            '\\' => match chars.next() {
                None => state.apply("\\", &mut out),
                Some(digit) if digit.is_ascii_digit() => {
                    let index = digit.to_digit(10).map_or(0, |d| d as usize);
                    state.apply(groups.get(index).copied().flatten().unwrap_or(""), &mut out);
                }
                Some('n' | 'r') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('u') => state.one = Some(true),
                Some('l') => state.one = Some(false),
                Some('U') => state.all = Some(true),
                Some('L') => state.all = Some(false),
                Some('E' | 'e') => state.all = None,
                Some(other) => state.apply(&other.to_string(), &mut out),
            },
            other => state.apply(&other.to_string(), &mut out),
        }
    }
    out
}

/// The groups of the match of `pattern` at `span` in `haystack`; the whole match alone if the engine finds it
/// elsewhere.
pub(crate) fn groups_at(
    haystack: &str,
    pattern: &Pattern,
    span: MatchSpan,
) -> Result<Vec<Option<String>>, SearchError> {
    let found = pattern
        .regex()
        .captures_from_pos(haystack, span.start)
        .map_err(|_| SearchError::TooExpensive)?
        .filter(|c| {
            c.get(0)
                .is_some_and(|m| m.start() == span.start && m.end() == span.end)
        });
    Ok(match found {
        Some(captures) => (0..captures.len())
            .map(|i| captures.get(i).map(|m| m.as_str().to_owned()))
            .collect(),
        None => vec![haystack.get(span.start..span.end).map(str::to_owned)],
    })
}

/// [`expand_vim_replacement`] for the match at `span` of `haystack`.
pub(crate) fn replacement_for(
    replacement: &str,
    haystack: &str,
    pattern: &Pattern,
    span: MatchSpan,
    previous: &str,
) -> Result<String, SearchError> {
    let groups = groups_at(haystack, pattern, span)?;
    let borrowed: Vec<Option<&str>> = groups.iter().map(Option::as_deref).collect();
    Ok(expand_vim_replacement(replacement, &borrowed, previous))
}

/// What a substitution did, line by line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Substitution {
    /// Changed lines with their new text, bottom first (so applying them in order keeps line numbers valid).
    pub lines: Vec<(usize, String)>,
    /// Number of replacements.
    pub count: usize,
    /// The last line a replacement happened on — where the cursor goes.
    pub last_line: usize,
}

fn search_failed(e: SearchError, spec: &SubstituteSpec) -> ViMessage {
    match e {
        SearchError::TooExpensive => ViMessage::PatternTooExpensive(spec.pattern.clone()),
    }
}

/// Compiles `spec`'s pattern (already resolved).
///
/// # Errors
/// [`ViMessage::PatternError`] for a pattern that does not compile.
pub fn compile_spec(spec: &SubstituteSpec) -> Result<Pattern, ViMessage> {
    compile_pattern(&spec.pattern, spec.case)
        .map_err(|e| ViMessage::PatternError(e.message().to_owned()))
}

/// Runs `spec` (its pattern already resolved) over `range` line by line.
///
/// # Errors
/// A bad pattern, one too expensive, or [`ViMessage::PatternNotFound`] when nothing matched.
pub fn substitute_lines(
    rope: &Rope,
    range: LineRange,
    spec: &SubstituteSpec,
    previous: &str,
) -> Result<Substitution, ViMessage> {
    let pattern = compile_spec(spec)?;
    let mut lines = Vec::new();
    let mut count = 0;
    let mut last_line = None;
    for l in (range.first..=range.last).rev() {
        let Some((text, n)) = substitute_in_line(line(rope, l), &pattern, spec, previous)
            .map_err(|e| search_failed(e, spec))?
        else {
            continue;
        };
        lines.push((l, text));
        count += n;
        last_line.get_or_insert(l);
    }
    match last_line {
        Some(last_line) => Ok(Substitution {
            lines,
            count,
            last_line,
        }),
        None => Err(ViMessage::PatternNotFound(spec.pattern.clone())),
    }
}

/// One line's substitutions (`spec.global` for every match, else just the first); `None` if none matched.
fn substitute_in_line(
    text: &str,
    pattern: &Pattern,
    spec: &SubstituteSpec,
    previous: &str,
) -> Result<Option<(String, usize)>, SearchError> {
    let limit = if spec.global { usize::MAX } else { 1 };
    let found = line_matches(text, pattern, limit)?;
    if found.is_empty() {
        return Ok(None);
    }
    let mut out = String::new();
    let mut copied = 0;
    for span in &found {
        if span.start < copied {
            continue;
        }
        out.push_str(&text[copied..span.start]);
        out.push_str(&replacement_for(
            &spec.replacement,
            text,
            pattern,
            *span,
            previous,
        )?);
        copied = span.end;
        if span.is_empty() && span.start < text.len() {
            // An empty match: keep the character after it and move on.
            let step = text[span.start..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&text[span.start..span.start + step]);
            copied = span.start + step;
        }
    }
    out.push_str(&text[copied.min(text.len())..]);
    Ok(Some((out, found.len())))
}

/// A `:s` over lines joined into one text: the new text for the whole range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpanningSubstitution {
    /// The range's lines, from the first line's start to the last line's end.
    pub range: Range,
    /// Their new text.
    pub text: String,
    /// Number of replacements.
    pub count: usize,
    /// The line (in the new text) the last replacement starts on — where the cursor goes.
    pub last_line: usize,
}

/// `:s` with a pattern that names a line break: matched over the range's lines joined with `\n`. Without `g`, only the
/// first match starting on each line is replaced, as line by line.
///
/// # Errors
/// A bad pattern, one too expensive, or [`ViMessage::PatternNotFound`] when nothing matched.
pub fn substitute_spanning(
    rope: &Rope,
    lines: LineRange,
    spec: &SubstituteSpec,
    previous: &str,
) -> Result<SpanningSubstitution, ViMessage> {
    let pattern = compile_spec(spec)?;
    let whole = Range::new(
        Pos::new(lines.first, 0),
        Pos::new(lines.last, line(rope, lines.last).len()),
    );
    let text = rope.slice(whole).unwrap_or_default();
    let found = all_matches(&text, &pattern, usize::MAX).map_err(|e| search_failed(e, spec))?;
    let mut out = String::new();
    let mut copied = 0;
    let mut count = 0;
    let mut last_line = None;
    let mut replaced_on = None;
    // Lines counted as the scan goes (matches come in order), so a long range costs one pass.
    let (mut on, mut scanned) = (lines.first, 0);
    let mut out_lines = lines.first;
    for span in &found.spans {
        on += text[scanned..span.start].matches('\n').count();
        scanned = span.start;
        if span.start < copied || (!spec.global && replaced_on == Some(on)) {
            continue;
        }
        let kept = &text[copied..span.start];
        out_lines += kept.matches('\n').count();
        out.push_str(kept);
        last_line = Some(out_lines);
        let replacement = replacement_for(&spec.replacement, &text, &pattern, *span, previous)
            .map_err(|e| search_failed(e, spec))?;
        out_lines += replacement.matches('\n').count();
        out.push_str(&replacement);
        copied = span.end;
        count += 1;
        replaced_on = Some(on);
    }
    let Some(last_line) = last_line else {
        return Err(ViMessage::PatternNotFound(spec.pattern.clone()));
    };
    out.push_str(&text[copied..]);
    Ok(SpanningSubstitution {
        range: whole,
        text: out,
        count,
        last_line,
    })
}
