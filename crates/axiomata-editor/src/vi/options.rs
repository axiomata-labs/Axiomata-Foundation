//! Vi's `:set` for one open editor (Axiomata-OS `fileapp/viOptions.ts`): the view options a `:set` changes — for this
//! editor only, never written to the editor settings, as in Vim (the gear panel is where settings are kept).
//!
//! `number` and `relativenumber` are two switches over one gutter: both on is hybrid, one of them is absolute or
//! relative, neither hides the numbers.

use crate::layout::GutterMode;

/// What `:set` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SetOption {
    /// `wrap`.
    Wrap,
    /// `number` (`nu`).
    Number,
    /// `relativenumber` (`rnu`).
    RelativeNumber,
    /// `list`.
    List,
}

/// What `:set` does to an option.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SetValue {
    /// `:set {option}`.
    On,
    /// `:set no{option}`.
    Off,
    /// `:set {option}!`.
    Toggle,
}

/// The view options of one editor that `:set` changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ViOptions {
    /// Lines wrap.
    pub wrap: bool,
    /// The gutter's numbers.
    pub line_numbers: GutterMode,
    /// Tabs and trailing blanks are shown.
    pub list: bool,
}

fn flip(current: bool, value: SetValue) -> bool {
    match value {
        SetValue::On => true,
        SetValue::Off => false,
        SetValue::Toggle => !current,
    }
}

/// `options` after `:set {option}`, `:set no{option}` or `:set {option}!`.
#[must_use]
pub fn apply_set(options: ViOptions, option: SetOption, value: SetValue) -> ViOptions {
    match option {
        SetOption::Wrap => ViOptions {
            wrap: flip(options.wrap, value),
            ..options
        },
        SetOption::List => ViOptions {
            list: flip(options.list, value),
            ..options
        },
        SetOption::Number | SetOption::RelativeNumber => {
            let mode = options.line_numbers;
            let mut number = matches!(mode, GutterMode::Absolute | GutterMode::Hybrid);
            let mut relative = matches!(mode, GutterMode::Relative | GutterMode::Hybrid);
            if option == SetOption::Number {
                number = flip(number, value);
            } else {
                relative = flip(relative, value);
            }
            let line_numbers = match (number, relative) {
                (true, true) => GutterMode::Hybrid,
                (true, false) => GutterMode::Absolute,
                (false, true) => GutterMode::Relative,
                (false, false) => GutterMode::Off,
            };
            ViOptions {
                line_numbers,
                ..options
            }
        }
    }
}
