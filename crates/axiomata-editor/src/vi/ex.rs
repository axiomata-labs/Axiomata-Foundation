//! Vi's ex commands (Axiomata-OS `editor/vi/ex.ts`): the `:` line parsed into a line range and a command. What exists
//! — deliberately short:
//!
//! `:w` `:q` `:q!` `:wq` `:x` `:e!` `:{n}` `:s` (and `:&`, `:&&`) `:noh` `:set wrap nu rnu list` (and their `no` forms
//! and `!` toggles), `:g`/`:g!`/`:v` with a command for each matching line, `:d`, `:norm[al]`, and `:format`,
//! `:rename`, `:action` for the language server.
//!
//! Ranges: `%`, `.`, `$`, a number, a mark (`'a`, `'<`, `'>`), each with `+n`/`-n` offsets, one or two joined by `,`
//! (both from the cursor) or `;` (the second from the first). Not there: search addresses (`/pat/`), `:m`, `:t`, `:j`.

use std::sync::LazyLock;

use regex::Regex;

use super::message::ViMessage;
use super::options::{SetOption, SetValue};

/// Lines `first..=last`, zero-based and in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LineRange {
    /// The first line.
    pub first: usize,
    /// The last line.
    pub last: usize,
}

/// One parsed `:` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExCommand {
    /// `:w`, `:wq`, `:x`.
    Write {
        /// And quit.
        quit: bool,
        /// `:x`: write only if changed.
        only_if_changed: bool,
    },
    /// `:q`, `:q!`.
    Quit {
        /// `!`: without saving.
        force: bool,
    },
    /// `:e!`.
    Reload,
    /// `:format`: the file through its formatter.
    Format,
    /// `:rename {name}`: the symbol under the cursor, through the language server.
    Rename(String),
    /// `:action`: the code actions at the cursor.
    Action,
    /// `:{n}`.
    Goto(usize),
    /// `:s` with what follows its name.
    Substitute {
        /// Its lines.
        range: LineRange,
        /// `/pat/rep/flags`.
        args: String,
    },
    /// `:&` repeats the last `:s` without its flags, `:&&` with them.
    RepeatSubstitute {
        /// Its lines.
        range: LineRange,
        /// `:&&`.
        keep_flags: bool,
    },
    /// `:noh`.
    NoHighlight,
    /// `:set`.
    Set {
        /// Which option.
        option: SetOption,
        /// On, off or the other way.
        value: SetValue,
    },
    /// `:g/pat/cmd` runs `command` on each line matching `pattern` (`invert`: each one not matching — `:v`, `:g!`).
    Global {
        /// Its lines.
        range: LineRange,
        /// The pattern; empty for the last search.
        pattern: String,
        /// `:v` or `:g!`.
        invert: bool,
        /// The command for each line.
        command: String,
    },
    /// `:d [x]`: the lines, into register `x` (the unnamed one without).
    Delete {
        /// Its lines.
        range: LineRange,
        /// The register.
        register: Option<char>,
    },
    /// `:norm[al] {keys}`: the keys in Normal mode, on each line of the range (the cursor's line without one).
    Normal {
        /// Its lines, if given.
        range: Option<LineRange>,
        /// The keys, in Vim notation.
        keys: String,
    },
}

/// What a range address can refer to.
pub struct ExContext<'a> {
    /// The cursor's line.
    pub line: usize,
    /// How many lines the text has.
    pub line_count: usize,
    /// A mark's line in this document, `None` if unset.
    pub mark: &'a dyn Fn(char) -> Option<usize>,
}

/// Full names and the shortest abbreviation each accepts, in Tab-completion order.
const COMMANDS: &[(&str, usize)] = &[
    ("write", 1),
    ("wq", 2),
    ("xit", 1),
    ("quit", 1),
    ("edit", 1),
    ("substitute", 1),
    ("nohlsearch", 3),
    ("set", 2),
    ("delete", 1),
    ("normal", 4),
    ("format", 3),
    ("rename", 3),
    ("action", 3),
];

/// `:set`'s options: the full name and the short one.
const OPTIONS: &[(SetOption, &str, &str)] = &[
    (SetOption::Wrap, "wrap", "wrap"),
    (SetOption::Number, "number", "nu"),
    (SetOption::RelativeNumber, "relativenumber", "rnu"),
    (SetOption::List, "list", "list"),
];

/// Every `:` command by its full name — for the shortcut list.
#[must_use]
pub fn ex_command_names() -> Vec<&'static str> {
    COMMANDS.iter().map(|(name, _)| *name).collect()
}

/// A fixed pattern, checked by the tests: it always compiles.
fn fixed(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|e| unreachable!("a fixed ex pattern compiles: {e}"))
}

/// `:s`, `:su`, … `:substitute`, then anything but a letter.
static SUBSTITUTE: LazyLock<Regex> =
    LazyLock::new(|| fixed(r"^s(?:u(?:b(?:s(?:t(?:i(?:t(?:u(?:t(?:e)?)?)?)?)?)?)?)?)?"));

/// `:g` … `:global`, `:v` … `:vglobal`, and an optional `!`.
static GLOBAL: LazyLock<Regex> = LazyLock::new(|| {
    fixed(r"^(g(?:l(?:o(?:b(?:a(?:l)?)?)?)?)?|v(?:g(?:l(?:o(?:b(?:a(?:l)?)?)?)?)?)?)(!?)")
});

/// A command name, a `!`, and the argument.
static NAMED: LazyLock<Regex> = LazyLock::new(|| fixed(r"^([a-zA-Z]+)(!?)\s*(?s:(.*))$"));

/// `:set`'s argument.
static SET_ARG: LazyLock<Regex> = LazyLock::new(|| fixed(r"^(no|inv)?([a-z]+)(!?)$"));

/// A full command name for what was typed (`w`, `wri`, `noh`), or `None`.
fn command_name(typed: &str) -> Option<&'static str> {
    COMMANDS
        .iter()
        .find(|(name, min)| typed.len() >= *min && name.starts_with(typed))
        .map(|(name, _)| *name)
}

/// Parses one `:` line, or says what is wrong with it. `Err(None)` is an empty line: nothing to do.
///
/// # Errors
/// The message for a line that is no valid command.
pub fn parse_ex(line: &str, ctx: &ExContext<'_>) -> Result<ExCommand, Option<ViMessage>> {
    // Only the start: a trailing space can be part of `:normal`'s keys.
    let text = line.trim_start().trim_start_matches(':');
    let (range, rest) = parse_range(text, ctx).map_err(Some)?;
    let body = rest.trim_start();
    // `:{n}` alone: go to that line.
    if body.trim().is_empty() {
        return range.map(|r| ExCommand::Goto(r.last)).ok_or(None);
    }
    let current = range.unwrap_or(LineRange {
        first: ctx.line,
        last: ctx.line,
    });
    if let Some(substitute) = parse_substitute_command(body, current) {
        return Ok(substitute);
    }
    let whole = LineRange {
        first: 0,
        last: ctx.line_count - 1,
    };
    if let Some(global) = parse_global(body, range.unwrap_or(whole)) {
        return global.map_err(Some);
    }
    let not_command = || Some(ViMessage::NotAnEditorCommand(body.to_owned()));
    let caps = NAMED.captures(body).ok_or_else(not_command)?;
    let typed = caps.get(1).map_or("", |m| m.as_str());
    let bang = caps.get(2).is_some_and(|m| m.as_str() == "!");
    let arg = caps.get(3).map_or("", |m| m.as_str());
    let name = command_name(typed).ok_or_else(not_command)?;
    if range.is_some() && !matches!(name, "substitute" | "delete" | "normal") {
        return Err(Some(ViMessage::NoRangeAllowed));
    }
    let bad_arg = || Some(ViMessage::TrailingCharacters(arg.to_owned()));
    match name {
        // Writing elsewhere (`:w other.txt`) is not the editor's; the file app has Save As.
        "write" if arg.is_empty() => Ok(ExCommand::Write {
            quit: false,
            only_if_changed: false,
        }),
        "write" | "format" | "action" => {
            if !arg.is_empty() {
                return Err(bad_arg());
            }
            Ok(if name == "format" {
                ExCommand::Format
            } else {
                ExCommand::Action
            })
        }
        "wq" => Ok(ExCommand::Write {
            quit: true,
            only_if_changed: false,
        }),
        "xit" => Ok(ExCommand::Write {
            quit: true,
            only_if_changed: true,
        }),
        "quit" => Ok(ExCommand::Quit { force: bang }),
        // Only `:e!` — opening files goes through the file app's own ways (⌘O).
        "edit" if bang && arg.is_empty() => Ok(ExCommand::Reload),
        "edit" => Err(Some(ViMessage::OnlyReload)),
        "nohlsearch" => Ok(ExCommand::NoHighlight),
        "set" => parse_set(arg).map_err(Some),
        "delete" => {
            let register = arg.trim();
            let mut chars = register.chars();
            let reg = match (chars.next(), chars.next()) {
                (None, _) => None,
                (Some(c), None) if c.is_ascii_alphanumeric() || "\"_+*-".contains(c) => Some(c),
                _ => return Err(bad_arg()),
            };
            Ok(ExCommand::Delete {
                range: current,
                register: reg,
            })
        }
        "normal" if arg.is_empty() => Err(Some(ViMessage::ArgumentRequired)),
        "normal" => Ok(ExCommand::Normal {
            range,
            keys: arg.to_owned(),
        }),
        "rename" => {
            let new_name = arg.trim();
            if new_name.is_empty() {
                return Err(Some(ViMessage::ArgumentRequired));
            }
            Ok(ExCommand::Rename(new_name.to_owned()))
        }
        _ => Err(not_command()),
    }
}

/// `:s`, `:&` and `:&&`, before the generic name matching: `:s` takes any non-letter as its delimiter, straight after
/// the name (`:s/a/b/`, `:s#a#b#`), which a bare word match cannot express. `None` when `body` is none of them.
fn parse_substitute_command(body: &str, range: LineRange) -> Option<ExCommand> {
    if let Some(m) = SUBSTITUTE.find(body)
        && !body[m.end()..].starts_with(|c: char| c.is_ascii_alphabetic())
    {
        return Some(ExCommand::Substitute {
            range,
            args: body[m.end()..].to_owned(),
        });
    }
    (body == "&" || body == "&&").then(|| ExCommand::RepeatSubstitute {
        range,
        keep_flags: body == "&&",
    })
}

/// `:g/pat/cmd`, `:g!/pat/cmd`, `:v/pat/cmd` (any delimiter but a letter, digit, blank, `"` or `|`); the range is the
/// whole file unless one was given. `None` when `body` is not one of them.
fn parse_global(body: &str, range: LineRange) -> Option<Result<ExCommand, ViMessage>> {
    let caps = GLOBAL.captures(body)?;
    let name = caps.get(1)?;
    let valid = |c: char| !c.is_ascii_alphanumeric() && !c.is_whitespace() && c != '"' && c != '|';
    let mut bang = caps.get(2).is_some_and(|m| m.as_str() == "!");
    let mut text = &body[caps.get(0)?.end()..];
    // `:g!x!d`: no delimiter after the `!`, so the `!` is the delimiter itself.
    if bang && !text.chars().next().is_some_and(valid) {
        bang = false;
        text = &body[name.end()..];
    }
    let delim = text.chars().next().filter(|c| valid(*c))?;
    let invert = name.as_str().starts_with('v') || bang;

    let mut pattern = String::new();
    let mut chars = text[delim.len_utf8()..].char_indices();
    let mut end = text.len();
    while let Some((i, ch)) = chars.next() {
        if ch == delim {
            end = delim.len_utf8() + i + delim.len_utf8();
            break;
        }
        // `\{delim}` is the delimiter itself; every other escape is the pattern's.
        if ch == '\\'
            && let Some((_, next)) = chars.next()
        {
            if next != delim {
                pattern.push('\\');
            }
            pattern.push(next);
        } else {
            pattern.push(ch);
        }
    }
    let command = text.get(end..).unwrap_or("").trim_start();
    if command.trim().is_empty() {
        return Some(Err(ViMessage::GlobalNeedsCommand));
    }
    Some(Ok(ExCommand::Global {
        range,
        pattern,
        invert,
        command: command.to_owned(),
    }))
}

/// `:set wrap`, `:set nowrap`, `:set wrap!`, `:set invwrap`, `:set nu`.
fn parse_set(arg: &str) -> Result<ExCommand, ViMessage> {
    let trimmed = arg.trim();
    let Some(caps) = SET_ARG.captures(trimmed) else {
        return Err(if arg.is_empty() {
            ViMessage::ArgumentRequired
        } else {
            ViMessage::UnknownOption(arg.to_owned())
        });
    };
    let prefix = caps.get(1).map_or("", |m| m.as_str());
    let name = caps.get(2).map_or("", |m| m.as_str());
    let bang = caps.get(3).is_some_and(|m| m.as_str() == "!");
    let option = OPTIONS
        .iter()
        .find(|(_, full, short)| *full == name || *short == name)
        .map(|(option, _, _)| *option)
        .ok_or_else(|| ViMessage::UnknownOption(trimmed.to_owned()))?;
    let value = if prefix == "inv" || bang {
        SetValue::Toggle
    } else if prefix == "no" {
        SetValue::Off
    } else {
        SetValue::On
    };
    Ok(ExCommand::Set { option, value })
}

/// One address: `.`, `$`, `12`, `'a`, and offsets after them; `Ok(None)` when there is none here. The line may be
/// negative (an offset before the first line) until the range is checked.
fn parse_address<'t>(
    text: &'t str,
    ctx: &ExContext<'_>,
) -> Result<Option<(i64, &'t str)>, ViMessage> {
    let mut rest = text;
    let as_line = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
    let mut line: Option<i64> = None;
    if let Some(after) = rest.strip_prefix('.') {
        line = Some(as_line(ctx.line));
        rest = after;
    } else if let Some(after) = rest.strip_prefix('$') {
        line = Some(as_line(ctx.line_count - 1));
        rest = after;
    } else if let Some(after) = rest.strip_prefix('\'') {
        let mut chars = after.chars();
        let name = chars.next().ok_or(ViMessage::InvalidAddress)?;
        line = Some(as_line((ctx.mark)(name).ok_or(ViMessage::MarkNotSet)?));
        rest = chars.as_str();
    } else {
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if digits > 0 {
            let n: i64 = rest[..digits].parse().unwrap_or(i64::MAX);
            line = Some((n - 1).max(0));
            rest = &rest[digits..];
        }
    }
    // `+2`, `-`, `+` after an address, or on their own (relative to the cursor).
    while let Some(sign) = rest.chars().next().filter(|c| *c == '+' || *c == '-') {
        let after = &rest[1..];
        let digits = after.len() - after.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let n: i64 = if digits == 0 {
            1
        } else {
            after[..digits].parse().unwrap_or(i64::MAX)
        };
        let base = line.unwrap_or_else(|| as_line(ctx.line));
        line = Some(if sign == '+' {
            base.saturating_add(n)
        } else {
            base.saturating_sub(n)
        });
        rest = &after[digits..];
    }
    Ok(line.map(|l| (l, rest)))
}

fn parse_range<'t>(
    text: &'t str,
    ctx: &ExContext<'_>,
) -> Result<(Option<LineRange>, &'t str), ViMessage> {
    if let Some(rest) = text.strip_prefix('%') {
        let all = LineRange {
            first: 0,
            last: ctx.line_count - 1,
        };
        return Ok((Some(all), rest));
    }
    let Some((first, mut rest)) = parse_address(text, ctx)? else {
        return Ok((None, text));
    };
    let (mut a, mut b) = (first, first);
    if let Some(sep) = rest.chars().next().filter(|c| *c == ',' || *c == ';') {
        // `;` counts the second address from the first (`5;+2` is 5–7); `,` from the cursor, as in Vim.
        let from_first = ExContext {
            line: usize::try_from(first.max(0)).unwrap_or(0),
            line_count: ctx.line_count,
            mark: ctx.mark,
        };
        let base = if sep == ';' { &from_first } else { ctx };
        let (second, after) = parse_address(&rest[1..], base)?.ok_or(ViMessage::InvalidAddress)?;
        b = second;
        rest = after;
    }
    if a > b {
        std::mem::swap(&mut a, &mut b);
    }
    let count = i64::try_from(ctx.line_count).unwrap_or(i64::MAX);
    if a < 0 || b >= count {
        // `:999` goes to the last line, as in Vim; a range past the end is an error.
        if a == b && rest.trim().is_empty() {
            let line = usize::try_from(a.clamp(0, count - 1)).unwrap_or(0);
            return Ok((
                Some(LineRange {
                    first: line,
                    last: line,
                }),
                rest,
            ));
        }
        return Err(ViMessage::InvalidRange);
    }
    let to_usize = |n: i64| usize::try_from(n).unwrap_or(0);
    Ok((
        Some(LineRange {
            first: to_usize(a),
            last: to_usize(b),
        }),
        rest,
    ))
}

/// `:set`'s prefix and what was typed of an option, if the line is one.
static SET_LINE: LazyLock<Regex> = LazyLock::new(|| fixed(r"^(.*\bse(?:t)?\s+)(no|inv)?([a-z]*)$"));

/// A range, then what was typed of a command name.
static COMMAND_LINE: LazyLock<Regex> = LazyLock::new(|| fixed(r"^([%.$\d',;+-]*)([a-zA-Z]*)$"));

/// Tab completion: every way to finish what was typed, in order — command names at the start (after a range), option
/// names after `set `. The typed prefix is kept; the candidates are whole lines.
#[must_use]
pub fn complete_ex(line: &str) -> Vec<String> {
    if let Some(caps) = SET_LINE.captures(line) {
        let head = caps.get(1).map_or("", |m| m.as_str());
        let prefix = caps.get(2).map_or("", |m| m.as_str());
        let typed = caps.get(3).map_or("", |m| m.as_str());
        let mut names: Vec<&str> = Vec::new();
        for (_, full, short) in OPTIONS {
            for name in [*full, *short] {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        return names
            .into_iter()
            .filter(|n| n.starts_with(typed) && *n != typed)
            .map(|n| format!("{head}{prefix}{n}"))
            .collect();
    }
    let Some(caps) = COMMAND_LINE.captures(line) else {
        return Vec::new();
    };
    let range = caps.get(1).map_or("", |m| m.as_str());
    let typed = caps.get(2).map_or("", |m| m.as_str());
    COMMANDS
        .iter()
        .map(|(name, _)| *name)
        .filter(|n| n.starts_with(typed) && *n != typed)
        .map(|n| format!("{range}{n}"))
        .collect()
}
