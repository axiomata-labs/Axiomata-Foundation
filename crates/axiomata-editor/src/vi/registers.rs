//! Vi's registers (Axiomata-OS `editor/vi/registers.ts`, `rust-core.md` W2).
//!
//! * `"` — the unnamed register. While the clipboard is shared with the Mac (the default) it *is* the Mac clipboard:
//!   every yank and delete lands there, and `p` pastes whatever was last copied anywhere.
//! * `"0` the last yank, `"1`–`"9` the last multi-line deletes (shifting down), `"-` the last small delete, `"a`–`"z`
//!   named (`"A`–`"Z` append), `"_` the black hole, `"+`/`"*` always the Mac clipboard.
//! * `".` `"%` `":` `"/` are read-only: the last inserted text, the file name, the last command line, the last search —
//!   their owners keep them, and hand them over when one is read.
//!
//! The Mac clipboard is text only and reached through [`Clipboard`], which the host provides and which answers at
//! once. What kind of text it was — characters, lines or a block — is remembered for the text last written; text
//! copied elsewhere counts as lines when it ends with a line break, as in Vim.

use std::collections::{BTreeMap, HashMap};

/// The Mac clipboard (or a test's), as the machine reaches it.
pub trait Clipboard {
    /// The clipboard's text; empty when it holds none.
    fn read(&mut self) -> String;
    /// Puts `text` on the clipboard.
    fn write(&mut self, text: &str);
}

/// How a register's text goes back in: within a line, as whole lines, or as a column block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RegisterKind {
    /// Characters.
    Char,
    /// Whole lines; the text ends with a line break.
    Line,
    /// A column block; its rows are joined with line breaks.
    Block,
}

/// What a register holds.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RegisterContent {
    /// The text.
    pub text: String,
    /// How it goes back in.
    pub kind: RegisterKind,
}

impl RegisterContent {
    /// `text` as `kind`.
    #[must_use]
    pub fn new(text: impl Into<String>, kind: RegisterKind) -> Self {
        Self {
            text: text.into(),
            kind,
        }
    }
}

/// Whether a stored text came from a yank or a delete — they land in different numbered registers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Store {
    /// `y`: into `"0`.
    Yank,
    /// `d`, `c`, `x`: into `"1`–`"9`, or `"-` within a line.
    Delete,
}

/// The read-only registers' texts, from whoever keeps them.
#[derive(Debug, Clone, Copy, Default)]
pub struct ReadOnly<'a> {
    /// `".`: the last inserted text.
    pub inserted: &'a str,
    /// `"%`: the file name.
    pub file_name: &'a str,
    /// `":`: the last command line.
    pub command: &'a str,
    /// `"/`: the last search.
    pub search: &'a str,
}

impl ReadOnly<'_> {
    fn get(&self, name: char) -> &str {
        match name {
            '.' => self.inserted,
            '%' => self.file_name,
            ':' => self.command,
            '/' => self.search,
            _ => "",
        }
    }
}

/// Whether `name` names a register.
#[must_use]
pub fn is_register_name(name: char) -> bool {
    name.is_ascii_alphanumeric() || "\"-_+*.%:/".contains(name)
}

fn is_read_only(name: char) -> bool {
    ".%:/".contains(name)
}

/// The registers every editor shares.
#[derive(Debug, Clone)]
pub struct Registers {
    store: HashMap<char, RegisterContent>,
    /// What was last written to the clipboard, so reading it back keeps its kind.
    last_clip: Option<RegisterContent>,
    /// Whether `"` is the Mac clipboard; off when the setting separates them.
    pub shared: bool,
}

impl Default for Registers {
    fn default() -> Self {
        Self::new(true)
    }
}

impl Registers {
    /// Empty registers; `shared` makes the unnamed register the Mac clipboard.
    #[must_use]
    pub fn new(shared: bool) -> Self {
        Self {
            store: HashMap::new(),
            last_clip: None,
            shared,
        }
    }

    /// The named registers `a`–`z` only — what survives a restart.
    #[must_use]
    pub fn named(&self) -> BTreeMap<char, RegisterContent> {
        self.store
            .iter()
            .filter(|(name, _)| name.is_ascii_lowercase())
            .map(|(name, content)| (*name, content.clone()))
            .collect()
    }

    /// Puts back named registers a restart kept; anything else is ignored.
    pub fn restore_named(&mut self, saved: impl IntoIterator<Item = (char, RegisterContent)>) {
        for (name, content) in saved {
            if name.is_ascii_lowercase() {
                self.store.insert(name, content);
            }
        }
    }

    fn is_clipboard(&self, name: char) -> bool {
        name == '+' || name == '*' || (name == '"' && self.shared)
    }

    /// The content of register `name`, `None` if empty. A clipboard register reads the clipboard, when there is one.
    #[must_use]
    pub fn get(
        &self,
        name: char,
        clipboard: Option<&mut dyn Clipboard>,
        read_only: &ReadOnly<'_>,
    ) -> Option<RegisterContent> {
        let name = name.to_ascii_lowercase();
        if is_read_only(name) {
            let text = read_only.get(name);
            return (!text.is_empty()).then(|| RegisterContent::new(text, RegisterKind::Char));
        }
        if self.is_clipboard(name)
            && let Some(clipboard) = clipboard
        {
            return self.read_clipboard(clipboard);
        }
        self.store.get(&name).cloned()
    }

    fn read_clipboard(&self, clipboard: &mut dyn Clipboard) -> Option<RegisterContent> {
        let text = clipboard.read();
        if text.is_empty() {
            return None;
        }
        if let Some(last) = &self.last_clip
            && last.text == text
        {
            return Some(last.clone());
        }
        let kind = if text.ends_with('\n') {
            RegisterKind::Line
        } else {
            RegisterKind::Char
        };
        Some(RegisterContent { text, kind })
    }

    /// Stores a yank or a delete the way Vim does: the named register if one was given, else `"0` for a yank and
    /// `"1`–`"9` or `"-` for a delete — and always the unnamed register, unless it went to `"_`.
    pub fn put(
        &mut self,
        name: Option<char>,
        content: RegisterContent,
        how: Store,
        clipboard: Option<&mut dyn Clipboard>,
    ) {
        // The black hole keeps nothing; the read-only registers take nothing (their owners write them).
        if name.is_some_and(|n| n == '_' || is_read_only(n)) {
            return;
        }
        match name {
            Some(n) if n.is_ascii_uppercase() => {
                let lower = n.to_ascii_lowercase();
                let joined = match self.store.get(&lower) {
                    Some(before) => append(before, &content),
                    None => content,
                };
                self.store.insert(lower, joined.clone());
                self.set_unnamed(joined, clipboard, false);
                return;
            }
            Some(n) if n.is_ascii_lowercase() || n.is_ascii_digit() => {
                self.store.insert(n, content.clone());
            }
            // Always the clipboard: written below with the unnamed register.
            Some('+' | '*') => {}
            _ if how == Store::Yank => {
                self.store.insert('0', content.clone());
            }
            _ if content.kind == RegisterKind::Line || content.text.contains('\n') => {
                self.shift_deletes(content.clone());
            }
            _ => {
                self.store.insert('-', content.clone());
            }
        }
        self.set_unnamed(content, clipboard, matches!(name, Some('+' | '*')));
    }

    fn shift_deletes(&mut self, content: RegisterContent) {
        for n in (2..=9).rev() {
            let from = char::from(b'0' + n - 1);
            if let Some(prev) = self.store.get(&from).cloned() {
                self.store.insert(char::from(b'0' + n), prev);
            }
        }
        self.store.insert('1', content);
    }

    /// The unnamed register; also the clipboard while it is shared, or when the clipboard register was named.
    fn set_unnamed(
        &mut self,
        content: RegisterContent,
        clipboard: Option<&mut dyn Clipboard>,
        to_clipboard: bool,
    ) {
        if self.shared || to_clipboard {
            self.write_clipboard(&content, clipboard);
        }
        self.store.insert('"', content);
    }

    fn write_clipboard(
        &mut self,
        content: &RegisterContent,
        clipboard: Option<&mut dyn Clipboard>,
    ) {
        if let Some(clipboard) = clipboard {
            self.last_clip = Some(content.clone());
            clipboard.write(&content.text);
        }
    }

    /// Sets a register directly — a recorded macro (`q`), or a test. `A`–`Z` append.
    pub fn set(&mut self, name: char, content: RegisterContent) {
        if name.is_ascii_uppercase() {
            let lower = name.to_ascii_lowercase();
            let joined = match self.store.get(&lower) {
                Some(before) => append(before, &content),
                None => content,
            };
            self.store.insert(lower, joined);
        } else {
            self.store.insert(name, content);
        }
    }
}

/// `b` added to `a`, as appending to a register (`"Ayw`) does.
fn append(a: &RegisterContent, b: &RegisterContent) -> RegisterContent {
    if a.kind == RegisterKind::Line || b.kind == RegisterKind::Line {
        let with_break = |t: &str| {
            if t.ends_with('\n') {
                t.to_owned()
            } else {
                format!("{t}\n")
            }
        };
        return RegisterContent::new(
            with_break(&a.text) + &with_break(&b.text),
            RegisterKind::Line,
        );
    }
    RegisterContent::new(format!("{}{}", a.text, b.text), a.kind)
}
