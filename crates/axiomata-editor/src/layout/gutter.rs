//! Line numbers in the gutter (Axiomata-OS `editor/gutter.ts`, D6, F6): absolute, relative, or hybrid — the current
//! line absolute, all others relative, which is what Vi's counted motions read best with.

/// What the gutter shows: a numbering, or none (Vi's `:set nonu nornu`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GutterMode {
    /// No numbers.
    Off,
    /// Every line its own number.
    Absolute,
    /// Every line its distance from the cursor's.
    Relative,
    /// The cursor's line absolute, the others relative.
    Hybrid,
}

/// The label for line `line` (zero-based) with the cursor on `cursor_line`. `hidden` lines folded away between the
/// two do not count: a relative number is what `j`/`k` take to get there. A document with decorations (a diff pane)
/// labels its gutter through [`super::Decorations::gutter_label`] instead.
#[must_use]
pub fn line_label(line: usize, cursor_line: usize, mode: GutterMode, hidden: usize) -> String {
    match mode {
        GutterMode::Off => String::new(),
        GutterMode::Absolute => line.saturating_add(1).to_string(),
        GutterMode::Hybrid if line == cursor_line => line.saturating_add(1).to_string(),
        GutterMode::Relative | GutterMode::Hybrid => line
            .abs_diff(cursor_line)
            .saturating_sub(hidden)
            .to_string(),
    }
}

/// Characters the gutter must fit, so it does not jump while scrolling.
#[must_use]
pub fn gutter_digits(line_count: usize, mode: GutterMode) -> usize {
    // Relative labels never exceed the line count either; one width fits all numberings.
    if mode == GutterMode::Off {
        return 0;
    }
    line_count.to_string().len().max(2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use GutterMode::{Absolute, Hybrid, Off, Relative};

    #[test]
    fn numbers_absolutely_relatively_or_hybrid() {
        assert_eq!(line_label(4, 2, Absolute, 0), "5");
        assert_eq!(line_label(4, 2, Relative, 0), "2");
        assert_eq!(line_label(2, 2, Relative, 0), "0");
        assert_eq!(line_label(2, 2, Hybrid, 0), "3");
        assert_eq!(line_label(0, 2, Hybrid, 0), "2");
    }

    #[test]
    fn leaves_folded_lines_out_of_a_relative_number() {
        assert_eq!(line_label(9, 2, Relative, 4), "3");
        assert_eq!(line_label(9, 2, Absolute, 4), "10");
        // Hybrid numbers the cursor's own line absolutely and the others by what j/k take.
        assert_eq!(line_label(2, 2, Hybrid, 0), "3");
        assert_eq!(line_label(0, 9, Hybrid, 4), "5");
        assert_eq!(line_label(9, 2, Off, 4), "");
    }

    #[test]
    fn reserves_room_for_the_largest_number() {
        assert_eq!(gutter_digits(9, Absolute), 2);
        assert_eq!(gutter_digits(12345, Hybrid), 5);
        assert_eq!(gutter_digits(12345, Off), 0);
        assert_eq!(line_label(4, 2, Off, 0), "");
    }

    #[test]
    fn numbers_the_last_possible_line_without_overflowing() {
        assert_eq!(
            line_label(usize::MAX, 0, Absolute, 0),
            usize::MAX.to_string()
        );
        assert_eq!(line_label(0, usize::MAX, Relative, usize::MAX), "0");
    }
}
