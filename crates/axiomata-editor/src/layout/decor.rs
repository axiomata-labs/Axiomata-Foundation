//! What a surface draws for a line beyond its text (Axiomata-OS `editor/decorations.ts`, the second half;
//! `docs/plans/rust-core.md` L9, D3, D8): a colour across the row, the gutter's own label instead of the line number,
//! marked stretches, a label on a row that has no text of its own, and buttons. The diff view fills them today, a git
//! gutter in the editor later.
//!
//! Nothing here is a sentence. A label or a button is a code ([`Label`], [`LineAction`]) that the surface turns into
//! words from its catalog, so the core never decides a language. Only the gutter's signs and numbers are text, and
//! [`gutter_text`] sets them, so their width is decided in one place.

use std::ops::Range;

/// How a row is coloured, gutter included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DecorKind {
    /// An unchanged line.
    Context,
    /// A line the change added.
    Add,
    /// A line the change removed.
    Remove,
    /// The header row above a hunk (git's `@@ … @@` line).
    HunkHead,
    /// Unchanged lines folded away.
    Fold,
    /// A remark between lines.
    Note,
    /// The empty row opposite a line the other side of a split view lacks.
    Blank,
}

/// What a line's sign in the gutter says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sign {
    /// Unchanged: a space.
    Context,
    /// Added: `+`.
    Add,
    /// Removed: `-`.
    Remove,
}

impl Sign {
    /// The sign as the gutter shows it.
    #[must_use]
    pub const fn as_char(self) -> char {
        match self {
            Self::Context => ' ',
            Self::Add => '+',
            Self::Remove => '-',
        }
    }
}

/// What the gutter shows instead of a line number. Line numbers are zero-based here and shown one-based.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Gutter {
    /// One column for both sides: the base's number, the change's, the sign. A side the line is not on is blank.
    Both {
        /// The line on the base side.
        old: Option<usize>,
        /// The line on the changed side.
        new: Option<usize>,
        /// The line's sign.
        sign: Sign,
    },
    /// One side of a split view: its number and the sign.
    One {
        /// The line on this side.
        line: Option<usize>,
        /// The line's sign.
        sign: Sign,
    },
    /// A hunk's header row: `@@`.
    HunkHead,
    /// Folded lines: `⋯`.
    Fold,
}

/// The gutter's text for `gutter`, each number right-aligned in `digits` characters — the same width on every row,
/// so the gutter does not jump while scrolling.
#[must_use]
pub fn gutter_text(gutter: &Gutter, digits: usize) -> String {
    let num = |line: Option<usize>| match line {
        Some(line) => format!("{:>digits$}", line.saturating_add(1)),
        None => " ".repeat(digits),
    };
    match *gutter {
        Gutter::Both { old, new, sign } => format!("{} {} {}", num(old), num(new), sign.as_char()),
        Gutter::One { line, sign } => format!("{} {}", num(line), sign.as_char()),
        Gutter::HunkHead => "@@".to_owned(),
        Gutter::Fold => "⋯".to_owned(),
    }
}

/// What a mark stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MarkKind {
    /// A word the change added.
    AddWord,
    /// A word the change removed.
    RemoveWord,
}

/// A marked stretch of one line, in bytes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LineMark {
    /// The bytes marked, on character boundaries.
    pub range: Range<usize>,
    /// What it stands for.
    pub kind: MarkKind,
}

/// A remark between lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Note {
    /// The side above has no line break at its end (git's `\ No newline at end of file`).
    NoNewline,
    /// The diff was cut off here: nothing is claimed about the file after it.
    CutOff,
}

/// The text a row without text of its own shows, as a code the surface puts into words.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Label {
    /// A hunk's header line as git wrote it — data, not language.
    HunkHeader(String),
    /// `hidden` unchanged lines folded away, and the enclosing function or heading git named (empty when none).
    Unchanged {
        /// How many lines the fold hides.
        hidden: usize,
        /// What git named after the next hunk's `@@`.
        context: String,
    },
    /// A remark.
    Note(Note),
}

/// How a fold's button opens it (H11).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FoldAction {
    /// A step more above the hunk after the gap.
    Up,
    /// A step more below the hunk before it.
    Down,
    /// The whole gap.
    All,
}

/// What a hunk's button does — the owner's git, never the editor's (D12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HunkAction {
    /// Take the hunk back.
    Discard,
    /// Stage it (the git panel's working-tree diff).
    Stage,
    /// Unstage it (the git panel's staged diff).
    Unstage,
}

/// A button on a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LineAction {
    /// Open part of the unchanged lines of gap `gap`.
    Fold {
        /// The gap, counted from the top.
        gap: usize,
        /// How much to open.
        action: FoldAction,
    },
    /// Act on hunk `hunk`.
    Hunk {
        /// The hunk, counted from the top.
        hunk: usize,
        /// What to do.
        action: HunkAction,
    },
}

/// What a surface draws for one line beyond its text.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LineDecoration {
    /// The row's colour, gutter included.
    pub kind: DecorKind,
    /// The gutter's label in place of the line number; `None` leaves the gutter empty.
    pub gutter: Option<Gutter>,
    /// Marked stretches, in order.
    pub marks: Vec<LineMark>,
    /// The text of a row that has none of its own.
    pub label: Option<Label>,
    /// Buttons, in the order drawn.
    pub actions: Vec<LineAction>,
}

impl LineDecoration {
    /// A row of `kind` with nothing else on it.
    #[must_use]
    pub const fn plain(kind: DecorKind) -> Self {
        Self {
            kind,
            gutter: None,
            marks: Vec::new(),
            label: None,
            actions: Vec::new(),
        }
    }
}

/// The decorations of a whole document. With them, the gutter shows their labels ([`Decorations::gutter_label`]),
/// not line numbers.
pub trait Decorations {
    /// The gutter's width, in cells.
    fn gutter_cells(&self) -> usize;

    /// The width every number in the gutter is right-aligned to.
    fn number_digits(&self) -> usize;

    /// Line `line`'s decoration, if it has one.
    fn line(&self, line: usize) -> Option<&LineDecoration>;

    /// What the gutter shows for line `line`: its decoration's gutter text, or nothing.
    fn gutter_label(&self, line: usize) -> String {
        self.line(line)
            .and_then(|d| d.gutter.as_ref())
            .map_or_else(String::new, |g| gutter_text(g, self.number_digits()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sets_numbers_right_aligned_and_blank_for_a_missing_side() {
        let both = |old, new, sign| Gutter::Both { old, new, sign };
        assert_eq!(
            gutter_text(&both(Some(14), None, Sign::Remove), 2),
            "15    -"
        );
        assert_eq!(gutter_text(&both(None, Some(14), Sign::Add), 2), "   15 +");
        assert_eq!(
            gutter_text(&both(Some(0), Some(0), Sign::Context), 3),
            "  1   1  "
        );
        let one = Gutter::One {
            line: Some(0),
            sign: Sign::Add,
        };
        assert_eq!(gutter_text(&one, 2), " 1 +");
        assert_eq!(gutter_text(&Gutter::HunkHead, 2), "@@");
        assert_eq!(gutter_text(&Gutter::Fold, 2), "⋯");
    }

    #[test]
    fn numbers_the_last_possible_line_without_overflowing() {
        let one = Gutter::One {
            line: Some(usize::MAX),
            sign: Sign::Context,
        };
        assert_eq!(gutter_text(&one, 2), format!("{}  ", usize::MAX));
    }

    struct Two(Vec<LineDecoration>);

    impl Decorations for Two {
        fn gutter_cells(&self) -> usize {
            9
        }
        fn number_digits(&self) -> usize {
            2
        }
        fn line(&self, line: usize) -> Option<&LineDecoration> {
            self.0.get(line)
        }
    }

    #[test]
    fn labels_the_gutter_from_the_decoration_or_leaves_it_empty() {
        let mut fold = LineDecoration::plain(DecorKind::Fold);
        fold.gutter = Some(Gutter::Fold);
        let decos = Two(vec![fold, LineDecoration::plain(DecorKind::Blank)]);
        assert_eq!(decos.gutter_label(0), "⋯");
        assert_eq!(decos.gutter_label(1), "");
        assert_eq!(decos.gutter_label(7), "");
    }
}
