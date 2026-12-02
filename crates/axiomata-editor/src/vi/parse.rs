//! The grammar of a Normal- or Visual-mode command (Axiomata-OS `editor/vi/parse.ts`): `["x][count]` then an
//! operator with a motion or text object, a motion, or a command — `"a3dw`, `2d3w` (six words), `ci(`, `gUiw`, `yss)`.
//!
//! The keys typed so far are parsed from the start on every new key: the answer is a whole command, "not yet" (`d2`
//! waits for its motion) or "never" (`dq`), and "never" throws the keys away as Vim does.
//!
//! The parse also returns the command's keys **without** its counts, so `.` can replay it with a new count (`3.` after
//! `d2w` deletes three words, not six).
//!
//! Operators, motions and commands are named by the keys that type them (`"gU"`, `"<C-r>"`, `"z<CR>"`).

use super::keys::ViKey;
use super::registers::is_register_name;

/// The largest count a command takes (`2d3w` multiplied out); more is taken as this, so a count in a macro from a
/// file cannot ask for more than the machine can do.
pub const MAX_COUNT: usize = 1_000_000;

/// Operators, and the key that doubles each into a linewise command (`dd`, `gUU`, `gcc`).
const OPERATORS: &[(&str, char)] = &[
    ("d", 'd'),
    ("c", 'c'),
    ("y", 'y'),
    (">", '>'),
    ("<", '<'),
    ("=", '='),
    ("g~", '~'),
    ("gu", 'u'),
    ("gU", 'U'),
    ("gc", 'c'),
    ("ys", 's'),
];

/// Motions without an argument.
pub const MOTIONS: &[&str] = &[
    "h", "j", "k", "l", "<Left>", "<Right>", "<Up>", "<Down>", "<BS>", " ", "<C-n>", "<C-p>", "w",
    "W", "b", "B", "e", "E", "ge", "gE", "0", "^", "$", "g_", "|", "gg", "G", "{", "}", "(", ")",
    "%", ";", ",", "H", "M", "L", "+", "-", "_", "<CR>", "<Home>", "<End>", "gj", "gk", "n", "N",
    "*", "#",
    // A search: the pattern is typed on the command line before the motion runs.
    "/", "?",
];

/// Motions that take one more character: `f t F T` and the marks `'` and `` ` ``.
pub const CHAR_MOTIONS: &[char] = &['f', 'F', 't', 'T', '\'', '`'];

/// Text objects after `i`/`a` (the tree-sitter ones `f c a` included).
pub const OBJECTS: &str = "wWsp\"'`()b[]{}B<>tfca";

/// Commands without an argument, in Normal mode.
pub const NORMAL_COMMANDS: &[&str] = &[
    "x",
    "X",
    "s",
    "S",
    "D",
    "C",
    "Y",
    "p",
    "P",
    "gp",
    "gP",
    "J",
    "gJ",
    "~",
    "i",
    "a",
    "I",
    "A",
    "gi",
    "gI",
    "o",
    "O",
    "R",
    "u",
    "<C-r>",
    ".",
    "v",
    "V",
    "<C-v>",
    "gv",
    "<C-a>",
    "<C-x>",
    "<C-o>",
    "<C-i>",
    "<Tab>",
    "zt",
    "zz",
    "zb",
    "z<CR>",
    "z.",
    "z-",
    "<C-e>",
    "<C-y>",
    "<C-d>",
    "<C-u>",
    "<C-f>",
    "<C-b>",
    "<PageDown>",
    "<PageUp>",
    "]c",
    "[c",
    "]d",
    "[d",
    "gd",
    "K",
    "gf",
    "gri",
    "grr",
    "grt",
    "grn",
    "gra",
    "ZZ",
    "ZQ",
    ":",
    "@@",
    "&",
    "<Esc>",
    "<C-[>",
    "<C-c>",
    "gn",
    "gN",
    "zc",
    "zo",
    "za",
    "zR",
    "zM",
];

/// Commands that exist only in Visual mode, or mean something else there.
pub const VISUAL_COMMANDS: &[&str] = &[
    "o", "O", "I", "A", "x", "X", "D", "Y", "C", "S", "R", "s", "J", "gJ", "u", "U", "~", "p", "P",
    "v", "V", "<C-v>", "gv", ":", "<C-a>", "<C-x>", "<Esc>", "<C-[>", "<C-c>", "zt", "zz", "zb",
    "<C-e>", "<C-y>", "<C-d>", "<C-u>", "<C-f>", "<C-b>", "gn", "gN", "gra",
];

/// Commands followed by one character: `r m q @`.
pub const CHAR_COMMANDS: &[char] = &['r', 'm', 'q', '@'];

/// The operators' names, for the shortcut list.
#[must_use]
pub fn operators() -> Vec<&'static str> {
    OPERATORS.iter().map(|(name, _)| *name).collect()
}

/// Which grammar applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ParseMode {
    /// Normal mode.
    Normal,
    /// Any Visual mode: the selection is every operator's target.
    Visual,
}

/// What an operator works on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Target {
    /// A motion (`<visual>` in Visual mode: the selection), with its character.
    Motion {
        /// The motion's keys.
        name: &'static str,
        /// The character of `f t F T '` and `` ` ``.
        ch: Option<char>,
    },
    /// A text object.
    Object {
        /// `i` rather than `a`.
        inner: bool,
        /// The object's key.
        name: char,
    },
    /// `gn` / `gN`: the last search's match under or after (before) the cursor.
    Match {
        /// `gN`.
        backward: bool,
    },
    /// The doubled operator: `dd`, `gUU` — the current line (and count - 1 more).
    Line,
}

/// What the command does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Body {
    /// A motion.
    Motion {
        /// The motion's keys.
        name: &'static str,
        /// Its character.
        ch: Option<char>,
    },
    /// An operator and what it works on.
    Operator {
        /// The operator's keys.
        op: &'static str,
        /// Its target.
        target: Target,
        /// The surround character of `ys`.
        ch: Option<char>,
    },
    /// A command.
    Command {
        /// The command's keys (`vi`/`va` for selecting an object in Visual mode).
        name: &'static str,
        /// Its character (`r`, `m`, `q`, `@`, Visual `S`, `ds`, the first of `cs`, the object of `vi`/`va`).
        ch: Option<char>,
        /// The second character of `cs`.
        ch2: Option<char>,
    },
}

/// A whole command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    /// The register, if one was named.
    pub register: Option<char>,
    /// The product of the counts typed (`2d3w` → 6), `None` if none.
    pub count: Option<usize>,
    /// What it does.
    pub body: Body,
    /// The keys without the counts (and without the register), for `.`.
    pub plain: Vec<ViKey>,
}

/// The answer for the keys so far.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseResult {
    /// The keys begin a command; wait for more.
    Incomplete,
    /// No command begins so: throw the keys away.
    Invalid,
    /// A whole command.
    Done(Parsed),
}

/// What a token lookup found.
enum Token {
    Found(&'static str),
    Incomplete,
    None,
}

/// Reads keys one at a time and remembers which of them were counts or the register.
struct Reader<'k> {
    keys: &'k [ViKey],
    i: usize,
    skipped: Vec<usize>,
}

impl<'k> Reader<'k> {
    fn done(&self) -> bool {
        self.i >= self.keys.len()
    }

    fn peek(&self, offset: usize) -> Option<&'k ViKey> {
        self.keys.get(self.i + offset)
    }

    fn peek_char(&self, offset: usize) -> Option<char> {
        self.peek(offset).and_then(ViKey::char)
    }

    /// A count here (digits, not starting with 0), marking its keys as counts.
    fn count(&mut self) -> Option<usize> {
        let mut value: Option<usize> = None;
        while let Some(ch) = self.peek_char(0) {
            let Some(digit) = ch.to_digit(10) else { break };
            if value.is_none() && digit == 0 {
                break;
            }
            value = Some(
                value
                    .unwrap_or(0)
                    .saturating_mul(10)
                    .saturating_add(digit as usize)
                    .min(MAX_COUNT),
            );
            self.skipped.push(self.i);
            self.i += 1;
        }
        value
    }

    /// The key at `offset` as text for a token (`"d"`, `"<C-r>"`), or `None` for typed text or a command.
    fn key_text(&self, offset: usize) -> Option<String> {
        match self.peek(offset)? {
            ViKey::Char(ch) => Some(ch.to_string()),
            ViKey::Special(special) => Some(special.to_string()),
            ViKey::Text(_) | ViKey::Command(_) => None,
        }
    }

    /// The longest token from `table` here, or [`Token::Incomplete`] when the keys so far are only the start of one
    /// (`g` of `gu`, `gr` of `grr`) and none is whole yet, or [`Token::None`] when none matches.
    fn token(&mut self, table: &[&'static str]) -> Token {
        let mut text = String::new();
        let mut best: Option<(&'static str, usize)> = None;
        let mut longer = false;
        let mut n = 0;
        while let Some(key) = self.key_text(n) {
            text.push_str(&key);
            if let Some(&hit) = table.iter().find(|t| **t == text) {
                best = Some((hit, n + 1));
            }
            longer = table
                .iter()
                .any(|t| t.len() > text.len() && t.starts_with(text.as_str()));
            n += 1;
            if !longer {
                break;
            }
        }
        if let Some((hit, keys)) = best {
            self.i += keys;
            return Token::Found(hit);
        }
        // Every key read and still the start of a longer token: wait for more.
        if longer {
            Token::Incomplete
        } else {
            Token::None
        }
    }

    fn plain(&self) -> Vec<ViKey> {
        self.keys
            .iter()
            .enumerate()
            .filter(|(index, _)| !self.skipped.contains(index))
            .map(|(_, key)| key.clone())
            .collect()
    }

    fn finish(&self, register: Option<char>, count: Option<usize>, body: Body) -> ParseResult {
        if !self.done() {
            return ParseResult::Invalid;
        }
        ParseResult::Done(Parsed {
            register,
            count,
            body,
            plain: self.plain(),
        })
    }
}

fn multiply(a: Option<usize>, b: Option<usize>) -> Option<usize> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.saturating_mul(b).min(MAX_COUNT)),
        (a, None) => a,
        (None, b) => b,
    }
}

fn command(name: &'static str, ch: Option<char>, ch2: Option<char>) -> Body {
    Body::Command { name, ch, ch2 }
}

/// Parses `keys` typed in `mode`. `recording` makes a lone `q` a command (stop recording).
#[must_use]
pub fn parse(keys: &[ViKey], mode: ParseMode, recording: bool) -> ParseResult {
    if keys.is_empty() {
        return ParseResult::Incomplete;
    }
    let mut r = Reader {
        keys,
        i: 0,
        skipped: Vec::new(),
    };
    let mut count = r.count();
    let mut register = None;
    if r.peek_char(0) == Some('"') {
        r.skipped.push(r.i);
        r.i += 1;
        if r.done() {
            return ParseResult::Incomplete;
        }
        let Some(name) = r.peek_char(0).filter(|c| is_register_name(*c)) else {
            return ParseResult::Invalid;
        };
        r.skipped.push(r.i);
        r.i += 1;
        register = Some(name);
        count = multiply(count, r.count());
    }
    if r.done() {
        return ParseResult::Incomplete;
    }
    if r.peek(0).is_some_and(ViKey::is_escape) {
        r.i += 1;
        return r.finish(register, count, command("<Esc>", None, None));
    }
    // A lone `q` while recording stops it; otherwise `q` takes a register.
    if recording && r.peek_char(0) == Some('q') {
        r.i += 1;
        return r.finish(register, count, command("q", None, None));
    }
    let names: Vec<&'static str> = OPERATORS.iter().map(|(name, _)| *name).collect();
    match r.token(&names) {
        Token::Incomplete => ParseResult::Incomplete,
        Token::Found(op) => parse_operator(&mut r, mode, register, count, op),
        Token::None => parse_rest(&mut r, mode, register, count),
    }
}

/// After an operator: `[count]` then a motion, a text object, or the operator's own key again.
fn parse_operator(
    r: &mut Reader<'_>,
    mode: ParseMode,
    register: Option<char>,
    count: Option<usize>,
    op: &'static str,
) -> ParseResult {
    // In Visual mode the selection is the target.
    if mode == ParseMode::Visual {
        if op == "ys" {
            return ParseResult::Invalid;
        }
        let target = Target::Motion {
            name: "<visual>",
            ch: None,
        };
        return r.finish(
            register,
            count,
            Body::Operator {
                op,
                target,
                ch: None,
            },
        );
    }
    let total = multiply(count, r.count());
    if r.done() {
        return ParseResult::Incomplete;
    }
    if r.peek(0).is_some_and(ViKey::is_escape) {
        return ParseResult::Invalid;
    }
    let doubled = OPERATORS
        .iter()
        .find(|(name, _)| *name == op)
        .map(|(_, d)| *d);
    let key = r.peek_char(0);
    let mut op_chars = op.chars();
    let (op_first, op_second) = (op_chars.next(), op_chars.next());
    let two = op_second.is_some();
    // `dd`, `yy`, `gUU`, `gcc`, `yss`; `g~g~`, `gugu`, `gUgU` too.
    if key.is_some() && key == doubled {
        r.i += 1;
        return with_surround_char(r, register, total, op, Target::Line);
    }
    if two
        && key.is_some()
        && key == op_first
        && r.peek_char(1).is_some()
        && r.peek_char(1) == op_second
    {
        r.i += 2;
        return with_surround_char(r, register, total, op, Target::Line);
    }
    if two && key.is_some() && key == op_first && r.i + 1 >= r.keys.len() {
        return ParseResult::Incomplete;
    }
    if let Some(which @ ('i' | 'a')) = key {
        r.i += 1;
        if r.done() {
            return ParseResult::Incomplete;
        }
        let Some(obj) = r.peek_char(0).filter(|c| OBJECTS.contains(*c)) else {
            return ParseResult::Invalid;
        };
        r.i += 1;
        let target = Target::Object {
            inner: which == 'i',
            name: obj,
        };
        return with_surround_char(r, register, total, op, target);
    }
    // `cs` and `ds` (surround) are commands that begin like an operator.
    if (op == "c" || op == "d") && key == Some('s') {
        r.i += 1;
        return surround_command(r, register, total, if op == "c" { "cs" } else { "ds" });
    }
    // `dgn`, `cgN`: the next (previous) match of the last search.
    if key == Some('g') {
        if r.i + 1 >= r.keys.len() {
            return ParseResult::Incomplete;
        }
        if let Some(second @ ('n' | 'N')) = r.peek_char(1) {
            r.i += 2;
            let target = Target::Match {
                backward: second == 'N',
            };
            return with_surround_char(r, register, total, op, target);
        }
    }
    match motion_target(r) {
        MotionTarget::Incomplete => ParseResult::Incomplete,
        MotionTarget::None => ParseResult::Invalid,
        MotionTarget::Found(target) => with_surround_char(r, register, total, op, target),
    }
}

/// `ys{target}{char}`: the surround operator wants one more character.
fn with_surround_char(
    r: &mut Reader<'_>,
    register: Option<char>,
    count: Option<usize>,
    op: &'static str,
    target: Target,
) -> ParseResult {
    if op != "ys" {
        return r.finish(
            register,
            count,
            Body::Operator {
                op,
                target,
                ch: None,
            },
        );
    }
    if r.done() {
        return ParseResult::Incomplete;
    }
    let Some(ch) = r.peek_char(0) else {
        return ParseResult::Invalid;
    };
    r.i += 1;
    r.finish(
        register,
        count,
        Body::Operator {
            op,
            target,
            ch: Some(ch),
        },
    )
}

/// `cs{old}{new}` and `ds{char}`.
fn surround_command(
    r: &mut Reader<'_>,
    register: Option<char>,
    count: Option<usize>,
    name: &'static str,
) -> ParseResult {
    if r.done() {
        return ParseResult::Incomplete;
    }
    let Some(first) = r.peek_char(0) else {
        return ParseResult::Invalid;
    };
    r.i += 1;
    if name == "ds" {
        return r.finish(register, count, command(name, Some(first), None));
    }
    if r.done() {
        return ParseResult::Incomplete;
    }
    let Some(second) = r.peek_char(0) else {
        return ParseResult::Invalid;
    };
    r.i += 1;
    r.finish(register, count, command(name, Some(first), Some(second)))
}

enum MotionTarget {
    Found(Target),
    Incomplete,
    None,
}

/// The `&'static str` naming a character motion.
fn char_motion_name(ch: char) -> &'static str {
    match ch {
        'f' => "f",
        'F' => "F",
        't' => "t",
        'T' => "T",
        '\'' => "'",
        _ => "`",
    }
}

/// A motion target, with its character for `f t F T '` and `` ` ``.
fn motion_target(r: &mut Reader<'_>) -> MotionTarget {
    if let Some(key) = r.peek_char(0).filter(|c| CHAR_MOTIONS.contains(c)) {
        r.i += 1;
        if r.done() {
            return MotionTarget::Incomplete;
        }
        let Some(ch) = r.peek_char(0) else {
            return MotionTarget::None;
        };
        r.i += 1;
        return MotionTarget::Found(Target::Motion {
            name: char_motion_name(key),
            ch: Some(ch),
        });
    }
    match r.token(MOTIONS) {
        Token::Found(name) => MotionTarget::Found(Target::Motion { name, ch: None }),
        Token::Incomplete => MotionTarget::Incomplete,
        Token::None => MotionTarget::None,
    }
}

/// The `&'static str` naming a command with a character.
fn char_command_name(ch: char) -> &'static str {
    match ch {
        'r' => "r",
        'm' => "m",
        'q' => "q",
        _ => "@",
    }
}

/// Everything that is not an operator: a motion, a command, a command with a character.
fn parse_rest(
    r: &mut Reader<'_>,
    mode: ParseMode,
    register: Option<char>,
    count: Option<usize>,
) -> ParseResult {
    let key = r.peek_char(0);
    if let Some(key) = key.filter(|c| CHAR_COMMANDS.contains(c)) {
        r.i += 1;
        if r.done() {
            return ParseResult::Incomplete;
        }
        // `r<CR>` splits the line; otherwise one character.
        let arg = match r.peek(0) {
            Some(ViKey::Special(super::keys::Special::Cr)) => Some('\n'),
            Some(other) => other.char(),
            None => None,
        };
        let Some(arg) = arg else {
            return ParseResult::Invalid;
        };
        r.i += 1;
        return r.finish(
            register,
            count,
            command(char_command_name(key), Some(arg), None),
        );
    }
    if mode == ParseMode::Visual {
        // Visual `S{char}` surrounds the selection; `i`/`a` pick an object to select.
        if key == Some('S') {
            r.i += 1;
            if r.done() {
                return ParseResult::Incomplete;
            }
            let Some(ch) = r.peek_char(0) else {
                return ParseResult::Invalid;
            };
            r.i += 1;
            return r.finish(register, count, command("S", Some(ch), None));
        }
        if let Some(which @ ('i' | 'a')) = key {
            r.i += 1;
            if r.done() {
                return ParseResult::Incomplete;
            }
            let Some(obj) = r.peek_char(0).filter(|c| OBJECTS.contains(*c)) else {
                return ParseResult::Invalid;
            };
            r.i += 1;
            return r.finish(
                register,
                count,
                command(if which == 'i' { "vi" } else { "va" }, Some(obj), None),
            );
        }
    }
    let table: Vec<&'static str> = match mode {
        ParseMode::Visual => VISUAL_COMMANDS
            .iter()
            .chain(NORMAL_COMMANDS)
            .copied()
            .collect(),
        ParseMode::Normal => NORMAL_COMMANDS.to_vec(),
    };
    let saved = r.i;
    match motion_target(r) {
        MotionTarget::Found(Target::Motion { name, ch }) => {
            return r.finish(register, count, Body::Motion { name, ch });
        }
        MotionTarget::Incomplete => {
            // `g` might still be `gv`, `gi` …: try the command table before waiting.
            r.i = saved;
            if !matches!(r.token(&table), Token::Found(_)) {
                return ParseResult::Incomplete;
            }
        }
        MotionTarget::Found(_) | MotionTarget::None => {}
    }
    r.i = saved;
    match r.token(&table) {
        Token::Found(name) => r.finish(register, count, command(name, None, None)),
        Token::Incomplete => ParseResult::Incomplete,
        Token::None => ParseResult::Invalid,
    }
}
