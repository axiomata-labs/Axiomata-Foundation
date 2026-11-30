//! Where the protocol's positions meet the editor's (`rust-core.md` P3): the editor counts UTF-8 bytes, a server
//! counts in the encoding agreed on at the handshake — UTF-8 when it can, else the protocol's default, UTF-16 units.
//!
//! A server may name a column inside a character (half a surrogate pair, a byte in the middle of `ü`) or past its
//! line's end, and a line past the text's end; each is taken to the nearest place the text has — never refused, as
//! a server's answer must not fail a whole request over one position.

use crate::position::{Pos, Range};
use crate::rope::Rope;

/// How a server counts columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PositionEncoding {
    /// UTF-8 bytes: the editor's own columns.
    Utf8,
    /// UTF-16 code units: the protocol's default.
    #[default]
    Utf16,
}

impl PositionEncoding {
    /// The name the protocol uses.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Utf8 => "utf-8",
            Self::Utf16 => "utf-16",
        }
    }

    /// The encoding a server named at the handshake; anything else is the protocol's default.
    #[must_use]
    pub fn from_name(name: Option<&str>) -> Self {
        if name == Some("utf-8") {
            Self::Utf8
        } else {
            Self::Utf16
        }
    }
}

/// A position as the protocol has it: a zero-based line and a column in the agreed encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub struct LspPos {
    /// The line.
    pub line: u32,
    /// The column, in the agreed encoding.
    pub character: u32,
}

/// A range as the protocol has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct LspRange {
    /// Where it starts.
    pub start: LspPos,
    /// Where it ends.
    pub end: LspPos,
}

fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn to_usize(n: u32) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

/// The column of byte `col` of `line` in `encoding`; a byte inside a character counts from the character's start,
/// one past the end from the end.
#[must_use]
pub fn protocol_col(line: &str, col: usize, encoding: PositionEncoding) -> u32 {
    let col = floor_boundary(line, col.min(line.len()));
    match encoding {
        PositionEncoding::Utf8 => to_u32(col),
        PositionEncoding::Utf16 => to_u32(line[..col].chars().map(char::len_utf16).sum()),
    }
}

/// The byte column of `line` that column `character` (in `encoding`) names: inside a character it is the
/// character's start, past the line's end the end.
#[must_use]
pub fn byte_col(line: &str, character: u32, encoding: PositionEncoding) -> usize {
    match encoding {
        PositionEncoding::Utf8 => floor_boundary(line, to_usize(character).min(line.len())),
        PositionEncoding::Utf16 => {
            let mut units = 0;
            for (at, ch) in line.char_indices() {
                let next = units + ch.len_utf16();
                if to_usize(character) < next {
                    return at;
                }
                units = next;
            }
            line.len()
        }
    }
}

/// The largest character boundary of `line` at or before byte `col`.
fn floor_boundary(line: &str, mut col: usize) -> usize {
    while col > 0 && !line.is_char_boundary(col) {
        col -= 1;
    }
    col
}

/// `p` of `rope` as the protocol counts it.
#[must_use]
pub fn to_protocol(rope: &Rope, p: Pos, encoding: PositionEncoding) -> LspPos {
    let line = rope.line(p.line).unwrap_or("");
    LspPos {
        line: to_u32(p.line),
        character: protocol_col(line, p.col, encoding),
    }
}

/// `r` of `rope` as the protocol counts it.
#[must_use]
pub fn range_to_protocol(rope: &Rope, r: Range, encoding: PositionEncoding) -> LspRange {
    LspRange {
        start: to_protocol(rope, r.start, encoding),
        end: to_protocol(rope, r.end, encoding),
    }
}

/// The place in `rope` a server's position names: a line past the end is the text's end.
#[must_use]
pub fn from_protocol(rope: &Rope, p: LspPos, encoding: PositionEncoding) -> Pos {
    let line = to_usize(p.line);
    match rope.line(line) {
        Ok(text) => Pos::new(line, byte_col(text, p.character, encoding)),
        Err(_) => rope.end(),
    }
}

/// The range in `rope` a server's range names; a reversed one is put in order.
#[must_use]
pub fn range_from_protocol(rope: &Rope, r: LspRange, encoding: PositionEncoding) -> Range {
    Range::new(
        from_protocol(rope, r.start, encoding),
        from_protocol(rope, r.end, encoding),
    )
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const LINE: &str = "a🙂ü x";

    #[test]
    fn counts_utf16_units_and_bytes() {
        // a(1) 🙂(4 bytes, 2 units) ü(2 bytes, 1 unit) space x
        assert_eq!(protocol_col(LINE, 5, PositionEncoding::Utf16), 3);
        assert_eq!(protocol_col(LINE, 5, PositionEncoding::Utf8), 5);
        assert_eq!(byte_col(LINE, 3, PositionEncoding::Utf16), 5);
        assert_eq!(byte_col(LINE, 4, PositionEncoding::Utf16), 7);
    }

    #[test]
    fn takes_a_column_inside_a_character_or_past_the_end_to_the_nearest_place() {
        // Half of the emoji's surrogate pair: its start.
        assert_eq!(byte_col(LINE, 2, PositionEncoding::Utf16), 1);
        // A byte inside the emoji: its start.
        assert_eq!(byte_col(LINE, 3, PositionEncoding::Utf8), 1);
        assert_eq!(byte_col(LINE, 99, PositionEncoding::Utf16), LINE.len());
        assert_eq!(byte_col(LINE, 99, PositionEncoding::Utf8), LINE.len());
        assert_eq!(protocol_col(LINE, 3, PositionEncoding::Utf16), 1);
        let rope = Rope::new("ab\ncd");
        assert_eq!(
            from_protocol(
                &rope,
                LspPos {
                    line: 9,
                    character: 0
                },
                PositionEncoding::Utf16
            ),
            Pos::new(1, 2)
        );
        assert_eq!(
            PositionEncoding::from_name(Some("utf-32")),
            PositionEncoding::Utf16
        );
        assert_eq!(
            PositionEncoding::from_name(Some("utf-8")),
            PositionEncoding::Utf8
        );
    }

    proptest! {
        /// P7: a byte column, there and back, is the same column — in either encoding, for any characters.
        #[test]
        fn a_column_there_and_back_is_the_same_column(line in "\\PC{0,24}", at in 0usize..100) {
            let col = floor_boundary(&line, at.min(line.len()));
            for encoding in [PositionEncoding::Utf8, PositionEncoding::Utf16] {
                let there = protocol_col(&line, col, encoding);
                prop_assert_eq!(byte_col(&line, there, encoding), col);
            }
        }

        /// A server's column, here and back, is never further than it said.
        #[test]
        fn a_servers_column_lands_on_a_boundary_at_or_before_it(line in "\\PC{0,24}", units in 0u32..60) {
            for encoding in [PositionEncoding::Utf8, PositionEncoding::Utf16] {
                let col = byte_col(&line, units, encoding);
                prop_assert!(line.is_char_boundary(col));
                prop_assert!(protocol_col(&line, col, encoding) <= units);
            }
        }
    }
}
