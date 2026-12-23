use std::time::Duration;

use serde_json::json;
use tokio::sync::mpsc;

use super::*;
use crate::test_support::{echo_catalog, soon};

crate::serve_child_in_tests!();

/// Answers `echo` as a host would and refuses every other tool.
fn echo_host() -> (mpsc::Sender<Request>, tokio::task::JoinHandle<()>) {
    let (tx, mut rx) = mpsc::channel::<Request>(8);
    let answering = tokio::spawn(async move {
        while let Some(request) = rx.recv().await {
            let args: Value = serde_json::from_str(&request.arguments).unwrap();
            let reply = match request.name.as_str() {
                "echo" => Reply::Done(format!("echo:{}", args["text"].as_str().unwrap_or(""))),
                other => Reply::Failed(format!("not permitted: {other}")),
            };
            let _ = request.reply.send(reply);
        }
    });
    (tx, answering)
}

async fn with(script: Script, kept: Kept, limits: Limits, interrupt: Interrupt) -> Ended {
    let (tx, answering) = echo_host();
    let ended = run(script, echo_catalog(), kept, limits, interrupt, tx).await;
    answering.abort();
    ended
}

async fn js(code: &str) -> Ended {
    with(
        Script::javascript(code),
        Kept::default(),
        Limits::default(),
        soon(),
    )
    .await
}

#[tokio::test]
async fn tools_are_awaited_in_parallel_and_only_the_output_comes_back() {
    let ended = js(
        r#"const [a, b] = await Promise.all([tools.echo({text: "x"}), tools.echo({text: "y"})]);
           console.log("got", a);
           text(b);
           return {n: 2};"#,
    )
    .await;
    assert!(ended.ok(), "{}", ended.text);
    assert_eq!(ended.text, "got echo:x\necho:y\n{\n  \"n\": 2\n}");
    assert_eq!(ended.calls, 2);
    assert!(!ended.cut);
}

#[tokio::test]
async fn a_refused_call_rejects_and_a_failed_script_keeps_its_partial_output() {
    let ended = js(r#"text("before");
           const settled = await Promise.allSettled([tools.nope({})]);
           text(settled[0].status, settled[0].reason.message);
           throw new Error("boom");"#)
    .await;
    assert_eq!(ended.ending, Ending::Failed);
    assert!(
        ended
            .text
            .starts_with("before\nrejected there is no tool nope for scripts"),
        "{}",
        ended.text
    );
    assert!(
        ended.text.contains("Script error: Error: boom"),
        "{}",
        ended.text
    );
}

#[tokio::test]
async fn the_sandbox_has_no_way_out_but_the_tools() {
    let ended =
        js("return [typeof fetch, typeof require, typeof setTimeout, typeof process, ALL_TOOLS.length].join(',')")
            .await;
    assert_eq!(ended.text, "undefined,undefined,undefined,undefined,1");
    assert_eq!(
        js("return searchTools('ECHO text')[0].description")
            .await
            .text,
        "Echoes text."
    );
    assert_eq!(
        js("return describeTool('echo').parameters.type").await.text,
        "object"
    );
}

#[tokio::test]
async fn regular_expressions_work_in_every_way_a_script_writes_them() {
    for (code, expected) in [
        ("return /a+/.test('caat')", "true"),
        ("return new RegExp('^b', 'm').test('a\\nb')", "true"),
        ("return 'a1b22'.match(/\\d+/g).join()", "1,22"),
        (
            "return [...'a1b22'.matchAll(/[a-z](\\d+)/g)].map((m) => m[1]).join()",
            "1,22",
        ),
        ("return 'xay'.search(/a/)", "1"),
        ("return 'a, b;c'.split(/[,;] ?/).join('|')", "a|b|c"),
        (
            "return '2026-12-23'.replace(/(?<y>\\d+)-(?<m>\\d+)-(?<d>\\d+)/, '$<d>.$<m>.$<y>')",
            "23.12.2026",
        ),
        ("return 'aXbX'.replaceAll(/x/gi, (x, at) => at)", "a1b3"),
        ("return 'Größe: 5 €'.match(/\\p{L}+/u)[0]", "Größe"),
        (
            "return '5 €, 7 $'.match(/\\d(?= €)/)[0] + '7 $'.match(/(?<=\\d )./)[0]",
            "5$",
        ),
    ] {
        assert_eq!(js(code).await.text, expected, "{code}");
    }
    let typed = with(
        Script::typescript("const m: RegExpMatchArray | null = 'ab'.match(/b/); return m?.index"),
        Kept::default(),
        Limits::default(),
        soon(),
    )
    .await;
    assert_eq!(typed.text, "1");
    let broken = js("return new RegExp('(')").await;
    assert_eq!(broken.ending, Ending::Failed);
    assert!(broken.text.contains("expecting ')'"), "{}", broken.text);
}

#[tokio::test]
async fn a_regular_expression_that_takes_too_much_fails_the_script_and_nothing_else() {
    for (code, expected) in [
        // Every repetition is remembered, to come back to.
        (
            "/(?:(a)|(b))*c/.test('ab'.repeat(2e6))",
            "Script error: out of memory",
        ),
        // Too large, with too many groups, and nested too deep.
        (
            "new RegExp('[a-c]{9}'.repeat(3e6))",
            "Script error: out of memory",
        ),
        (
            "new RegExp('('.repeat(1e5) + ')'.repeat(1e5))",
            "caught SyntaxError: too many captures",
        ),
        (
            "new RegExp('(?:'.repeat(1e5) + ')'.repeat(1e5))",
            "caught SyntaxError: stack overflow",
        ),
    ] {
        let ended = js(&format!(
            "try {{ {code}; return 'ran' }} catch (e) {{ return 'caught ' + e }}"
        ))
        .await;
        assert_eq!(ended.text, expected, "{code}");
    }
}

#[tokio::test]
async fn wherever_the_memory_ends_the_script_ends_there_and_the_engine_never_goes_on() {
    // The engine read and wrote past its buffers where it went on after memory was refused: in its compiler, in that of
    // regular expressions, and while one was matched.
    let code = r"text('a'); const kept = [];
        for (let n = 1; ; n++) {
          kept.push(new RegExp(`(?<n${n}>a|b(?:c|d){1,${n}})*?(?=[x-z\\d]+)\\k<n${n}>|\\p{L}+`, 'gu'));
          kept.push('abcdx1'.repeat(n).replace(kept.at(-1), (all) => all + n));
          kept.push(eval(`(a, b) => { let c${n} = a; return b }`));
        }";
    let mut scripts = tokio::task::JoinSet::new();
    for step in 0..48 {
        scripts.spawn(async move {
            let limits = Limits {
                memory_bytes: 512 * 1024 + step * 10_007,
                ..Limits::default()
            };
            with(Script::javascript(code), Kept::default(), limits, soon()).await
        });
    }
    while let Some(ended) = scripts.join_next().await {
        let ended = ended.unwrap();
        assert_eq!(
            (ended.ending, ended.text.as_str()),
            (Ending::Failed, "a\nScript error: out of memory")
        );
    }
}

#[tokio::test]
async fn a_regular_expression_cannot_be_exchanged_while_it_is_matched() {
    assert_eq!(js("return typeof /a/.compile").await.text, "undefined");
}

#[tokio::test]
async fn store_keeps_values_only_from_scripts_that_succeed() {
    let kept = Kept::default();
    let run = |code: &str, kept: &Kept| {
        with(
            Script::javascript(code),
            Arc::clone(kept),
            Limits::default(),
            soon(),
        )
    };
    assert!(
        run("store('a', {v: 1}); return load('a').v", &kept)
            .await
            .ok()
    );
    assert!(
        !run("store('b', 2); throw new Error('no')", &kept)
            .await
            .ok()
    );
    assert_eq!(
        run("return [load('a').v, load('b')].join(',')", &kept)
            .await
            .text,
        "1,"
    );
}

/// Scripts that no interrupt of the engine's ends: it is lost in a promise, or a loop in C never asks for it.
const ENDLESS: [&str; 19] = [
    "for (;;) {}",
    "await null; for (;;) {}",
    "await tools.echo({ text: 'x' }); try { for (;;) {} } finally { text('never'); }",
    "for (;;) new Promise(() => { for (;;) {} });",
    "queueMicrotask(() => { for (;;) new Promise(() => { for (;;) {} }); });",
    "const t = { then() { for (;;) {} } }; const again = () => { Promise.resolve(t).catch(again); }; again();",
    "const t = { then(done) { done(t); for (;;) {} } }; await t;",
    "for (;;) new Promise((done) => done({ get then() { for (;;) {} } }));",
    "const deep = () => { for (;;) { try { new Promise(deep); } catch {} } }; deep();",
    "Error.prepareStackTrace = () => { for (;;) {} }; for (;;) { try { null.x } catch {} }",
    "Error.stackTraceLimit = { valueOf() { for (;;) {} } }; for (;;) { try { null.x } catch {} }",
    "/^(a+)+$/.test('a'.repeat(60) + 'b');",
    "'x'.replace(/x/, () => { for (;;) { try { /(?:a|a)*$/.exec('a'.repeat(99) + 'b') } catch {} } });",
    "await null; for (;;) { try { 'a'.repeat(99).match(/(a|aa)+\\1\\1b/g) } catch {} }",
    "new Array(4294967295).reverse()",
    "Array.prototype.join.call({ length: 2 ** 53 - 1 }, '')",
    "Array.prototype.reverse.call({ length: 2 ** 53 - 1 });",
    "[].concat({ length: 2 ** 53 - 1, [Symbol.isConcatSpreadable]: true });",
    "const a = 'x'.repeat(8e6) + 'y', b = 'x'.repeat(8e6) + 'z'; const t = { then() { for (;;) a === b; } }; \
     for (let i = 0; i < 20000; i++) Promise.resolve(t); await null;",
];

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_script_ends_at_its_deadline_and_at_a_stop() {
    let mut scripts = tokio::task::JoinSet::new();
    for code in ENDLESS {
        for stopped in [false, true] {
            scripts.spawn(async move {
                let kept = Kept::default();
                let started = Instant::now();
                // Long enough for the first line, though far more processes than processors compute here.
                let wait = Duration::from_secs(3);
                let interrupt = if stopped {
                    soon()
                } else {
                    Interrupt::until(started + wait)
                };
                let stop = interrupt.stopper();
                let stopping = tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    stop.store(stopped, Ordering::SeqCst);
                });
                let script = Script::javascript(format!("store('k', 1); text('a'); {code}"));
                let ended = with(script, Arc::clone(&kept), Limits::default(), interrupt).await;
                stopping.abort();
                let why = if stopped {
                    "Script stopped."
                } else {
                    "Script interrupted: its time ran out."
                };
                assert_eq!(ended.ending, Ending::Interrupted, "{code}: {}", ended.text);
                assert_eq!(ended.text, format!("a\n{why}"), "{code}");
                assert!(kept.lock().unwrap().is_empty(), "{code}");
                // The deadline moves on by the start alone; generous, as all of them start at once here.
                assert!(started.elapsed() < Duration::from_secs(10), "{code}");
            });
        }
    }
    while let Some(ended) = scripts.join_next().await {
        ended.unwrap();
    }
}

#[tokio::test]
async fn what_the_engine_leaks_is_no_crash_at_the_end() {
    // Setting it leaks the value before, over which the engine aborts when it is taken apart.
    let ended = js("Error.stackTraceLimit = {}; Error.stackTraceLimit = 0; return 'done'").await;
    assert_eq!(
        (ended.ending, ended.text.as_str()),
        (Ending::Returned, "done")
    );
}

#[tokio::test]
async fn a_thrown_value_shows_no_address_of_the_host() {
    for (thrown, says) in [
        ("{}", "it threw a value that is no Error"),
        ("'plain'", "plain"),
        ("'half \\ud800'", "half "),
        ("new Error('why')", "Error: why"),
    ] {
        let code = format!("queueMicrotask(() => {{ throw {thrown}; }}); await tools.echo({{}});");
        let ended = js(&code).await;
        assert_eq!(ended.ending, Ending::Failed, "{}", ended.text);
        assert!(
            ended.text.starts_with(&format!("Script error: {says}")) && !ended.text.contains("0x"),
            "{}",
            ended.text
        );
    }
}

#[tokio::test]
async fn what_nobody_could_catch_ends_the_script_and_says_why() {
    // The callback runs in a job of its own, once the object is gone.
    let ended = js(
        r#"const registry = new FinalizationRegistry(() => { throw new Error("from the callback"); });
           (() => { registry.register({}, 1); })();
           text("before");
           await tools.echo({text: "x"});
           await tools.echo({text: "y"});
           return "after";"#,
    )
    .await;
    assert_eq!(ended.ending, Ending::Failed, "{}", ended.text);
    assert!(
        ended.text.starts_with("before\nScript error: ")
            && ended.text.contains("from the callback"),
        "{}",
        ended.text
    );
}

/// The two cases of RUSTSEC-2026-0709 that short, ordinary JavaScript reaches: records and entries freed while the
/// engine walked over them. A broken engine may still pass; run with `MallocScribble=1`, 0.14 crashed every time.
#[tokio::test]
async fn clearing_what_is_still_held_elsewhere_is_safe() {
    let ended = js(r#"
        for (let round = 0; round < 200; round++) {
            for (const make of [() => new Map([["a", 0], ["b", 0]]), () => new Set(["a", "b"])]) {
                const all = make();
                let walk = all.keys();
                walk.next(); walk.next();
                all.delete("b");
                if (all.set) all.set("a", walk); else all.add({walk});
                walk = null;
                all.clear();
                if (all.size !== 0) throw new Error("not cleared");
            }
            const registry = new FinalizationRegistry(() => {});
            const token = {}, first = {};
            let second = {};
            registry.register(first, second, token);
            registry.register(second, 42, token);
            second = undefined;
            if (!registry.unregister(token)) throw new Error("not unregistered");
        }
        return "held";"#)
    .await;
    assert_eq!(ended.text, "held");
}

#[tokio::test]
async fn the_hosts_stop_ends_a_script_waiting_for_a_call() {
    // A host that takes the call and never answers: only the stop can end it.
    let (tx, mut rx) = mpsc::channel::<Request>(8);
    let holding = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Some(request) = rx.recv().await {
            held.push(request);
        }
    });
    let interrupt = soon();
    let stop = interrupt.stopper();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        stop.store(true, Ordering::SeqCst);
    });
    let started = Instant::now();
    let ended = run(
        Script::javascript("await tools.echo({text: 'x'}); return 'never'"),
        echo_catalog(),
        Kept::default(),
        Limits::default(),
        interrupt,
        tx,
    )
    .await;
    holding.abort();
    assert_eq!(ended.ending, Ending::Interrupted, "{}", ended.text);
    assert_eq!(ended.text, "Script stopped.");
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn a_nudge_cuts_the_wait_short_and_one_given_before_ends_the_next_at_once() {
    let interrupt = soon();
    let nudge = interrupt.nudge();
    let later = nudge.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        later.nudge();
    });
    let started = Instant::now();
    let ended = with(
        Script::javascript(
            "const a = await wait(20); const b = await wait(0.05); return [a, b].join(' ')",
        ),
        Kept::default(),
        Limits::default(),
        interrupt,
    )
    .await;
    assert!(ended.ok(), "{}", ended.text);
    assert_eq!(
        ended.text, "true false",
        "the first cut short, the second slept"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    // Given while no wait runs, it counts for the next one — once.
    let interrupt = soon();
    interrupt.nudge().nudge();
    interrupt.nudge().nudge();
    let started = Instant::now();
    let ended = with(
        Script::javascript(
            "const a = await wait(20); const b = await wait(0.05); return [a, b].join(' ')",
        ),
        Kept::default(),
        Limits::default(),
        interrupt,
    )
    .await;
    assert_eq!(ended.text, "true false", "{}", ended.text);
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn a_script_that_waits_for_nothing_ends_at_once() {
    let started = Instant::now();
    let ended = js("text('a'); await new Promise(() => {}); return 'never'").await;
    assert_eq!(ended.ending, Ending::Stuck, "{}", ended.text);
    assert!(
        ended
            .text
            .starts_with("a\nScript ended: it waits for something"),
        "{}",
        ended.text
    );
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn wait_pauses_within_its_limit_and_is_no_stuck_script() {
    let limits = Limits {
        max_wait: Duration::from_secs(1),
        ..Limits::default()
    };
    let started = Instant::now();
    let ended = with(
        Script::javascript("await wait(0.3); text('after'); await wait(0); return 'done'"),
        Kept::default(),
        limits,
        soon(),
    )
    .await;
    assert!(ended.ok(), "{}", ended.text);
    assert_eq!(ended.text, "after\ndone");
    assert!(started.elapsed() >= Duration::from_millis(300));
    let refused = with(
        Script::javascript("try { await wait(5) } catch (e) { return e.message }"),
        Kept::default(),
        limits,
        soon(),
    )
    .await;
    assert_eq!(refused.text, "wait at most 1 seconds at a time");
    assert_eq!(
        js("try { await wait('x') } catch (e) { return e.message }")
            .await
            .text,
        "wait needs a number of seconds"
    );
}

#[tokio::test]
async fn calls_past_the_limit_are_refused_and_the_script_goes_on() {
    let limits = Limits {
        max_calls: 2,
        ..Limits::default()
    };
    let ended = with(
        Script::javascript(
            "const r = await Promise.allSettled([1, 2, 3].map(n => tools.echo({text: String(n)})));\n\
             return r.map(x => x.status === 'fulfilled' ? x.value : x.reason.message).join('|')",
        ),
        Kept::default(),
        limits,
        soon(),
    )
    .await;
    assert!(ended.ok(), "{}", ended.text);
    assert_eq!(
        ended.text,
        "echo:1|echo:2|too many tool calls: at most 2 per script"
    );
    assert_eq!(ended.calls, 2);
}

#[tokio::test]
async fn typescript_runs_without_its_types_and_broken_typescript_says_why() {
    let ended = with(
        Script::typescript(
            "interface Hit { text: string }\n\
             const said: string = await tools.echo({ text: 'ts' });\n\
             const hits: Hit[] = [{ text: said }];\n\
             return hits.map((h: Hit): string => h.text).join();",
        ),
        Kept::default(),
        Limits::default(),
        soon(),
    )
    .await;
    assert!(ended.ok(), "{}", ended.text);
    assert_eq!(ended.text, "echo:ts");
    let broken = with(
        Script::typescript("const x: = 1;"),
        Kept::default(),
        Limits::default(),
        soon(),
    )
    .await;
    assert_eq!(broken.ending, Ending::Failed);
    assert!(
        broken
            .text
            .starts_with("error: the TypeScript could not be read: "),
        "{}",
        broken.text
    );
}

#[tokio::test]
async fn long_output_keeps_head_and_tail_and_says_it_was_cut() {
    let limits = Limits {
        max_output_chars: 30,
        ..Limits::default()
    };
    let ended = with(
        Script::javascript("return 'h'.repeat(50) + 't'.repeat(50)"),
        Kept::default(),
        limits,
        soon(),
    )
    .await;
    assert!(ended.cut);
    assert_eq!(
        ended.text,
        format!(
            "{}\n[… 70 characters left out …]\n{}",
            "h".repeat(20),
            "t".repeat(10)
        )
    );
}

#[tokio::test]
async fn memory_past_the_limit_fails_the_script_not_the_host() {
    let limits = Limits {
        memory_bytes: 8 * 1024 * 1024,
        ..Limits::default()
    };
    let ended = with(
        Script::javascript("const a = []; while (true) a.push('x'.repeat(1024 * 1024));"),
        Kept::default(),
        limits,
        soon(),
    )
    .await;
    assert_eq!(ended.ending, Ending::Failed, "{}", ended.text);
}

#[test]
fn the_arguments_name_the_code_and_the_language() {
    assert_eq!(
        Script::from_arguments(&json!({"code": "```js\nreturn 1\n```"})),
        Ok(Script::javascript("return 1"))
    );
    assert_eq!(
        Script::from_arguments(&json!({"code": "return 1", "language": "TS"})),
        Ok(Script::typescript("return 1"))
    );
    assert_eq!(
        Script::from_arguments(&json!({"code": "  "})),
        Err(ArgumentsError::NoCode)
    );
    assert_eq!(
        Script::from_arguments(&json!([1])),
        Err(ArgumentsError::NotAnObject)
    );
    assert_eq!(
        Script::from_arguments(&json!({"code": "x", "language": "python"})),
        Err(ArgumentsError::Language("python".into()))
    );
}

#[test]
fn the_guide_names_the_limits() {
    let guide = guide(&Limits::default());
    assert!(
        guide.contains("At most 30 tool calls") && guide.contains("at most 30 s at a time"),
        "{guide}"
    );
}

#[tokio::test]
async fn a_huge_wait_is_refused_not_a_panic() {
    let ended = js("try { await wait(1e30) } catch (e) { return e.message }").await;
    assert_eq!(ended.text, "wait at most 30 seconds at a time");
}

#[tokio::test]
async fn two_scripts_at_once_keep_both_their_values() {
    let kept = Kept::default();
    let first = with(
        Script::javascript("store('a', 1); await wait(0.2); return 'a'"),
        Arc::clone(&kept),
        Limits::default(),
        soon(),
    );
    let second = with(
        Script::javascript("store('b', 2); return 'b'"),
        Arc::clone(&kept),
        Limits::default(),
        soon(),
    );
    let (a, b) = tokio::join!(first, second);
    assert!(a.ok() && b.ok());
    let both = js_with_kept("return [load('a'), load('b')].join(',')", &kept).await;
    assert_eq!(both.text, "1,2");
}

async fn js_with_kept(code: &str, kept: &Kept) -> Ended {
    with(
        Script::javascript(code),
        Arc::clone(kept),
        Limits::default(),
        soon(),
    )
    .await
}

#[tokio::test]
async fn deep_recursion_is_an_error_in_the_script() {
    let ended =
        js("function f() { return f() + 1 }; try { f() } catch (e) { return e.name }").await;
    assert_eq!(ended.text, "RangeError");
}

#[tokio::test]
async fn many_empty_lines_are_bounded_and_quick() {
    let started = Instant::now();
    let ended = js("for (let i = 0; i < 200000; i++) console.log(''); return 'end'").await;
    assert!(ended.ok(), "{}", ended.text);
    assert!(
        ended.text.contains("[… more output dropped"),
        "{}",
        ended.text
    );
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn errors_maps_sets_and_odd_values_print_readably() {
    assert_eq!(
        js("try { throw new TypeError('bad') } catch (e) { console.log(e) }")
            .await
            .text,
        "TypeError: bad"
    );
    assert_eq!(
        js("return [new Map([['a', 1]]), new Set([2])]").await.text,
        "[\n  {\n    \"a\": 1\n  },\n  [\n    2\n  ]\n]"
    );
    let big = js("store('k', 1); return 1n").await;
    assert!(big.ok(), "{}", big.text);
    assert_eq!(big.text, "1");
    let circular = js("const o = {}; o.o = o; return o").await;
    assert!(
        circular.ok() && circular.text == "[object Object]",
        "{}",
        circular.text
    );
}

#[tokio::test]
async fn whatever_is_thrown_reads_as_an_error_with_the_scripts_own_line() {
    let plain = js("throw 'plain'").await;
    assert!(
        plain.text.starts_with("Script error: Error: plain"),
        "{}",
        plain.text
    );
    let object = js("throw {a: 1}").await;
    assert!(
        object.text.contains("\"a\": 1") && !object.text.contains("0x"),
        "{}",
        object.text
    );
    let line = js("const a = 1;\nnull.x;").await;
    assert!(line.text.contains(":2"), "{}", line.text);
}

#[tokio::test]
async fn store_says_plainly_why_it_refused() {
    let ended = js(&format!(
        "try {{ store('k', 'x'.repeat({})) }} catch (e) {{ return e.message }}",
        store::MAX_VALUE_CHARS + 1
    ))
    .await;
    assert_eq!(ended.text, "store: the value is too large");
}

#[tokio::test]
async fn too_long_a_script_is_refused_before_it_runs() {
    let limits = Limits {
        max_source_chars: 10,
        ..Limits::default()
    };
    let ended = with(
        Script::javascript("return 'far too long'"),
        Kept::default(),
        limits,
        soon(),
    )
    .await;
    assert_eq!(ended.text, "error: the script is longer than 10 characters");
}

#[test]
fn an_empty_fence_is_no_code_and_the_language_keeps_its_spelling() {
    assert_eq!(
        Script::from_arguments(&json!({"code": "``` ```"})),
        Err(ArgumentsError::NoCode)
    );
    assert_eq!(
        Script::from_arguments(&json!({"code": "x", "language": "Python"})),
        Err(ArgumentsError::Language("Python".into()))
    );
}

#[tokio::test]
async fn the_hosts_helpers_are_out_of_reach_and_calls_are_checked() {
    assert_eq!(
        js("return [typeof __call, typeof __emit, typeof __store, typeof __max_calls].join(',')")
            .await
            .text,
        "undefined,undefined,undefined,undefined"
    );
    assert_eq!(
        js("try { await tools.echo([1, 2]) } catch (e) { return e.message }")
            .await
            .text,
        "the arguments must be an object"
    );
    assert_eq!(
        js("try { await tools['a\\nb'] ({}) } catch (e) { return e.message }")
            .await
            .text,
        "there is no tool ab for scripts"
    );
}

#[tokio::test]
async fn a_request_knows_when_its_script_was_stopped() {
    let (tx, mut rx) = mpsc::channel::<Request>(8);
    let interrupt = soon();
    let stop = interrupt.stopper();
    let running = tokio::spawn(run(
        Script::javascript("await tools.echo({text: 'x'})"),
        echo_catalog(),
        Kept::default(),
        Limits::default(),
        interrupt,
        tx,
    ));
    let request = rx.recv().await.unwrap();
    assert!(!request.is_cancelled());
    stop.store(true, Ordering::SeqCst);
    assert!(request.is_cancelled());
    assert_eq!(running.await.unwrap().ending, Ending::Interrupted);
}
