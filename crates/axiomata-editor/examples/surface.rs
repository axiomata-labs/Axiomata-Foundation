//! How fast a pane answers a surface (Lohe `lohe.md` L3d-11): from a keystroke to the finished frame, on a file of
//! 100 000 lines and one of 10 MB, plus opening, scrolling, undoing and one very long line. The goal is a keystroke
//! with its frame under 8 ms (one frame at 120 Hz); the drawing itself is the surface's and is measured there.
//!
//! `cargo run --release -p axiomata-editor --example surface [-- FILE…]` measures generated texts and, if given,
//! real files. Times are medians and the 99th percentile, in microseconds unless marked ms.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a measurement: counts and times become rough floats to print and to pick a percentile"
)]

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use axiomata_editor::surface::{
    EditorSettings, KeyInput, Metrics, Mouse, MouseKind, OpenFile, Pane, TextInput, row_stretches,
};
use axiomata_editor::{Indent, IndentKind, Millis};

const FALLBACK: Indent = Indent {
    kind: IndentKind::Spaces,
    size: 4,
};
/// Keystrokes per run; `SURFACE_KEYS` sets another number.
fn keys() -> usize {
    std::env::var("SURFACE_KEYS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(1000)
}

fn metrics() -> Metrics {
    Metrics {
        rows: 60,
        shown: 61,
        cells: 160,
        cell_width: 8.4,
        row_height: 21.0,
        minimap_height: 1200.0,
    }
}

/// Rust-looking source of `lines` lines.
fn source(lines: usize) -> String {
    let mut out = String::new();
    for i in 0..lines {
        match i % 6 {
            0 => {
                let _ = writeln!(out, "fn item_{i}(x: u32) -> u32 {{");
            }
            1 => out.push_str("    // a comment that says why, not what\n"),
            2 => {
                let _ = writeln!(out, "    let value = x.wrapping_mul({i}) + 1;");
            }
            3 => out.push_str("    if value > 10 { return value / 2; }\n"),
            4 => out.push_str("    value\n"),
            _ => out.push_str("}\n"),
        }
    }
    out
}

struct Times(Vec<Duration>);

impl Times {
    fn report(mut self, what: &str) {
        self.0.sort();
        let at = |q: f64| {
            let i = ((self.0.len() as f64 - 1.0) * q).round() as usize;
            self.0[i].as_micros()
        };
        println!(
            "  {what:<38} median {:>7} µs   p99 {:>7} µs   max {:>7} µs",
            at(0.5),
            at(0.99),
            at(1.0)
        );
    }
}

fn open(name: &str, text: &str) -> (OpenFile, Pane, Duration) {
    let started = Instant::now();
    let mut file = OpenFile::new(name, text, FALLBACK);
    // Everything on, as the default settings have it: folds, sticky headers, guides, minimap, glide.
    let mut pane = file.open_pane(EditorSettings::default().pane_options(name));
    pane.resize(&mut file, metrics());
    let _ = pane.frame(&mut file);
    (file, pane, started.elapsed())
}

/// How long the colours of a keystroke take to arrive: the parse on its thread, until the tree is installed.
fn colours_after_keys(file: &mut OpenFile, pane: &mut Pane) {
    let mut colours = Vec::new();
    for i in 0..keys().min(100) {
        file.settle_syntax();
        pane.type_text(
            file,
            &TextInput {
                text: "x".to_owned(),
                replace: None,
            },
            Millis(2_000_000 + i as u64 * 50),
        )
        .unwrap();
        let _ = pane.frame(file);
        let started = Instant::now();
        file.settle_syntax();
        colours.push(started.elapsed());
    }
    Times(colours).report("colours after a keystroke (thread)");
}

/// The worst case: text at the top level that is no Rust, which tree-sitter's error recovery reads to the end.
fn stray_keys(file: &mut OpenFile, pane: &mut Pane) {
    for _ in 0..4 {
        pane.key(file, &KeyInput::new("ArrowDown"), Millis(0))
            .unwrap();
    }
    let mut stray = Vec::new();
    for i in 0..keys().min(20) {
        let started = Instant::now();
        pane.type_text(
            file,
            &TextInput {
                text: "a".to_owned(),
                replace: None,
            },
            Millis(1_000_000 + i as u64 * 50),
        )
        .unwrap();
        let _ = pane.frame(file);
        stray.push(started.elapsed());
    }
    Times(stray).report("keystroke + frame (stray top level)");
}

fn measure(label: &str, name: &str, text: &str) {
    println!(
        "{label}: {} lines, {:.1} MB",
        text.lines().count(),
        text.len() as f64 / 1e6
    );
    let (mut file, mut pane, opened) = open(name, text);
    println!(
        "  {:<38} {:>7.1} ms",
        "open + first frame",
        opened.as_secs_f64() * 1e3
    );
    let started = Instant::now();
    file.settle_syntax();
    println!(
        "  {:<38} {:>7.1} ms",
        "first parse (on its thread)",
        started.elapsed().as_secs_f64() * 1e3
    );

    // Into the middle, on a line inside a function body, and type a statement there: each keystroke with the frame
    // that shows it. `source` puts `let value = …;` on every line `i % 6 == 2`.
    let middle = text.lines().count() / 2;
    let line = middle - middle % 6 + 2;
    pane.scroll_to_row(&mut file, line as f32 - 20.0);
    pane.mouse(
        &mut file,
        Mouse {
            kind: MouseKind::Down,
            row: line,
            cell: 0.0,
            clicks: 1,
            shift: false,
            alt: false,
            primary: false,
        },
    );
    let statement = "    let total = value + 1;\n";
    let mut typing = Vec::with_capacity(keys());
    for i in 0..keys() {
        let at = i % statement.len();
        let started = Instant::now();
        pane.type_text(
            &mut file,
            &TextInput {
                text: statement[at..=at].to_owned(),
                replace: None,
            },
            Millis(i as u64 * 50),
        )
        .unwrap();
        let _ = pane.frame(&mut file);
        typing.push(started.elapsed());
    }
    Times(typing).report("keystroke + frame (in a function)");
    colours_after_keys(&mut file, &mut pane);
    stray_keys(&mut file, &mut pane);
    let mut down = KeyInput::new("ArrowDown");

    let mut moving = Vec::new();
    for i in 0..keys() {
        if i % 2 == 0 { "ArrowUp" } else { "ArrowDown" }.clone_into(&mut down.key);
        let started = Instant::now();
        pane.key(&mut file, &down, Millis(0)).unwrap();
        let _ = pane.frame(&mut file);
        moving.push(started.elapsed());
    }
    Times(moving).report("cursor move + frame");

    let mut scrolling = Vec::new();
    for i in 0..keys() {
        let started = Instant::now();
        pane.scroll_by(&mut file, if i % 200 < 100 { 37.0 } else { -37.0 });
        let _ = pane.frame(&mut file);
        scrolling.push(started.elapsed());
    }
    Times(scrolling).report("scroll + frame");

    let mut undo = KeyInput::new("z");
    undo.meta = true;
    let started = Instant::now();
    let mut steps = 0;
    while file.document().can_undo() {
        pane.key(&mut file, &undo, Millis(1_000_000)).unwrap();
        steps += 1;
    }
    let _ = pane.frame(&mut file);
    println!(
        "  {:<38} {:>7.1} ms ({steps} steps)",
        "undo everything + frame",
        started.elapsed().as_secs_f64() * 1e3
    );
    file.close_pane(pane);
    drop(file.close());
}

fn main() {
    let files: Vec<String> = std::env::args().skip(1).collect();
    measure("100 000 lines", "big.rs", &source(100_000));
    let mut ten_mb = source(10);
    while ten_mb.len() < 10_000_000 {
        ten_mb.push_str(&source(6000));
    }
    measure("10 MB", "huge.rs", &ten_mb);

    // One very long line: the row that shows it, in stretches.
    let line = "x = 1; ".repeat(200_000);
    let started = Instant::now();
    let stretches = row_stretches(&line, 0, line.len(), 0, 4, &[], 0..161);
    println!(
        "one line of {:.1} MB in stretches: {:.1} ms ({} stretch)",
        line.len() as f64 / 1e6,
        started.elapsed().as_secs_f64() * 1e3,
        stretches.len()
    );
    let (mut file, mut pane, opened) = open("long.rs", &line);
    println!(
        "  {:<38} {:>7.1} ms",
        "open the long line + first frame",
        opened.as_secs_f64() * 1e3
    );
    let mut typing = Vec::new();
    for i in 0..200 {
        let started = Instant::now();
        pane.type_text(
            &mut file,
            &TextInput {
                text: "a".to_owned(),
                replace: None,
            },
            Millis(i * 50),
        )
        .unwrap();
        let _ = pane.frame(&mut file);
        typing.push(started.elapsed());
    }
    Times(typing).report("keystroke + frame on the long line");
    file.close_pane(pane);
    drop(file.close());

    for path in files {
        match std::fs::read_to_string(&path) {
            Ok(text) => measure(&path, &path, &text),
            Err(e) => eprintln!("{path}: {e}"),
        }
    }
}
