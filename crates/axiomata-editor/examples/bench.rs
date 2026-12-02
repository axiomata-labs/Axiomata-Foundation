//! How fast the text core is on large files (rust-core.md R5, S6, L3): opening, typing, undoing, one very long line,
//! a formatter's run over a large file (the line diff, applying its changes, the trail), the rows of a large file, and
//! the diff view of one (D6), its syntax colours, outline and folds (Y5), and searching it (Z8).
//!
//! `cargo run --release -p axiomata-editor --example bench [-- FILE…]` measures generated texts and, if given, real
//! files; `-- --search` measures the search alone, `-- --vi` Vi alone. Every number is the median of a few runs, in
//! milliseconds, or in microseconds for one keystroke.

use std::time::{Duration, Instant};

use axiomata_editor::commands::UNWRAPPED;
use axiomata_editor::search::{
    CaseMode, FindMode, FindModel, MAX_REPORTED, all_matches, compile_pattern,
};
use axiomata_editor::syntax::{Highlighter, SpanOptions};
use axiomata_editor::vi::{ViContext, ViEnv, ViMachine, ViShared};
use axiomata_editor::{
    Change, CommandContext, Document, EditKind, Indent, IndentKind, Millis, Pos, Range, Selection,
};

const FALLBACK: Indent = Indent {
    kind: IndentKind::Spaces,
    size: 4,
};
/// Keystrokes per typing run.
const KEYS: usize = 2000;
const RUNS: usize = 5;

/// A small deterministic generator, so two runs type at the same places.
struct Lcg(u64);

impl Lcg {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(self.0 >> 33).unwrap_or(0) % n.max(1)
    }
}

fn median(mut times: Vec<Duration>) -> Duration {
    times.sort();
    times[times.len() / 2]
}

fn ms(d: Duration) -> String {
    format!("{:.2} ms", d.as_secs_f64() * 1000.0)
}

fn us(d: Duration) -> String {
    format!("{:.2} µs", d.as_secs_f64() * 1_000_000.0)
}

/// One typed character at the cursor, as the editor's insert command does it.
fn type_char(doc: &mut Document, ch: &str, now: u64) {
    let at = doc.selection().head;
    let after = Selection::cursor(Pos::new(at.line, at.col + ch.len()));
    let change = Change {
        range: Range::at(at),
        text: ch.to_owned(),
    };
    if let Err(e) = doc.edit(&[change], after, EditKind::Typing, Millis(now)) {
        eprintln!("an edit was refused: {e}");
    }
}

/// Opens `text`, types `KEYS` characters at random lines (a jump every 20 keys), undoes them all, and reports.
fn measure(name: &str, text: &str) {
    let mut open = Vec::new();
    let mut typing = Vec::new();
    let mut undo = Vec::new();
    let mut save = Vec::new();
    for run in 0..RUNS {
        let t = Instant::now();
        let mut doc = Document::new(text, FALLBACK);
        open.push(t.elapsed());

        let mut rnd = Lcg(run as u64 + 1);
        let t = Instant::now();
        for k in 0..KEYS {
            if k % 20 == 0 {
                let line = rnd.below(doc.rope().line_count());
                let len = doc.rope().line(line).map_or(0, str::len);
                let col = doc.rope().clamp(Pos::new(line, rnd.below(len + 1))).col;
                doc.set_selection(Selection::cursor(Pos::new(line, col)), false);
            }
            type_char(&mut doc, "x", k as u64 * 100);
        }
        typing.push(t.elapsed() / u32::try_from(KEYS).unwrap_or(1));

        let t = Instant::now();
        while doc.undo().unwrap_or(false) {}
        undo.push(t.elapsed());

        let t = Instant::now();
        let saved = doc.text_for_save();
        save.push(t.elapsed());
        // A file with mixed line endings or a lone CR is saved as LF, so only a clean one comes back byte for byte.
        let shape = axiomata_editor::detect_shape(text);
        let lone_cr = text.matches('\r').count() > text.matches("\r\n").count();
        if !shape.mixed_eol && !lone_cr && saved != text && run == 0 {
            eprintln!("{name}: undoing everything did not give the file back");
        }
    }
    println!(
        "{name:<34} open {:>10}   per key {:>10}   undo {KEYS} keys {:>10}   text for save {:>10}",
        ms(median(open)),
        us(median(typing)),
        ms(median(undo)),
        ms(median(save)),
    );
}

/// Types `KEYS` characters into the middle of one very long line.
fn measure_long_line(bytes: usize) {
    let text = "x".repeat(bytes);
    let mut times = Vec::new();
    for _ in 0..RUNS {
        let mut doc = Document::new(&text, FALLBACK);
        doc.set_selection(Selection::cursor(Pos::new(0, bytes / 2)), false);
        let t = Instant::now();
        for k in 0..KEYS {
            type_char(&mut doc, "y", k as u64 * 100);
        }
        times.push(t.elapsed() / u32::try_from(KEYS).unwrap_or(1));
    }
    println!(
        "{:<34} per key {:>10}",
        format!("one line of {} MB", bytes / 1_000_000),
        us(median(times))
    );
}

/// A formatter's run over `text` (rust-core.md S6): every `step`-th line changed; the changes the line diff finds,
/// applied as the `ReplaceText` command does, and the trail an agent's edit of the same lines leaves.
fn measure_diff(name: &str, text: &str, step: usize) {
    let formatted: String = text
        .split('\n')
        .enumerate()
        .map(|(i, line)| {
            if i % step == 0 {
                format!("{line} // formatted")
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let ctx = axiomata_editor::CommandContext {
        tab_size: 4,
        layout: &axiomata_editor::commands::UNWRAPPED,
        page_rows: 40,
        comment_prefix: Some("//"),
        now: Millis(0),
    };
    let mut diff = Vec::new();
    let mut apply = Vec::new();
    let mut trail = Vec::new();
    let mut count = 0;
    for _ in 0..RUNS {
        let mut doc = Document::new(text, FALLBACK);
        let t = Instant::now();
        let changes = axiomata_editor::text_changes(doc.rope().text(), &formatted);
        diff.push(t.elapsed());
        count = changes.len();
        let t = Instant::now();
        if let Err(e) = axiomata_editor::run(
            &mut doc,
            &axiomata_editor::Command::ReplaceText(changes),
            &ctx,
        ) {
            eprintln!("{name}: the changes were refused: {e}");
        }
        apply.push(t.elapsed());
        if doc.rope().text() != formatted {
            eprintln!("{name}: the changes did not give the formatted text");
        }
        let t = Instant::now();
        let _ = axiomata_editor::trail_of(text, &formatted);
        trail.push(t.elapsed());
    }
    println!(
        "{name:<34} {count:>6} changes: diff {:>10}   apply {:>10}   trail {:>10}",
        ms(median(diff)),
        ms(median(apply)),
        ms(median(trail)),
    );
}

/// The diff view of a large file (rust-core.md D6): "Compare" with every `step`-th line changed — the hunks, the
/// unified and the split panes — and "whole file" on and off in the unified view.
fn measure_diff_view(name: &str, text: &str, step: usize) {
    use axiomata_editor::diff::{DiffLayout, DiffSource, DiffView, side_rope};
    let changed: String = text
        .split('\n')
        .enumerate()
        .map(|(i, line)| {
            if i % step == 0 {
                format!("{line} // changed")
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let (old, new) = (side_rope(text), side_rope(&changed));
    let (mut hunks, mut unified, mut split, mut whole, mut back) =
        (vec![], vec![], vec![], vec![], vec![]);
    let (mut count, mut rows) = (0, 0);
    for _ in 0..RUNS {
        let t = Instant::now();
        let source = DiffSource::compare(&old, &new);
        hunks.push(t.elapsed());
        count = source.hunks.len();
        let t = Instant::now();
        let mut view = DiffView::new(source.clone(), DiffLayout::Unified, None);
        unified.push(t.elapsed());
        let t = Instant::now();
        let _ = DiffView::new(source, DiffLayout::Split, None);
        split.push(t.elapsed());
        let t = Instant::now();
        view.set_whole_file(true);
        whole.push(t.elapsed());
        rows = view.panes()[0].line_count();
        let t = Instant::now();
        view.set_whole_file(false);
        back.push(t.elapsed());
    }
    println!(
        "{name:<34} {count:>6} hunks: hunks {:>10}   unified {:>10}   split {:>10}   whole file ({rows} rows) {:>10}   \
         back {:>10}",
        ms(median(hunks)),
        ms(median(unified)),
        ms(median(split)),
        ms(median(whole)),
        ms(median(back)),
    );
}

/// The rows of a large file (rust-core.md L3): the first layout, and laying out again after each typed key — the
/// whole prefix sum is rebuilt every time — with or without wrapping at 40 cells, and with a fold every 100 lines.
fn measure_layout(name: &str, text: &str, wrap: bool) {
    let options = axiomata_editor::WrapOptions {
        wrap,
        width: 40,
        tab_size: 4,
    };
    let keys = KEYS / 10;
    let mut first = Vec::new();
    let mut per_key = Vec::new();
    let mut total_rows = 0;
    for run in 0..RUNS {
        let mut doc = Document::new(text, FALLBACK);
        let mut folds = axiomata_editor::FoldState::fixed();
        let lines = doc.rope().line_count();
        let ranges: Vec<_> = (0..lines.saturating_sub(10))
            .step_by(100)
            .map(|start| axiomata_editor::FoldRange::new(start, start + 5))
            .collect();
        folds.close_all(&mut doc, &ranges);
        let mut layout = axiomata_editor::VisualLayout::new(options);
        let t = Instant::now();
        total_rows = layout.current(&mut doc, &mut folds).total_rows();
        first.push(t.elapsed());

        let mut rnd = Lcg(run as u64 + 1);
        let mut spent = Duration::ZERO;
        for k in 0..keys {
            if k % 20 == 0 {
                // A shown line, so the cursor opens no fold on the way.
                let line = rnd.below(lines / 100) * 100;
                doc.set_selection(Selection::cursor(Pos::new(line, 0)), false);
            }
            type_char(&mut doc, "x", k as u64 * 100);
            let t = Instant::now();
            let _ = layout.current(&mut doc, &mut folds).total_rows();
            spent += t.elapsed();
        }
        per_key.push(spent / u32::try_from(keys).unwrap_or(1));
    }
    println!(
        "{name:<34} {:<9} {total_rows:>8} rows: first layout {:>10}   again per key {:>10}",
        if wrap { "wrapped" } else { "unwrapped" },
        ms(median(first)),
        ms(median(per_key)),
    );
}

/// About `lines` lines of Rust: documented functions with a little of everything a highlighter colours.
fn rust_source(lines: usize) -> String {
    (0..lines.div_ceil(6))
        .map(|i| {
            format!(
                concat!(
                    "/// Item {i}, äöü 🙂.\n",
                    "pub fn item_{i}(a: u32, b: &str) -> Result<u32, String> {{\n",
                    "    let s = format!(\"{{b}} {{}}\", a + {i});\n",
                    "    if s.len() > 10 {{ Ok(a * 2) }} else {{ Err(s) }}\n",
                    "}}\n",
                ),
                i = i
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Opens `text` as Rust, then types `KEYS / 10` characters at random lines, asking each time for the colours of a
/// screen of 60 lines around the cursor (with brackets), as an editor does per frame; and the outline and folds of
/// the whole file.
fn measure_syntax(name: &str, text: &str) {
    let options = SpanOptions { brackets: true };
    let keys = KEYS / 10;
    let (mut first, mut per_key, mut page, mut whole) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for run in 0..RUNS {
        let mut doc = Document::new(text, FALLBACK);
        let lines = doc.rope().line_count();
        let t = Instant::now();
        let mut h = Highlighter::follow("rust", &mut doc).expect("rust has a grammar");
        let _ = h.spans(0, 59, options);
        first.push(t.elapsed());

        let t = Instant::now();
        let _ = h.spans(lines / 2, lines / 2 + 59, options);
        page.push(t.elapsed());

        let t = Instant::now();
        let symbols = h.outline().len();
        let folds = h.fold_ranges().len();
        whole.push(t.elapsed());
        assert!(symbols > 0 && folds > 0);

        let mut rnd = Lcg(run as u64 + 1);
        let mut spent = Duration::ZERO;
        for k in 0..keys {
            if k % 20 == 0 {
                // At the end of `let s`: the name grows, the text stays valid Rust.
                let line = (rnd.below(lines / 6) * 6 + 2).min(lines - 1);
                doc.set_selection(Selection::cursor(Pos::new(line, 9)), false);
            }
            type_char(&mut doc, "x", k as u64 * 100);
            let t = Instant::now();
            h.update(&mut doc);
            let line = doc.selection().head.line;
            let _ = h.spans(line.saturating_sub(30), line + 29, options);
            spent += t.elapsed();
        }
        per_key.push(spent / u32::try_from(keys).unwrap_or(1));
        h.close(&mut doc);
    }
    println!(
        "{name:<34} first parse + page {:>10}   page {:>10}   per key {:>10}   outline + folds {:>10}",
        ms(median(first)),
        ms(median(page)),
        ms(median(per_key)),
        ms(median(whole)),
    );
}

/// Every match of a few patterns in `text` — a plain word, a regular expression, whole words (lookaround), a
/// lookbehind and a backreference — and the find bar replacing every match of a word in one step.
fn measure_search(name: &str, text: &str) {
    let patterns = [
        ("word", "compute"),
        ("regex", r"value_\d+"),
        ("whole word", r"\<äöü\>"),
        ("lookbehind", r"(?<=let )value_\d+"),
        ("backreference", r"(\d)\1"),
    ];
    for (label, source) in patterns {
        let pattern = compile_pattern(source, CaseMode::Smart).expect("the pattern compiles");
        let mut count = 0;
        let times = (0..RUNS)
            .map(|_| {
                let t = Instant::now();
                count = all_matches(text, &pattern, MAX_REPORTED).map_or(0, |m| m.count);
                t.elapsed()
            })
            .collect();
        println!(
            "{name:<22} find {label:<14} {:>10}   {count} matches",
            ms(median(times))
        );
    }
    let times = (0..RUNS)
        .map(|_| {
            let mut doc = Document::new(text, FALLBACK);
            let mut model = FindModel::new();
            let _ = model.set_query(&mut doc, FindMode::Normal, "compute");
            "evaluate".clone_into(&mut model.replacement);
            let t = Instant::now();
            let _ = model.replace_all(&mut doc, FindMode::Normal, Millis(0));
            t.elapsed()
        })
        .collect();
    println!("{name:<22} replace all         {:>10}", ms(median(times)));
}

/// How long the engine takes on patterns that backtrack: one it gives up on (a backreference over a run of `a`), and
/// one it never gives up on because every start position stays under the limit (lookbehind + nested repetition).
fn measure_backtracking() {
    for (label, source, length) in [
        ("gives up", r"(a|aa)+\1c", 100_000),
        ("quadratic", r"(?<!x)(a+)+c", 10_000),
        ("quadratic", r"(?<!x)(a+)+c", 100_000),
    ] {
        let pattern = compile_pattern(source, CaseMode::Smart).expect("the pattern compiles");
        let line = format!("{}b", "a".repeat(length));
        let t = Instant::now();
        let verdict = if all_matches(&line, &pattern, MAX_REPORTED).is_ok() {
            "finished"
        } else {
            "too expensive"
        };
        println!(
            "backtracking {label:<10} {length:>7} chars {:>12}   {verdict}  ({source})",
            ms(t.elapsed())
        );
    }
}

fn numbered(lines: usize) -> String {
    (0..lines)
        .map(|i| format!("    let value_{i} = compute(\"line {i}\", äöü, 🙂);"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Runs Vi keys on `doc` (Vim notation), with registers of their own and no clipboard.
fn vi_keys(machine: &mut ViMachine, doc: &mut Document, shared: &mut ViShared, notation: &str) {
    let mut env = ViEnv {
        ctx: ViContext {
            cmd: CommandContext {
                tab_size: 4,
                layout: &UNWRAPPED,
                page_rows: 40,
                comment_prefix: Some("//"),
                now: Millis(0),
            },
            viewport_top: 0,
            viewport_bottom: 40,
            folds: None,
        },
        shared,
        clipboard: None,
        syntax: None,
        read_only: false,
        file_name: "bench.rs",
        file_key: None,
    };
    let _ = machine.feed_keys(doc, &mut env, notation);
}

/// Vi on a large file: `dd` and then `.` again and again, and a macro run over 1000 lines (W7).
fn measure_vi(name: &str, text: &str) {
    let (mut dot, mut per_key, mut macro_run) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..RUNS {
        let mut doc = Document::new(text, FALLBACK);
        let mut shared = ViShared::new(false);
        let mut machine = ViMachine::new(&mut doc);
        let t = Instant::now();
        vi_keys(&mut machine, &mut doc, &mut shared, "dd");
        for _ in 0..999 {
            vi_keys(&mut machine, &mut doc, &mut shared, ".");
        }
        dot.push(t.elapsed());

        let t = Instant::now();
        for _ in 0..KEYS / 10 {
            vi_keys(&mut machine, &mut doc, &mut shared, "w");
        }
        per_key.push(t.elapsed() / u32::try_from(KEYS / 10).unwrap_or(1));

        vi_keys(&mut machine, &mut doc, &mut shared, "ggqqA;<Esc>jq");
        let t = Instant::now();
        vi_keys(&mut machine, &mut doc, &mut shared, "999@q");
        macro_run.push(t.elapsed());
        machine.close(&mut doc);
    }
    println!(
        "{name:<34} dd + 999 × . {:>10}   per w {:>10}   macro × 999 lines {:>10}",
        ms(median(dot)),
        us(median(per_key)),
        ms(median(macro_run)),
    );
    // The command line: every line substituted, then every other line deleted by :g.
    let (mut substitute, mut global) = (Vec::new(), Vec::new());
    for _ in 0..RUNS {
        let mut doc = Document::new(text, FALLBACK);
        let mut shared = ViShared::new(false);
        let mut machine = ViMachine::new(&mut doc);
        let t = Instant::now();
        vi_keys(
            &mut machine,
            &mut doc,
            &mut shared,
            ":%s/compute/evaluate/g<CR>",
        );
        substitute.push(t.elapsed());
        let t = Instant::now();
        vi_keys(&mut machine, &mut doc, &mut shared, ":g/[02468]\\\"/d<CR>");
        global.push(t.elapsed());
        machine.close(&mut doc);
    }
    println!(
        "{name:<34} :%s/…/…/g {:>10}   :g/…/d (half the lines) {:>10}",
        ms(median(substitute)),
        ms(median(global)),
    );
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--vi") {
        for lines in [10_000, 100_000] {
            measure_vi(&format!("vi {lines} lines"), &numbered(lines));
        }
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("--search") {
        for lines in [10_000, 100_000] {
            measure_search(&format!("search {lines} lines"), &numbered(lines));
        }
        measure_backtracking();
        return;
    }
    for lines in [10_000, 100_000, 400_000] {
        let text = numbered(lines);
        measure(&format!("{lines} lines, {} KB", text.len() / 1000), &text);
    }
    measure_long_line(5_000_000);
    for (lines, step) in [(100_000, 1000), (100_000, 50), (100_000, 1)] {
        let text = numbered(lines);
        measure_diff(&format!("format {lines} lines, every {step}."), &text, step);
    }
    for (lines, step) in [(100_000, 1000), (400_000, 1000), (100_000, 50)] {
        let text = numbered(lines);
        measure_diff_view(&format!("diff {lines} lines, every {step}."), &text, step);
    }
    for lines in [100_000, 400_000] {
        let text = numbered(lines);
        for wrap in [false, true] {
            measure_layout(&format!("layout {lines} lines"), &text, wrap);
        }
    }
    // Plain ASCII wraps without Unicode segmentation.
    let ascii = numbered(400_000).replace("äöü, 🙂", "aou, :)");
    measure_layout("layout 400000 ASCII lines", &ascii, true);
    for lines in [10_000, 100_000] {
        measure_syntax(
            &format!("syntax {lines} lines of Rust"),
            &rust_source(lines),
        );
    }
    for path in std::env::args().skip(1) {
        match std::fs::read_to_string(&path) {
            Ok(text) => measure(&path, &text),
            Err(e) => eprintln!("{path}: {e}"),
        }
    }
}
