//! What a pane draws around its text and what it does when that is touched (Lohe `lohe.md` L3d-3 d2): fold marks
//! and folding, sticky headers, indentation guides, the minimap and the cursor's glide. A child of `pane`, so it
//! reaches the pane's own state.

#![allow(
    clippy::wildcard_imports,
    reason = "a part of `pane`, kept apart for length: it works with all that `pane` works with"
)]

use std::ops::Range as Bytes;

use super::*;
use crate::multicursor::all_selections;
use crate::text::leading_whitespace;

/// Where a click in the gutter landed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GutterHit {
    /// On a fold mark.
    Fold,
    /// On a line number.
    Number,
}

impl Pane {
    /// The fold marks, guides, sticky headers, minimap and glide of `frame`, whose rows show `window`.
    pub(super) fn decorate(
        &mut self,
        file: &mut OpenFile,
        frame: &mut Frame,
        window: &Bytes<usize>,
    ) {
        let Some(metrics) = self.metrics else {
            return;
        };
        if frame.rows.is_empty() {
            return;
        }
        let options = self.options;
        let first_row = frame.first_row;
        let lines: Vec<(usize, usize)> = {
            let rows = self
                .layout
                .current_for(&mut file.doc, &mut self.folds, &self.cursors);
            (first_row..first_row + frame.rows.len())
                .map(|row| {
                    let slice = rows.row_slice(row);
                    (slice.line, slice.sub)
                })
                .collect()
        };
        if options.folding {
            for (row, (line, sub)) in frame.rows.iter_mut().zip(&lines) {
                if *sub != 0 {
                    continue;
                }
                if let Some(closed) = self.folds.closed_at(&mut file.doc, *line) {
                    row.fold = Some(FoldMark::Closed);
                    row.folded = Some(closed.end - closed.start);
                } else if file.fold_at(*line).is_some() {
                    row.fold = Some(FoldMark::Open);
                }
            }
        }
        if options.guides {
            self.guide_rows(file, frame, &lines, window);
        }
        if options.sticky {
            self.pin_headers(file, frame, &metrics, window);
        } else {
            self.sticky_lines.clear();
            self.sticky_height = 0.0;
        }
        // Always while it is on: the surface makes room for it and tells its height only once a frame has one.
        if options.minimap {
            frame.minimap = Some(self.minimap(file, &metrics));
        }
        // The find bar's marks lie under the selection, a snippet's other stops over it (d3).
        let shown = first_row..=first_row + frame.rows.len() - 1;
        let mut marks = self.find_marks(file, shown.clone(), window);
        marks.append(&mut frame.marks);
        marks.extend(self.snippet_marks(file, shown.clone(), window));
        frame.marks = marks;
        self.vi_decorate(file, frame, &shown, window);
        self.lsp_decorate(file, frame, &lines, shown, window);
        self.show_trail(file, frame);
        self.aim_glide(file, frame, &metrics, window);
    }

    /// The minimap's height: as the surface told it, or the view's own before it has.
    fn minimap_height(metrics: &Metrics) -> f32 {
        if metrics.minimap_height > 0.0 {
            metrics.minimap_height
        } else {
            rows_px(metrics.shown, metrics.row_height.max(1.0))
        }
    }

    /// The minimap: its ink is worked out anew only when the text, its colours, the folds or the rows it shows
    /// changed — a cursor's move or a glide's frame reuses it.
    fn minimap(&mut self, file: &mut OpenFile, metrics: &Metrics) -> MinimapFrame {
        let options = self.options;
        let folds = self.folds.version(&mut file.doc);
        let rows = self
            .layout
            .current_for(&mut file.doc, &mut self.folds, &self.cursors);
        let row_h = metrics.row_height.max(1.0);
        let input = minimap_input(
            rows.total_rows(),
            row_h,
            rows_px(metrics.rows.max(1), row_h),
            self.scroll,
            Self::minimap_height(metrics),
        );
        let layout = minimap_layout(&input);
        let key = MinimapKey {
            revision: file.doc.revision(),
            colours: file.colours,
            folds,
            rows: layout.rows.clone(),
            wrap: rows.options(),
            brackets: options.brackets,
        };
        let ink = match self.minimap_ink.take() {
            Some((known, ink)) if known == key => ink,
            _ => {
                let spans = match (&mut file.highlighter, layout.rows.is_empty()) {
                    (Some(highlighter), false) => visible_spans(
                        highlighter,
                        rows,
                        rows.row_slice(layout.rows.start).line
                            ..=rows.row_slice(layout.rows.end - 1).line,
                        options.brackets,
                    ),
                    _ => Vec::new(),
                };
                minimap_ink(layout.rows.clone(), rows, &spans, options.tab_size)
            }
        };
        let frame = minimap_frame(&layout, ink.clone());
        self.minimap_ink = Some((key, ink));
        frame
    }

    /// The guides of every row, and the stronger one of the block the cursor is in.
    fn guide_rows(
        &mut self,
        file: &mut OpenFile,
        frame: &mut Frame,
        lines: &[(usize, usize)],
        window: &Bytes<usize>,
    ) {
        let (Some((first, _)), Some((last, _))) = (lines.first(), lines.last()) else {
            return;
        };
        let tab_size = self.options.tab_size;
        let cursor_line = self.sel.head.line;
        let guides = indent_guides(
            file.doc.rope(),
            *first,
            *last,
            file.doc.indent().size,
            tab_size,
        );
        // The innermost block whose hidden lines hold the cursor: its guide stands at its header's indentation.
        let active = file
            .folds_around(cursor_line)
            .into_iter()
            .find(|range| range.start < cursor_line)
            .map(|range| {
                let header = file.doc.rope().line(range.start).unwrap_or_default();
                let cell = display_column(header, leading_whitespace(header).len(), tab_size);
                (cell, range.start + 1..=range.end)
            });
        for (row, (line, _)) in frame.rows.iter_mut().zip(lines) {
            let (shown, strong) = row_guides(&guides, *line, window, active.clone());
            row.guides = shown;
            row.active_guide = strong;
        }
    }

    /// The headers that stick above the text, as rows like the others.
    fn pin_headers(
        &mut self,
        file: &mut OpenFile,
        frame: &mut Frame,
        metrics: &Metrics,
        window: &Bytes<usize>,
    ) {
        let row_h = metrics.row_height.max(1.0);
        let options = self.options;
        let cursor_line = self.sel.head.line;
        let slot_lines: Vec<usize> = {
            let rows = self
                .layout
                .current_for(&mut file.doc, &mut self.folds, &self.cursors);
            let total = rows.total_rows();
            (0..=MAX_STICKY)
                .map(|slot| {
                    let row = whole_rows(self.scroll + rows_px(slot, row_h), row_h).min(total - 1);
                    rows.line_at(row).line
                })
                .collect()
        };
        // Several slots over one line ask once.
        let mut slot_lines = slot_lines;
        slot_lines.dedup();
        let candidates = sticky_candidates(slot_lines, |line| file.folds_around(line));
        let rows = self
            .layout
            .current_for(&mut file.doc, &mut self.folds, &self.cursors);
        let sticky = sticky_at(&candidates, &rows, self.scroll, row_h, MAX_STICKY);
        let guides = sticky.headers.first().map(|outer| {
            let inner = sticky.headers.last().map_or(outer.start, |h| h.start);
            indent_guides(
                file.doc.rope(),
                outer.start,
                inner,
                file.doc.indent().size,
                options.tab_size,
            )
        });
        let mut pinned = Vec::with_capacity(sticky.headers.len());
        for header in &sticky.headers {
            let slice = rows.row_slice(rows.first_row(header.start));
            let spans = match &mut file.highlighter {
                Some(highlighter) => visible_spans(
                    highlighter,
                    rows,
                    header.start..=header.start,
                    options.brackets,
                ),
                None => Vec::new(),
            };
            let line_spans = spans.first().map_or(&[][..], |(_, s)| s.as_slice());
            let hidden = self
                .folds
                .hidden_between(&mut file.doc, header.start, cursor_line);
            let (shown_guides, _) = guides.as_ref().map_or((Vec::new(), None), |g| {
                row_guides(g, header.start, window, None)
            });
            pinned.push(FrameRow {
                stretches: row_stretches(
                    rows.line_text(header.start),
                    slice.start,
                    slice.end,
                    slice.indent,
                    options.tab_size,
                    line_spans,
                    window.clone(),
                ),
                gutter: (options.gutter != GutterMode::Off)
                    .then(|| line_label(header.start, cursor_line, options.gutter, hidden)),
                current: header.start == cursor_line,
                fold: options.folding.then_some(FoldMark::Open),
                folded: None,
                guides: if options.guides {
                    shown_guides
                } else {
                    Vec::new()
                },
                active_guide: None,
                ..FrameRow::default()
            });
        }
        self.sticky_lines = sticky.headers.iter().map(|h| h.start).collect();
        self.sticky_height = sticky.height;
        frame.sticky = pinned;
        frame.sticky_push = sticky.push;
    }

    /// Aims the cursor's glide at where the main cursor is now and puts its drawn place into `frame`.
    fn aim_glide(
        &mut self,
        file: &mut OpenFile,
        frame: &mut Frame,
        metrics: &Metrics,
        window: &Bytes<usize>,
    ) {
        let cell = self
            .layout
            .current_for(&mut file.doc, &mut self.folds, &self.cursors)
            .cursor_cell(self.sel.head);
        let cell_w = metrics.cell_width.max(1.0);
        let row_h = metrics.row_height.max(1.0);
        let target = Point {
            x: rows_px(cell.cell, cell_w),
            y: rows_px(cell.row, row_h),
        };
        // Only a cursor that went elsewhere in the text glides; one whose place moved on screen goes along.
        let head = self.sel.head;
        if self.glide_from.replace(head) == Some(head) {
            self.glide.shift_to(target);
        } else {
            self.glide.aim(target, self.options.glide);
        }
        frame.glide = self.glide.paint(Point {
            x: rows_px(window.start, cell_w),
            y: self.scroll,
        });
    }

    /// One step of what moves on its own — the cursor's glide, an agent's trail fading —, `dt_ms` after the last:
    /// whether something still moves (then the host draws again soon).
    pub fn tick(&mut self, dt_ms: f32) -> bool {
        let gliding = self.glide.tick(dt_ms);
        let glowing = self.tick_trail(dt_ms);
        gliding || glowing
    }

    /// Whether something moves on its own: the cursor's glide, an agent's trail.
    #[must_use]
    pub fn animating(&self) -> bool {
        self.glide.moving() || self.trail.is_some()
    }

    /// A fold key: fold the block around the cursor, open the fold there, fold or open everything.
    pub(super) fn fold_key(&mut self, file: &mut OpenFile, key: FoldKey) {
        self.enter(file);
        let line = self.sel.head.line;
        match key {
            FoldKey::Fold => {
                // The innermost block still open: on the header of a folded one, its parent folds.
                let open = file
                    .folds_around(line)
                    .into_iter()
                    .find(|range| self.folds.closed_at(&mut file.doc, range.start).is_none());
                if let Some(range) = open {
                    self.close_fold(file, range);
                }
            }
            FoldKey::Unfold => {
                if let Some(range) = self.folds.closed_around(&mut file.doc, line) {
                    self.folds.open(&mut file.doc, range.start);
                }
            }
            FoldKey::FoldAll => {
                let all = file.all_folds();
                // Every cursor would open the fold around it again at once: one cursor stays, on the outermost header
                // around it (where it is when that is its line).
                let outer = file.folds_around(line).last().copied();
                match outer {
                    Some(outer) if outer.start != line => Self::put_cursor_on(file, outer.start),
                    _ => Self::single_cursor(file),
                }
                self.folds.close_all(&mut file.doc, &all);
            }
            FoldKey::UnfoldAll => self.folds.open_all(&mut file.doc),
        }
        self.leave(file);
        self.reveal_cursor(file);
    }

    /// Folds `range`. A cursor inside it would open it again at once: if any is, one cursor stays, on its header.
    fn close_fold(&mut self, file: &mut OpenFile, range: FoldRange) {
        let inside = |p: Pos| p.line > range.start && p.line <= range.end;
        let hidden = all_selections(&file.doc)
            .iter()
            .any(|sel| inside(sel.head) || inside(sel.anchor));
        if hidden {
            Self::put_cursor_on(file, range.start);
        }
        self.folds.close(&mut file.doc, range);
    }

    /// The main cursor at the end of `line`, the only one.
    fn put_cursor_on(file: &mut OpenFile, line: usize) {
        let len = file.doc.rope().line(line).map_or(0, str::len);
        file.doc
            .set_selection(Selection::cursor(Pos::new(line, len)), false);
    }

    /// The main cursor where it is, the only one.
    fn single_cursor(file: &mut OpenFile) {
        let head = file.doc.selection().head;
        file.doc.set_selection(Selection::cursor(head), false);
    }

    /// A click in the gutter on `row`: on a fold mark it folds or opens there, on a number it selects the line.
    pub fn gutter(&mut self, file: &mut OpenFile, row: usize, hit: GutterHit) {
        let line = {
            let rows = self
                .layout
                .current_for(&mut file.doc, &mut self.folds, &self.cursors);
            rows.line_at(row.min(rows.total_rows() - 1)).line
        };
        self.enter(file);
        match hit {
            GutterHit::Fold => {
                if self.folds.closed_at(&mut file.doc, line).is_some() {
                    self.folds.open(&mut file.doc, line);
                } else if let Some(range) = file.fold_at(line) {
                    self.close_fold(file, range);
                }
            }
            GutterHit::Number => {
                let last = file.doc.rope().line_count() - 1;
                let end = if line < last {
                    Pos::new(line + 1, 0)
                } else {
                    Pos::new(line, file.doc.rope().line(line).map_or(0, str::len))
                };
                file.doc.set_selection(
                    Selection {
                        anchor: Pos::new(line, 0),
                        head: end,
                    },
                    false,
                );
            }
        }
        self.leave(file);
    }

    /// A click on the mark after a folded line: the fold opens.
    pub fn fold_pill(&mut self, file: &mut OpenFile, row: usize) {
        let line = {
            let rows = self
                .layout
                .current_for(&mut file.doc, &mut self.folds, &self.cursors);
            rows.line_at(row.min(rows.total_rows() - 1)).line
        };
        self.folds.open(&mut file.doc, line);
    }

    /// A click on pinned header `index` (outermost 0): the view scrolls to its line and the cursor goes there.
    pub fn sticky_click(&mut self, file: &mut OpenFile, index: usize) {
        let Some(line) = self.sticky_lines.get(index).copied() else {
            return;
        };
        self.enter(file);
        file.doc
            .set_selection(Selection::cursor(Pos::new(line, 0)), false);
        self.leave(file);
        let row = self
            .layout
            .current_for(&mut file.doc, &mut self.folds, &self.cursors)
            .first_row(line);
        // The headers outside it stay pinned above: its line goes right under them, not behind them.
        self.scroll = rows_px(row.saturating_sub(index), self.row_height());
        self.clamp_scroll(file);
    }

    /// The pointer on the minimap at `y` px from its top: pressed on the slider it holds it and drags the text along,
    /// pressed beside it centres the text there.
    pub fn minimap_pointer(&mut self, file: &mut OpenFile, kind: MouseKind, y: f32) {
        let Some(metrics) = self.metrics else {
            return;
        };
        let row_h = metrics.row_height.max(1.0);
        let total = self
            .layout
            .current_for(&mut file.doc, &mut self.folds, &self.cursors)
            .total_rows();
        let input = minimap_input(
            total,
            row_h,
            rows_px(metrics.rows.max(1), row_h),
            self.scroll,
            Self::minimap_height(&metrics),
        );
        match kind {
            MouseKind::Down => {
                if !on_slider(&input, y) {
                    self.scroll = scroll_for_click(&input, y);
                }
                // Held where the pointer is on the slider as it is now (after a click beside it, moved there), so a
                // drag carries on from here without a jump.
                let now = MinimapInput {
                    scroll_top: self.scroll,
                    ..input
                };
                self.minimap_grab = Some(y - minimap_layout(&now).slider_top);
            }
            MouseKind::Drag => {
                if let Some(grab) = self.minimap_grab {
                    self.scroll = scroll_for_slider(&input, y - grab);
                }
            }
            MouseKind::Up => self.minimap_grab = None,
            // A hover while held is no end of the drag.
            MouseKind::Move => {}
        }
        self.clamp_scroll(file);
    }

    /// The folds closed now, to keep for the file (`FoldState::serialize`).
    pub fn saved_folds(&mut self, file: &mut OpenFile) -> Vec<(usize, usize)> {
        self.folds.serialize(&mut file.doc)
    }

    /// Folds kept from before closed again (`FoldState::restore`).
    pub fn restore_folds(&mut self, file: &mut OpenFile, saved: &[(usize, usize)]) {
        self.folds.restore(&mut file.doc, saved);
    }
}

/// What a minimap's ink was worked out for: the same again reuses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MinimapKey {
    revision: u64,
    colours: u64,
    folds: u64,
    rows: Bytes<usize>,
    wrap: WrapOptions,
    brackets: bool,
}
