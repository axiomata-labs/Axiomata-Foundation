//! What the machine tells the status line (Axiomata-OS `editor/texts.ts`, the Vi part): codes, not sentences — the
//! surface words them (`rust-core.md` W3). Vim's error numbers stay with the surface's wording.

/// A line for the status bar.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ViMessage {
    /// E486: the pattern is nowhere.
    PatternNotFound(String),
    /// E486: the pattern does not compile; the engine's reason.
    PatternError(String),
    /// The pattern backtracks too much on this text.
    PatternTooExpensive(String),
    /// E35: no previous regular expression.
    NoPreviousRegex,
    /// E492: not an editor command.
    NotAnEditorCommand(String),
    /// E481: no range allowed.
    NoRangeAllowed,
    /// E32: only `:e!` (reload) is supported.
    OnlyReload,
    /// E471: argument required.
    ArgumentRequired,
    /// E471: `:g` needs a command.
    GlobalNeedsCommand,
    /// E488: trailing characters.
    TrailingCharacters(String),
    /// E518: unknown option.
    UnknownOption(String),
    /// E20: mark not set.
    MarkNotSet,
    /// E14: invalid address.
    InvalidAddress,
    /// E16: invalid range.
    InvalidRange,
    /// E348: no string under cursor.
    NoStringUnderCursor,
    /// E30: no previous command line.
    NoPreviousCommand,
    /// E37: no write since last change.
    NoWriteSinceChange,
    /// E21: cannot make changes.
    NotModifiable,
    /// E45: `readonly` is set.
    ReadOnlyWrite,
    /// E147: `:global` cannot nest.
    GlobalRecursive,
    /// E146: a substitution cannot be delimited by letters.
    LetterDelimiter,
    /// `:s///c` inside `:g` is not supported.
    ConfirmInGlobal,
    /// Not available in a read-only view.
    NotInReadOnly,
    /// A search went past an end of the file and came round.
    SearchWrapped {
        /// It went past the top (backward) rather than the bottom.
        backward: bool,
    },
    /// `:s///c` asks: replace with this text (line breaks shown as `^M`)?
    ReplaceWith(String),
    /// How many substitutions were made.
    Substitutions(usize),
    /// How many substitutions on how many lines.
    SubstitutionsOnLines {
        /// Substitutions.
        count: usize,
        /// Lines.
        lines: usize,
    },
}

impl ViMessage {
    /// Whether the surface shows it as an error (and the machine rang the bell).
    #[must_use]
    pub fn is_error(&self) -> bool {
        !matches!(
            self,
            Self::SearchWrapped { .. }
                | Self::ReplaceWith(_)
                | Self::Substitutions(_)
                | Self::SubstitutionsOnLines { .. }
        )
    }
}
