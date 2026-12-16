use std::fmt::Write as _;

use super::*;
use crate::IndentKind;
use crate::syntax::{PaintToken, SyntaxToken};

use super::super::frame::Frame;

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
        minimap_height: 0.0,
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
            selected: 2,
            changed_by: None,
            ..CursorStatus::default()
        }
    );
    file.close_pane(pane);
}

#[test]
fn a_rust_file_comes_coloured_once_its_parse_is_done() {
    let (mut file, mut pane) = open("main.rs", "fn main() {}\n");
    assert_eq!(file.language(), Some("rust"));
    file.settle_syntax();
    assert!(!file.syntax_busy());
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

fn first_token(frame: &Frame, row: usize) -> Option<(Bytes<usize>, PaintToken)> {
    frame.rows[row]
        .stretches
        .first()
        .and_then(|s| s.spans.first())
        .map(|span| (span.range.clone(), span.token))
}

#[test]
fn typing_keeps_the_old_colours_in_place_until_the_new_tree_comes() {
    let (mut file, mut pane) = open("main.rs", "fn main() {}\nfn other() {}\n");
    file.settle_syntax();
    // Two characters before the first line's keyword: the old tree, edited along, still finds it two bytes on.
    type_str(&mut file, &mut pane, "  ", 0);
    let frame = pane.frame(&mut file);
    let keyword = PaintToken::Syntax(SyntaxToken::Keyword);
    assert_eq!(first_token(&frame, 1), Some((0..2, keyword)));
    file.settle_syntax();
    let frame = pane.frame(&mut file);
    assert_eq!(row_text(&frame.rows[0]), "  fn main() {}");
    assert!(
        frame.rows[0].stretches[0]
            .spans
            .iter()
            .any(|s| s.range == (2..4) && s.token == keyword)
    );
    file.close_pane(pane);
    drop(file.close());
}

#[test]
fn a_waker_is_called_when_a_tree_is_ready() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (mut file, mut pane) = open("main.rs", "fn main() {}\n");
    file.settle_syntax();
    let woken = Arc::new(AtomicUsize::new(0));
    let count = woken.clone();
    file.set_syntax_waker(Arc::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
    }));
    type_str(&mut file, &mut pane, "x", 0);
    let _ = pane.frame(&mut file);
    file.settle_syntax();
    assert!(woken.load(Ordering::SeqCst) >= 1);
    file.close_pane(pane);
    drop(file.close());
}

#[test]
fn a_very_long_line_is_drawn_uncoloured_and_only_where_it_is_seen() {
    let long = "let x = 1; ".repeat(LONG_LINE / 8);
    let text = format!("fn a() {{}}\n{long}\nfn b() {{}}\n");
    let (mut file, mut pane) = open("main.rs", &text);
    file.settle_syntax();
    let frame = pane.frame(&mut file);
    assert!(first_token(&frame, 0).is_some());
    assert!(first_token(&frame, 1).is_none());
    assert!(first_token(&frame, 2).is_some());
    // The window is the pane's 80 cells and one more.
    let shown: usize = frame.rows[1].stretches.iter().map(|s| s.text.len()).sum();
    assert_eq!(shown, 81);
    file.close_pane(pane);
    drop(file.close());
}

#[test]
fn a_long_line_scrolls_to_the_right_with_the_cursor_and_the_wheel() {
    let line = "x".repeat(300);
    let (mut file, mut pane) = open("a.txt", &line);
    pane.key(&mut file, &cmd("ArrowRight"), Millis(0)).unwrap();
    let frame = pane.frame(&mut file);
    // The line's end with four cells of room: the cursor at cell 300 shows at the pane's right side.
    assert_eq!(pane.scroll_x(), 300 + 4 + 1 - 80);
    assert_eq!(frame.cursors[0].cell, 300 - pane.scroll_x());
    // A click counts from what is shown.
    pane.mouse(&mut file, click(0, 10.0, 1));
    assert_eq!(pane.selection().head.col, pane.scroll_x() + 10);
    pane.scroll_x_by(-1e9);
    assert_eq!(pane.scroll_x(), 0);
    pane.scroll_x_by(1e9);
    let _ = pane.frame(&mut file);
    // The line's end and the cursor's room beside it reach the right edge, no further.
    assert_eq!(pane.scroll_x(), 300 + 1 + 4 - 80);
    file.close_pane(pane);
}

#[test]
fn the_scroll_to_the_right_comes_back_when_the_lines_shown_are_shorter() {
    let long = "y".repeat(300);
    let short: Vec<String> = (0..40).map(|n| format!("short {n}")).collect();
    let (mut file, mut pane) = open("a.txt", &format!("{long}\n{}", short.join("\n")));
    // As in a window: the pane has drawn once and knows its rows' widths.
    let _ = pane.frame(&mut file);
    pane.scroll_x_by(1e9);
    let _ = pane.frame(&mut file);
    assert!(pane.scroll_x() > 0);
    // Down to the short lines only: nothing to the right is left to see.
    pane.scroll_to_row(&mut file, 20.0);
    let frame = pane.frame(&mut file);
    assert_eq!(pane.scroll_x(), 0);
    assert!(frame.rows.iter().all(|r| !r.stretches.is_empty()));
    // Everything fits: no scroll at all.
    pane.scroll_x_by(1e9);
    let _ = pane.frame(&mut file);
    assert_eq!(pane.scroll_x(), 0);
    file.close_pane(pane);
}

#[test]
fn an_input_method_sees_a_piece_of_a_long_line_and_replaces_in_it() {
    let line = "a".repeat(5000);
    let (mut file, mut pane) = open("a.txt", &line);
    pane.mouse(&mut file, click(0, 0.0, 1));
    for _ in 0..3000 {
        pane.key(&mut file, &press("ArrowRight"), Millis(0))
            .unwrap();
    }
    let frame = pane.frame(&mut file);
    let ime = frame.ime.unwrap();
    // The piece begins at a multiple of the reach before the cursor and ends the reach after it.
    let base = (3000 - IME_REACH) / IME_REACH * IME_REACH;
    assert_eq!(ime.text.len(), 3000 + IME_REACH - base);
    assert_eq!(ime.selection, 3000 - base..3000 - base);
    // Typing on does not move the piece.
    type_str(&mut file, &mut pane, "b", 5);
    let again = pane.frame(&mut file).ime.unwrap();
    assert_eq!(again.selection, 3001 - base..3001 - base);
    // Replace the "b" before the cursor, as the piece counts it.
    pane.type_text(
        &mut file,
        &TextInput {
            text: "á".to_owned(),
            replace: Some(3000 - base..3001 - base),
        },
        Millis(10),
    )
    .unwrap();
    let text = text(&file);
    assert_eq!(&text[3000..3002], "á");
    file.close_pane(pane);
}

#[test]
fn a_replacement_for_another_line_than_the_input_method_saw_is_plain_typing() {
    let (mut file, mut pane) = open("a.txt", "abc\ndef");
    let _ = pane.frame(&mut file);
    pane.key(&mut file, &press("ArrowDown"), Millis(0)).unwrap();
    pane.type_text(
        &mut file,
        &TextInput {
            text: "X".to_owned(),
            replace: Some(0..2),
        },
        Millis(10),
    )
    .unwrap();
    assert_eq!(text(&file), "abc\nXdef");
    file.close_pane(pane);
}

#[test]
fn undo_while_a_parse_is_on_its_way_ends_with_the_colours_of_a_fresh_parse() {
    let (mut file, mut pane) = open("main.rs", "fn main() {}\n");
    file.settle_syntax();
    type_str(&mut file, &mut pane, "é", 0);
    let _ = pane.frame(&mut file);
    pane.key(&mut file, &cmd("z"), Millis(5000)).unwrap();
    let _ = pane.frame(&mut file);
    file.settle_syntax();
    let after = pane.frame(&mut file);
    let (mut fresh, mut fresh_pane) = open("main.rs", "fn main() {}\n");
    fresh.settle_syntax();
    let expected = fresh_pane.frame(&mut fresh);
    assert_eq!(after.rows[0].stretches, expected.rows[0].stretches);
    file.close_pane(pane);
    fresh.close_pane(fresh_pane);
}

#[test]
fn two_panes_see_the_tree_whichever_takes_it() {
    let (mut file, mut a) = open("main.rs", "fn main() {}\n");
    let mut b = file.open_pane(PaneOptions::default());
    b.resize(&mut file, metrics(10, 80));
    file.settle_syntax();
    let from_a = a.frame(&mut file);
    let from_b = b.frame(&mut file);
    assert_eq!(from_a.rows[0].stretches, from_b.rows[0].stretches);
    assert_ne!(from_b.rows[0].stretches[0].spans.len(), 0);
    file.close_pane(a);
    file.close_pane(b);
}

#[test]
fn a_file_dropped_while_it_parses_ends_without_waiting() {
    let text = "fn f() { let x = 1; }\n".repeat(20_000);
    let started = std::time::Instant::now();
    let (mut file, pane) = open("main.rs", &text);
    file.close_pane(pane);
    drop(file);
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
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
        alt: false,
        primary: false,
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

// ---- d2: folds, sticky headers, guides, minimap, glide ----

/// A text with blocks: `outer` holds `inner` (lines 1–3) and `tail`; then `last`.
const BLOCKS: &str = "outer\n    inner\n        a\n        b\n    tail\nlast";

fn with(options: PaneOptions, text: &str, rows: usize) -> (OpenFile, Pane) {
    let mut file = OpenFile::new("a.txt", text, SPACES);
    let mut pane = file.open_pane(options);
    pane.resize(&mut file, metrics(rows, 80));
    (file, pane)
}

fn fold_key(k: &str) -> KeyInput {
    let mut input = KeyInput::new(k);
    input.meta = true;
    input.alt = true;
    input
}

#[test]
fn fold_marks_show_where_a_block_starts_and_a_folded_one_counts_its_lines() {
    let (mut file, mut pane) = with(PaneOptions::default(), BLOCKS, 10);
    let frame = pane.frame(&mut file);
    assert!(frame.folding);
    let marks: Vec<_> = frame.rows.iter().map(|r| r.fold).collect();
    assert_eq!(
        marks,
        [
            Some(FoldMark::Open),
            Some(FoldMark::Open),
            None,
            None,
            None,
            None
        ]
    );
    pane.gutter(&mut file, 1, GutterHit::Fold);
    let frame = pane.frame(&mut file);
    assert_eq!(frame.rows[1].fold, Some(FoldMark::Closed));
    assert_eq!(frame.rows[1].folded, Some(2));
    assert_eq!(row_text(&frame.rows[2]), "    tail");
    // The mark after the line opens it again.
    pane.fold_pill(&mut file, 1);
    assert_eq!(pane.frame(&mut file).rows.len(), 6);
    file.close_pane(pane);
}

#[test]
fn the_fold_keys_fold_around_the_cursor_and_keep_it_on_the_header() {
    let (mut file, mut pane) = with(PaneOptions::default(), BLOCKS, 10);
    // The cursor on "a", inside `inner`.
    pane.mouse(&mut file, click(2, 9.0, 1));
    pane.key(&mut file, &fold_key("["), Millis(0)).unwrap();
    assert_eq!(pane.selection().head.line, 1);
    assert_eq!(pane.frame(&mut file).total_rows, 4);
    pane.key(&mut file, &fold_key("]"), Millis(0)).unwrap();
    assert_eq!(pane.frame(&mut file).total_rows, 6);
    pane.key(&mut file, &fold_key("0"), Millis(0)).unwrap();
    assert_eq!(pane.frame(&mut file).total_rows, 2);
    assert_eq!(pane.selection().head.line, 0);
    let saved = pane.saved_folds(&mut file);
    pane.key(&mut file, &fold_key("j"), Millis(0)).unwrap();
    assert_eq!(pane.frame(&mut file).total_rows, 6);
    pane.restore_folds(&mut file, &saved);
    assert_eq!(pane.frame(&mut file).total_rows, 2);
    file.close_pane(pane);
}

#[test]
fn a_click_on_a_line_number_selects_the_line() {
    let (mut file, mut pane) = with(PaneOptions::default(), BLOCKS, 10);
    pane.gutter(&mut file, 1, GutterHit::Number);
    assert_eq!(
        pane.selection(),
        Selection {
            anchor: Pos::new(1, 0),
            head: Pos::new(2, 0)
        }
    );
    file.close_pane(pane);
}

#[test]
fn guides_run_at_each_indentation_level_and_the_cursors_block_is_stronger() {
    let options = PaneOptions {
        guides: true,
        ..PaneOptions::default()
    };
    let (mut file, mut pane) = with(options, BLOCKS, 10);
    pane.mouse(&mut file, click(2, 9.0, 1));
    let frame = pane.frame(&mut file);
    assert_eq!(frame.rows[2].guides, [0, 4]);
    // The cursor is in `inner` (header indented by 4): its guide is the strong one, in its lines only.
    assert_eq!(frame.rows[2].active_guide, Some(4));
    assert_eq!(frame.rows[3].active_guide, Some(4));
    assert_eq!(frame.rows[4].active_guide, None);
    file.close_pane(pane);
}

#[test]
fn the_header_of_a_block_scrolled_past_sticks_above_the_text() {
    let mut text = String::from("fn outer() {\n");
    for n in 0..40 {
        let _ = writeln!(text, "    let x{n} = {n};");
    }
    text.push_str("}\nafter\n");
    let options = PaneOptions {
        sticky: true,
        ..PaneOptions::default()
    };
    let (mut file, mut pane) = with(options, &text, 10);
    assert_eq!(pane.frame(&mut file).sticky.len(), 0);
    pane.scroll_to_row(&mut file, 10.0);
    let frame = pane.frame(&mut file);
    assert_eq!(frame.sticky.len(), 1);
    assert_eq!(row_text(&frame.sticky[0]), "fn outer() {");
    assert_eq!(frame.sticky[0].gutter.as_deref(), Some("1"));
    // A click on it goes there.
    pane.sticky_click(&mut file, 0);
    assert_eq!(pane.selection().head, Pos::new(0, 0));
    assert!(pane.scroll().abs() < f32::EPSILON);
    file.close_pane(pane);
}

#[test]
fn the_minimap_shows_the_rows_ink_and_moves_the_text_when_dragged() {
    let lines: Vec<String> = (0..300).map(|n| format!("    word {n}")).collect();
    let options = PaneOptions {
        minimap: true,
        ..PaneOptions::default()
    };
    let mut file = OpenFile::new("a.txt", &lines.join("\n"), SPACES);
    let mut pane = file.open_pane(options);
    pane.resize(
        &mut file,
        Metrics {
            minimap_height: 200.0,
            ..metrics(10, 80)
        },
    );
    let frame = pane.frame(&mut file);
    let minimap = frame.minimap.unwrap();
    // 200 px of 2 px rows, and one more partly.
    assert!(minimap.rows.len() >= 100);
    assert_eq!(minimap.rows[0][0].from, 4);
    assert_eq!(minimap.rows[0][0].to, 8);
    assert!(minimap.slider_top.abs() < f32::EPSILON);
    // Pressing beside the slider, low down, scrolls the text there; dragging carries it along.
    pane.minimap_pointer(&mut file, MouseKind::Down, 150.0);
    let after_click = pane.scroll();
    assert!(after_click > 0.0);
    pane.minimap_pointer(&mut file, MouseKind::Drag, 170.0);
    assert!(pane.scroll() > after_click);
    pane.minimap_pointer(&mut file, MouseKind::Up, 170.0);
    file.close_pane(pane);
}

#[test]
fn the_cursor_glides_to_its_new_place_frame_by_frame() {
    let options = PaneOptions {
        glide: Some(crate::layout::GlideStrength::Strong),
        ..PaneOptions::default()
    };
    let (mut file, mut pane) = with(options, "abcdef\nghijkl", 10);
    assert!(pane.frame(&mut file).glide.is_none());
    pane.key(&mut file, &press("ArrowDown"), Millis(0)).unwrap();
    let frame = pane.frame(&mut file);
    let glide = frame.glide.unwrap();
    assert_eq!(glide.head, (0.0, 0.0));
    assert!(pane.animating());
    let mut ticks = 0;
    while pane.tick(8.0) {
        ticks += 1;
        let head = pane.frame(&mut file).glide.map(|g| g.head.1);
        assert!(head.is_none_or(|y| (0.0..=20.0).contains(&y)));
        assert!(ticks < 500);
    }
    assert!(pane.frame(&mut file).glide.is_none());
    file.close_pane(pane);
}

#[test]
fn a_fold_in_one_pane_stays_closed_when_another_panes_cursor_is_inside_it() {
    let (mut file, mut a) = with(PaneOptions::default(), BLOCKS, 10);
    let mut b = file.open_pane(PaneOptions::default());
    b.resize(&mut file, metrics(10, 80));
    b.gutter(&mut file, 1, GutterHit::Fold);
    assert_eq!(b.frame(&mut file).total_rows, 4);
    // A's cursor goes inside B's fold: A's own view of it has no fold to open, and B's stays closed.
    a.mouse(&mut file, click(2, 9.0, 1));
    assert_eq!(a.frame(&mut file).total_rows, 6);
    assert_eq!(b.frame(&mut file).total_rows, 4);
    file.close_pane(a);
    file.close_pane(b);
}

#[test]
fn folding_with_a_second_cursor_inside_keeps_one_cursor_on_the_header() {
    let (mut file, mut pane) = with(PaneOptions::default(), BLOCKS, 10);
    pane.mouse(&mut file, click(1, 4.0, 1));
    pane.key(&mut file, &fold_key("ArrowDown"), Millis(0))
        .unwrap();
    assert_eq!(pane.selections().len(), 2, "{:?}", pane.selections());
    pane.gutter(&mut file, 1, GutterHit::Fold);
    assert_eq!(pane.frame(&mut file).total_rows, 4);
    assert_eq!(pane.selections().len(), 1);
    assert_eq!(pane.selection().head.line, 1);
    file.close_pane(pane);
}

#[test]
fn a_click_on_an_inner_pinned_header_puts_its_line_right_under_the_outer_one() {
    let mut text = String::from("fn outer() {\n    if x {\n");
    for n in 0..40 {
        let _ = writeln!(text, "        let x{n} = {n};");
    }
    text.push_str("    }\n}\n");
    let options = PaneOptions {
        sticky: true,
        ..PaneOptions::default()
    };
    let (mut file, mut pane) = with(options, &text, 10);
    pane.scroll_to_row(&mut file, 20.0);
    assert_eq!(pane.frame(&mut file).sticky.len(), 2);
    pane.sticky_click(&mut file, 1);
    assert_eq!(pane.selection().head.line, 1);
    let frame = pane.frame(&mut file);
    // The outer header stays pinned over row 0; the inner one's own line is row 1, just under it.
    assert_eq!(frame.first_row, 0);
    file.close_pane(pane);
}

#[test]
fn a_drag_after_a_click_beside_the_minimap_slider_carries_on_without_a_jump() {
    let lines: Vec<String> = (0..600).map(|n| format!("line {n}")).collect();
    let options = PaneOptions {
        minimap: true,
        ..PaneOptions::default()
    };
    let mut file = OpenFile::new("a.txt", &lines.join("\n"), SPACES);
    let mut pane = file.open_pane(options);
    pane.resize(
        &mut file,
        Metrics {
            minimap_height: 200.0,
            ..metrics(10, 80)
        },
    );
    pane.minimap_pointer(&mut file, MouseKind::Down, 150.0);
    let clicked = pane.scroll();
    pane.minimap_pointer(&mut file, MouseKind::Drag, 150.0);
    assert!((pane.scroll() - clicked).abs() < 1.0);
    // A hover while held does not end the drag.
    pane.minimap_pointer(&mut file, MouseKind::Move, 160.0);
    pane.minimap_pointer(&mut file, MouseKind::Drag, 170.0);
    assert!(pane.scroll() > clicked);
    pane.minimap_pointer(&mut file, MouseKind::Up, 170.0);
    file.close_pane(pane);
}

#[test]
fn the_minimap_follows_the_bracket_colours_switch() {
    let options = PaneOptions {
        minimap: true,
        ..PaneOptions::default()
    };
    let mut file = OpenFile::new("main.rs", "fn main() { let x = (1); }\n", SPACES);
    let mut pane = file.open_pane(options);
    pane.resize(
        &mut file,
        Metrics {
            minimap_height: 100.0,
            ..metrics(10, 80)
        },
    );
    file.settle_syntax();
    let with_brackets = pane.frame(&mut file).minimap.unwrap();
    pane.set_options(PaneOptions {
        brackets: false,
        ..options
    });
    let without = pane.frame(&mut file).minimap.unwrap();
    assert_ne!(with_brackets.rows, without.rows);
    file.close_pane(pane);
    drop(file.close());
}

#[test]
fn a_very_long_text_folds_and_pins_from_what_is_near() {
    let mut text = String::new();
    for n in 0..20_000 {
        let _ = writeln!(text, "fn f{n}() {{\n    let a = 1;\n    a\n}}");
    }
    let options = super::super::settings::EditorSettings::default().pane_options("big.rs");
    let mut file = OpenFile::new("big.rs", &text, SPACES);
    let mut pane = file.open_pane(options);
    pane.resize(
        &mut file,
        Metrics {
            minimap_height: 400.0,
            ..metrics(30, 80)
        },
    );
    pane.go_to_line(&mut file, 40_001);
    let frame = pane.frame(&mut file);
    assert!(frame.rows.iter().any(|r| r.fold == Some(FoldMark::Open)));
    pane.key(&mut file, &fold_key("["), Millis(0)).unwrap();
    let frame = pane.frame(&mut file);
    assert!(frame.rows.iter().any(|r| r.fold == Some(FoldMark::Closed)));
    file.close_pane(pane);
    drop(file.close());
}

#[test]
fn going_to_a_line_opens_a_fold_over_it_and_keeps_inside_the_text() {
    let (mut file, mut pane) = with(PaneOptions::default(), BLOCKS, 10);
    pane.gutter(&mut file, 1, GutterHit::Fold);
    pane.go_to_line(&mut file, 2);
    assert_eq!(pane.frame(&mut file).total_rows, 6);
    assert_eq!(pane.selection().head, Pos::new(2, 0));
    pane.go_to_line(&mut file, 1_000);
    assert_eq!(pane.selection().head.line, 5);
    let (mut one, mut alone) = with(PaneOptions::default(), "", 10);
    alone.go_to_line(&mut one, 3);
    assert_eq!(alone.selection().head, Pos::new(0, 0));
    file.close_pane(pane);
    one.close_pane(alone);
}

#[test]
fn going_to_a_place_lands_on_its_character_and_keeps_inside_the_text() {
    let (mut file, mut pane) = with(PaneOptions::default(), "let ü = 1;\nshort", 10);
    pane.go_to(&mut file, Pos::new(0, 7));
    assert_eq!(pane.selection().head, Pos::new(0, 7));
    // Inside a character: its start. Past a line's or the text's end: the end of that line.
    pane.go_to(&mut file, Pos::new(0, 5));
    assert_eq!(pane.selection().head, Pos::new(0, 4));
    pane.go_to(&mut file, Pos::new(0, 900));
    assert_eq!(pane.selection().head, Pos::new(0, 11));
    pane.go_to(&mut file, Pos::new(9, 3));
    assert_eq!(pane.selection().head, Pos::new(1, 3));
    file.close_pane(pane);
}

// ---- d3: find bar, snippets, more cursors, an agent's trail ----

fn marks_of(frame: &Frame, kind: MarkKind) -> Vec<(usize, usize, usize)> {
    frame
        .marks
        .iter()
        .filter(|m| m.kind == kind)
        .map(|m| (m.run.row, m.run.from, m.run.to))
        .collect()
}

#[test]
fn the_find_bar_marks_its_matches_goes_between_them_and_replaces() {
    let (mut file, mut pane) = with(PaneOptions::default(), "cat dog cat\nbird cat", 10);
    pane.find_open(&mut file);
    pane.find_query(&mut file, "cat");
    let view = pane.find_view(&mut file);
    assert!(view.visible);
    assert_eq!(
        view.status,
        crate::search::FindStatus::Found {
            count: 3,
            truncated: false,
            index: Some(0)
        }
    );
    let frame = pane.frame(&mut file);
    assert_eq!(
        marks_of(&frame, MarkKind::Match),
        [(0, 0, 3), (0, 8, 11), (1, 5, 8)]
    );
    assert_eq!(marks_of(&frame, MarkKind::MatchCurrent), [(0, 0, 3)]);
    pane.find_next(&mut file, false);
    assert_eq!(
        pane.selection(),
        Selection {
            anchor: Pos::new(0, 8),
            head: Pos::new(0, 11)
        }
    );
    pane.find_replacement("cow");
    pane.find_replace(&mut file, false, Millis(0)).unwrap();
    assert_eq!(text(&file), "cat dog cow\nbird cat");
    pane.find_replace(&mut file, true, Millis(5000)).unwrap();
    assert_eq!(text(&file), "cow dog cow\nbird cow");
    // One undo step for all of them.
    pane.key(&mut file, &cmd("z"), Millis(9000)).unwrap();
    assert_eq!(text(&file), "cat dog cow\nbird cat");
    pane.find_close(&mut file);
    assert_eq!(marks_of(&pane.frame(&mut file), MarkKind::Match).len(), 0);
    file.close_pane(pane);
}

#[test]
fn every_match_becomes_a_cursor_and_the_scope_narrows_the_search() {
    let (mut file, mut pane) = with(PaneOptions::default(), "a1 a2\na3 a4", 10);
    pane.find_open(&mut file);
    pane.find_query(&mut file, "a");
    pane.find_select_all(&mut file);
    assert_eq!(pane.selections().len(), 4);
    // Back to one cursor, select the first line, search in it only.
    pane.key(&mut file, &press("Escape"), Millis(0)).unwrap();
    pane.gutter(&mut file, 0, GutterHit::Number);
    pane.find_toggle_scope(&mut file);
    let view = pane.find_view(&mut file);
    assert!(view.in_selection);
    let frame = pane.frame(&mut file);
    assert_ne!(marks_of(&frame, MarkKind::FindScope).len(), 0);
    assert_eq!(marks_of(&frame, MarkKind::Match).len(), 2);
    file.close_pane(pane);
}

#[test]
fn a_snippets_stops_are_walked_with_tab_and_typed_over() {
    let (mut file, mut pane) = with(PaneOptions::default(), "", 10);
    pane.insert_snippet(&mut file, "fn ${1:name}(${2:arg}) {\n    $0\n}", Millis(0))
        .unwrap();
    assert_eq!(text(&file), "fn name(arg) {\n    \n}");
    assert_eq!(
        pane.selection(),
        Selection {
            anchor: Pos::new(0, 3),
            head: Pos::new(0, 7)
        }
    );
    // The other stops are marked; the one being edited is the selection.
    assert_eq!(
        marks_of(&pane.frame(&mut file), MarkKind::SnippetStop).len(),
        2
    );
    type_str(&mut file, &mut pane, "main", 100);
    pane.key(&mut file, &press("Tab"), Millis(200)).unwrap();
    assert_eq!(
        pane.selection(),
        Selection {
            anchor: Pos::new(0, 8),
            head: Pos::new(0, 11)
        }
    );
    let mut back = press("Tab");
    back.shift = true;
    pane.key(&mut file, &back, Millis(300)).unwrap();
    assert_eq!(pane.selection().head, Pos::new(0, 7));
    pane.key(&mut file, &press("Tab"), Millis(400)).unwrap();
    pane.key(&mut file, &press("Tab"), Millis(500)).unwrap();
    // At the last stop the walk ends: ⇥ indents again.
    assert_eq!(pane.selection(), Selection::cursor(Pos::new(1, 4)));
    assert_eq!(
        marks_of(&pane.frame(&mut file), MarkKind::SnippetStop).len(),
        0
    );
    pane.key(&mut file, &press("Tab"), Millis(600)).unwrap();
    assert_eq!(text(&file), "fn main(arg) {\n        \n}");
    file.close_pane(pane);
}

#[test]
fn escape_or_leaving_the_stops_ends_a_snippets_walk() {
    let (mut file, mut pane) = with(PaneOptions::default(), "", 10);
    pane.insert_snippet(&mut file, "${1:a} ${2:b}", Millis(0))
        .unwrap();
    pane.key(&mut file, &press("Escape"), Millis(10)).unwrap();
    pane.key(&mut file, &press("Tab"), Millis(20)).unwrap();
    // Tab after Esc indents: the walk is over.
    assert!(text(&file).starts_with("    "));
    let (mut file, mut pane) = with(PaneOptions::default(), "\ntail", 10);
    pane.insert_snippet(&mut file, "${1:a} ${2:b}", Millis(0))
        .unwrap();
    // Down to a line without stops: the walk is over.
    pane.key(&mut file, &press("ArrowDown"), Millis(10))
        .unwrap();
    assert_eq!(
        marks_of(&pane.frame(&mut file), MarkKind::SnippetStop).len(),
        0
    );
    file.close_pane(pane);
}

#[test]
fn option_click_adds_a_cursor_and_takes_it_away_again() {
    let (mut file, mut pane) = with(PaneOptions::default(), "one\ntwo\nthree", 10);
    let alt_click = |row: usize, cell: f32| Mouse {
        alt: true,
        ..click(row, cell, 1)
    };
    pane.mouse(&mut file, alt_click(1, 1.0));
    pane.mouse(&mut file, alt_click(2, 2.0));
    assert_eq!(pane.selections().len(), 3);
    assert_eq!(pane.frame(&mut file).cursors.len(), 3);
    type_str(&mut file, &mut pane, "_", 0);
    assert_eq!(text(&file), "_one\nt_wo\nth_ree");
    pane.mouse(&mut file, alt_click(2, 3.0));
    assert_eq!(pane.selections().len(), 2, "{:?}", pane.selections());
    file.close_pane(pane);
}

#[test]
fn an_agents_reload_makes_its_lines_glow_and_fade_with_its_flag_at_the_last() {
    let (mut file, mut pane) = with(PaneOptions::default(), "a\nb\nc\nd", 10);
    let _ = pane.frame(&mut file);
    file.reload_by("a\nB\nC\nd", Millis(10), Some("worker".into()))
        .unwrap();
    let frame = pane.frame(&mut file);
    let glow: Vec<Option<f32>> = frame.rows.iter().map(|r| r.trail).collect();
    assert_eq!(glow, [None, Some(1.0), Some(1.0), None]);
    assert_eq!(frame.rows[2].flag.as_deref(), Some("worker"));
    assert_eq!(frame.status.changed_by.as_deref(), Some("worker"));
    assert!(pane.animating());
    assert!(pane.tick(TRAIL_MS / 2.0));
    let half = pane.frame(&mut file).rows[1].trail.unwrap();
    assert!((half - 0.5).abs() < 0.01);
    assert!(!pane.tick(TRAIL_MS));
    assert!(!pane.animating());
    assert_eq!(pane.frame(&mut file).rows[1].trail, None);
    file.close_pane(pane);
}

#[test]
fn each_pane_counts_the_match_its_own_selection_is_on() {
    let (mut file, mut a) = with(PaneOptions::default(), "cat dog cat", 10);
    let mut b = file.open_pane(PaneOptions::default());
    b.resize(&mut file, metrics(10, 80));
    for pane in [&mut a, &mut b] {
        pane.find_open(&mut file);
        pane.find_query(&mut file, "cat");
    }
    a.find_next(&mut file, false);
    let index = |pane: &mut Pane, file: &mut OpenFile| match pane.find_view(file).status {
        crate::search::FindStatus::Found { index, .. } => index,
        _ => None,
    };
    assert_eq!(index(&mut a, &mut file), Some(1));
    assert_eq!(index(&mut b, &mut file), Some(0));
    assert_eq!(
        marks_of(&b.frame(&mut file), MarkKind::MatchCurrent),
        [(0, 0, 3)]
    );
    file.close_pane(a);
    file.close_pane(b);
}

#[test]
fn tab_after_clicking_out_of_a_snippet_indents_again() {
    let (mut file, mut pane) = with(PaneOptions::default(), "\nend", 10);
    pane.insert_snippet(&mut file, "${1:a} ${2:b}", Millis(0))
        .unwrap();
    pane.mouse(&mut file, click(1, 3.0, 1));
    pane.key(&mut file, &press("Tab"), Millis(100)).unwrap();
    assert_eq!(text(&file), "a b\nend ");
    file.close_pane(pane);
}

#[test]
fn a_snippet_with_several_cursors_goes_in_once_at_the_main_one() {
    let (mut file, mut pane) = with(PaneOptions::default(), "x\ny", 10);
    // A cursor on line 1, then ⌥-click one on line 0: the new one is the main cursor.
    pane.mouse(&mut file, click(1, 0.0, 1));
    pane.mouse(
        &mut file,
        Mouse {
            alt: true,
            ..click(0, 0.0, 1)
        },
    );
    assert_eq!(pane.selections().len(), 2, "{:?}", pane.selections());
    pane.insert_snippet(&mut file, "a\n${1:b}", Millis(0))
        .unwrap();
    // Once, at the main cursor, and its stop where that copy is.
    assert_eq!(text(&file), "a\nbx\ny");
    assert_eq!(
        pane.selection(),
        Selection {
            anchor: Pos::new(1, 0),
            head: Pos::new(1, 1)
        }
    );
    file.close_pane(pane);
}

#[test]
fn a_snippet_with_one_stop_lets_tab_indent_and_shift_tab_at_the_first_stop_pass() {
    let (mut file, mut pane) = with(PaneOptions::default(), "", 10);
    pane.insert_snippet(&mut file, "x${1:y}z", Millis(0))
        .unwrap();
    let mut back = press("Tab");
    back.shift = true;
    // ⇧⇥ at the first stop is the editor's outdent, nothing to go back to.
    pane.key(&mut file, &back, Millis(100)).unwrap();
    assert_eq!(text(&file), "xyz");
    file.close_pane(pane);
}

#[test]
fn a_reload_that_changes_nothing_glows_nothing_and_a_later_pane_shows_no_old_trail() {
    let (mut file, mut pane) = with(PaneOptions::default(), "a\nb", 10);
    file.reload_by("a\nb", Millis(0), Some("worker".into()))
        .unwrap();
    assert!(!pane.frame(&mut file).rows.iter().any(|r| r.trail.is_some()));
    file.reload_by("a\nB", Millis(10), Some("worker".into()))
        .unwrap();
    let mut later = file.open_pane(PaneOptions::default());
    later.resize(&mut file, metrics(10, 80));
    assert!(
        !later
            .frame(&mut file)
            .rows
            .iter()
            .any(|r| r.trail.is_some())
    );
    // The pane open at the reload shows it.
    assert_eq!(pane.frame(&mut file).rows[1].trail, Some(1.0));
    file.close_pane(pane);
    file.close_pane(later);
}

#[test]
fn the_settings_turn_the_decorations_on() {
    let settings = super::super::settings::EditorSettings::default();
    let options = settings.pane_options("main.rs");
    assert!(options.folding && options.sticky && options.guides && options.minimap);
    assert_eq!(options.glide, Some(crate::layout::GlideStrength::Strong));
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
        Gutter(usize, bool),
        Pill(usize),
        Sticky(usize),
        Minimap(u8, f32),
        Tick(f32),
        Find(String),
        FindNext(bool),
        FindReplace(bool),
        Snippet(usize),
    }

    const KEYS: [&str; 22] = [
        "[",
        "]",
        "0",
        "j",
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
            (0usize..40, any::<bool>()).prop_map(|(r, fold)| Act::Gutter(r, fold)),
            (0usize..40).prop_map(Act::Pill),
            (0usize..6).prop_map(Act::Sticky),
            (0u8..4, -10.0f32..60.0).prop_map(|(k, y)| Act::Minimap(k, y)),
            (0.0f32..40.0).prop_map(Act::Tick),
            "[a-z]{0,2}|[(.*]".prop_map(Act::Find),
            any::<bool>().prop_map(Act::FindNext),
            any::<bool>().prop_map(Act::FindReplace),
            (0usize..3).prop_map(Act::Snippet),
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
                    // Some single clicks with ⌥: a cursor more or fewer.
                    alt: !*shift && *clicks == 1 && *row % 2 == 0,
                    primary: false,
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
            Act::Gutter(row, fold) => {
                let hit = if *fold {
                    GutterHit::Fold
                } else {
                    GutterHit::Number
                };
                pane.gutter(file, *row, hit);
            }
            Act::Pill(row) => pane.fold_pill(file, *row),
            Act::Sticky(index) => pane.sticky_click(file, *index),
            Act::Minimap(kind, y) => {
                let kind = [
                    MouseKind::Down,
                    MouseKind::Drag,
                    MouseKind::Up,
                    MouseKind::Move,
                ][usize::from(*kind)];
                pane.minimap_pointer(file, kind, *y);
            }
            Act::Tick(dt) => {
                let _ = pane.tick(*dt);
            }
            Act::Find(query) => {
                pane.find_open(file);
                pane.find_query(file, query);
            }
            Act::FindNext(backward) => pane.find_next(file, *backward),
            Act::FindReplace(all) => {
                pane.find_replacement("Z");
                pane.find_replace(file, *all, now).unwrap();
            }
            Act::Snippet(n) => {
                let snippet = ["${1:a}($2)", "x ${1:long one} $0", "a\n\t${1}\nb"][*n];
                pane.insert_snippet(file, snippet, now).unwrap();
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
            // An empty snippet stop or an empty match is a mark of no width, drawn as a bar at its cell.
            let wide_enough = m.run.from < m.run.to
                || (matches!(
                    m.kind,
                    MarkKind::SnippetStop | MarkKind::Match | MarkKind::MatchCurrent
                ) && m.run.from == m.run.to);
            assert!(
                (frame.first_row..last).contains(&m.run.row) && wide_enough,
                "{m:?}"
            );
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
            let mut b = file.open_pane(PaneOptions {
                wrap: true,
                sticky: true,
                guides: true,
                minimap: true,
                glide: Some(crate::layout::GlideStrength::Strong),
                ..PaneOptions::default()
            });
            a.resize(&mut file, metrics(5, 20));
            b.resize(&mut file, Metrics { minimap_height: 30.0, ..metrics(3, 8) });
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
