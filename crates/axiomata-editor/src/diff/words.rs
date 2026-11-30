//! Which words inside a changed line changed (Axiomata-OS `editor/diff/words.ts`; `docs/plans/git-layer.md` H4): a
//! removed line and the added line that replaced it are split into words and compared, and the parts that differ are
//! marked on each side.
//!
//! Only worth it when the two lines are recognisably the same line edited. Two unrelated lines would come out marked
//! almost everywhere, which reads worse than no marks at all, so below a share of common text nothing is marked.
//!
//! Unlike the TS, the line is split by grapheme (D4): a letter with a combining accent stays one piece of a word, and
//! the marks are byte ranges on grapheme boundaries. Lengths — the share in common, the longest line compared — count
//! characters, so umlauts weigh no more than ASCII letters.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use super::myers::{DiffKind, diff};
use crate::text::is_word_char;

/// Lines longer than this (in characters) are not compared word by word — a minified file's one line.
pub const MAX_WORD_DIFF_LINE: usize = 1000;

/// Less than this share of the longer line in common, in tenths: the lines are unrelated.
const MIN_COMMON_TENTHS: usize = 3;

/// The changed stretches of a removed line and the added line that replaced it, as byte ranges, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct WordChanges {
    /// What changed in the removed line.
    pub old: Vec<Range<usize>>,
    /// What changed in the added line.
    pub new: Vec<Range<usize>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Word,
    Space,
    Other,
}

fn class_of(grapheme: &str) -> Class {
    match grapheme.chars().next() {
        Some(c) if is_word_char(c) => Class::Word,
        Some(c) if c.is_whitespace() => Class::Space,
        _ => Class::Other,
    }
}

/// The line's tokens: runs of word graphemes (letters, digits, `_`), runs of whitespace, and every other grapheme
/// alone.
#[must_use]
pub fn tokenize(line: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut start = 0;
    let mut current: Option<Class> = None;
    for (at, grapheme) in line.grapheme_indices(true) {
        let class = class_of(grapheme);
        let joins = current == Some(class) && class != Class::Other;
        if !joins && at > start {
            tokens.push(&line[start..at]);
            start = at;
        }
        current = Some(class);
    }
    if start < line.len() {
        tokens.push(&line[start..]);
    }
    tokens
}

/// Adds `range`, merging with the range before it when they touch.
fn add(ranges: &mut Vec<Range<usize>>, range: Range<usize>) {
    if range.is_empty() {
        return;
    }
    match ranges.last_mut() {
        Some(last) if last.end == range.start => last.end = range.end,
        _ => ranges.push(range),
    }
}

/// The changed words of `old` → `new`, or `None` when the lines are too long or too different to mark sensibly.
/// Identical lines give no ranges.
#[must_use]
pub fn word_changes(old: &str, new: &str) -> Option<WordChanges> {
    if old.chars().count() > MAX_WORD_DIFF_LINE || new.chars().count() > MAX_WORD_DIFF_LINE {
        return None;
    }
    let a = tokenize(old);
    let b = tokenize(new);
    let mut out = WordChanges::default();
    let (mut col_a, mut col_b, mut ia, mut ib, mut common) = (0, 0, 0, 0, 0);
    for op in diff(&a, &b) {
        for _ in 0..op.count {
            match op.kind {
                DiffKind::Equal => {
                    let token = a[ia];
                    if !token.trim().is_empty() {
                        common += token.chars().count();
                    }
                    col_a += token.len();
                    col_b += b[ib].len();
                    ia += 1;
                    ib += 1;
                }
                DiffKind::Delete => {
                    let len = a[ia].len();
                    add(&mut out.old, col_a..col_a + len);
                    col_a += len;
                    ia += 1;
                }
                DiffKind::Insert => {
                    let len = b[ib].len();
                    add(&mut out.new, col_b..col_b + len);
                    col_b += len;
                    ib += 1;
                }
            }
        }
    }
    let longer = old.trim().chars().count().max(new.trim().chars().count());
    if longer > 0 && common * 10 < longer * MIN_COMMON_TENTHS {
        return None;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn splits_into_words_spaces_and_single_punctuation() {
        assert_eq!(
            tokenize("let ä_1 = f(x);"),
            ["let", " ", "ä_1", " ", "=", " ", "f", "(", "x", ")", ";"]
        );
    }

    #[test]
    fn keeps_a_letter_and_its_combining_accent_in_one_word() {
        // "e" + U+0301: the TS split the accent off as a character of its own.
        assert_eq!(tokenize("cafe\u{301} au"), ["cafe\u{301}", " ", "au"]);
        assert_eq!(tokenize("a→b"), ["a", "→", "b"]);
    }

    #[test]
    #[allow(
        clippy::single_range_in_vec_init,
        reason = "a list of one changed range, not the numbers in it"
    )]
    fn marks_only_the_words_that_changed_on_each_side() {
        let c = word_changes("let total = price * count;", "let total = price * amount;");
        assert_eq!(
            c,
            Some(WordChanges {
                old: vec![20..25],
                new: vec![20..26],
            })
        );
    }

    #[test]
    fn marks_in_bytes_after_umlauts() {
        // UTF-16 columns were 9..14 and 9..15; "ä" is two bytes.
        let c = word_changes("let größe = count;", "let größe = amount;").expect("related lines");
        assert_eq!(c.old, vec![14..19]);
        assert_eq!(c.new, vec![14..20]);
    }

    #[test]
    fn marks_nothing_for_unrelated_lines_or_very_long_ones() {
        assert_eq!(
            word_changes("fn alpha() {}", "// a completely different comment"),
            None
        );
        assert_eq!(word_changes(&"x".repeat(2000), "y"), None);
        assert_eq!(word_changes("same", "same"), Some(WordChanges::default()));
        // The bound counts characters: 1000 umlauts (2000 bytes) are still compared.
        assert!(word_changes(&"ä".repeat(1000), &"ä".repeat(1000)).is_some());
    }

    /// Whether `ranges` are sorted, apart (merged when touching), non-empty, inside `line` and on grapheme boundaries.
    fn well_formed(line: &str, ranges: &[Range<usize>]) -> bool {
        let bounds: Vec<usize> = line
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .chain([line.len()])
            .collect();
        ranges
            .iter()
            .all(|r| !r.is_empty() && bounds.contains(&r.start) && bounds.contains(&r.end))
            && ranges.windows(2).all(|w| w[0].end < w[1].start)
    }

    /// The line with its marked bytes taken out.
    fn unmarked(line: &str, ranges: &[Range<usize>]) -> String {
        let mut out = String::new();
        let mut at = 0;
        for r in ranges {
            out.push_str(&line[at..r.start]);
            at = r.end;
        }
        out.push_str(&line[at..]);
        out
    }

    proptest! {
        /// D6: the marks are sorted, apart and on grapheme boundaries, and what is left unmarked is the same on both
        /// sides.
        #[test]
        fn marks_are_well_formed_and_leave_the_same_text_unmarked(
            old in "[a-cä é\u{301}_.(]{0,24}",
            new in "[a-cä é\u{301}_.(]{0,24}",
        ) {
            if let Some(c) = word_changes(&old, &new) {
                prop_assert!(well_formed(&old, &c.old), "old marks {:?} in {:?}", c.old, old);
                prop_assert!(well_formed(&new, &c.new), "new marks {:?} in {:?}", c.new, new);
                prop_assert_eq!(unmarked(&old, &c.old), unmarked(&new, &c.new));
            }
        }
    }
}
