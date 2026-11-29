//! Indentation guides (Axiomata-OS `editor/decorations.ts`, D8, G7): where a guide is drawn in the lines on screen.
//! The other half of that file — a line's colours, marks and buttons for the diff view — comes with the diff step
//! (`docs/plans/rust-core.md` L9).

use std::collections::BTreeMap;

use crate::rope::Rope;
use crate::text::{display_column, leading_whitespace};

/// Lines looked at beyond the visible range to indent a run of blank lines.
const BLANK_LOOKAROUND: usize = 200;

/// Cells of a line's leading blanks.
fn lead_cells(line: &str, tab_size: usize) -> usize {
    display_column(line, leading_whitespace(line).len(), tab_size)
}

/// Indentation guides for lines `first..=last`: the cells (display columns) at which a guide is drawn, one per
/// indentation level of `indent_size` inside the line's leading blanks. A blank line takes the smaller indentation of
/// the nearest non-blank lines around it, so the guides of a block do not break at an empty line in its middle.
/// Lines without a guide are left out.
#[must_use]
pub fn indent_guides(
    rope: &Rope,
    first: usize,
    last: usize,
    indent_size: usize,
    tab_size: usize,
) -> BTreeMap<usize, Vec<usize>> {
    let size = indent_size.max(1);
    let line_count = rope.line_count();
    let text = |i: usize| rope.line(i).unwrap_or_default();
    let nearest = |lines: &mut dyn Iterator<Item = usize>| {
        lines
            .take(BLANK_LOOKAROUND)
            .map(text)
            .find(|t| !t.trim().is_empty())
            .map_or(0, |t| lead_cells(t, tab_size))
    };
    let mut guides = BTreeMap::new();
    for line in first..=last.min(line_count.saturating_sub(1)) {
        let t = text(line);
        let cells = if t.trim().is_empty() {
            let above = nearest(&mut (0..line).rev());
            let below = nearest(&mut (line + 1..line_count));
            above.min(below)
        } else {
            lead_cells(t, tab_size)
        };
        let levels: Vec<usize> = (0..cells).step_by(size).collect();
        if !levels.is_empty() {
            guides.insert(line, levels);
        }
    }
    guides
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_one_guide_per_indentation_level() {
        let rope = Rope::new("fn a() {\n    if x {\n        y();\n    }\n}");
        let guides = indent_guides(&rope, 0, 4, 4, 4);
        assert!(!guides.contains_key(&0));
        assert_eq!(guides[&1], [0]);
        assert_eq!(guides[&2], [0, 4]);
        assert_eq!(guides[&3], [0]);
    }

    #[test]
    fn carries_the_guides_through_a_blank_line_inside_a_block() {
        let rope = Rope::new("{\n    a\n\n    b\n}");
        assert_eq!(indent_guides(&rope, 2, 2, 4, 4)[&2], [0]);
    }

    #[test]
    fn counts_tabs_by_their_width() {
        let rope = Rope::new("a\n\t\tb");
        assert_eq!(indent_guides(&rope, 1, 1, 4, 4)[&1], [0, 4]);
    }

    #[test]
    fn stops_at_the_end_of_the_text() {
        let rope = Rope::new("a\n    b");
        assert_eq!(indent_guides(&rope, 0, 99, 4, 4).len(), 1);
    }
}
