//! What surrounds the machine: `:set` (`fileapp/viOptions.test.ts`), the scroll geometry (`viScroll.test.ts`),
//! `editor-vi.json` (`viPersist.test.ts`, `viPersistLimits.test.ts`), and the syntax text objects through a real tree
//! (`syntaxobjects.test.ts` stubbed the tree). `viShared.test.ts` is about the host (the setting, the backend calls)
//! and stays with it.

use serde_json::{Value, json};

use super::{Vi, table};
use crate::document::Document;
use crate::fold::FoldState;
use crate::layout::{GutterMode, VisualLayout, WrapOptions};
use crate::position::Pos;
use crate::syntax::Highlighter;
use crate::testing::FOUR;
use crate::vi::options::{SetOption, SetValue, ViOptions, apply_set};
use crate::vi::persist::{
    MAX_PERSISTED_REGISTER, MAX_PERSISTED_REGISTERS_TOTAL, restore, snapshot,
};
use crate::vi::registers::{RegisterContent, RegisterKind};
use crate::vi::scroll::{ScrollTo, ScrollView, scroll_top_for, visible_lines};
use crate::vi::shared::{FileMark, History, SearchState, ViShared};

const BASE: ViOptions = ViOptions {
    wrap: false,
    line_numbers: GutterMode::Absolute,
    list: false,
};

#[test]
fn set_switches_wrap_and_list() {
    assert!(apply_set(BASE, SetOption::Wrap, SetValue::On).wrap);
    assert!(
        !apply_set(
            ViOptions { wrap: true, ..BASE },
            SetOption::Wrap,
            SetValue::Off
        )
        .wrap
    );
    assert!(apply_set(BASE, SetOption::List, SetValue::Toggle).list);
    assert_eq!(
        apply_set(BASE, SetOption::Wrap, SetValue::On),
        ViOptions { wrap: true, ..BASE }
    );
}

#[test]
fn set_combines_number_and_relativenumber_into_one_gutter() {
    let with = |line_numbers| ViOptions {
        line_numbers,
        ..BASE
    };
    let numbers = |options, option, value| apply_set(options, option, value).line_numbers;
    assert_eq!(
        numbers(BASE, SetOption::RelativeNumber, SetValue::On),
        GutterMode::Hybrid
    );
    assert_eq!(
        numbers(BASE, SetOption::Number, SetValue::Off),
        GutterMode::Off
    );
    assert_eq!(
        numbers(with(GutterMode::Hybrid), SetOption::Number, SetValue::Off),
        GutterMode::Relative
    );
    assert_eq!(
        numbers(
            with(GutterMode::Off),
            SetOption::RelativeNumber,
            SetValue::Toggle
        ),
        GutterMode::Relative
    );
    assert_eq!(
        numbers(with(GutterMode::Relative), SetOption::Number, SetValue::On),
        GutterMode::Hybrid
    );
}

/// `text` laid out, and what `check` makes of its rows.
fn laid_out<T>(
    text: &str,
    wrap: bool,
    width: usize,
    check: impl FnOnce(&crate::layout::Rows<'_>) -> T,
) -> T {
    let mut doc = Document::new(text, FOUR);
    let mut folds = FoldState::fixed();
    let mut layout = VisualLayout::new(WrapOptions {
        wrap,
        width,
        tab_size: 4,
    });
    let rows = layout.current(&mut doc, &mut folds);
    check(&rows)
}

fn ten_lines() -> String {
    (0..10)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn view(scroll_top: f64, view_height: f64) -> ScrollView {
    ScrollView {
        scroll_top,
        view_height,
        row_height: 20.0,
    }
}

#[test]
fn visible_lines_names_the_lines_fully_on_screen() {
    let text = ten_lines();
    assert_eq!(
        laid_out(&text, false, 80, |r| visible_lines(r, view(0.0, 100.0))),
        (0, 4)
    );
    // A half-hidden row at the bottom does not count.
    assert_eq!(
        laid_out(&text, false, 80, |r| visible_lines(r, view(40.0, 110.0))),
        (2, 6)
    );
    assert_eq!(
        laid_out(&text, false, 80, |r| visible_lines(r, view(0.0, 1000.0))),
        (0, 9)
    );
}

#[test]
fn visible_lines_counts_wrapped_rows_towards_their_line() {
    let text = "aaaaaaa bbbbbbb ccccccc\nx\ny";
    // Line 0 takes three rows; a view of three rows shows only it.
    assert_eq!(
        laid_out(text, true, 8, |r| visible_lines(r, view(0.0, 60.0))),
        (0, 0)
    );
    assert_eq!(
        laid_out(text, true, 8, |r| visible_lines(r, view(0.0, 100.0))),
        (0, 2)
    );
}

#[test]
fn scroll_top_for_puts_a_line_at_the_top_centre_or_bottom() {
    let text = ten_lines();
    let at = |line, to| {
        laid_out(&text, false, 80, |r| {
            scroll_top_for(r, view(0.0, 100.0), line, to)
        })
    };
    assert!((at(5, ScrollTo::Top) - 100.0).abs() < f64::EPSILON);
    assert!((at(5, ScrollTo::Center) - 60.0).abs() < f64::EPSILON);
    assert!((at(5, ScrollTo::Bottom) - 20.0).abs() < f64::EPSILON);
    assert!(at(1, ScrollTo::Bottom).abs() < f64::EPSILON);
    assert!(at(0, ScrollTo::Center).abs() < f64::EPSILON);
}

#[test]
fn round_trips_registers_marks_histories_and_the_last_search() {
    let mut from = ViShared::new(false);
    from.registers
        .set('a', RegisterContent::new("one\n", RegisterKind::Line));
    from.registers
        .set('0', RegisterContent::new("not kept", RegisterKind::Char));
    let mark = FileMark {
        file: "workspace\0notes.md".to_owned(),
        at: Pos::new(3, 2),
    };
    from.file_marks.insert('A', mark.clone());
    from.search.remember(History::Command, "s/a/b/");
    from.search.remember(History::Search, "foo");
    let last = SearchState {
        pattern: "foo".to_owned(),
        backward: true,
    };
    from.search.last = Some(last.clone());
    let written: Value = serde_json::from_str(&snapshot(&from).to_string()).unwrap_or_default();
    let mut to = ViShared::new(false);
    restore(&mut to, &written);
    assert_eq!(
        to.registers.named().into_iter().collect::<Vec<_>>(),
        [('a', RegisterContent::new("one\n", RegisterKind::Line))]
    );
    assert_eq!(to.file_marks.get(&'A'), Some(&mark));
    assert_eq!(to.search.history(History::Command), ["s/a/b/"]);
    assert_eq!(to.search.history(History::Search), ["foo"]);
    assert_eq!(to.search.last, Some(last));
    // Nothing lights up just from starting: hlsearch waits for `n`.
    assert!(!to.search.highlight);
}

#[test]
fn reads_a_file_the_typescript_editor_wrote() {
    let written = r#"{"version":1,"registers":{"q":{"text":"ciw<lt>b<Esc>","kind":"char"}},
        "fileMarks":{"A":{"file":"project:3\u0000src/main.rs","line":10,"col":4}},
        "history":{"cmd":["w"],"search":["fn "]},"lastSearch":{"pattern":"fn ","backward":false}}"#;
    let mut shared = ViShared::new(false);
    restore(
        &mut shared,
        &serde_json::from_str(written).unwrap_or_default(),
    );
    assert_eq!(
        shared.registers.named().get(&'q').map(|c| c.text.as_str()),
        Some("ciw<lt>b<Esc>")
    );
    assert_eq!(
        shared.file_marks.get(&'A').map(|m| m.at),
        Some(Pos::new(10, 4))
    );
    assert_eq!(
        shared.search.last.map(|s| s.pattern),
        Some("fn ".to_owned())
    );
}

#[test]
fn skips_whatever_is_malformed_and_keeps_the_rest() {
    let mut shared = ViShared::new(false);
    let raw = json!({
        "version": 1,
        "registers": {
            "a": { "text": "ok", "kind": "char" },
            "b": { "text": 1, "kind": "char" },
            "0": { "text": "x", "kind": "char" }
        },
        "fileMarks": {
            "A": { "file": "f", "line": -1, "col": 0 },
            "B": { "file": "g", "line": 1, "col": 0 },
            "a": { "file": "h", "line": 0, "col": 0 }
        },
        "history": { "cmd": ["w", 3], "search": "nope" },
        "lastSearch": { "pattern": "", "backward": false }
    });
    restore(&mut shared, &raw);
    assert_eq!(
        shared.registers.named().keys().copied().collect::<Vec<_>>(),
        ['a']
    );
    assert_eq!(shared.file_marks.keys().copied().collect::<Vec<_>>(), ['B']);
    assert_eq!(shared.search.history(History::Command), ["w"]);
    assert_eq!(shared.search.history(History::Search), [] as [String; 0]);
    assert_eq!(shared.search.last, None);
    restore(
        &mut shared,
        &json!({ "lastSearch": { "pattern": "x", "backward": "yes" } }),
    );
    assert_eq!(shared.search.last, None);
    restore(&mut shared, &Value::Null);
    restore(&mut shared, &json!([1, 2]));
    assert_eq!(shared.registers.named().len(), 1);
}

#[test]
fn trims_histories_to_the_newest_hundred_and_moves_a_duplicate_to_the_end() {
    let mut shared = ViShared::new(false);
    let cmd: Vec<String> = (0..150).map(|i| format!("cmd{i}")).collect();
    restore(
        &mut shared,
        &json!({ "version": 1, "history": { "cmd": cmd, "search": [] } }),
    );
    let kept = shared.search.history(History::Command);
    assert_eq!(
        (kept.len(), kept[0].as_str(), kept[99].as_str()),
        (100, "cmd50", "cmd149")
    );
    let mut shared = ViShared::new(false);
    shared.search.remember(History::Command, "a");
    shared.search.remember(History::Command, "b");
    restore(
        &mut shared,
        &json!({ "version": 1, "history": { "cmd": ["a"], "search": [] } }),
    );
    assert_eq!(shared.search.history(History::Command), ["b", "a"]);
}

#[test]
fn writes_registers_only_up_to_the_budget_and_reads_back_only_what_it_would_write() {
    let mut shared = ViShared::new(false);
    shared.registers.set(
        'b',
        RegisterContent::new("x".repeat(MAX_PERSISTED_REGISTER + 1), RegisterKind::Char),
    );
    assert_eq!(snapshot(&shared)["registers"], json!({}));
    let mut shared = ViShared::new(false);
    // Sizes count as JSON: the two quotes included.
    let size = MAX_PERSISTED_REGISTER - 2;
    for name in "abcdefghij".chars() {
        shared.registers.set(
            name,
            RegisterContent::new("x".repeat(size), RegisterKind::Char),
        );
    }
    let written = snapshot(&shared);
    let kept: Vec<&String> = written["registers"]
        .as_object()
        .map_or_default(|r| r.keys().collect());
    assert_eq!(
        kept.len(),
        MAX_PERSISTED_REGISTERS_TOTAL / MAX_PERSISTED_REGISTER
    );
    assert_eq!(kept.first().map(|k| k.as_str()), Some("a"));
    let mut shared = ViShared::new(false);
    let big = "x".repeat(MAX_PERSISTED_REGISTER + 1);
    restore(
        &mut shared,
        &json!({ "registers": { "a": { "text": big, "kind": "char" } }, "history": { "cmd": ["y".repeat(5000)] } }),
    );
    assert!(shared.registers.named().is_empty());
    assert_eq!(shared.search.history(History::Command), [] as [String; 0]);
}

/// A machine on Rust source, with its syntax tree.
fn rust(marked: &str) -> Vi {
    let mut v = Vi::new(marked);
    v.syntax = Highlighter::follow("rust", &mut v.doc);
    v
}

#[test]
fn syntax_objects_from_the_tree_drive_operators_and_repeat() {
    let mut v = rust("fn f() {\n    |a();\n}\nfn keep() {}");
    v.keys("daf");
    assert_eq!(v.text(), "fn keep() {}");
    let mut v = rust("fn f() {\n    g(|12, x);\n}");
    v.keys("yia");
    assert_eq!(v.register('"').as_deref(), Some("12"));
    v.keys("daa");
    assert_eq!(v.text(), "fn f() {\n    g(x);\n}");
    let mut v = rust("fn f() {\n    g(|1);\n    g(2);\n}");
    v.keys("cia3<Esc>j.");
    assert_eq!(v.text(), "fn f() {\n    g(3);\n    g(3);\n}");
}

#[test]
fn a_missing_syntax_object_or_tree_rings_and_changes_nothing() {
    let mut v = rust("fn f() {\n    |a;\n}");
    v.keys("dia");
    assert_eq!(v.text(), "fn f() {\n    a;\n}");
    assert!(v.bells() > 0);
    table(&[("fn f() {\n    |a;\n}", "daf", "fn f() {\n    |a;\n}")]);
    let mut v = rust("fn f() {\n    |a;\n}");
    v.read_only = true;
    v.keys("daf");
    assert_eq!(v.text(), "fn f() {\n    a;\n}");
    assert!(v.bells() > 0);
}
