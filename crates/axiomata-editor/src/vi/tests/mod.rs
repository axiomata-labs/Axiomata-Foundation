//! The Vi machine's tests (Axiomata-OS `editor/vi/*.test.ts` and `fileapp/vi*.test.ts`), columns in bytes. A case is
//! text before (`|` marks the cursor, which in Normal mode sits *on* the character after it), the keys typed in Vim
//! notation, and the text after.

mod around;
mod cmdline;
mod cmdmode;
mod folds;
mod guarded;
mod insert;
mod machine;
mod marks;
mod more;
mod objects;
mod props;
mod readonly;
mod registers;
mod review;
mod substitute;

use std::cell::RefCell;
use std::rc::Rc;

use crate::document::Document;
use crate::fold::{FoldRange, FoldState};
use crate::syntax::Highlighter;
use crate::testing::{ctx, doc_from, show};

use super::motions::{FoldLookup, ViContext};
use super::{Clipboard, ViEffect, ViEnv, ViKey, ViMachine, ViShared};

/// A clipboard the test can look into.
#[derive(Debug, Clone, Default)]
pub(super) struct Clip(pub Rc<RefCell<String>>);

impl Clipboard for Clip {
    fn read(&mut self) -> String {
        self.0.borrow().clone()
    }

    fn write(&mut self, text: &str) {
        text.clone_into(&mut self.0.borrow_mut());
    }
}

/// A machine on a document, with everything a key needs.
pub(super) struct Vi {
    pub doc: Document,
    pub m: ViMachine,
    pub shared: ViShared,
    pub effects: Vec<ViEffect>,
    pub read_only: bool,
    pub folds: Option<FoldState>,
    pub clip: Option<Clip>,
    pub file_key: Option<String>,
    pub viewport: (usize, usize),
    pub syntax: Option<Highlighter>,
}

impl Vi {
    /// A machine on `marked`, with registers of its own and no clipboard.
    pub(super) fn new(marked: &str) -> Self {
        Self::with(marked, ViShared::new(false))
    }

    pub(super) fn with(marked: &str, shared: ViShared) -> Self {
        let mut doc = doc_from(marked);
        let m = ViMachine::new(&mut doc);
        Self {
            doc,
            m,
            shared,
            effects: Vec::new(),
            read_only: false,
            folds: None,
            clip: None,
            file_key: Some("workspace:notes.md".to_owned()),
            viewport: (0, 9),
            syntax: None,
        }
    }

    fn env_feed(&mut self, keys: Vec<ViKey>) {
        let Self {
            doc,
            m,
            shared,
            effects,
            read_only,
            folds,
            clip,
            file_key,
            viewport,
            syntax,
        } = self;
        for key in keys {
            // The closed folds as they are now: a fold state follows the document's edits.
            let closed: Vec<FoldRange> = folds.as_mut().map_or_default(|f| f.closed(doc).to_vec());
            let lookup: Option<&dyn FoldLookup> =
                if folds.is_some() { Some(&closed) } else { None };
            let mut env = ViEnv {
                ctx: ViContext {
                    cmd: ctx(),
                    viewport_top: viewport.0,
                    viewport_bottom: viewport.1,
                    folds: lookup,
                },
                shared,
                clipboard: clip.as_mut().map(|c| c as &mut dyn Clipboard),
                syntax: syntax.as_mut(),
                read_only: *read_only,
                file_name: "notes.md",
                file_key: file_key.as_deref(),
            };
            effects.extend(m.feed(doc, &mut env, key).effects);
        }
    }

    /// Keys in Vim notation.
    pub(super) fn keys(&mut self, notation: &str) -> &mut Self {
        self.env_feed(super::parse_keys(notation));
        self
    }

    /// One key.
    pub(super) fn feed(&mut self, key: ViKey) -> &mut Self {
        self.env_feed(vec![key]);
        self
    }

    /// The text with the cursor marked.
    pub(super) fn show(&self) -> String {
        show(&self.doc)
    }

    pub(super) fn text(&self) -> String {
        self.doc.rope().text().to_owned()
    }

    pub(super) fn bells(&self) -> usize {
        self.effects
            .iter()
            .filter(|e| **e == ViEffect::Bell)
            .count()
    }

    /// Register `name`'s text, as the machine would read it (no clipboard).
    pub(super) fn register(&self, name: char) -> Option<String> {
        self.shared
            .registers
            .get(name, None, &super::registers::ReadOnly::default())
            .map(|c| c.text)
    }
}

/// Runs `keys` on `before` and returns the text with the cursor marked.
pub(super) fn vi(before: &str, keys: &str) -> String {
    Vi::new(before).keys(keys).show()
}

/// Checks a table of `(before, keys, after)` cases, naming the failing one.
pub(super) fn table(cases: &[(&str, &str, &str)]) {
    for (before, keys, after) in cases {
        assert_eq!(vi(before, keys), *after, "{before:?} {keys}");
    }
}
