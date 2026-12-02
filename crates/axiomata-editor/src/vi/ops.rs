//! What Vi's operators and editing commands do to the text (Axiomata-OS `editor/vi/ops.ts`): delete, yank, put,
//! shift, change case, re-indent, join, comment and surround — on a [`Region`] of characters, whole lines, or a column
//! block.
//!
//! Every function makes its changes with one [`Document::edit`], so each is one undo step on its own (or joins the
//! open group of a `c` or an Insert session). Changes are listed bottom to top where there are several, so each stays
//! in the coordinates the one before it left.

use crate::commands::{Command, CommandContext, run};
use crate::detect::IndentKind;
use crate::document::{Change, Document, EditKind};
use crate::error::EditError;
use crate::position::{Pos, Range, Selection};
use crate::rope::Rope;
use crate::text::{
    col_for_display_column, display_column, leading_whitespace, next_grapheme, prev_grapheme,
};

use super::regions::{Region, block_cols};
use super::registers::{RegisterContent, RegisterKind};
use super::scan::{clamp_normal, first_non_blank, line};

/// One replacement of `r` by `text`.
fn change(r: Range, text: impl Into<String>) -> Change {
    Change {
        range: r,
        text: text.into(),
    }
}

/// Applies `changes` as one step and puts a cursor at `at`.
fn edit(
    doc: &mut Document,
    changes: &[Change],
    at: Pos,
    ctx: &CommandContext<'_>,
) -> Result<(), EditError> {
    doc.edit(changes, Selection::cursor(at), EditKind::Other, ctx.now)
}

/// A cursor at `at`.
fn place(doc: &mut Document, at: Pos) {
    doc.set_selection(Selection::cursor(at), false);
}

/// The text a region covers, as a register would hold it.
#[must_use]
pub fn region_content(rope: &Rope, region: &Region, tab_size: usize) -> RegisterContent {
    match *region {
        Region::Char { start, end } => RegisterContent::new(
            rope.slice(Range::new(start, end)).unwrap_or_default(),
            RegisterKind::Char,
        ),
        Region::Line { first, last } => {
            let mut text = rope.lines(first, last).join("\n");
            text.push('\n');
            RegisterContent::new(text, RegisterKind::Line)
        }
        Region::Block {
            first,
            last,
            left,
            right,
        } => {
            let parts: Vec<&str> = rope
                .lines(first, last)
                .into_iter()
                .map(|text| {
                    let (s, e) = block_cols(text, left, right, tab_size);
                    &text[s..e]
                })
                .collect();
            RegisterContent::new(parts.join("\n"), RegisterKind::Block)
        }
    }
}

/// A region as the character ranges it covers, top to bottom.
#[must_use]
pub fn region_spans(rope: &Rope, region: &Region, tab_size: usize) -> Vec<Range> {
    match *region {
        Region::Char { start, end } => vec![Range::new(start, end)],
        Region::Line { first, last } => (first..=last)
            .map(|i| Range::new(Pos::new(i, 0), Pos::new(i, line(rope, i).len())))
            .collect(),
        Region::Block {
            first,
            last,
            left,
            right,
        } => (first..=last)
            .map(|i| {
                let (s, e) = block_cols(line(rope, i), left, right, tab_size);
                Range::new(Pos::new(i, s), Pos::new(i, e))
            })
            .collect(),
    }
}

/// Deletes a region. Lines go with their line break (the last line of the text takes the break before it); the cursor
/// lands where Vim puts it — the start, or the first non-blank of the line that took the deleted lines' place.
///
/// # Errors
/// [`EditError::ReadOnly`] on a read-only document.
pub fn delete_region(
    doc: &mut Document,
    region: &Region,
    ctx: &CommandContext<'_>,
) -> Result<Pos, EditError> {
    match *region {
        Region::Char { start, end } => {
            edit(doc, &[change(Range::new(start, end), "")], start, ctx)?;
            Ok(clamp_normal(doc.rope(), start))
        }
        Region::Line { first, last } => {
            let rope = doc.rope();
            let last_line = rope.line_count() - 1;
            let r = if last < last_line {
                Range::new(Pos::new(first, 0), Pos::new(last + 1, 0))
            } else if first > 0 {
                Range::new(Pos::new(first - 1, line(rope, first - 1).len()), rope.end())
            } else {
                Range::new(Pos::new(0, 0), rope.end())
            };
            let landing = first.min(last_line.saturating_sub(last - first + 1));
            edit(doc, &[change(r, "")], Pos::new(landing, 0), ctx)?;
            let at = clamp_normal(
                doc.rope(),
                Pos::new(landing, first_non_blank(doc.rope(), landing)),
            );
            place(doc, at);
            Ok(at)
        }
        Region::Block {
            first,
            last,
            left,
            right,
        } => {
            let rope = doc.rope();
            let mut changes = Vec::new();
            for i in (first..=last).rev() {
                let (s, e) = block_cols(line(rope, i), left, right, ctx.tab_size);
                if e > s {
                    changes.push(change(Range::new(Pos::new(i, s), Pos::new(i, e)), ""));
                }
            }
            let at = Pos::new(
                first,
                block_cols(line(rope, first), left, right, ctx.tab_size).0,
            );
            edit(doc, &changes, at, ctx)?;
            Ok(clamp_normal(doc.rope(), at))
        }
    }
}

/// How `p`/`P` put a register's content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PutOptions {
    /// `p` (after the cursor, below the line) rather than `P`.
    pub after: bool,
    /// How many times.
    pub count: usize,
    /// `gp`/`gP`: the cursor goes just past the text.
    pub cursor_after: bool,
}

/// Puts register content at `at` and returns where the cursor went.
///
/// # Errors
/// [`EditError::ReadOnly`] on a read-only document.
pub fn put_register(
    doc: &mut Document,
    at: Pos,
    content: &RegisterContent,
    opts: PutOptions,
    ctx: &CommandContext<'_>,
) -> Result<Pos, EditError> {
    let n = opts.count.max(1);
    match content.kind {
        RegisterKind::Line => {
            let body = content.text.strip_suffix('\n').unwrap_or(&content.text);
            let block = vec![body; n].join("\n");
            let lines = block.split('\n').count();
            let first_line = if opts.after {
                let end = Pos::new(at.line, line(doc.rope(), at.line).len());
                edit(
                    doc,
                    &[change(Range::at(end), format!("\n{block}"))],
                    end,
                    ctx,
                )?;
                at.line + 1
            } else {
                let start = Pos::new(at.line, 0);
                edit(
                    doc,
                    &[change(Range::at(start), format!("{block}\n"))],
                    start,
                    ctx,
                )?;
                at.line
            };
            let rope = doc.rope();
            let target = if opts.cursor_after {
                Pos::new((first_line + lines).min(rope.line_count() - 1), 0)
            } else {
                Pos::new(first_line, first_non_blank(rope, first_line))
            };
            place(doc, target);
            Ok(target)
        }
        RegisterKind::Block => put_block(doc, at, &content.text, opts, ctx),
        RegisterKind::Char => {
            let text = content.text.repeat(n);
            let current = line(doc.rope(), at.line);
            let col = if opts.after && !current.is_empty() {
                next_grapheme(current, at.col)
            } else {
                at.col
            };
            let where_ = Pos::new(at.line, col);
            edit(
                doc,
                &[change(Range::at(where_), text.as_str())],
                where_,
                ctx,
            )?;
            let rows: Vec<&str> = text.split('\n').collect();
            let end_line = at.line + rows.len() - 1;
            let end_col = if rows.len() == 1 { col } else { 0 } + rows[rows.len() - 1].len();
            let rope = doc.rope();
            let target = if opts.cursor_after {
                Pos::new(end_line, end_col)
            } else if text.contains('\n') {
                clamp_normal(rope, where_)
            } else {
                // On the last character put.
                clamp_normal(
                    rope,
                    Pos::new(
                        end_line,
                        col.max(prev_grapheme(line(rope, end_line), end_col)),
                    ),
                )
            };
            place(doc, target);
            Ok(target)
        }
    }
}

/// A block put: each line of the block into the next text line at the same display column.
fn put_block(
    doc: &mut Document,
    at: Pos,
    text: &str,
    opts: PutOptions,
    ctx: &CommandContext<'_>,
) -> Result<Pos, EditError> {
    let tab = ctx.tab_size;
    let rope = doc.rope();
    let rows: Vec<&str> = text.split('\n').collect();
    let width = rows
        .iter()
        .map(|r| display_column(r, r.len(), tab))
        .max()
        .unwrap_or(0);
    let current = line(rope, at.line);
    let col = if opts.after && !current.is_empty() {
        next_grapheme(current, at.col)
    } else {
        at.col
    };
    let column = display_column(current, col, tab);
    let mut changes = Vec::new();
    let missing = (at.line + rows.len()).saturating_sub(rope.line_count());
    if missing > 0 {
        changes.push(change(Range::at(rope.end()), "\n".repeat(missing)));
    }
    for (i, row) in rows.iter().enumerate().rev() {
        let l = at.line + i;
        let existing = if l < rope.line_count() {
            line(rope, l)
        } else {
            ""
        };
        let piece = format!(
            "{row}{}",
            " ".repeat(width - display_column(row, row.len(), tab))
        );
        let repeated = piece.repeat(opts.count.max(1));
        let c = col_for_display_column(existing, column, tab);
        let pad = " ".repeat(column.saturating_sub(display_column(existing, existing.len(), tab)));
        let insert_at = c.min(existing.len());
        changes.push(change(Range::at(Pos::new(l, insert_at)), pad + &repeated));
    }
    // The appended line breaks (if any) come first; the rest go bottom to top.
    let target = Pos::new(at.line, col);
    edit(doc, &changes, target, ctx)?;
    place(doc, target);
    Ok(target)
}

/// One indentation level of the document.
fn indent_unit(doc: &Document) -> String {
    let indent = doc.indent();
    match indent.kind {
        IndentKind::Tabs => "\t".to_owned(),
        IndentKind::Spaces => " ".repeat(indent.size),
    }
}

/// `>` and `<`: `levels` indentation levels more (`dir` 1) or less (-1) on lines `first..=last`; blank lines stay.
///
/// # Errors
/// [`EditError::ReadOnly`] on a read-only document.
pub fn shift_lines(
    doc: &mut Document,
    first: usize,
    last: usize,
    outdent: bool,
    levels: usize,
    ctx: &CommandContext<'_>,
) -> Result<(), EditError> {
    let unit = indent_unit(doc);
    let size = doc.indent().size;
    let rope = doc.rope();
    let mut changes = Vec::new();
    for l in (first..=last).rev() {
        let text = line(rope, l);
        if outdent {
            let lead = leading_whitespace(text).as_bytes();
            let mut remove = 0;
            for _ in 0..levels {
                if remove >= lead.len() {
                    break;
                }
                if lead[remove] == b'\t' {
                    remove += 1;
                } else {
                    let mut spaces = 0;
                    while spaces < size && lead.get(remove + spaces) == Some(&b' ') {
                        spaces += 1;
                    }
                    remove += spaces;
                    if spaces == 0 {
                        break;
                    }
                }
            }
            if remove > 0 {
                changes.push(change(Range::new(Pos::new(l, 0), Pos::new(l, remove)), ""));
            }
        } else {
            if text.trim().is_empty() {
                continue;
            }
            changes.push(change(Range::at(Pos::new(l, 0)), unit.repeat(levels)));
        }
    }
    edit(doc, &changes, Pos::new(first, 0), ctx)?;
    let at = Pos::new(first, first_non_blank(doc.rope(), first));
    place(doc, at);
    Ok(())
}

/// How `g~ gu gU` change case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaseChange {
    /// `g~`, `~`: every letter the other way.
    Toggle,
    /// `gu`.
    Lower,
    /// `gU`.
    Upper,
}

fn change_case(text: &str, how: CaseChange) -> String {
    match how {
        CaseChange::Lower => text.to_lowercase(),
        CaseChange::Upper => text.to_uppercase(),
        CaseChange::Toggle => text
            .chars()
            .map(|ch| {
                if ch.to_uppercase().eq(std::iter::once(ch)) {
                    ch.to_lowercase().collect::<String>()
                } else {
                    ch.to_uppercase().collect()
                }
            })
            .collect(),
    }
}

/// `g~ gu gU` (and Visual `~ u U`): the case of a region.
///
/// # Errors
/// [`EditError::ReadOnly`] on a read-only document.
pub fn case_region(
    doc: &mut Document,
    region: &Region,
    how: CaseChange,
    ctx: &CommandContext<'_>,
) -> Result<Pos, EditError> {
    let rope = doc.rope();
    let spans = region_spans(rope, region, ctx.tab_size);
    let mut changes = Vec::new();
    for span in spans.iter().rev() {
        let text = rope.slice(*span).unwrap_or_default();
        let recased = change_case(&text, how);
        if recased != text {
            changes.push(change(*span, recased));
        }
    }
    let start = spans.first().map_or(Pos::default(), |s| s.start);
    edit(doc, &changes, start, ctx)?;
    let at = clamp_normal(doc.rope(), start);
    place(doc, at);
    Ok(start)
}

/// Whether a line opens a block: it ends (blanks aside) with `(`, `[`, `{` or `:`.
fn opens_block(text: &str) -> bool {
    text.trim_end().ends_with(['(', '[', '{', ':'])
}

/// `=`: re-indents lines from the line above them — one level deeper after a line that opens a bracket (or ends with
/// `:`), one level less for a line that starts by closing one. A heuristic for brace languages, not a formatter.
///
/// # Errors
/// [`EditError::ReadOnly`] on a read-only document.
pub fn reindent_lines(
    doc: &mut Document,
    first: usize,
    last: usize,
    ctx: &CommandContext<'_>,
) -> Result<(), EditError> {
    let unit = indent_unit(doc);
    let size = doc.indent().size.max(1);
    let rope = doc.rope();
    let width = |s: &str| display_column(s, s.len(), ctx.tab_size);
    let above = (0..first).rev().find(|&l| !line(rope, l).trim().is_empty());
    let mut level = above.map_or(0, |l| {
        let w = width(leading_whitespace(line(rope, l)));
        // Rounded to the nearest level, halves up, as `Math.round` does.
        (w + size / 2) / size
    });
    let mut opens = above.is_some_and(|l| opens_block(line(rope, l)));
    let mut lines = Vec::new();
    for l in first..=last {
        let text = line(rope, l).trim_start_matches([' ', '\t']);
        if opens {
            level += 1;
        }
        if text.starts_with([')', ']', '}']) {
            level = level.saturating_sub(1);
        }
        lines.push(if text.is_empty() {
            String::new()
        } else {
            unit.repeat(level) + text
        });
        if !text.is_empty() {
            opens = opens_block(text);
        }
    }
    let r = Range::new(Pos::new(first, 0), Pos::new(last, line(rope, last).len()));
    edit(doc, &[change(r, lines.join("\n"))], Pos::new(first, 0), ctx)?;
    let at = Pos::new(first, first_non_blank(doc.rope(), first));
    place(doc, at);
    Ok(())
}

/// `J` (with a space, leading blanks of the next line dropped) and `gJ` (as they are): `count` lines into one.
///
/// # Errors
/// [`EditError::ReadOnly`] on a read-only document.
pub fn join_lines(
    doc: &mut Document,
    first: usize,
    count: usize,
    spaces: bool,
    ctx: &CommandContext<'_>,
) -> Result<Pos, EditError> {
    let rope = doc.rope();
    let last = (rope.line_count() - 1).min(first + count.max(2) - 1);
    if last == first {
        return Ok(doc.selection().head);
    }
    let mut text = line(rope, first).to_owned();
    let mut cursor_col = 0;
    for l in first + 1..=last {
        let next = line(rope, l);
        if !spaces {
            cursor_col = text.len();
            text.push_str(next);
            continue;
        }
        let trimmed = next.trim_start_matches([' ', '\t']);
        let base = text.trim_end_matches([' ', '\t']).to_owned();
        let glue = if trimmed.is_empty() || base.is_empty() || trimmed.starts_with(')') {
            ""
        } else {
            " "
        };
        cursor_col = base.len();
        text = base + glue + trimmed;
    }
    let r = Range::new(Pos::new(first, 0), Pos::new(last, line(rope, last).len()));
    let at = Pos::new(first, cursor_col);
    edit(doc, &[change(r, text)], at, ctx)?;
    let landing = clamp_normal(doc.rope(), at);
    place(doc, landing);
    Ok(landing)
}

/// `gc`: lines `first..=last` commented out, or back in — the normal map's ⌘/.
///
/// # Errors
/// [`EditError::ReadOnly`] on a read-only document.
pub fn comment_lines(
    doc: &mut Document,
    first: usize,
    last: usize,
    ctx: &CommandContext<'_>,
) -> Result<(), EditError> {
    let end = Pos::new(last, line(doc.rope(), last).len());
    doc.set_selection(
        Selection {
            anchor: Pos::new(first, 0),
            head: end,
        },
        false,
    );
    run(doc, &Command::ToggleComment, ctx)?;
    let at = Pos::new(first, first_non_blank(doc.rope(), first));
    place(doc, at);
    Ok(())
}

/// The two halves a surround character adds: `(` pads with spaces, `)` does not (vim-surround).
#[must_use]
pub fn surround_pair(ch: char) -> (String, String) {
    let (open, close) = match ch {
        '(' => ("( ", " )"),
        ')' | 'b' => ("(", ")"),
        '[' => ("[ ", " ]"),
        ']' | 'r' => ("[", "]"),
        '{' => ("{ ", " }"),
        '}' | 'B' => ("{", "}"),
        '<' | '>' | 'a' => ("<", ">"),
        _ => return (ch.to_string(), ch.to_string()),
    };
    (open.to_owned(), close.to_owned())
}

/// `ys` and Visual `S`: the region wrapped in `ch`'s pair; a linewise region gets it on lines of its own.
///
/// # Errors
/// [`EditError::ReadOnly`] on a read-only document.
pub fn surround_region(
    doc: &mut Document,
    region: &Region,
    ch: char,
    ctx: &CommandContext<'_>,
) -> Result<Pos, EditError> {
    let (open, close) = surround_pair(ch);
    let rope = doc.rope();
    match *region {
        Region::Line { first, last } => {
            let indent = leading_whitespace(line(rope, first)).to_owned();
            let end_line = Pos::new(last, line(rope, last).len());
            let start_line = Pos::new(first, 0);
            let changes = [
                change(Range::at(end_line), format!("\n{indent}{}", close.trim())),
                change(Range::at(start_line), format!("{indent}{}\n", open.trim())),
            ];
            edit(doc, &changes, start_line, ctx)?;
            Ok(clamp_normal(doc.rope(), Pos::new(first, indent.len())))
        }
        Region::Block {
            first,
            last,
            left,
            right,
        } => {
            let mut changes = Vec::new();
            for l in (first..=last).rev() {
                let (s, e) = block_cols(line(rope, l), left, right, ctx.tab_size);
                changes.push(change(Range::at(Pos::new(l, e)), close.as_str()));
                changes.push(change(Range::at(Pos::new(l, s)), open.as_str()));
            }
            let at = Pos::new(
                first,
                block_cols(line(rope, first), left, right, ctx.tab_size).0,
            );
            edit(doc, &changes, at, ctx)?;
            Ok(at)
        }
        Region::Char { start, end } => {
            let changes = [
                change(Range::at(end), close),
                change(Range::at(start), open),
            ];
            edit(doc, &changes, start, ctx)?;
            place(doc, start);
            Ok(start)
        }
    }
}

/// `r{char}` `count` times from `at` — `false` if the line is too short, as in Vim. A line break splits the line.
///
/// # Errors
/// [`EditError::ReadOnly`] on a read-only document.
pub fn replace_chars(
    doc: &mut Document,
    at: Pos,
    ch: char,
    count: usize,
    ctx: &CommandContext<'_>,
) -> Result<bool, EditError> {
    let text = line(doc.rope(), at.line);
    let mut end = at.col;
    for _ in 0..count {
        if end >= text.len() {
            return Ok(false);
        }
        end = next_grapheme(text, end);
    }
    let r = Range::new(at, Pos::new(at.line, end));
    if ch == '\n' {
        edit(doc, &[change(r, "\n")], Pos::new(at.line + 1, 0), ctx)?;
        return Ok(true);
    }
    edit(doc, &[change(r, ch.to_string().repeat(count))], at, ctx)?;
    place(
        doc,
        Pos::new(at.line, at.col + ch.len_utf8() * count.saturating_sub(1)),
    );
    Ok(true)
}

/// Visual `r{char}`: every character of the region becomes `ch` (line breaks stay).
///
/// # Errors
/// [`EditError::ReadOnly`] on a read-only document.
pub fn replace_region(
    doc: &mut Document,
    region: &Region,
    ch: char,
    ctx: &CommandContext<'_>,
) -> Result<Pos, EditError> {
    let rope = doc.rope();
    let spans = region_spans(rope, region, ctx.tab_size);
    let mut changes = Vec::new();
    for span in spans.iter().rev() {
        let text = rope.slice(*span).unwrap_or_default();
        changes.push(change(
            *span,
            text.chars()
                .map(|c| if c == '\n' { c } else { ch })
                .collect::<String>(),
        ));
    }
    let start = spans.first().map_or(Pos::default(), |s| s.start);
    edit(doc, &changes, start, ctx)?;
    let at = clamp_normal(doc.rope(), start);
    place(doc, at);
    Ok(start)
}

/// The numbers Ctrl-a/Ctrl-x find: hexadecimal with `0x`, or decimal with an optional `-`.
fn numbers(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'0'
            && matches!(bytes.get(i + 1), Some(b'x' | b'X'))
            && bytes.get(i + 2).is_some_and(u8::is_ascii_hexdigit)
        {
            let end = i
                + 2
                + bytes[i + 2..]
                    .iter()
                    .take_while(|b| b.is_ascii_hexdigit())
                    .count();
            out.push((i, end));
            i = end;
        } else if bytes[i].is_ascii_digit()
            || (bytes[i] == b'-' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            let digits = usize::from(bytes[i] == b'-');
            let end = i
                + digits
                + bytes[i + digits..]
                    .iter()
                    .take_while(|b| b.is_ascii_digit())
                    .count();
            out.push((i, end));
            i = end;
        } else {
            i += 1;
        }
    }
    out
}

/// Ctrl-a / Ctrl-x: adds `delta` to the number at or after the cursor on its line (decimal, `0x` hex, a leading `-`),
/// keeping the width of a hex number. The cursor lands on its last digit; `false` if the line has no number.
///
/// # Errors
/// [`EditError::ReadOnly`] on a read-only document.
pub fn increment_number(
    doc: &mut Document,
    at: Pos,
    delta: i64,
    ctx: &CommandContext<'_>,
) -> Result<bool, EditError> {
    let text = line(doc.rope(), at.line);
    let Some((start, end)) = numbers(text).into_iter().find(|&(_, end)| end > at.col) else {
        return Ok(false);
    };
    let found = &text[start..end];
    let replaced = if let Some(hex) = found
        .get(2..)
        .filter(|_| found.starts_with("0x") || found.starts_with("0X"))
    {
        // A number too large to count with is left alone: the caller rings the bell.
        let Ok(value) = i128::from_str_radix(hex, 16) else {
            return Ok(false);
        };
        let value = value.saturating_add(i128::from(delta)).max(0);
        format!("{}{:0width$x}", &found[..2], value, width = hex.len())
    } else {
        let Ok(value) = found.parse::<i128>() else {
            return Ok(false);
        };
        value.saturating_add(i128::from(delta)).to_string()
    };
    let r = Range::new(Pos::new(at.line, start), Pos::new(at.line, end));
    let cursor = Pos::new(at.line, start + replaced.len() - 1);
    edit(doc, &[change(r, replaced)], cursor, ctx)?;
    Ok(true)
}
