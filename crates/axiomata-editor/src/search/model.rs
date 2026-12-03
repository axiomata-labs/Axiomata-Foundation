//! What the find bar does, without the bar (Axiomata-OS `editor/search/findModel.ts`, `rust-core.md` Z1, Z3, Z6): the
//! query and its options, the matches in the text as it is, moving between them, replacing one or all, turning them
//! into cursors, and the "in selection" scope. No UI — the surface draws it and the tests drive it.
//!
//! **No callbacks.** Every action takes the [`Document`] and the key map ([`FindMode`]) and says what happened in a
//! [`FindOutcome`]: the match it reached (to scroll to), a [`FindMessage`] for the bar, and whether the search was
//! used and so becomes the last search everywhere — that memory is the host's. Reaching a match selects it, or in Vi
//! mode puts the cursor on its start; a match is "the current one" when the selection is exactly on it (in Vi: the
//! cursor on its start).
//!
//! **Synchronous.** The matches of one text revision and one pattern are kept until either changes; there is no
//! waiting state. A host that would rather not search on its own thread takes a [`SearchJob`], runs it on another one
//! with its snapshot of the text, and hands the result back ([`FindModel::accept`]).
//!
//! **Several cursors** survive typing a query: the search while typing then only highlights. A jump or a replacement
//! goes to one match, and so leaves one cursor, as any cursor jump does.
//!
//! A model belongs to one document. While the scope is on it follows the document's changes (a
//! [`crate::Follower`]); [`FindModel::hide`] gives that back, so call it before dropping the model.

use std::sync::Arc;

use super::jump::{LineMarks, MAX_PER_LINE, first_from, matches_on_lines, range_of};
use super::matches::{AllMatches, MAX_REPORTED, MatchSpan, SearchError, all_matches};
use super::pattern::{FindOptions, Pattern, PatternError, compile_find, escape_pattern};
use super::replace::{Groups, expand_replacement, preserve_case};
use crate::document::{Change, Document, EditKind, Follower, Millis};
use crate::error::EditError;
use crate::multicursor::map_pos;
use crate::position::{Pos, Range, Selection};
use crate::rope::Rope;
use crate::text::word_at;

/// Most cursors ⌥⏎ makes; more would make every keystroke crawl.
pub const MAX_FIND_CURSORS: usize = 10_000;

/// The key map the editor runs: Vi has one cursor and no selection of its own, so a match is reached by putting the
/// cursor on its start, and matches never become cursors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FindMode {
    /// The normal key map.
    #[default]
    Normal,
    /// Vi mode.
    Vi,
}

/// A line for the bar; the surface words it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FindMessage {
    /// "In selection" needs a selection first.
    SelectFirst,
    /// A backward jump went past the start and came round from the end.
    WrappedToEnd,
    /// A forward jump went past the end and came round from the start.
    WrappedToStart,
    /// "Replace all" found nothing.
    NothingToReplace,
    /// "Replace all" replaced this many matches.
    Replaced(usize),
    /// Matches become cursors only in the normal key map.
    CursorsNeedNormalMap,
    /// More matches than cursors may be made; the most there may be.
    TooManyCursors(usize),
}

/// Why the query finds nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FindError {
    /// The query is no valid pattern.
    Invalid(PatternError),
    /// The pattern is too expensive on this text.
    TooExpensive,
}

/// What the bar's counter shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FindStatus {
    /// No query.
    Empty,
    /// The query finds nothing, and why.
    Error(FindError),
    /// The matches: how many (in the scope, if there is one), whether that is more than were kept, and which one the
    /// selection (the Vi cursor) is on, from 0.
    Found {
        /// How many matches there are.
        count: usize,
        /// More exist than the search kept.
        truncated: bool,
        /// The match the selection is on.
        index: Option<usize>,
    },
}

/// What one action did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[must_use = "the outcome says what to scroll to, what to tell, and whether the search became the last one"]
pub struct FindOutcome {
    /// The match reached, to bring into view.
    pub reached: Option<Range>,
    /// A line for the bar; the next action's outcome replaces it.
    pub message: Option<FindMessage>,
    /// The search was used (a jump, a replacement, closing the bar on a valid query): it becomes the last search for
    /// every bar and for Vi.
    pub commit: bool,
}

/// What the bar draws for lines `first`–`last`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Highlights {
    /// The matches on those lines, in byte columns.
    pub matches: LineMarks,
    /// The match the selection is on.
    pub current: Option<Range>,
    /// The "in selection" scope.
    pub scope: Option<Range>,
}

/// One search to run elsewhere: a text snapshot and a pattern. Both may go to another thread.
#[derive(Debug, Clone)]
pub struct SearchJob {
    revision: u64,
    rope: Rope,
    pattern: Pattern,
}

impl SearchJob {
    /// Runs the search; hand the result to [`FindModel::accept`].
    #[must_use]
    pub fn run(self) -> SearchResult {
        let found = all_matches(self.rope.text(), &self.pattern, MAX_REPORTED).map(Arc::new);
        SearchResult {
            revision: self.revision,
            key: self.pattern.key().to_owned(),
            found,
        }
    }
}

/// The matches a [`SearchJob`] found, for the text revision and pattern it was given.
#[derive(Debug, Clone)]
pub struct SearchResult {
    pub(super) revision: u64,
    pub(super) key: String,
    pub(super) found: Result<Arc<AllMatches>, SearchError>,
}

/// The matches of one pattern on one text revision.
#[derive(Debug, Clone)]
struct Cached {
    revision: u64,
    key: String,
    /// The matches, and their kept spans shared once, so a lookup without a scope copies nothing.
    found: Result<(Arc<AllMatches>, Arc<[MatchSpan]>), SearchError>,
}

/// The matches a scope leaves, for one search result and one scope.
#[derive(Debug, Clone)]
struct Scoped {
    revision: u64,
    key: String,
    from: usize,
    to: usize,
    spans: Arc<[MatchSpan]>,
}

/// The matches of the query on the current text.
struct Ready {
    rope: Rope,
    pattern: Pattern,
    found: Arc<AllMatches>,
    /// The kept matches less those outside the scope.
    spans: Arc<[MatchSpan]>,
}

/// The find bar's state.
#[derive(Debug, Default)]
pub struct FindModel {
    query: String,
    /// The replacement template.
    pub replacement: String,
    options: FindOptions,
    scope: Option<Range>,
    follower: Option<Follower>,
    visible: bool,
    /// Where the search while typing starts: the selection when the bar opened, or the last match reached.
    origin: Pos,
    compiled: Option<CompiledQuery>,
    cached: Option<Cached>,
    scoped: Option<Scoped>,
}

/// The query as last compiled, with what it was compiled from.
#[derive(Debug, Clone)]
struct CompiledQuery {
    query: String,
    options: FindOptions,
    /// `None` for an empty query.
    pattern: Option<Result<Pattern, PatternError>>,
}

impl FindModel {
    /// A closed bar with an empty query.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The query as typed.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The options.
    #[must_use]
    pub fn options(&self) -> FindOptions {
        self.options
    }

    /// The "in selection" scope: only matches wholly inside it count. It follows the document's edits as of the
    /// model's last action or question; [`Highlights::scope`] is always up to date.
    #[must_use]
    pub fn scope(&self) -> Option<Range> {
        self.scope
    }

    /// Whether the bar is showing.
    #[must_use]
    pub fn visible(&self) -> bool {
        self.visible
    }

    /// Whether replacing makes sense: a query that compiles.
    #[must_use]
    pub fn valid(&mut self) -> bool {
        matches!(self.pattern(), Some(Ok(_)))
    }

    /// The bar opens (⌘F): the search while typing starts at the selection. In the normal key map a selection within
    /// one line becomes the query, one over several lines becomes the scope, as a Mac editor does.
    pub fn show(&mut self, doc: &mut Document, mode: FindMode) {
        self.sync(doc);
        let sel = doc.selection().range();
        self.origin = sel.start;
        if mode == FindMode::Normal && !sel.is_empty() {
            if sel.start.line == sel.end.line {
                if let Ok(text) = doc.rope().slice(sel) {
                    self.set_query_text(&text);
                }
            } else {
                self.set_scope(doc, Some(sel));
            }
        }
        self.visible = true;
    }

    /// The bar closes: the scope goes, and a valid query becomes the last search.
    pub fn hide(&mut self, doc: &mut Document) -> FindOutcome {
        self.visible = false;
        self.set_scope(doc, None);
        FindOutcome {
            commit: self.valid(),
            ..FindOutcome::default()
        }
    }

    /// A new query was typed: the first match from where the search started is shown.
    pub fn set_query(&mut self, doc: &mut Document, mode: FindMode, query: &str) -> FindOutcome {
        query.clone_into(&mut self.query);
        self.search_from_origin(doc, mode)
    }

    /// New options: the search while typing runs again from where it started.
    pub fn set_options(
        &mut self,
        doc: &mut Document,
        mode: FindMode,
        options: FindOptions,
    ) -> FindOutcome {
        self.options = options;
        self.search_from_origin(doc, mode)
    }

    /// ⌘E: the selection (the word at the cursor) becomes the query, as literal text.
    pub fn use_selection(&mut self, doc: &mut Document) -> FindOutcome {
        self.sync(doc);
        let sel = doc.selection().range();
        let text = if sel.is_empty() {
            let line = doc.rope().line(sel.start.line).unwrap_or("");
            line[word_at(line, sel.start.col)].to_owned()
        } else {
            doc.rope().slice(sel).unwrap_or_default()
        };
        if text.is_empty() || text.contains('\n') {
            return FindOutcome::default();
        }
        self.set_query_text(&text);
        self.origin = sel.start;
        FindOutcome {
            commit: self.valid(),
            ..FindOutcome::default()
        }
    }

    /// "In selection" on or off; on needs a selection, in the normal key map.
    pub fn toggle_scope(&mut self, doc: &mut Document, mode: FindMode) -> FindOutcome {
        self.sync(doc);
        if self.scope.is_some() {
            self.set_scope(doc, None);
            return FindOutcome::default();
        }
        let sel = doc.selection().range();
        if mode == FindMode::Vi || sel.is_empty() {
            return message(FindMessage::SelectFirst);
        }
        self.set_scope(doc, Some(sel));
        self.origin = sel.start;
        FindOutcome::default()
    }

    /// ⏎ / ⌘G (⇧ for backwards): the next match after the selection, wrapping round.
    pub fn next(&mut self, doc: &mut Document, mode: FindMode, backward: bool) -> FindOutcome {
        let commit = self.valid();
        let Some(ready) = self.ready(doc) else {
            return FindOutcome {
                commit,
                ..FindOutcome::default()
            };
        };
        let spans = &ready.spans;
        if spans.is_empty() {
            return FindOutcome {
                commit,
                ..FindOutcome::default()
            };
        }
        let at = offset(&ready.rope, current_range(doc.selection(), mode).start);
        let k = first_from(spans, if backward { at } else { at + 1 });
        let (k, wrapped) = if backward {
            k.checked_sub(1)
                .map_or((spans.len() - 1, true), |k| (k, false))
        } else if k >= spans.len() {
            (0, true)
        } else {
            (k, false)
        };
        let reached = self.reach(doc, mode, &ready.rope, spans[k], true);
        let message = wrapped.then_some(if backward {
            FindMessage::WrappedToEnd
        } else {
            FindMessage::WrappedToStart
        });
        FindOutcome {
            reached,
            message,
            commit,
        }
    }

    /// Replace: the current match becomes the replacement and the next one is shown; off a match, just the next.
    ///
    /// # Errors
    /// [`EditError::ReadOnly`] when the document may not be changed.
    pub fn replace_one(
        &mut self,
        doc: &mut Document,
        mode: FindMode,
        now: Millis,
    ) -> Result<FindOutcome, EditError> {
        let Some(ready) = self.ready(doc) else {
            return Ok(FindOutcome {
                commit: self.valid(),
                ..FindOutcome::default()
            });
        };
        let Some(index) = current_index(doc.selection(), mode, &ready.rope, &ready.spans) else {
            return Ok(self.next(doc, mode, false));
        };
        let span = ready.spans[index];
        let text = self.replacement_at(&ready.rope, &ready.pattern, span);
        let start = ready.rope.pos_at(span.start);
        let change = Change {
            range: range_of(&ready.rope, span),
            text,
        };
        doc.edit(
            std::slice::from_ref(&change),
            Selection::cursor(start),
            EditKind::Other,
            now,
        )?;
        let after = span.start + change.text.len();
        place(doc, mode, Range::at(start));
        let mut outcome = FindOutcome {
            reached: Some(Range::at(start)),
            message: None,
            commit: true,
        };
        // The next match on the new text — never one inside the replacement.
        if let Some(next) = self.ready(doc)
            && !next.spans.is_empty()
        {
            let k = first_from(&next.spans, after);
            let k = if k < next.spans.len() { k } else { 0 };
            outcome.reached = self.reach(doc, mode, &next.rope, next.spans[k], true);
        }
        Ok(outcome)
    }

    /// Replace all: every match (in the scope) in one undo step.
    ///
    /// # Errors
    /// [`EditError::ReadOnly`] when the document may not be changed.
    pub fn replace_all(
        &mut self,
        doc: &mut Document,
        mode: FindMode,
        now: Millis,
    ) -> Result<FindOutcome, EditError> {
        let commit = self.valid();
        let Some(ready) = self.ready(doc) else {
            return Ok(FindOutcome {
                commit,
                ..FindOutcome::default()
            });
        };
        // The search kept the first matches only; the rest is found again, all of it.
        let spans = if ready.found.truncated {
            match all_matches(ready.rope.text(), &ready.pattern, usize::MAX) {
                Ok(every) => self.in_scope(&ready.rope, &every.spans),
                Err(_) => {
                    return Ok(FindOutcome {
                        commit,
                        ..FindOutcome::default()
                    });
                }
            }
        } else {
            ready.spans.to_vec()
        };
        let (Some(first), Some(last)) = (spans.first(), spans.last()) else {
            return Ok(FindOutcome {
                message: Some(FindMessage::NothingToReplace),
                commit,
                ..FindOutcome::default()
            });
        };
        let text = ready.rope.text();
        let mut out = String::new();
        let mut at = first.start;
        for &span in &spans {
            out.push_str(&text[at..span.start]);
            out.push_str(&self.replacement_at(&ready.rope, &ready.pattern, span));
            at = span.end;
        }
        let start = ready.rope.pos_at(first.start);
        let change = Change {
            range: Range::new(start, ready.rope.pos_at(last.end)),
            text: out,
        };
        doc.edit(&[change], Selection::cursor(start), EditKind::Other, now)?;
        place(doc, mode, Range::at(start));
        self.sync(doc);
        Ok(FindOutcome {
            reached: Some(Range::at(start)),
            message: Some(FindMessage::Replaced(spans.len())),
            commit,
        })
    }

    /// ⌥⏎: every match (in the scope) becomes a cursor with its match selected; the first from the cursor on is the
    /// main one. Not in Vi mode.
    pub fn select_all(&mut self, doc: &mut Document, mode: FindMode) -> FindOutcome {
        if mode == FindMode::Vi {
            return message(FindMessage::CursorsNeedNormalMap);
        }
        let commit = self.valid();
        let Some(ready) = self.ready(doc) else {
            return FindOutcome {
                commit,
                ..FindOutcome::default()
            };
        };
        let list: Vec<Selection> = ready
            .spans
            .iter()
            .filter(|s| !s.is_empty())
            .map(|&s| {
                let r = range_of(&ready.rope, s);
                Selection {
                    anchor: r.start,
                    head: r.end,
                }
            })
            .collect();
        if list.is_empty() {
            return FindOutcome {
                commit,
                ..FindOutcome::default()
            };
        }
        if list.len() > MAX_FIND_CURSORS || ready.found.truncated {
            return FindOutcome {
                message: Some(FindMessage::TooManyCursors(MAX_FIND_CURSORS)),
                commit,
                ..FindOutcome::default()
            };
        }
        let at = current_range(doc.selection(), mode).start;
        let main = list.iter().position(|s| s.anchor >= at).unwrap_or(0);
        let others: Vec<Selection> = list
            .iter()
            .enumerate()
            .filter(|&(i, _)| i != main)
            .map(|(_, s)| *s)
            .collect();
        doc.set_selections(list[main], &others, false);
        self.set_scope(doc, None);
        FindOutcome {
            reached: Some(list[main].range()),
            message: None,
            commit,
        }
    }

    /// What the bar's counter shows.
    pub fn status(&mut self, doc: &mut Document, mode: FindMode) -> FindStatus {
        let selection = doc.selection();
        self.status_at(doc, mode, selection)
    }

    /// As [`FindModel::status`], with the match counted current that `selection` is on — a view's own selection,
    /// where several views share the document and it holds another's just now (Lohe L3d-9).
    pub fn status_at(
        &mut self,
        doc: &mut Document,
        mode: FindMode,
        selection: Selection,
    ) -> FindStatus {
        let Some(found) = self.lookup(doc) else {
            return FindStatus::Empty;
        };
        match found {
            Err(e) => FindStatus::Error(e),
            Ok(ready) => FindStatus::Found {
                count: if self.scope.is_some() {
                    ready.spans.len()
                } else {
                    ready.found.count
                },
                truncated: ready.found.truncated,
                index: current_index(selection, mode, &ready.rope, &ready.spans),
            },
        }
    }

    /// The matches on lines `first`–`last`, the one the selection is on, and the scope — to draw.
    pub fn highlights(
        &mut self,
        doc: &mut Document,
        mode: FindMode,
        first: usize,
        last: usize,
    ) -> Highlights {
        let selection = doc.selection();
        self.highlights_at(doc, mode, first, last, selection)
    }

    /// As [`FindModel::highlights`], with the current match the one `selection` is on (see
    /// [`FindModel::status_at`]).
    pub fn highlights_at(
        &mut self,
        doc: &mut Document,
        mode: FindMode,
        first: usize,
        last: usize,
        selection: Selection,
    ) -> Highlights {
        self.sync(doc);
        let scope = self.scope;
        let Some(ready) = self.ready(doc) else {
            return Highlights {
                scope,
                ..Highlights::default()
            };
        };
        let current = current_index(selection, mode, &ready.rope, &ready.spans)
            .map(|k| range_of(&ready.rope, ready.spans[k]));
        Highlights {
            matches: matches_on_lines(&ready.rope, &ready.spans, first, last, MAX_PER_LINE),
            current,
            scope,
        }
    }

    /// The search the model would run now, to run on another thread; `None` when there is nothing to search or its
    /// matches are already there.
    pub fn job(&mut self, doc: &Document) -> Option<SearchJob> {
        let pattern = self.pattern()?.ok()?;
        if self.cached_for(doc.revision(), pattern.key()).is_some() {
            return None;
        }
        Some(SearchJob {
            revision: doc.revision(),
            rope: doc.rope().clone(),
            pattern,
        })
    }

    /// Takes the matches a [`SearchJob`] found. They are used only while the text is still the revision they were found
    /// on; a result older than the matches already kept is dropped.
    pub fn accept(&mut self, result: SearchResult) {
        if self
            .cached
            .as_ref()
            .is_some_and(|c| c.revision > result.revision)
        {
            return;
        }
        self.cached = Some(Cached {
            revision: result.revision,
            key: result.key,
            found: result.found.map(|found| {
                let spans = Arc::from(found.spans.as_slice());
                (found, spans)
            }),
        });
    }

    // ------------------------------------------------------------ internals

    /// Reads the document's changes since last time and moves the scope with them.
    fn sync(&mut self, doc: &mut Document) {
        let Some(follower) = &self.follower else {
            return;
        };
        for change in doc.changes_since(follower) {
            if let Some(scope) = &mut self.scope {
                *scope = Range::new(map_pos(scope.start, &change), map_pos(scope.end, &change));
            }
        }
    }

    /// Sets the scope, following the document's changes only while there is one.
    fn set_scope(&mut self, doc: &mut Document, scope: Option<Range>) {
        self.scope = scope;
        match (scope.is_some(), self.follower.take()) {
            (true, None) => self.follower = Some(doc.follow()),
            (true, Some(f)) => self.follower = Some(f),
            (false, Some(f)) => doc.unfollow(f),
            (false, None) => {}
        }
    }

    fn set_query_text(&mut self, text: &str) {
        self.query = if self.options.regex {
            escape_pattern(text)
        } else {
            text.to_owned()
        };
    }

    fn search_from_origin(&mut self, doc: &mut Document, mode: FindMode) -> FindOutcome {
        let Some(ready) = self.ready(doc) else {
            return FindOutcome::default();
        };
        if ready.spans.is_empty() {
            return FindOutcome::default();
        }
        let k = first_from(&ready.spans, offset(&ready.rope, self.origin));
        let k = if k < ready.spans.len() { k } else { 0 };
        FindOutcome {
            reached: self.reach(doc, mode, &ready.rope, ready.spans[k], false),
            ..FindOutcome::default()
        }
    }

    /// Shows `span`; a jump (not the search while typing) also moves where typing searches from. The search while
    /// typing leaves several cursors alone, and reaches nothing then.
    fn reach(
        &mut self,
        doc: &mut Document,
        mode: FindMode,
        rope: &Rope,
        span: MatchSpan,
        move_origin: bool,
    ) -> Option<Range> {
        if !move_origin && !doc.extra().is_empty() {
            return None;
        }
        let r = range_of(rope, span);
        if move_origin {
            self.origin = r.start;
        }
        place(doc, mode, r);
        Some(r)
    }

    /// What the match `span` is replaced with: the template expanded with its groups, case kept if asked.
    fn replacement_at(&self, rope: &Rope, pattern: &Pattern, span: MatchSpan) -> String {
        let text = rope.text();
        let matched = &text[span.start..span.end];
        let out = if self.options.regex {
            self.expanded_at(rope, pattern, span)
        } else {
            // A literal query's template is literal too: no groups to look up.
            self.replacement.clone()
        };
        if self.options.preserve_case {
            preserve_case(matched, &out)
        } else {
            out
        }
    }

    /// The template expanded with the groups of the match `span`.
    fn expanded_at(&self, rope: &Rope, pattern: &Pattern, span: MatchSpan) -> String {
        let text = rope.text();
        let matched = &text[span.start..span.end];
        // The match again where the search found it: a pattern searched line by line sees only its line.
        let (haystack, at, base) = if pattern.spans_lines() {
            (text, span.start, 0)
        } else {
            let p = rope.pos_at(span.start);
            let line = rope.line(p.line).unwrap_or("");
            (line, p.col, span.start - p.col)
        };
        let captures = pattern
            .regex()
            .captures_from_pos(haystack, at)
            .ok()
            .flatten()
            .filter(|c| {
                c.get(0)
                    .is_some_and(|m| base + m.start() == span.start && base + m.end() == span.end)
            });
        let groups = captures.map_or_else(|| Groups::whole(matched), |c| Groups::of(pattern, &c));
        expand_replacement(&self.replacement, &groups, true)
    }

    /// The query compiled, kept until the query or the options change.
    fn pattern(&mut self) -> Option<Result<Pattern, PatternError>> {
        let fresh = self
            .compiled
            .as_ref()
            .is_some_and(|c| c.query == self.query && c.options == self.options);
        if !fresh {
            self.compiled = Some(CompiledQuery {
                query: self.query.clone(),
                options: self.options,
                pattern: compile_find(&self.query, self.options),
            });
        }
        self.compiled.as_ref().and_then(|c| c.pattern.clone())
    }

    fn cached_for(&self, revision: u64, key: &str) -> Option<&Cached> {
        self.cached
            .as_ref()
            .filter(|c| c.revision == revision && c.key == key)
    }

    /// The matches of the query on the text as it is now, searching for them if need be; `None` for no query.
    fn lookup(&mut self, doc: &mut Document) -> Option<Result<Ready, FindError>> {
        self.sync(doc);
        let pattern = match self.pattern()? {
            Ok(p) => p,
            Err(e) => return Some(Err(FindError::Invalid(e))),
        };
        let revision = doc.revision();
        if self.cached_for(revision, pattern.key()).is_none() {
            let job = SearchJob {
                revision,
                rope: doc.rope().clone(),
                pattern: pattern.clone(),
            };
            self.accept(job.run());
        }
        let (found, all) = match &self.cached.as_ref()?.found {
            Ok((found, all)) => (Arc::clone(found), Arc::clone(all)),
            Err(SearchError::TooExpensive) => return Some(Err(FindError::TooExpensive)),
        };
        let rope = doc.rope().clone();
        let spans = self.scoped_spans(&rope, revision, pattern.key(), all);
        Some(Ok(Ready {
            rope,
            pattern,
            found,
            spans,
        }))
    }

    /// [`FindModel::lookup`] when it found matches.
    fn ready(&mut self, doc: &mut Document) -> Option<Ready> {
        self.lookup(doc)?.ok()
    }

    /// The kept matches less those outside the scope, kept for one result and one scope.
    fn scoped_spans(
        &mut self,
        rope: &Rope,
        revision: u64,
        key: &str,
        all: Arc<[MatchSpan]>,
    ) -> Arc<[MatchSpan]> {
        let Some(scope) = self.scope else {
            return all;
        };
        let (from, to) = (offset(rope, scope.start), offset(rope, scope.end));
        if let Some(s) = &self.scoped
            && s.revision == revision
            && s.key == key
            && (s.from, s.to) == (from, to)
        {
            return Arc::clone(&s.spans);
        }
        let spans: Arc<[MatchSpan]> = Arc::from(self.in_scope(rope, &all));
        self.scoped = Some(Scoped {
            revision,
            key: key.to_owned(),
            from,
            to,
            spans: Arc::clone(&spans),
        });
        spans
    }

    /// `spans` less the matches not wholly inside the scope.
    fn in_scope(&self, rope: &Rope, spans: &[MatchSpan]) -> Vec<MatchSpan> {
        let Some(scope) = self.scope else {
            return spans.to_vec();
        };
        let (from, to) = (offset(rope, scope.start), offset(rope, scope.end));
        spans[first_from(spans, from)..]
            .iter()
            .take_while(|s| s.start < to)
            .filter(|s| s.end <= to)
            .copied()
            .collect()
    }
}

/// An outcome with only a message.
fn message(message: FindMessage) -> FindOutcome {
    FindOutcome {
        message: Some(message),
        ..FindOutcome::default()
    }
}

/// `p` as a byte offset into `rope`'s text, clamped into it.
fn offset(rope: &Rope, p: Pos) -> usize {
    rope.offset_at(rope.clamp(p)).unwrap_or(0)
}

/// Shows `r` as the match reached: selects it, or in Vi mode puts the cursor on its start.
fn place(doc: &mut Document, mode: FindMode, r: Range) {
    let sel = match mode {
        FindMode::Normal => Selection {
            anchor: r.start,
            head: r.end,
        },
        FindMode::Vi => Selection::cursor(r.start),
    };
    doc.set_selection(sel, false);
}

/// The selection, or in Vi mode the cursor alone.
fn current_range(selection: Selection, mode: FindMode) -> Range {
    match mode {
        FindMode::Normal => selection.range(),
        FindMode::Vi => Range::at(selection.head),
    }
}

/// The match `selection` is exactly on, or in Vi mode the one starting at the cursor.
fn current_index(
    selection: Selection,
    mode: FindMode,
    rope: &Rope,
    spans: &[MatchSpan],
) -> Option<usize> {
    let sel = current_range(selection, mode);
    let start = offset(rope, sel.start);
    let k = first_from(spans, start);
    let span = spans.get(k).filter(|s| s.start == start)?;
    (mode == FindMode::Vi || span.end == offset(rope, sel.end)).then_some(k)
}
