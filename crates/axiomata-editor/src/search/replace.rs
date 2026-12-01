//! What a replacement template turns a match into (Axiomata-OS `editor/search/find.ts` `expandReplacement` and
//! `preserveCase`), with JavaScript's template language kept as the find bar has always spoken it.

use fancy_regex::Captures;

use super::pattern::Pattern;

/// The groups of one match: their text by number (`0` the whole match) and the names the pattern gives them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Groups<'t> {
    texts: Vec<Option<&'t str>>,
    names: Vec<Option<String>>,
}

impl<'t> Groups<'t> {
    /// The groups `captures` holds, named as `pattern` names them.
    #[must_use]
    pub fn of(pattern: &Pattern, captures: &Captures<'t, str>) -> Self {
        Self {
            texts: (0..captures.len())
                .map(|i| captures.get(i).map(|m| m.as_str()))
                .collect(),
            names: pattern
                .regex()
                .capture_names()
                .map(|name| name.map(str::to_owned))
                .collect(),
        }
    }

    /// A match without groups of its own: `matched` is the whole of it.
    #[must_use]
    pub fn whole(matched: &'t str) -> Self {
        Self {
            texts: vec![Some(matched)],
            names: vec![None],
        }
    }

    /// How many groups there are, the whole match counted.
    fn len(&self) -> usize {
        self.texts.len()
    }

    /// Group `index`'s text; empty for a group that took no part in the match.
    fn text(&self, index: usize) -> &'t str {
        self.texts.get(index).copied().flatten().unwrap_or("")
    }

    /// The group called `name`, if the pattern has one: its text, empty when it took no part in the match.
    fn named(&self, name: &str) -> Option<&'t str> {
        let index = self.names.iter().position(|n| n.as_deref() == Some(name))?;
        Some(self.text(index))
    }
}

/// What a replacement `template` becomes for one match. For a regular expression `$&` (or `$0`) is the match,
/// `$1`–`$99` its groups (two digits only while that many groups exist), `$<name>` a named group, `$$` a dollar, and
/// `\n` `\t` `\\` a line break, a tab and a backslash. A `$` that names no group stays as it is. Literal text is taken
/// as it is.
#[must_use]
pub fn expand_replacement(template: &str, groups: &Groups<'_>, regex: bool) -> String {
    if !regex {
        return template.to_owned();
    }
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(ch) = rest.chars().next() {
        rest = &rest[ch.len_utf8()..];
        let next = rest.chars().next();
        match (ch, next) {
            ('\\', Some(escaped)) => {
                out.push(match escaped {
                    'n' => '\n',
                    't' => '\t',
                    other => other,
                });
                rest = &rest[escaped.len_utf8()..];
            }
            ('$', Some('$')) => {
                out.push('$');
                rest = &rest[1..];
            }
            ('$', Some('&')) => {
                out.push_str(groups.text(0));
                rest = &rest[1..];
            }
            ('$', Some('<')) => match rest[1..]
                .find('>')
                .and_then(|close| Some((close, groups.named(&rest[1..=close])?)))
            {
                Some((close, text)) => {
                    out.push_str(text);
                    rest = &rest[close + 2..];
                }
                None => out.push('$'),
            },
            ('$', Some(digit)) if digit.is_ascii_digit() => {
                match group_number(rest, groups.len()) {
                    Some((index, digits)) => {
                        out.push_str(groups.text(index));
                        rest = &rest[digits..];
                    }
                    None => out.push('$'),
                }
            }
            _ => out.push(ch),
        }
    }
    out
}

/// The group a `$` followed by `after` names, and how many digits that took: two digits when a group of that number
/// exists, else one; `None` when the number names no group.
fn group_number(after: &str, groups: usize) -> Option<(usize, usize)> {
    let bytes = after.as_bytes();
    let one = usize::from(bytes[0] - b'0');
    if let Some(&second) = bytes.get(1)
        && bytes[0] != b'0'
        && second.is_ascii_digit()
    {
        let two = one * 10 + usize::from(second - b'0');
        if two < groups {
            return Some((two, 2));
        }
    }
    (one < groups).then_some((one, 1))
}

/// `replacement` given the case shape of `matched`: all capitals, all small letters, or a capital followed by small
/// ones. Anything else — mixed case, no letters at all — leaves the replacement as it was typed.
#[must_use]
pub fn preserve_case(matched: &str, replacement: &str) -> String {
    if !matched.chars().any(char::is_alphabetic) {
        return replacement.to_owned();
    }
    let upper = matched.to_uppercase();
    let lower = matched.to_lowercase();
    if matched == upper && matched != lower {
        return replacement.to_uppercase();
    }
    if matched == lower {
        return replacement.to_lowercase();
    }
    let mut chars = matched.chars();
    let first = chars.next().map_or_default(String::from);
    let tail = chars.as_str();
    if first == first.to_uppercase() && tail == tail.to_lowercase() {
        let mut out = replacement.chars();
        let head = out
            .next()
            .map_or_default(|c| c.to_uppercase().collect::<String>());
        return head + &out.as_str().to_lowercase();
    }
    replacement.to_owned()
}
