//! The find bar, snippets and an agent's trail in a pane (Lohe `lohe.md` L3d-3 d3). The find bar's rules are
//! `search::FindModel`'s and the bar itself is the host's (L3d-12): the pane runs the model on its file and puts its
//! matches into the frame. A snippet's tab stops are `snippet::SnippetSession`'s; ⇥ and ⇧⇥ walk them. An agent's
//! trail is `trail::trail_of` of a reload: the lines it changed glow for a moment, its flag at the last of them.

#![allow(
    clippy::wildcard_imports,
    reason = "a part of `pane`, kept apart for length: it works with all that `pane` works with"
)]

use std::ops::Range as Bytes;

use super::*;
use crate::multicursor::toggle_cursor;
use crate::search::{FindMessage, FindMode, FindOptions, FindOutcome, FindStatus};
use crate::snippet::{SnippetSession, expand_snippet};
use crate::trail::{Trail, trail_of};

/// How long an agent's trail glows, ms.
pub const TRAIL_MS: f32 = 1600.0;

/// What the host's find bar shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindView {
    /// The bar is open.
    pub visible: bool,
    /// What is looked for.
    pub query: String,
    /// What a match is replaced with.
    pub replacement: String,
    /// Regex, case, whole word, keep the case.
    pub options: FindOptions,
    /// Matches and where the bar stands among them, or why there are none.
    pub status: FindStatus,
    /// What the last action has to tell.
    pub message: Option<FindMessage>,
    /// Searching only in the text that was selected.
    pub in_selection: bool,
}

/// The trail glowing in one pane.
#[derive(Debug, Clone)]
pub(super) struct TrailGlow {
    lines: Vec<usize>,
    last: Option<usize>,
    agent: Option<String>,
    /// Ms left of the glow.
    left: f32,
}

impl OpenFile {
    /// The file's text replaced by `text` from disk, written there by `agent`: as [`OpenFile::reload`], and the lines
    /// that came out different glow in every pane for a moment, the agent's flag at the last of them.
    ///
    /// # Errors
    /// As [`Document::replace_all`].
    pub fn reload_by(
        &mut self,
        text: &str,
        now: Millis,
        agent: Option<String>,
    ) -> Result<(), EditError> {
        let before = self.doc.rope().text().to_owned();
        self.reload(text, now)?;
        let after = self.doc.rope().text().to_owned();
        let trail = trail_of(&before, &after);
        // Nothing came out different: nothing glows, and no agent is said to have changed anything.
        if trail.lines.is_empty() {
            return Ok(());
        }
        self.trail_count += 1;
        self.trail = Some(FileTrail {
            count: self.trail_count,
            revision: self.doc.revision(),
            trail,
            agent,
        });
        Ok(())
    }
}

impl Pane {
    /// The find bar's state for the host to draw. A closed bar searches nothing; an open one counts from this pane's
    /// own selection, whichever pane the document holds the cursors of just now.
    pub fn find_view(&mut self, file: &mut OpenFile) -> FindView {
        self.catch_up(file);
        let status = if self.find.visible() {
            self.find
                .status_at(&mut file.doc, FindMode::Normal, self.sel)
        } else {
            FindStatus::Empty
        };
        FindView {
            visible: self.find.visible(),
            query: self.find.query().to_owned(),
            replacement: self.find.replacement.clone(),
            options: self.find.options(),
            status,
            message: self.find_message,
            in_selection: self.find.scope().is_some(),
        }
    }

    /// Opens the find bar (⌘F, ⌥⌘F) on the text as it is.
    pub fn find_open(&mut self, file: &mut OpenFile) {
        self.enter(file);
        self.find.show(&mut file.doc, FindMode::Normal);
        self.leave(file);
        self.find_message = None;
    }

    /// Closes the find bar; its matches are no longer marked.
    pub fn find_close(&mut self, file: &mut OpenFile) {
        self.enter(file);
        let outcome = self.find.hide(&mut file.doc);
        self.finish_find(file, outcome);
    }

    /// The query changed (typing in the bar): the text is searched again, the first match after the cursor reached.
    pub fn find_query(&mut self, file: &mut OpenFile, query: &str) {
        self.enter(file);
        let outcome = self.find.set_query(&mut file.doc, FindMode::Normal, query);
        self.finish_find(file, outcome);
    }

    /// The replacement changed.
    pub fn find_replacement(&mut self, replacement: &str) {
        replacement.clone_into(&mut self.find.replacement);
    }

    /// Regex, case, whole word or keeping the case switched.
    pub fn find_options(&mut self, file: &mut OpenFile, options: FindOptions) {
        self.enter(file);
        let outcome = self
            .find
            .set_options(&mut file.doc, FindMode::Normal, options);
        self.finish_find(file, outcome);
    }

    /// The next match (⌘G, ↩ in the bar), or the one before (⇧⌘G, ⇧↩).
    pub fn find_next(&mut self, file: &mut OpenFile, backward: bool) {
        self.enter(file);
        let outcome = self.find.next(&mut file.doc, FindMode::Normal, backward);
        self.finish_find(file, outcome);
    }

    /// The selection becomes the query (⌘E).
    pub fn find_use_selection(&mut self, file: &mut OpenFile) {
        self.enter(file);
        let outcome = self.find.use_selection(&mut file.doc);
        self.finish_find(file, outcome);
    }

    /// Searching only in the selection, or everywhere again.
    pub fn find_toggle_scope(&mut self, file: &mut OpenFile) {
        self.enter(file);
        let outcome = self.find.toggle_scope(&mut file.doc, FindMode::Normal);
        self.finish_find(file, outcome);
    }

    /// Every match becomes a cursor (⌥↩ in the bar).
    pub fn find_select_all(&mut self, file: &mut OpenFile) {
        self.enter(file);
        let outcome = self.find.select_all(&mut file.doc, FindMode::Normal);
        self.finish_find(file, outcome);
    }

    /// Replaces the match the bar stands on, or every match: one undo step.
    ///
    /// # Errors
    /// As the document's edit: a read-only file refuses it.
    pub fn find_replace(
        &mut self,
        file: &mut OpenFile,
        all: bool,
        now: Millis,
    ) -> Result<(), EditError> {
        self.enter(file);
        let outcome = if all {
            self.find.replace_all(&mut file.doc, FindMode::Normal, now)
        } else {
            self.find.replace_one(&mut file.doc, FindMode::Normal, now)
        };
        match outcome {
            Ok(outcome) => {
                self.finish_find(file, outcome);
                Ok(())
            }
            Err(e) => {
                self.leave(file);
                Err(e)
            }
        }
    }

    /// Takes the cursors back after a find action and shows the match it reached. `outcome.commit` (the search to
    /// remember) is not passed on: the pane keeps its query itself, ⌘G works on it with the bar closed, and a search
    /// shared across tabs is a host's to build later.
    fn finish_find(&mut self, file: &mut OpenFile, outcome: FindOutcome) {
        self.leave(file);
        self.find_message = outcome.message;
        if outcome.reached.is_some() {
            self.reveal_cursor(file);
        }
    }

    /// The find bar's marks on the rows `shown`: every match, the current one, the scope.
    pub(super) fn find_marks(
        &mut self,
        file: &mut OpenFile,
        shown: RangeInclusive<usize>,
        window: &Bytes<usize>,
    ) -> Vec<FrameMark> {
        if !self.find.visible() {
            return Vec::new();
        }
        let rows = self
            .layout
            .current_for(&mut file.doc, &mut self.folds, &self.cursors);
        let (first_line, last_line) = (
            rows.row_slice(*shown.start()).line,
            rows.row_slice(*shown.end()).line,
        );
        let highlights = self.find.highlights_at(
            &mut file.doc,
            FindMode::Normal,
            first_line,
            last_line,
            self.sel,
        );
        let rows = self
            .layout
            .current_for(&mut file.doc, &mut self.folds, &self.cursors);
        let matches = highlights.matches.iter().flat_map(|(line, cols)| {
            cols.iter()
                .map(move |c| Range::new(Pos::new(*line, c.start), Pos::new(*line, c.end)))
        });
        let mut marks = range_marks(
            rows,
            // A scope its text was deleted out of has nothing to show.
            highlights.scope.filter(|s| s.start != s.end),
            shown.clone(),
            window,
            MarkKind::FindScope,
        );
        marks.extend(range_marks(
            rows,
            matches,
            shown.clone(),
            window,
            MarkKind::Match,
        ));
        marks.extend(range_marks(
            rows,
            highlights.current,
            shown,
            window,
            MarkKind::MatchCurrent,
        ));
        marks
    }

    /// Inserts `snippet` in place of the selection and selects its first tab stop; ⇥ and ⇧⇥ then walk its stops.
    ///
    /// # Errors
    /// As [`Pane::run`].
    pub fn insert_snippet(
        &mut self,
        file: &mut OpenFile,
        snippet: &str,
        now: Millis,
    ) -> Result<(), EditError> {
        self.end_snippet(file);
        // One copy, at the main cursor: the stops are walked in one place (as taking a completion does).
        if !self.extra.is_empty() {
            self.run(file, &Command::SingleCursor, now)?;
        }
        let expanded = expand_snippet(snippet);
        let start = self.sel.range().start;
        self.run(
            file,
            &Command::Insert {
                text: expanded.text.clone(),
                kind: crate::document::EditKind::Other,
            },
            now,
        )?;
        let at = |offset: usize| {
            let before = &expanded.text[..offset.min(expanded.text.len())];
            match before.rfind('\n') {
                None => Pos::new(start.line, start.col + before.len()),
                Some(nl) => Pos::new(
                    start.line + before.matches('\n').count(),
                    before.len() - nl - 1,
                ),
            }
        };
        let stops: Vec<Range> = expanded
            .stops
            .iter()
            .map(|stop| Range::new(at(stop.start), at(stop.end)))
            .collect();
        if stops.is_empty() {
            return Ok(());
        }
        self.enter(file);
        let mut session = SnippetSession::new(&mut file.doc, stops);
        if let Some(first) = session.current(&mut file.doc) {
            file.doc.set_selection(
                Selection {
                    anchor: first.start,
                    head: first.end,
                },
                false,
            );
        }
        self.snippet = Some(session);
        self.leave(file);
        self.reveal_cursor(file);
        Ok(())
    }

    /// ⇥ or ⇧⇥ while a snippet's stops are walked: the next or the one before is selected — the last one ends the
    /// walk. Whether the key was the snippet's.
    pub(super) fn snippet_key(&mut self, file: &mut OpenFile, input: &KeyInput) -> bool {
        if self.snippet.is_none() || input.key != "Tab" || input.meta || input.alt || input.ctrl {
            return false;
        }
        // A click, a find or a gutter click may have taken the cursor out of the stops since: then ⇥ is ⇥ again.
        self.catch_up(file);
        self.check_snippet(file, false);
        self.enter(file);
        let Some(session) = &mut self.snippet else {
            return false;
        };
        let stop = if input.shift {
            session.previous(&mut file.doc)
        } else {
            session.next(&mut file.doc)
        };
        let last = session.at_last();
        if stop.is_none() && (input.shift || !last) {
            // Nothing to go to (⇧⇥ at the first stop): the key does what it does without a snippet.
            return false;
        }
        if let Some(stop) = stop {
            file.doc.set_selection(
                Selection {
                    anchor: stop.start,
                    head: stop.end,
                },
                false,
            );
        }
        if last && !input.shift {
            self.end_snippet(file);
        }
        self.leave(file);
        self.reveal_cursor(file);
        true
    }

    /// Ends the walk through a snippet's stops once the cursor left them all, or when told to.
    pub(super) fn check_snippet(&mut self, file: &mut OpenFile, force_end: bool) {
        let leave = match &mut self.snippet {
            Some(session) => force_end || !session.holds(&mut file.doc, self.sel),
            None => false,
        };
        if leave {
            self.end_snippet(file);
        }
    }

    /// Gives a snippet's bookmark back.
    pub(super) fn end_snippet(&mut self, file: &mut OpenFile) {
        if let Some(session) = self.snippet.take() {
            session.end(&mut file.doc);
        }
    }

    /// The other stops of the snippet being walked, as marks on the rows `shown`.
    pub(super) fn snippet_marks(
        &mut self,
        file: &mut OpenFile,
        shown: RangeInclusive<usize>,
        window: &Bytes<usize>,
    ) -> Vec<FrameMark> {
        let Some(session) = &mut self.snippet else {
            return Vec::new();
        };
        let current = session.current(&mut file.doc);
        let stops = session.stops(&mut file.doc);
        let rows = self
            .layout
            .current_for(&mut file.doc, &mut self.folds, &self.cursors);
        range_marks(
            rows,
            stops.into_iter().filter(|stop| Some(*stop) != current),
            shown,
            window,
            MarkKind::SnippetStop,
        )
    }

    /// ⌥-click: a cursor more at `at`, or one fewer if one is there.
    pub(super) fn toggle_cursor_at(file: &mut OpenFile, at: Pos) {
        toggle_cursor(&mut file.doc, at);
    }

    /// Takes in a trail the file got since this pane last looked, and lays its glow on the rows of `frame`.
    pub(super) fn show_trail(&mut self, file: &mut OpenFile, frame: &mut Frame) {
        if let Some(fresh) = &file.trail
            && fresh.count != self.trail_seen
        {
            self.trail_seen = fresh.count;
            // Only while the text is still the one the agent wrote: after an edit the lines may be others.
            if fresh.revision == file.doc.revision() {
                let Trail { lines, last } = fresh.trail.clone();
                self.trail = Some(TrailGlow {
                    lines,
                    last,
                    agent: fresh.agent.clone(),
                    left: TRAIL_MS,
                });
            }
        }
        let Some(glow) = &self.trail else {
            return;
        };
        let strength = (glow.left / TRAIL_MS).clamp(0.0, 1.0);
        // What only glows is told to the screen reader too.
        frame.status.changed_by = Some(glow.agent.clone().unwrap_or_default());
        let lines: Vec<(usize, bool)> = {
            let rows = self
                .layout
                .current_for(&mut file.doc, &mut self.folds, &self.cursors);
            (frame.first_row..frame.first_row + frame.rows.len())
                .map(|row| {
                    let slice = rows.row_slice(row);
                    (slice.line, slice.last)
                })
                .collect()
        };
        for (row, (line, last_row)) in frame.rows.iter_mut().zip(lines) {
            if glow.lines.binary_search(&line).is_ok() {
                row.trail = Some(strength);
            }
            // On the last row of a wrapped line, where its text ends.
            if last_row && glow.last == Some(line) {
                row.flag.clone_from(&glow.agent);
            }
        }
    }

    /// One step of the trail's glow: whether it still glows.
    pub(super) fn tick_trail(&mut self, dt_ms: f32) -> bool {
        let Some(glow) = &mut self.trail else {
            return false;
        };
        glow.left -= dt_ms;
        if glow.left <= 0.0 {
            self.trail = None;
            return false;
        }
        true
    }
}

/// `ranges` as marks of `kind` on the rows `shown`, cut to the cells `window` and counted from its left edge.
pub(super) fn range_marks(
    rows: Rows<'_>,
    ranges: impl IntoIterator<Item = Range>,
    shown: RangeInclusive<usize>,
    window: &Bytes<usize>,
    kind: MarkKind,
) -> Vec<FrameMark> {
    ranges
        .into_iter()
        .flat_map(|r| {
            // An empty range (an empty stop) still shows: one cell wide at its place.
            let runs = rows.selection_runs(r, *shown.start(), *shown.end());
            // (Not on a line a fold hides: it has no row of its own.)
            let point = r.start == r.end;
            if runs.is_empty() && point && rows.row_count(r.start.line) > 0 {
                let cell = rows.cursor_cell(r.start);
                if shown.contains(&cell.row) {
                    return vec![(
                        Run {
                            row: cell.row,
                            from: cell.cell,
                            to: cell.cell,
                        },
                        true,
                    )];
                }
            }
            // An empty line inside a wider range is no mark of its own.
            runs.into_iter().map(|run| (run, false)).collect()
        })
        .filter_map(|(run, point)| {
            let (from, to) = (run.from.max(window.start), run.to.min(window.end));
            let empty_in = point && run.from == run.to && window.contains(&run.from);
            (from < to || empty_in).then(|| FrameMark {
                run: Run {
                    row: run.row,
                    from: from - window.start,
                    to: if empty_in {
                        from - window.start
                    } else {
                        to - window.start
                    },
                },
                kind,
            })
        })
        .collect()
}

/// The trail of a file's last reload by an agent.
#[derive(Debug, Clone)]
pub(super) struct FileTrail {
    /// Numbers the reloads, so each pane takes a trail in once.
    pub(super) count: u64,
    /// The text's revision right after the reload: a pane takes the trail in only while it is still that text.
    pub(super) revision: u64,
    pub(super) trail: Trail,
    pub(super) agent: Option<String>,
}
