//! Vi's motions (Axiomata-OS `editor/vi/motions.ts`): where the cursor goes, and how an operator treats the stretch it
//! crosses — exclusive (the end is not included), inclusive, or linewise.
//!
//! A motion is a function of the text, the cursor and a little state ([`MotionState`]: the last `f`/`t`, the marks,
//! the goal column). It returns `None` when it cannot move — `f` finds nothing, `k` on the first line — and an
//! operator is then cancelled, as in Vim. Motions are named by the keys that type them (`"w"`, `"gj"`, `"<C-n>"`), as
//! the command grammar ([`super::parse`]) reads them.

use crate::commands::{CommandContext, Motion, vertical_target};
use crate::document::Document;
use crate::fold::FoldRange;
use crate::position::{Pos, Selection};
use crate::rope::Rope;
use crate::text::{col_for_display_column, display_column, next_grapheme, prev_grapheme};

use super::scan::{
    CharClass, char_at, clamp_normal, class_at, first_non_blank, is_empty_line, last_char_col,
    line, next_pos, prev_pos,
};

/// The goal column of `$`: every line's end.
pub const GOAL_END: usize = usize::MAX;

/// Which folds are closed, as motions ask: a closed fold is stepped over as one line, and nothing lands inside one.
pub trait FoldLookup {
    /// The outermost closed fold `line` is the header or a hidden line of, if any.
    fn closed_around(&self, line: usize) -> Option<FoldRange>;
}

/// The closed folds as a list, nested ones included: the outermost one around a line counts.
impl FoldLookup for Vec<FoldRange> {
    fn closed_around(&self, line: usize) -> Option<FoldRange> {
        self.iter()
            .filter(|f| f.start <= line && line <= f.end)
            .min_by_key(|f| f.start)
            .copied()
    }
}

/// Everything a motion may need besides the text.
#[derive(Clone, Copy)]
pub struct ViContext<'a> {
    /// What the normal key map's commands need: tab size, rows, comment prefix, now.
    pub cmd: CommandContext<'a>,
    /// The first line on screen, for `H M L` and scrolling.
    pub viewport_top: usize,
    /// The last line on screen.
    pub viewport_bottom: usize,
    /// The closed folds: `j`/`k` step over one as a line, `dd` takes it whole.
    pub folds: Option<&'a dyn FoldLookup>,
}

impl std::fmt::Debug for ViContext<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ViContext")
            .field("cmd", &self.cmd)
            .field("viewport_top", &self.viewport_top)
            .field("viewport_bottom", &self.viewport_bottom)
            .field("folds", &self.folds.is_some())
            .finish()
    }
}

/// A motion as typed: its name, and the character of `f t F T` or the mark of `'` or `` ` ``.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MotionSpec<'a> {
    /// The keys that name it.
    pub name: &'a str,
    /// The character it takes.
    pub ch: Option<char>,
}

/// Where a motion goes and how an operator takes the stretch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "four independent facts about one motion, as Vim states them"
)]
pub struct MotionResult {
    /// Where to. For a linewise motion that lands on the first non-blank, the column is 0 and `first_non_blank` set.
    pub pos: Pos,
    /// The motion moves by lines.
    pub linewise: bool,
    /// The end is included.
    pub inclusive: bool,
    /// A jump: the position before it goes on the jump list (`''`, Ctrl-o).
    pub jump: bool,
    /// The display column vertical motions keep; [`GOAL_END`] after `$`.
    pub goal: Option<usize>,
    /// The column is the line's first non-blank, resolved by whoever lands there.
    pub first_non_blank: bool,
}

/// What `;` and `,` repeat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FindState {
    /// `f`, `F`, `t` or `T`.
    pub kind: char,
    /// The character looked for.
    pub ch: char,
}

/// The state a motion reads besides the text.
pub struct MotionState<'a> {
    /// What `;` and `,` repeat.
    pub last_find: Option<FindState>,
    /// A mark's position in this document, `None` if unset.
    pub mark: &'a dyn Fn(char) -> Option<Pos>,
    /// The display column `j`/`k` aim for (Vim's curswant), `None` to take the cursor's.
    pub goal: Option<usize>,
}

fn result(p: Pos, inclusive: bool) -> MotionResult {
    MotionResult {
        pos: p,
        linewise: false,
        inclusive,
        jump: false,
        goal: None,
        first_non_blank: false,
    }
}

fn jump(mut r: MotionResult) -> MotionResult {
    r.jump = true;
    r
}

/// A linewise result on `line`, at its first non-blank.
fn line_result(line: usize) -> MotionResult {
    MotionResult {
        pos: Pos::new(line, 0),
        linewise: true,
        inclusive: false,
        jump: false,
        goal: None,
        first_non_blank: true,
    }
}

/// Where `spec` takes the cursor from `from`, `count` times (`None` = no count typed; some motions treat that
/// differently from 1, like `G`).
#[allow(
    clippy::too_many_lines,
    reason = "one arm per motion: the table Vim users read the motions from"
)]
#[must_use]
pub fn motion(
    doc: &mut Document,
    from: Pos,
    spec: MotionSpec<'_>,
    count: Option<usize>,
    ctx: &ViContext<'_>,
    state: &MotionState<'_>,
) -> Option<MotionResult> {
    let n = count.unwrap_or(1).max(1);
    if matches!(spec.name, "gj" | "gk") {
        return Some(display_rows(doc, from, spec.name == "gj", n, ctx));
    }
    let rope = doc.rope();
    let last_line = rope.line_count() - 1;
    let clamp_line = |l: usize| l.min(last_line);
    Some(match spec.name {
        "h" | "<Left>" => {
            if from.col == 0 {
                return None;
            }
            result(Pos::new(from.line, step_cols(rope, from, n, false)), false)
        }
        "l" | "<Right>" => {
            if from.col >= line(rope, from.line).len() {
                return None;
            }
            result(Pos::new(from.line, step_cols(rope, from, n, true)), false)
        }
        "<BS>" => return wrap_step(rope, from, n, false),
        " " => return wrap_step(rope, from, n, true),
        "j" | "<Down>" | "<C-n>" => return vertical(rope, from, n, true, ctx, state),
        "k" | "<Up>" | "<C-p>" => return vertical(rope, from, n, false, ctx, state),
        "w" | "W" => result(
            repeat(n, from, |p| word_forward(rope, p, spec.name == "W")),
            false,
        ),
        "b" | "B" => result(
            repeat(n, from, |p| word_backward(rope, p, spec.name == "B")),
            false,
        ),
        "e" | "E" => result(
            repeat(n, from, |p| word_end(rope, p, spec.name == "E")),
            true,
        ),
        "ge" | "gE" => result(
            repeat(n, from, |p| word_end_backward(rope, p, spec.name == "gE")),
            true,
        ),
        "0" | "<Home>" => result(Pos::new(from.line, 0), false),
        "^" => result(Pos::new(from.line, first_non_blank(rope, from.line)), false),
        "$" | "<End>" => {
            let l = clamp_line(from.line + n - 1);
            let mut r = result(Pos::new(l, last_char_col(rope, l)), true);
            r.goal = Some(GOAL_END);
            r
        }
        "g_" => {
            let l = clamp_line(from.line + n - 1);
            let text = line(rope, l);
            let trimmed = text.trim_end_matches([' ', '\t']);
            let col = if trimmed.is_empty() {
                0
            } else {
                prev_grapheme(trimmed, trimmed.len())
            };
            result(Pos::new(l, col), true)
        }
        "|" => {
            let text = line(rope, from.line);
            result(
                Pos::new(
                    from.line,
                    col_for_display_column(text, n - 1, ctx.cmd.tab_size),
                ),
                false,
            )
        }
        "gg" => jump(line_result(clamp_line(n - 1))),
        // A bare `G` goes to the last shown line; `12G` names a line, and opens a fold hiding it.
        "G" => jump(line_result(match count {
            None => shown(ctx, last_line),
            Some(c) => clamp_line(c.max(1) - 1),
        })),
        "+" | "<CR>" | "<C-m>" => {
            if from.line + n > last_line {
                return None;
            }
            line_result(from.line + n)
        }
        "-" => line_result(from.line.checked_sub(n)?),
        "_" => line_result(clamp_line(from.line + n - 1)),
        "H" => jump(line_result(shown_from(
            rope,
            ctx,
            ctx.viewport_top,
            n - 1,
            true,
            ctx.viewport_bottom,
        ))),
        "L" => jump(line_result(shown_from(
            rope,
            ctx,
            ctx.viewport_bottom,
            n - 1,
            false,
            ctx.viewport_top,
        ))),
        "M" => jump(line_result(shown(
            ctx,
            clamp_line(usize::midpoint(ctx.viewport_top, ctx.viewport_bottom)),
        ))),
        "}" => jump(result(
            repeat(n, from, |p| paragraph_forward(rope, p)),
            false,
        )),
        "{" => jump(result(
            repeat(n, from, |p| paragraph_backward(rope, p)),
            false,
        )),
        ")" => jump(result(
            repeat(n, from, |p| sentence_forward(rope, p)),
            false,
        )),
        "(" => jump(result(
            repeat(n, from, |p| sentence_backward(rope, p)),
            false,
        )),
        "%" => {
            return match count {
                Some(percent) => percent_line(rope, percent),
                None => match_bracket(rope, from),
            };
        }
        "f" | "F" | "t" | "T" => {
            let kind = spec.name.chars().next()?;
            return find(rope, from, FindState { kind, ch: spec.ch? }, n, false);
        }
        ";" | "," => {
            return find(
                rope,
                from,
                repeated_find(state.last_find?, spec.name == ","),
                n,
                true,
            );
        }
        "'" | "`" => {
            let at = (state.mark)(spec.ch?)?;
            let target = clamp_normal(rope, at);
            if spec.name == "'" {
                jump(line_result(target.line))
            } else {
                jump(result(target, false))
            }
        }
        _ => return None,
    })
}

/// Whether a motion moves by lines for an operator (`dj` deletes two lines).
#[must_use]
pub fn is_linewise_motion(name: &str) -> bool {
    matches!(name, "j" | "k" | "<Up>" | "<Down>" | "<C-p>" | "<C-n>")
}

fn repeat(n: usize, from: Pos, step: impl Fn(Pos) -> Pos) -> Pos {
    (0..n).fold(from, |p, _| step(p))
}

/// `n` graphemes left or right within the line, stopping at its edges.
fn step_cols(rope: &Rope, from: Pos, n: usize, right: bool) -> usize {
    let text = line(rope, from.line);
    let mut col = from.col;
    for _ in 0..n {
        let next = if right {
            next_grapheme(text, col)
        } else {
            prev_grapheme(text, col)
        };
        if next == col {
            break;
        }
        col = next;
    }
    col
}

/// `<BS>` and `<Space>`: like `h`/`l`, but on into the neighbouring line.
fn wrap_step(rope: &Rope, from: Pos, n: usize, forward: bool) -> Option<MotionResult> {
    let mut p = from;
    for _ in 0..n {
        let Some(next) = (if forward {
            next_pos(rope, p)
        } else {
            prev_pos(rope, p)
        }) else {
            break;
        };
        p = next;
        // The line break itself is not a place the cursor stops on.
        let len = line(rope, p.line).len();
        if p.col >= len && len > 0 {
            p = if forward {
                next_pos(rope, p).unwrap_or(p)
            } else {
                Pos::new(p.line, last_char_col(rope, p.line))
            };
        }
    }
    (p != from).then(|| result(p, false))
}

/// `j`/`k`: whole lines, keeping the goal display column (`$` keeps the end).
fn vertical(
    rope: &Rope,
    from: Pos,
    n: usize,
    down: bool,
    ctx: &ViContext<'_>,
    state: &MotionState<'_>,
) -> Option<MotionResult> {
    let target = match ctx.folds {
        Some(folds) => folded_step(rope, from.line, n, down, folds)?,
        None => step_lines(rope, from.line, n, down)?,
    };
    let goal = state
        .goal
        .unwrap_or_else(|| display_column(line(rope, from.line), from.col, ctx.cmd.tab_size));
    let text = line(rope, target);
    let col = if goal == GOAL_END {
        last_char_col(rope, target)
    } else {
        col_for_display_column(text, goal, ctx.cmd.tab_size)
    };
    Some(MotionResult {
        pos: Pos::new(target, col.min(last_char_col(rope, target))),
        linewise: true,
        inclusive: false,
        jump: false,
        goal: Some(goal),
        first_non_blank: false,
    })
}

/// `line`, or the header of the closed fold hiding it: a motion never lands in a fold.
#[must_use]
pub fn shown(ctx: &ViContext<'_>, line: usize) -> usize {
    ctx.folds
        .and_then(|f| f.closed_around(line))
        .map_or(line, |f| f.start)
}

/// `H`/`L`: `n` shown lines from the screen edge `from` (a fold counts as one), not past `limit`.
fn shown_from(
    rope: &Rope,
    ctx: &ViContext<'_>,
    from: usize,
    n: usize,
    down: bool,
    limit: usize,
) -> usize {
    let start = shown(ctx, from.min(rope.line_count() - 1));
    if n == 0 {
        return start;
    }
    let target = match ctx.folds {
        Some(folds) => folded_step(rope, start, n, down, folds).unwrap_or(start),
        None if down => (start + n).min(rope.line_count() - 1),
        None => start.saturating_sub(n),
    };
    if down {
        target.min(shown(ctx, limit))
    } else {
        target.max(limit)
    }
}

/// `n` lines from `from` (clamped with a count; `None` when a single step would leave the text, as in Vim).
fn step_lines(rope: &Rope, from: usize, n: usize, down: bool) -> Option<usize> {
    let last = rope.line_count() - 1;
    if down {
        if from + n > last && n == 1 {
            return None;
        }
        Some((from + n).min(last))
    } else {
        if n > from && n == 1 {
            return None;
        }
        Some(from.saturating_sub(n))
    }
}

/// [`step_lines`], with a closed fold counting as one line — landing on its header.
fn folded_step(
    rope: &Rope,
    from: usize,
    n: usize,
    down: bool,
    folds: &dyn FoldLookup,
) -> Option<usize> {
    let mut at = folds.closed_around(from).map_or(from, |f| f.start);
    for _ in 0..n {
        let edge = if down {
            folds.closed_around(at).map_or(at, |f| f.end)
        } else {
            at
        };
        let next = if down {
            Some(edge + 1).filter(|&l| l < rope.line_count())
        } else {
            edge.checked_sub(1)
        };
        let Some(next) = next else {
            if n == 1 {
                return None;
            }
            break;
        };
        at = folds.closed_around(next).map_or(next, |f| f.start);
    }
    Some(at)
}

/// `gj`/`gk`: screen rows of wrapped lines, through the normal key map's row walk — which moves the document's
/// selection and goal column, so both are put back afterwards; the machine sets the cursor itself.
fn display_rows(
    doc: &mut Document,
    from: Pos,
    down: bool,
    n: usize,
    ctx: &ViContext<'_>,
) -> MotionResult {
    let saved = doc.selection();
    let saved_goal = doc.goal_column();
    doc.set_selection(Selection::cursor(from), true);
    let mut p = from;
    for _ in 0..n {
        p = vertical_target(doc, if down { Motion::Down } else { Motion::Up }, &ctx.cmd)
            .unwrap_or(p);
        doc.set_selection(Selection::cursor(p), true);
    }
    doc.set_selection(saved, true);
    doc.set_goal_column(saved_goal);
    result(clamp_normal(doc.rope(), p), false)
}

/// `w`: the start of the next word (an empty line counts as one).
#[must_use]
pub fn word_forward(rope: &Rope, p: Pos, big: bool) -> Pos {
    let start = class_at(rope, p, big);
    let mut q = Some(p);
    if matches!(start, CharClass::Word | CharClass::Punct) {
        while let Some(at) = q.filter(|&at| class_at(rope, at, big) == start) {
            q = next_pos(rope, at);
        }
    } else if start == CharClass::Empty {
        q = next_pos(rope, p);
    }
    while let Some(at) = q.filter(|&at| class_at(rope, at, big) == CharClass::Blank) {
        q = next_pos(rope, at);
    }
    q.unwrap_or_else(|| rope.end())
}

/// `b`: the start of this or the previous word.
#[must_use]
pub fn word_backward(rope: &Rope, p: Pos, big: bool) -> Pos {
    let mut q = prev_pos(rope, p);
    while let Some(at) = q.filter(|&at| class_at(rope, at, big) == CharClass::Blank) {
        q = prev_pos(rope, at);
    }
    let Some(mut q) = q else {
        return Pos::new(0, 0);
    };
    let cls = class_at(rope, q, big);
    if cls == CharClass::Empty {
        return q;
    }
    while let Some(prev) =
        prev_pos(rope, q).filter(|prev| prev.line == q.line && class_at(rope, *prev, big) == cls)
    {
        q = prev;
    }
    q
}

/// `e`: the end of this or the next word.
#[must_use]
pub fn word_end(rope: &Rope, p: Pos, big: bool) -> Pos {
    let mut q = next_pos(rope, p);
    while let Some(at) =
        q.filter(|&at| matches!(class_at(rope, at, big), CharClass::Blank | CharClass::Empty))
    {
        q = next_pos(rope, at);
    }
    let Some(mut q) = q else {
        return clamp_normal(rope, rope.end());
    };
    let cls = class_at(rope, q, big);
    while let Some(next) =
        next_pos(rope, q).filter(|next| next.line == q.line && class_at(rope, *next, big) == cls)
    {
        q = next;
    }
    q
}

/// `ge`: the end of the previous word.
#[must_use]
pub fn word_end_backward(rope: &Rope, p: Pos, big: bool) -> Pos {
    let cls = class_at(rope, p, big);
    let mut q = Some(p);
    if matches!(cls, CharClass::Word | CharClass::Punct) {
        while let Some(at) = q.filter(|&at| at.line == p.line && class_at(rope, at, big) == cls) {
            q = prev_pos(rope, at);
        }
    } else {
        q = prev_pos(rope, p);
    }
    while let Some(at) = q.filter(|&at| class_at(rope, at, big) == CharClass::Blank) {
        q = prev_pos(rope, at);
    }
    q.unwrap_or_default()
}

/// `}`: the next empty line after this paragraph, or the end of the text.
fn paragraph_forward(rope: &Rope, p: Pos) -> Pos {
    let last = rope.line_count() - 1;
    let mut l = p.line;
    while l < last && is_empty_line(rope, l) {
        l += 1;
    }
    while l < last && !is_empty_line(rope, l) {
        l += 1;
    }
    if is_empty_line(rope, l) {
        Pos::new(l, 0)
    } else {
        rope.end()
    }
}

/// `{`: the empty line before this paragraph, or the start of the text.
fn paragraph_backward(rope: &Rope, p: Pos) -> Pos {
    let mut l = p.line;
    while l > 0 && is_empty_line(rope, l) {
        l -= 1;
    }
    while l > 0 && !is_empty_line(rope, l) {
        l -= 1;
    }
    Pos::new(l, 0)
}

/// Whether a sentence starts at `p`: after `. ! ?` (and closing quotes/brackets) and blanks, or a paragraph.
fn is_sentence_start(rope: &Rope, p: Pos) -> bool {
    match class_at(rope, p, false) {
        CharClass::Empty => return true,
        CharClass::Blank => return false,
        _ => {}
    }
    let mut q = prev_pos(rope, p);
    let mut saw_blank = false;
    while let Some(at) = q {
        match class_at(rope, at, false) {
            CharClass::Empty => return true,
            CharClass::Blank => {
                saw_blank = true;
                q = prev_pos(rope, at);
            }
            _ => break,
        }
    }
    let Some(mut at) = q else {
        return true;
    };
    if !saw_blank {
        return false;
    }
    let mut ch = char_at(rope, at);
    while matches!(ch, ')' | ']' | '"' | '\'') {
        match prev_pos(rope, at) {
            Some(prev) => {
                at = prev;
                ch = char_at(rope, at);
            }
            None => return false,
        }
    }
    matches!(ch, '.' | '!' | '?')
}

/// Whether `q` is a place a sentence motion may stop: on a character, or an empty line.
fn sentence_stop(rope: &Rope, q: Pos) -> bool {
    let len = line(rope, q.line).len();
    (q.col < len || len == 0) && is_sentence_start(rope, q)
}

fn sentence_forward(rope: &Rope, p: Pos) -> Pos {
    let mut q = next_pos(rope, p);
    while let Some(at) = q {
        if sentence_stop(rope, at) {
            return at;
        }
        q = next_pos(rope, at);
    }
    rope.end()
}

fn sentence_backward(rope: &Rope, p: Pos) -> Pos {
    let mut q = prev_pos(rope, p);
    while let Some(at) = q {
        if sentence_stop(rope, at) {
            return at;
        }
        q = prev_pos(rope, at);
    }
    Pos::new(0, 0)
}

/// `N%`: the line `N` percent into the text.
fn percent_line(rope: &Rope, percent: usize) -> Option<MotionResult> {
    if percent > 100 {
        return None;
    }
    let target = (percent * rope.line_count())
        .div_ceil(100)
        .saturating_sub(1);
    Some(jump(line_result(target.min(rope.line_count() - 1))))
}

/// The partner of a bracket and the way to it.
fn pair_of(ch: char) -> Option<(char, bool)> {
    Some(match ch {
        '(' => (')', true),
        '[' => (']', true),
        '{' => ('}', true),
        ')' => ('(', false),
        ']' => ('[', false),
        '}' => ('{', false),
        _ => return None,
    })
}

/// `%`: the first bracket at or after the cursor on this line, and its partner.
fn match_bracket(rope: &Rope, from: Pos) -> Option<MotionResult> {
    let text = line(rope, from.line);
    let offset = text.get(from.col..)?.find(|c| pair_of(c).is_some())?;
    let at = matching_bracket(rope, Pos::new(from.line, from.col + offset))?;
    Some(jump(result(at, true)))
}

/// The bracket matching the one at `p`, counting nested pairs of the same kind.
#[must_use]
pub fn matching_bracket(rope: &Rope, p: Pos) -> Option<Pos> {
    let open = char_at(rope, p);
    let (mate, forward) = pair_of(open)?;
    let mut depth = 0usize;
    let mut q = Some(p);
    while let Some(at) = q {
        let ch = char_at(rope, at);
        if ch == open {
            depth += 1;
        } else if ch == mate {
            depth -= 1;
            if depth == 0 {
                return Some(at);
            }
        }
        q = if forward {
            next_pos(rope, at)
        } else {
            prev_pos(rope, at)
        };
    }
    None
}

/// `;` repeats the last find; `,` repeats it the other way.
fn repeated_find(last: FindState, reverse: bool) -> FindState {
    if !reverse {
        return last;
    }
    let kind = match last.kind {
        'f' => 'F',
        'F' => 'f',
        't' => 'T',
        _ => 't',
    };
    FindState { kind, ch: last.ch }
}

/// `f t F T` within the line: the `n`th character forward or back; `t`/`T` stop one before it. Repeated with `;`, a
/// `t` that already stands right before its character looks past it (`repeat`), or it would never move.
fn find(rope: &Rope, from: Pos, f: FindState, n: usize, repeat: bool) -> Option<MotionResult> {
    let text = line(rope, from.line);
    let forward = matches!(f.kind, 'f' | 't');
    let till = matches!(f.kind, 't' | 'T');
    let next_char = |col: usize| {
        text.get(col..)
            .and_then(|r| r.chars().next())
            .map_or(col + 1, |c| col + c.len_utf8())
    };
    let prev_char = |col: usize| {
        text.get(..col)
            .and_then(|r| r.chars().next_back())
            .map(|c| col - c.len_utf8())
    };
    let mut col = from.col;
    if repeat && till {
        col = if forward {
            next_char(col)
        } else {
            prev_char(col)?
        };
    }
    for _ in 0..n {
        col = if forward {
            let start = next_char(col).min(text.len());
            start + text[start..].find(f.ch)?
        } else {
            text.get(..col)?.rfind(f.ch)?
        };
    }
    if till {
        col = if forward {
            prev_char(col)?
        } else {
            next_char(col)
        };
    }
    if !forward && till && col > from.col {
        return None;
    }
    Some(result(Pos::new(from.line, col), forward))
}

/// The Normal-mode cursor after a motion: on a character, linewise targets at the first non-blank.
#[must_use]
pub fn landing(rope: &Rope, r: &MotionResult) -> Pos {
    clamp_normal(rope, resolve(rope, r))
}

/// Where a motion's result lands before clamping: its position, or the first non-blank of its line.
#[must_use]
pub fn resolve(rope: &Rope, r: &MotionResult) -> Pos {
    if r.first_non_blank {
        Pos::new(r.pos.line, first_non_blank(rope, r.pos.line))
    } else {
        r.pos
    }
}
