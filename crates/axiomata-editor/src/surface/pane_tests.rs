use super::*;
use crate::IndentKind;
use crate::syntax::{PaintToken, SyntaxToken};

const SPACES: Indent = Indent {
    kind: IndentKind::Spaces,
    size: 4,
};

fn metrics(rows: usize, cells: usize) -> Metrics {
    Metrics {
        rows,
        shown: rows + 1,
        cells,
        cell_width: 8.0,
        row_height: 20.0,
    }
}

fn open(name: &str, text: &str) -> (OpenFile, Pane) {
    let mut file = OpenFile::new(name, text, SPACES);
    let mut pane = file.open_pane(PaneOptions::default());
    pane.resize(&mut file, metrics(10, 80));
    (file, pane)
}

fn text(file: &OpenFile) -> String {
    file.document().text_for_save()
}

fn row_text(row: &FrameRow) -> String {
    row.stretches.iter().map(|s| s.text.as_str()).collect()
}

fn type_str(file: &mut OpenFile, pane: &mut Pane, s: &str, now: u64) {
    pane.type_text(
        file,
        &TextInput {
            text: s.to_owned(),
            replace: None,
        },
        Millis(now),
    )
    .unwrap();
}

fn press(k: &str) -> KeyInput {
    KeyInput::new(k)
}

fn cmd(k: &str) -> KeyInput {
    let mut input = KeyInput::new(k);
    input.meta = true;
    input
}

#[test]
fn typing_merges_into_one_undo_step() {
    let (mut file, mut pane) = open("a.txt", "");
    for (i, c) in "hello".chars().enumerate() {
        type_str(&mut file, &mut pane, &c.to_string(), i as u64 * 100);
    }
    assert_eq!(text(&file), "hello");
    pane.key(&mut file, &cmd("z"), Millis(600)).unwrap();
    assert_eq!(text(&file), "");
    file.close_pane(pane);
}

#[test]
fn a_key_runs_its_command_or_hands_back_its_effect_or_is_ignored() {
    let (mut file, mut pane) = open("a.txt", "abc");
    assert_eq!(
        pane.key(&mut file, &press("ArrowRight"), Millis(0))
            .unwrap(),
        KeyOutcome::Done
    );
    assert_eq!(pane.selection().head, Pos::new(0, 1));
    assert_eq!(
        pane.key(&mut file, &cmd("s"), Millis(0)).unwrap(),
        KeyOutcome::Effect(Effect::Save)
    );
    assert_eq!(
        pane.key(&mut file, &press("x"), Millis(0)).unwrap(),
        KeyOutcome::Ignored
    );
    file.close_pane(pane);
}

#[test]
fn two_panes_show_one_text_and_keep_their_own_cursors() {
    let (mut file, mut a) = open("a.txt", "one\ntwo");
    let mut b = file.open_pane(PaneOptions::default());
    b.resize(&mut file, metrics(10, 80));
    // B's cursor at the start of "two".
    b.key(&mut file, &press("ArrowDown"), Millis(0)).unwrap();
    assert_eq!(b.selection().head, Pos::new(1, 0));
    // A types a line above it: B's cursor moves down with its text.
    type_str(&mut file, &mut a, "zero\n", 1000);
    assert_eq!(text(&file), "zero\none\ntwo");
    let frame = b.frame(&mut file);
    assert_eq!(frame.status.line, 3);
    assert_eq!(b.selection().head, Pos::new(2, 0));
    // A's cursor stayed its own.
    assert_eq!(a.selection().head, Pos::new(1, 0));
    // B types where its cursor is.
    type_str(&mut file, &mut b, "2", 2000);
    assert_eq!(text(&file), "zero\none\n2two");
    assert_eq!(row_text(&a.frame(&mut file).rows[2]), "2two");
    file.close_pane(a);
    file.close_pane(b);
}

#[test]
fn an_input_method_replaces_the_piece_it_names() {
    let (mut file, mut pane) = open("a.txt", "caf");
    pane.key(&mut file, &cmd("ArrowRight"), Millis(0)).unwrap();
    type_str(&mut file, &mut pane, "e", 100);
    // Holding "e" offers "é": macOS replaces the "e" just typed.
    pane.type_text(
        &mut file,
        &TextInput {
            text: "é".to_owned(),
            replace: Some(3..4),
        },
        Millis(300),
    )
    .unwrap();
    assert_eq!(text(&file), "café");
    assert_eq!(pane.selection().head, Pos::new(0, "café".len()));
    let frame = pane.frame(&mut file);
    let ime = frame.ime.unwrap();
    assert_eq!(ime.text, "café");
    assert_eq!(ime.selection, 5..5);
    file.close_pane(pane);
}

#[test]
fn a_frame_shows_the_visible_rows_with_gutter_cursor_and_selection() {
    let (mut file, mut pane) = open("a.txt", "alpha\nbeta\ngamma");
    pane.key(&mut file, &press("ArrowDown"), Millis(0)).unwrap();
    let mut shift_right = press("ArrowRight");
    shift_right.shift = true;
    pane.key(&mut file, &shift_right, Millis(0)).unwrap();
    pane.key(&mut file, &shift_right, Millis(0)).unwrap();
    let frame = pane.frame(&mut file);
    assert_eq!(frame.first_row, 0);
    assert_eq!(frame.total_rows, 3);
    let texts: Vec<String> = frame.rows.iter().map(row_text).collect();
    assert_eq!(texts, ["alpha", "beta", "gamma"]);
    let gutters: Vec<_> = frame.rows.iter().map(|r| r.gutter.clone()).collect();
    assert_eq!(
        gutters,
        [Some("1".into()), Some("2".into()), Some("3".into())]
    );
    assert_eq!(frame.gutter_cells, 2);
    assert!(frame.rows[1].current && !frame.rows[0].current);
    assert_eq!(
        frame.cursors,
        [FrameCursor {
            row: 1,
            cell: 2,
            shape: CursorShape::Bar
        }]
    );
    assert_eq!(frame.marks.len(), 1);
    assert_eq!(
        (
            frame.marks[0].run.row,
            frame.marks[0].run.from,
            frame.marks[0].run.to
        ),
        (1, 0, 2)
    );
    assert_eq!(
        frame.status,
        CursorStatus {
            line: 2,
            column: 3,
            selected: 2
        }
    );
    file.close_pane(pane);
}

#[test]
fn a_rust_file_comes_coloured() {
    let (mut file, mut pane) = open("main.rs", "fn main() {}\n");
    assert_eq!(file.language(), Some("rust"));
    let frame = pane.frame(&mut file);
    let first = &frame.rows[0].stretches[0];
    assert_eq!(first.text, "fn main() {}");
    assert_eq!(first.spans[0].range, 0..2);
    assert_eq!(
        first.spans[0].token,
        PaintToken::Syntax(SyntaxToken::Keyword)
    );
    file.close_pane(pane);
    drop(file.close());
}

#[test]
fn scrolling_stays_between_the_top_and_the_last_row_and_moves_by_part_of_a_row() {
    let lines: Vec<String> = (1..=100).map(|n| format!("line {n}")).collect();
    let (mut file, mut pane) = open("a.txt", &lines.join("\n"));
    pane.scroll_by(&mut file, -50.0);
    assert!(pane.scroll().abs() < f32::EPSILON);
    pane.scroll_by(&mut file, 45.0);
    let frame = pane.frame(&mut file);
    assert_eq!(frame.first_row, 2);
    assert!((frame.offset - 5.0).abs() < 1e-3);
    assert_eq!(frame.rows.len(), 11);
    assert_eq!(row_text(&frame.rows[0]), "line 3");
    pane.scroll_by(&mut file, 1e9);
    assert_eq!(pane.frame(&mut file).first_row, 99);
    pane.scroll_to_row(&mut file, 10.5);
    let frame = pane.frame(&mut file);
    assert_eq!(frame.first_row, 10);
    assert!((frame.offset - 10.0).abs() < 1e-3);
    file.close_pane(pane);
}

#[test]
fn the_cursor_stays_in_view_as_it_moves() {
    let lines: Vec<String> = (1..=100).map(|n| format!("line {n}")).collect();
    let (mut file, mut pane) = open("a.txt", &lines.join("\n"));
    for _ in 0..15 {
        pane.key(&mut file, &press("ArrowDown"), Millis(0)).unwrap();
    }
    // Row 15 is the last whole row of ten: rows 6–15 are shown.
    assert!((pane.scroll() - 120.0).abs() < 1e-3);
    pane.key(&mut file, &cmd("ArrowUp"), Millis(0)).unwrap();
    assert!(pane.scroll().abs() < f32::EPSILON);
    file.close_pane(pane);
}

fn click(row: usize, cell: f32, clicks: u8) -> Mouse {
    Mouse {
        kind: MouseKind::Down,
        row,
        cell,
        clicks,
        shift: false,
    }
}

#[test]
fn clicks_place_the_cursor_take_a_word_or_a_line() {
    let (mut file, mut pane) = open("a.txt", "hello world\nnext");
    pane.mouse(&mut file, click(0, 7.4, 1));
    assert_eq!(pane.selection(), Selection::cursor(Pos::new(0, 7)));
    pane.mouse(&mut file, click(0, 7.4, 2));
    assert_eq!(
        pane.selection(),
        Selection {
            anchor: Pos::new(0, 6),
            head: Pos::new(0, 11)
        }
    );
    pane.mouse(&mut file, click(0, 2.0, 3));
    assert_eq!(
        pane.selection(),
        Selection {
            anchor: Pos::new(0, 0),
            head: Pos::new(1, 0)
        }
    );
    // Past the end and left of the text, a click stays in the text.
    pane.mouse(&mut file, click(99, -3.0, 1));
    assert_eq!(pane.selection(), Selection::cursor(Pos::new(1, 0)));
    file.close_pane(pane);
}

#[test]
fn shift_click_grows_the_selection_and_a_drag_grows_by_words() {
    let (mut file, mut pane) = open("a.txt", "one two three");
    pane.mouse(&mut file, click(0, 1.0, 1));
    let mut shifted = click(0, 6.0, 1);
    shifted.shift = true;
    pane.mouse(&mut file, shifted);
    assert_eq!(
        pane.selection(),
        Selection {
            anchor: Pos::new(0, 1),
            head: Pos::new(0, 6)
        }
    );
    pane.mouse(&mut file, click(0, 5.0, 2));
    pane.mouse(
        &mut file,
        Mouse {
            kind: MouseKind::Drag,
            ..click(0, 10.0, 2)
        },
    );
    assert_eq!(
        pane.selection(),
        Selection {
            anchor: Pos::new(0, 4),
            head: Pos::new(0, 13)
        }
    );
    // Dragging back before the word: the selection turns round and keeps the first word whole.
    pane.mouse(
        &mut file,
        Mouse {
            kind: MouseKind::Drag,
            ..click(0, 1.0, 2)
        },
    );
    assert_eq!(
        pane.selection(),
        Selection {
            anchor: Pos::new(0, 7),
            head: Pos::new(0, 0)
        }
    );
    pane.mouse(
        &mut file,
        Mouse {
            kind: MouseKind::Up,
            ..click(0, 1.0, 2)
        },
    );
    file.close_pane(pane);
}

#[test]
fn a_narrow_pane_wraps_when_asked() {
    let mut file = OpenFile::new("a.txt", "aaaa bbbb cccc dddd", SPACES);
    let mut pane = file.open_pane(PaneOptions {
        wrap: true,
        ..PaneOptions::default()
    });
    pane.resize(&mut file, metrics(10, 10));
    let frame = pane.frame(&mut file);
    assert_eq!(frame.total_rows, 2);
    assert_eq!(frame.rows[0].gutter.as_deref(), Some("1"));
    assert_eq!(frame.rows[1].gutter, None);
    file.close_pane(pane);
}

#[test]
fn copy_cut_and_paste_go_through_the_pane() {
    let (mut file, mut pane) = open("a.txt", "abc\ndef");
    let clip = pane.copy(&mut file).unwrap();
    assert!(clip.whole_line);
    assert_eq!(clip.text, "abc\n");
    let cut = pane.cut(&mut file, Millis(0)).unwrap();
    assert_eq!(cut.text, "abc\n");
    assert_eq!(text(&file), "def");
    pane.paste(&mut file, &cut, Millis(2000)).unwrap();
    assert_eq!(text(&file), "abc\ndef");
    file.close_pane(pane);
}

#[test]
fn a_reload_moves_every_panes_cursor_along() {
    let (mut file, mut pane) = open("a.txt", "x\ny\nz");
    pane.key(&mut file, &cmd("ArrowDown"), Millis(0)).unwrap();
    file.reload("x\nz", Millis(10)).unwrap();
    let frame = pane.frame(&mut file);
    assert_eq!(frame.total_rows, 2);
    assert!(pane.selection().head.line <= 1);
    type_str(&mut file, &mut pane, "!", 20);
    assert_eq!(text(&file).matches('!').count(), 1);
    file.close_pane(pane);
}

#[test]
fn a_frame_before_the_first_resize_is_empty_but_valid() {
    let mut file = OpenFile::new("a.txt", "abc", SPACES);
    let mut pane = file.open_pane(PaneOptions::default());
    let frame = pane.frame(&mut file);
    assert_eq!(frame.rows, []);
    assert_eq!(frame.cursors, []);
    assert_eq!(frame.total_rows, 1);
    file.close_pane(pane);
}

#[test]
fn undo_in_one_pane_takes_back_what_the_other_typed_and_both_follow() {
    let (mut file, mut a) = open("a.txt", "x");
    let mut b = file.open_pane(PaneOptions::default());
    b.resize(&mut file, metrics(10, 80));
    type_str(&mut file, &mut a, "A", 0);
    b.key(&mut file, &cmd("ArrowRight"), Millis(0)).unwrap();
    type_str(&mut file, &mut b, "B", 5000);
    assert_eq!(text(&file), "AxB");
    // Undo in A takes the last step back, which was B's.
    a.key(&mut file, &cmd("z"), Millis(10_000)).unwrap();
    assert_eq!(text(&file), "Ax");
    let frame = b.frame(&mut file);
    assert_eq!(row_text(&frame.rows[0]), "Ax");
    assert!(b.selection().head.col <= 2);
    type_str(&mut file, &mut b, "!", 20_000);
    assert_eq!(text(&file).matches('!').count(), 1);
    file.close_pane(a);
    file.close_pane(b);
}

#[test]
fn after_the_acting_pane_closes_another_one_acts_with_its_own_cursor() {
    let (mut file, mut a) = open("a.txt", "one\ntwo");
    let mut b = file.open_pane(PaneOptions::default());
    b.resize(&mut file, metrics(10, 80));
    b.key(&mut file, &press("ArrowDown"), Millis(0)).unwrap();
    a.key(&mut file, &cmd("ArrowRight"), Millis(0)).unwrap();
    file.close_pane(a);
    type_str(&mut file, &mut b, "2", 1000);
    assert_eq!(text(&file), "one\n2two");
    file.close_pane(b);
}

#[test]
fn an_input_method_replacing_after_a_click_is_a_step_of_its_own() {
    let (mut file, mut pane) = open("a.txt", "ab");
    pane.key(&mut file, &cmd("ArrowRight"), Millis(0)).unwrap();
    type_str(&mut file, &mut pane, "c", 100);
    pane.mouse(&mut file, click(0, 0.0, 1));
    pane.type_text(
        &mut file,
        &TextInput {
            text: "A".to_owned(),
            replace: Some(0..1),
        },
        Millis(200),
    )
    .unwrap();
    assert_eq!(text(&file), "Abc");
    pane.key(&mut file, &cmd("z"), Millis(300)).unwrap();
    assert_eq!(text(&file), "abc");
    pane.key(&mut file, &cmd("z"), Millis(400)).unwrap();
    assert_eq!(text(&file), "ab");
    let mut redo = cmd("z");
    redo.shift = true;
    pane.key(&mut file, &redo, Millis(500)).unwrap();
    assert_eq!(text(&file), "abc");
    // The typing step's own cursor comes back, not the replaced piece.
    assert_eq!(pane.selection(), Selection::cursor(Pos::new(0, 3)));
    file.close_pane(pane);
}

#[test]
fn an_edit_outside_the_panes_moves_the_acting_panes_cursor_too() {
    let (mut file, mut pane) = open("a.txt", "abc");
    pane.key(&mut file, &cmd("ArrowRight"), Millis(0)).unwrap();
    let start = Pos::new(0, 0);
    file.document_mut()
        .edit(
            &[crate::document::Change {
                range: Range::new(start, start),
                text: ">> ".to_owned(),
            }],
            Selection::cursor(start),
            crate::document::EditKind::Other,
            Millis(10),
        )
        .unwrap();
    let frame = pane.frame(&mut file);
    assert_eq!(pane.selection().head, Pos::new(0, 6));
    assert_eq!(frame.cursors[0].cell, 6);
    file.close_pane(pane);
}

#[test]
fn a_wrapped_row_keeps_its_lines_tab_stops_in_the_frame() {
    let mut file = OpenFile::new("a.txt", "abcdefghij\tk", SPACES);
    let mut pane = file.open_pane(PaneOptions {
        wrap: true,
        ..PaneOptions::default()
    });
    pane.resize(&mut file, metrics(10, 8));
    let frame = pane.frame(&mut file);
    assert_eq!(frame.total_rows, 2);
    // The second row starts at "ij" (display column 8): the tab after them reaches column 12, two cells.
    assert_eq!(row_text(&frame.rows[1]), "ij  k");
    file.close_pane(pane);
}

#[test]
fn a_pane_scrolled_past_a_text_another_pane_shortened_comes_back() {
    let lines: Vec<String> = (1..=50).map(|n| format!("{n}")).collect();
    let (mut file, mut a) = open("a.txt", &lines.join("\n"));
    let mut b = file.open_pane(PaneOptions::default());
    b.resize(&mut file, metrics(10, 80));
    b.scroll_to_row(&mut file, 45.0);
    let mut all = cmd("a");
    all.shift = false;
    a.key(&mut file, &all, Millis(0)).unwrap();
    type_str(&mut file, &mut a, "short", 100);
    let frame = b.frame(&mut file);
    assert_eq!(frame.first_row, 0);
    assert!(b.scroll().abs() < f32::EPSILON);
    file.close_pane(a);
    file.close_pane(b);
}

mod random {
    use proptest::prelude::*;

    use super::*;

    /// One thing a person (or an input method) does to one of two panes.
    #[derive(Debug, Clone)]
    enum Act {
        Key(&'static str, bool, bool, bool),
        Type(String),
        Replace(String, usize, usize),
        Mouse(u8, usize, f32, u8, bool),
        Scroll(f32),
        Resize(usize, usize, bool),
    }

    const KEYS: [&str; 18] = [
        "ArrowLeft",
        "ArrowRight",
        "ArrowUp",
        "ArrowDown",
        "Home",
        "End",
        "PageUp",
        "PageDown",
        "Backspace",
        "Delete",
        "Tab",
        "Enter",
        "Escape",
        "z",
        "l",
        "d",
        "u",
        "/",
    ];

    fn act() -> impl Strategy<Value = Act> {
        prop_oneof![
            (0..KEYS.len(), any::<bool>(), any::<bool>(), any::<bool>())
                .prop_map(|(k, meta, alt, shift)| Act::Key(KEYS[k], meta, alt, shift)),
            "[a-z \t\n漢é😀{}()]{0,6}".prop_map(Act::Type),
            ("[a-zé]{0,2}", 0usize..12, 0usize..12).prop_map(|(t, a, b)| Act::Replace(t, a, b)),
            (0u8..3, 0usize..40, -5.0f32..60.0, 1u8..4, any::<bool>()).prop_map(
                |(kind, row, cell, clicks, shift)| Act::Mouse(kind, row, cell, clicks, shift)
            ),
            (-500.0f32..500.0).prop_map(Act::Scroll),
            (0usize..12, 0usize..30, any::<bool>()).prop_map(|(r, c, w)| Act::Resize(r, c, w)),
        ]
    }

    fn apply(file: &mut OpenFile, pane: &mut Pane, act: &Act, now: Millis) {
        match act {
            Act::Key(k, meta, alt, shift) => {
                let input = KeyInput {
                    meta: *meta,
                    alt: *alt,
                    shift: *shift,
                    ..KeyInput::new(*k)
                };
                let _ = pane.key(file, &input, now).unwrap();
            }
            Act::Type(t) => pane
                .type_text(
                    file,
                    &TextInput {
                        text: t.clone(),
                        replace: None,
                    },
                    now,
                )
                .unwrap(),
            Act::Replace(t, a, b) => pane
                .type_text(
                    file,
                    &TextInput {
                        text: t.clone(),
                        replace: Some(*a.min(b)..*a.max(b)),
                    },
                    now,
                )
                .unwrap(),
            Act::Mouse(kind, row, cell, clicks, shift) => pane.mouse(
                file,
                Mouse {
                    kind: [MouseKind::Down, MouseKind::Drag, MouseKind::Up][usize::from(*kind)],
                    row: *row,
                    cell: *cell,
                    clicks: *clicks,
                    shift: *shift,
                },
            ),
            Act::Scroll(dy) => pane.scroll_by(file, *dy),
            Act::Resize(rows, cells, wrap) => {
                pane.set_options(PaneOptions {
                    wrap: *wrap,
                    ..pane.options()
                });
                pane.resize(file, metrics(*rows, *cells));
            }
        }
    }

    /// Every selection lies in the text, on character boundaries; the frame shows only what it says it shows.
    fn check(file: &mut OpenFile, pane: &mut Pane) {
        let frame = pane.frame(file);
        let rope = file.document().rope();
        for sel in pane.selections() {
            for p in [sel.anchor, sel.head] {
                let line = rope.line(p.line).expect("selection on a line of the text");
                assert!(line.is_char_boundary(p.col), "{p:?} inside a character");
            }
        }
        assert!(frame.first_row < frame.total_rows.max(1));
        assert!(frame.offset >= 0.0);
        let last = frame.first_row + frame.rows.len();
        for c in &frame.cursors {
            assert!((frame.first_row..last).contains(&c.row));
        }
        for m in &frame.marks {
            assert!((frame.first_row..last).contains(&m.run.row) && m.run.from < m.run.to);
        }
        for row in &frame.rows {
            for s in &row.stretches {
                for span in &s.spans {
                    assert!(
                        span.range.end <= s.text.len() && s.text.is_char_boundary(span.range.start)
                    );
                }
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(96))]

        /// L3d-11: whatever keys, text, mouse and scrolling reach two panes of one file, nothing panics and every
        /// cursor and frame stays valid; undoing everything gives the start back.
        #[test]
        fn any_input_on_two_panes_keeps_everything_valid(
            start in "[a-z \t\n漢é{}]{0,40}",
            acts in proptest::collection::vec((any::<bool>(), act()), 1..40),
        ) {
            let mut file = OpenFile::new("x.rs", &start, SPACES);
            let opened = file.document().text_for_save();
            let mut a = file.open_pane(PaneOptions::default());
            let mut b = file.open_pane(PaneOptions { wrap: true, ..PaneOptions::default() });
            a.resize(&mut file, metrics(5, 20));
            b.resize(&mut file, metrics(3, 8));
            for (step, (on_b, act)) in acts.iter().enumerate() {
                let now = Millis(step as u64 * 5000);
                let pane = if *on_b { &mut b } else { &mut a };
                apply(&mut file, pane, act, now);
                check(&mut file, &mut a);
                check(&mut file, &mut b);
            }
            while file.document().can_undo() {
                let mut undo = KeyInput::new("z");
                undo.meta = true;
                a.key(&mut file, &undo, Millis(1_000_000)).unwrap();
            }
            prop_assert_eq!(file.document().text_for_save(), opened);
            file.close_pane(a);
            file.close_pane(b);
            drop(file.close());
        }
    }
}
