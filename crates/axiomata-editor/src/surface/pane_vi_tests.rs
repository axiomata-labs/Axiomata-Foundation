use super::*;
use crate::surface::{Metrics, Mouse, MouseKind, PaneOptions};
use crate::vi::VisualMode;
use crate::{Indent, IndentKind};

const SPACES: Indent = Indent {
    kind: IndentKind::Spaces,
    size: 4,
};

fn vi_pane(text: &str) -> (OpenFile, Pane) {
    let mut file = OpenFile::new("a.txt", text, SPACES);
    let mut pane = file.open_pane(PaneOptions {
        vi: true,
        ..PaneOptions::default()
    });
    pane.resize(
        &mut file,
        Metrics {
            rows: 10,
            shown: 11,
            cells: 80,
            cell_width: 8.0,
            row_height: 20.0,
            minimap_height: 0.0,
        },
    );
    (file, pane)
}

fn host(shared: &mut ViShared) -> ViHost<'_> {
    ViHost {
        shared,
        clipboard: None,
        file_name: "a.txt",
        file_key: None,
    }
}

/// Feeds `keys` (special keys as names, anything else as typed text) to the pane.
fn feed(
    pane: &mut Pane,
    file: &mut OpenFile,
    shared: &mut ViShared,
    keys: &[&str],
) -> Vec<ViEffect> {
    let mut out = Vec::new();
    for k in keys {
        let input = KeyInput::new(*k);
        let decided = pane
            .vi_key(file, &input, &mut host(shared), Millis(0))
            .unwrap();
        out.extend(decided.host);
        if !decided.taken {
            out.extend(pane.vi_text(file, &plain_text(k), &mut host(shared), Millis(0)));
        }
    }
    out
}

fn text(file: &OpenFile) -> String {
    file.document().rope().text().to_owned()
}

#[test]
fn normal_mode_commands_edit_and_insert_mode_types() {
    let (mut file, mut pane) = vi_pane("one two three");
    let mut shared = ViShared::new(false);
    feed(&mut pane, &mut file, &mut shared, &["d", "w"]);
    assert_eq!(text(&file), "two three");
    feed(&mut pane, &mut file, &mut shared, &["i", "new ", "Escape"]);
    assert_eq!(text(&file), "new two three");
    let frame = pane.frame(&mut file);
    assert_eq!(frame.vi.as_ref().map(|s| s.mode), Some(ViMode::Normal));
    assert_eq!(frame.cursors[0].shape, CursorShape::Block);
    feed(&mut pane, &mut file, &mut shared, &["A"]);
    let frame = pane.frame(&mut file);
    assert_eq!(frame.vi.as_ref().map(|s| s.mode), Some(ViMode::Insert));
    assert_eq!(frame.cursors[0].shape, CursorShape::Bar);
    assert!(pane.vi_composes());
    file.close_pane(pane);
}

#[test]
fn the_command_line_shows_while_typed_and_w_is_the_hosts() {
    let (mut file, mut pane) = vi_pane("x");
    let mut shared = ViShared::new(false);
    feed(&mut pane, &mut file, &mut shared, &[":", "w"]);
    let status = pane.frame(&mut file).vi.expect("Vi");
    assert_eq!(status.cmdline.as_ref().map(|c| c.text.as_str()), Some("w"));
    let out = feed(&mut pane, &mut file, &mut shared, &["Enter"]);
    assert_eq!(out, [ViEffect::Save]);
    assert!(pane.frame(&mut file).vi.expect("Vi").cmdline.is_none());
    file.close_pane(pane);
}

#[test]
fn visual_modes_mark_their_region_a_block_row_by_row() {
    let (mut file, mut pane) = vi_pane("abcd\nefgh\nijkl");
    let mut shared = ViShared::new(false);
    feed(&mut pane, &mut file, &mut shared, &["l", "v", "l"]);
    assert_eq!(pane.vi_mode(), Some(ViMode::Visual(VisualMode::Char)));
    let runs = |frame: &Frame| -> Vec<(usize, usize, usize)> {
        frame
            .marks
            .iter()
            .filter(|m| m.kind == MarkKind::Selection)
            .map(|m| (m.run.row, m.run.from, m.run.to))
            .collect()
    };
    assert_eq!(runs(&pane.frame(&mut file)), [(0, 1, 3)]);
    feed(&mut pane, &mut file, &mut shared, &["Escape"]);
    let mut ctrl_v = KeyInput::new("v");
    ctrl_v.ctrl = true;
    pane.vi_key(&mut file, &ctrl_v, &mut host(&mut shared), Millis(0))
        .unwrap();
    feed(&mut pane, &mut file, &mut shared, &["j", "l"]);
    // Esc left the cursor on column 2: the block starts there.
    assert_eq!(runs(&pane.frame(&mut file)), [(0, 2, 4), (1, 2, 4)]);
    file.close_pane(pane);
}

#[test]
fn a_search_moves_the_cursor_and_marks_its_matches() {
    let (mut file, mut pane) = vi_pane("a foo b foo");
    let mut shared = ViShared::new(false);
    feed(&mut pane, &mut file, &mut shared, &["/", "foo", "Enter"]);
    assert_eq!(pane.selection().head, Pos::new(0, 2));
    let mut frame = pane.frame(&mut file);
    pane.vi_search_marks(&mut file, &shared, &mut frame);
    let found: Vec<(usize, usize)> = frame
        .marks
        .iter()
        .filter(|m| matches!(m.kind, MarkKind::Match | MarkKind::MatchCurrent))
        .map(|m| (m.run.from, m.run.to))
        .collect();
    assert!(
        found.contains(&(2, 5)) && found.contains(&(8, 11)),
        "{found:?}"
    );
    file.close_pane(pane);
}

#[test]
fn set_wrap_and_number_change_the_panes_own_options() {
    let (mut file, mut pane) = vi_pane("x");
    let mut shared = ViShared::new(false);
    feed(
        &mut pane,
        &mut file,
        &mut shared,
        &[":", "set wrap", "Enter"],
    );
    assert!(pane.options().wrap);
    feed(
        &mut pane,
        &mut file,
        &mut shared,
        &[":", "set nonu", "Enter"],
    );
    assert_eq!(pane.options().gutter, GutterMode::Off);
    file.close_pane(pane);
}

#[test]
fn a_dead_key_character_is_a_command_in_normal_mode() {
    let (mut file, mut pane) = vi_pane("    indented");
    let mut shared = ViShared::new(false);
    feed(&mut pane, &mut file, &mut shared, &["$"]);
    // `^` as a German keyboard's dead key arrives as text.
    let _ = pane.vi_text(
        &mut file,
        &plain_text("^"),
        &mut host(&mut shared),
        Millis(0),
    );
    assert_eq!(pane.selection().head, Pos::new(0, 4));
    assert!(!pane.vi_composes());
    file.close_pane(pane);
}

#[test]
fn a_click_moves_vis_cursor_and_a_drag_selects_in_visual_mode() {
    let (mut file, mut pane) = vi_pane("hello world");
    let mut shared = ViShared::new(false);
    let click = Mouse {
        kind: MouseKind::Down,
        row: 0,
        cell: 6.0,
        clicks: 1,
        shift: false,
        alt: false,
        primary: false,
    };
    pane.mouse(&mut file, click);
    feed(&mut pane, &mut file, &mut shared, &["x"]);
    assert_eq!(text(&file), "hello orld");
    pane.mouse(&mut file, Mouse { cell: 0.0, ..click });
    pane.mouse(
        &mut file,
        Mouse {
            kind: MouseKind::Drag,
            cell: 4.0,
            ..click
        },
    );
    assert_eq!(pane.vi_mode(), Some(ViMode::Visual(VisualMode::Char)));
    file.close_pane(pane);
}

#[test]
fn two_panes_share_the_registers() {
    let (mut file, mut a) = vi_pane("first\nsecond");
    let mut b = file.open_pane(PaneOptions {
        vi: true,
        ..PaneOptions::default()
    });
    let mut shared = ViShared::new(false);
    feed(&mut a, &mut file, &mut shared, &["y", "y"]);
    feed(&mut b, &mut file, &mut shared, &["j", "p"]);
    assert_eq!(text(&file), "first\nsecond\nfirst");
    file.close_pane(a);
    file.close_pane(b);
}

#[test]
fn leaving_vi_closes_the_machine_and_the_normal_keys_come_back() {
    let (mut file, mut pane) = vi_pane("x");
    let mut shared = ViShared::new(false);
    feed(&mut pane, &mut file, &mut shared, &["i"]);
    let mut options = pane.options();
    options.vi = false;
    pane.set_options(options);
    pane.vi_ready(&mut file);
    assert_eq!(pane.vi_mode(), None);
    assert!(pane.frame(&mut file).vi.is_none());
    file.close_pane(pane);
}

fn plain_text(text: &str) -> TextInput {
    TextInput {
        text: text.into(),
        replace: None,
    }
}

#[test]
fn a_paste_in_insert_mode_goes_through_vi_and_dot_repeats_it() {
    let (mut file, mut pane) = vi_pane("abc\ndef");
    let mut shared = ViShared::new(false);
    feed(&mut pane, &mut file, &mut shared, &["i", "foo"]);
    let pasted = pane.vi_paste(&mut file, "PP", &mut host(&mut shared), Millis(0));
    assert!(pasted.is_some());
    feed(
        &mut pane,
        &mut file,
        &mut shared,
        &["Escape", "j", "0", "."],
    );
    assert_eq!(text(&file), "fooPPabc\nfooPPdef");
    // In Normal mode a paste is not Vi's (⌘V there is `"+P`).
    assert!(
        pane.vi_paste(&mut file, "x", &mut host(&mut shared), Millis(0))
            .is_none()
    );
    file.close_pane(pane);
}

#[test]
fn a_paste_on_the_command_line_lands_there() {
    let (mut file, mut pane) = vi_pane("x");
    let mut shared = ViShared::new(false);
    feed(&mut pane, &mut file, &mut shared, &[":"]);
    let _ = pane.vi_paste(&mut file, "set wrap", &mut host(&mut shared), Millis(0));
    assert_eq!(text(&file), "x");
    feed(&mut pane, &mut file, &mut shared, &["Enter"]);
    assert!(pane.options().wrap);
    file.close_pane(pane);
}

#[test]
fn an_input_methods_piece_is_replaced_in_insert_mode() {
    let (mut file, mut pane) = vi_pane("");
    let mut shared = ViShared::new(false);
    feed(&mut pane, &mut file, &mut shared, &["i", "e"]);
    // The frame gives the input method its line; holding `e` then replaces it with `é`.
    let _ = pane.frame(&mut file);
    let accent = TextInput {
        text: "é".into(),
        replace: Some(0..1),
    };
    let _ = pane.vi_text(&mut file, &accent, &mut host(&mut shared), Millis(0));
    assert_eq!(text(&file), "é");
    file.close_pane(pane);
}

#[test]
fn the_mode_shows_before_the_first_key_and_leaving_vi_mid_insert_closes_its_undo_group() {
    let (mut file, mut pane) = vi_pane("x");
    assert_eq!(
        pane.frame(&mut file).vi.map(|s| s.mode),
        Some(ViMode::Normal)
    );
    let mut shared = ViShared::new(false);
    feed(&mut pane, &mut file, &mut shared, &["i"]);
    let mut options = pane.options();
    options.vi = false;
    pane.set_options(options);
    assert!(pane.frame(&mut file).vi.is_none());
    assert!(!file.document().in_undo_group());
    file.close_pane(pane);
}

#[test]
fn number_and_relativenumber_are_two_switches() {
    let (mut file, mut pane) = vi_pane("x");
    let mut shared = ViShared::new(false);
    let mut options = pane.options();
    options.gutter = GutterMode::Relative;
    pane.set_options(options);
    feed(
        &mut pane,
        &mut file,
        &mut shared,
        &[":", "set nonu", "Enter"],
    );
    assert_eq!(pane.options().gutter, GutterMode::Relative);
    feed(&mut pane, &mut file, &mut shared, &[":", "set nu", "Enter"]);
    assert_eq!(pane.options().gutter, GutterMode::Hybrid);
    feed(
        &mut pane,
        &mut file,
        &mut shared,
        &[":", "set nornu", "Enter"],
    );
    assert_eq!(pane.options().gutter, GutterMode::Absolute);
    file.close_pane(pane);
}

#[test]
fn a_double_click_selects_the_word_and_no_more() {
    let (mut file, mut pane) = vi_pane("hello world foo");
    let mut shared = ViShared::new(false);
    pane.mouse(
        &mut file,
        Mouse {
            kind: MouseKind::Down,
            row: 0,
            cell: 2.0,
            clicks: 2,
            shift: false,
            alt: false,
            primary: false,
        },
    );
    feed(&mut pane, &mut file, &mut shared, &["d"]);
    assert_eq!(text(&file), " world foo");
    file.close_pane(pane);
}
