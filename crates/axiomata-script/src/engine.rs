//! A script run in `QuickJS`, inside the script's process ([`crate::child`]): its globals, its errors, its end. Nothing
//! here ends a script that goes on for ever; that is the host's, which ends the process.

use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rquickjs::context::intrinsic;
use rquickjs::prelude::Async;
use rquickjs::{
    AsyncContext, AsyncRuntime, CatchResultExt, CaughtError, Ctx, Function, JobError, Promise,
    Value as JsValue,
};
use serde_json::json;

use crate::catalog::{Catalog, ToolSpec};
use crate::link::Link;
use crate::memory::Bounded;
use crate::output::{Printed, bounded, buffered, too_large};
use crate::store::Store;
use crate::typescript;
use crate::wire::{End, FromScript, MAX_NAME_CHARS, MAX_WAITS, Start};

/// How often the watch looks whether a script waits for nothing.
const TICK: Duration = Duration::from_millis(50);
/// Ticks in a row with no call open, no wait running and nothing happening before a script counts as waiting for
/// nothing: a script that can go on is polled at once when its call returns, so two quiet ticks are no slow script.
const QUIET_TICKS: u32 = 2;
/// The stack `QuickJS` may use, well within the main thread's.
const JS_STACK_BYTES: usize = 256 * 1024;

/// The JavaScript a script gets, named one by one: what a new engine adds comes in only when it is wanted.
type Intrinsics = (
    intrinsic::Date,
    intrinsic::Eval,
    intrinsic::RegExp,
    intrinsic::Json,
    intrinsic::Proxy,
    intrinsic::MapSet,
    intrinsic::TypedArrays,
    intrinsic::Promise,
    intrinsic::WeakRef,
    intrinsic::DOMException,
);

/// What the watch sees of a running script.
#[derive(Default)]
struct Activity {
    /// Calls and waits not yet settled.
    open: AtomicUsize,
    /// Rises with everything a script does through the host: a call, an answer, a wait, a line.
    steps: AtomicU64,
}

impl Activity {
    fn step(&self) {
        self.steps.fetch_add(1, Ordering::SeqCst);
    }
}

/// While a call or a wait is open: closes it however its future ends, dropped included.
struct Open<'a>(&'a Activity);

impl<'a> Open<'a> {
    fn new(activity: &'a Activity) -> Self {
        activity.open.fetch_add(1, Ordering::SeqCst);
        activity.step();
        Self(activity)
    }
}

impl Drop for Open<'_> {
    fn drop(&mut self) {
        self.0.open.fetch_sub(1, Ordering::SeqCst);
        self.0.step();
    }
}

/// The JavaScript every script runs behind: the globals, built on the few Rust functions below.
const PRELUDE: &str = r#"
(() => {
  // The Rust helpers, held here and taken off the globals: a script reaches the host only through what follows.
  const emit = __emit, call = __call, pause = __wait, find = __search, describe = __describe, names = __names,
        keep = __store, fetch = __load, MAX_CALLS = __max_calls, MAX_WAITS = __max_waits;
  for (const k of [
    "__emit", "__call", "__wait", "__search", "__describe", "__names", "__store", "__load",
    "__max_calls", "__max_waits",
  ])
    delete globalThis[k];
  // Out of date, and the only way to change an expression while it is matched: errors of the engine's began there.
  delete RegExp.prototype.compile;
  const str = (v) => {
    if (typeof v === "string") return v;
    if (v === undefined) return "undefined";
    try {
      if (v instanceof Error) return String(v);
      const plain = (_, x) => x instanceof Map ? Object.fromEntries(x) : (x instanceof Set ? [...x] : x);
      return JSON.stringify(v, plain, 2) ?? String(v);
    } catch (_) {
      try { return String(v); } catch (_) { return "[a value that cannot be printed]"; }
    }
  };
  globalThis.__str = str;
  const say = (...a) => emit(a.map(str).join(" "));
  globalThis.text = say;
  globalThis.console = Object.freeze({
    log: say,
    info: say,
    warn: (...a) => emit("warn: " + a.map(str).join(" ")),
    error: (...a) => emit("error: " + a.map(str).join(" ")),
  });
  let calls = 0;
  globalThis.tools = new Proxy({}, {
    get(_, name) {
      if (typeof name !== "string") return undefined;
      return async (args) => {
        // Refused here, before any work on the host's side.
        if (calls >= MAX_CALLS) throw new Error("too many tool calls: at most " + MAX_CALLS + " per script");
        calls++;
        const [ok, out] = JSON.parse(await call(name, JSON.stringify(args ?? {}) ?? "{}"));
        if (!ok) throw new Error(out);
        return out;
      };
    },
  });
  let waiting = 0;
  globalThis.wait = async (seconds) => {
    if (waiting >= MAX_WAITS) throw new Error("too many waits at once");
    waiting++;
    try {
      const [ok, out] = JSON.parse(await pause(Number(seconds)));
      if (!ok) throw new Error(out);
      return out;
    } finally {
      waiting--;
    }
  };
  globalThis.searchTools = (q) => JSON.parse(find(String(q ?? "")));
  globalThis.describeTool = (n) => JSON.parse(describe(String(n)));
  globalThis.ALL_TOOLS = Object.freeze(JSON.parse(names()));
  globalThis.store = (k, v) => {
    const refused = keep(String(k), JSON.stringify(v ?? null) ?? "null");
    if (refused) throw new Error(refused);
  };
  globalThis.load = (k) => { const s = fetch(String(k)); return s == null ? undefined : JSON.parse(s); };
})();
"#;

/// The script of `start` as the source the engine runs, or the script's end if it is none. Removing the types of
/// TypeScript takes a thread of its own; nothing after this does.
pub(crate) async fn source(start: &Start) -> Result<String, End> {
    // Wrapped before TypeScript is stripped: a `return` at the top is no valid program on its own. The script's
    // first line stays line 1, so an error's line is the model's; whatever it throws reaches the host as an Error.
    let source = format!(
        "(async () => {{{}\n}})().catch((e) => {{ throw e instanceof Error ? e : new Error(__str(e)); }})",
        start.code
    );
    if !start.typescript {
        return Ok(source);
    }
    typescript::strip(source).await.map_err(|why| {
        let why = format!("error: the TypeScript could not be read: {why}");
        End::Failed(bounded(why, buffered(start.max_output_chars)).0)
    })
}

/// Runs `source`, the script of `start`; what it prints and asks for goes to `host`.
pub(crate) async fn run(source: String, start: Start, host: Arc<Link>) -> End {
    let activity = Arc::new(Activity::default());
    let most = buffered(start.max_output_chars);
    tokio::select! {
        // Biased: a script that can finish finishes before the watch looks again.
        biased;
        end = finish(source, start, host, Arc::clone(&activity)) => match end {
            Ok((text, stored)) => End::Returned {
                text: text.map(|text| bounded(text, most).0),
                stored,
            },
            Err(why) => End::Failed(bounded(why, most).0),
        },
        () = watch(&activity) => End::Stuck,
    }
}

/// What a script that finished returned, and what it stored.
type Finished = (Option<String>, HashMap<String, String>);

/// Runs the script to its end, or says why it could not: with the line the model reads.
async fn finish(
    source: String,
    start: Start,
    host: Arc<Link>,
    activity: Arc<Activity>,
) -> Result<Finished, String> {
    let could_not =
        |err: rquickjs::Error| format!("error: the script runtime could not start: {err}");
    // Neither is ever taken apart: the process ends anyway, and the engine would crash it over whatever it leaked,
    // before the host heard how the script ended.
    let memory = Bounded::new(Arc::clone(&host), start.memory_bytes);
    let runtime = ManuallyDrop::new(AsyncRuntime::new_with_alloc(memory).map_err(could_not)?);
    // A deep recursion ends as a RangeError inside the script, never as a crash.
    runtime.set_max_stack_size(JS_STACK_BYTES).await;
    let context = AsyncContext::custom::<Intrinsics>(&runtime)
        .await
        .map(ManuallyDrop::new)
        .map_err(could_not)?;
    let store = Arc::new(Mutex::new(Store::new(start.kept)));
    let globals = Globals {
        catalog: Catalog::new(start.tools.into_iter().map(ToolSpec::from).collect()),
        store: Arc::clone(&store),
        host,
        activity,
        max_calls: start.max_calls,
        max_buffered: buffered(start.max_output_chars),
        max_argument_bytes: start.max_argument_bytes,
        max_wait_secs: start.max_wait_secs,
    };
    let evaluated = context
        .async_with(async move |ctx| evaluate(ctx, source, globals).await)
        .await;
    let result = match evaluated {
        Ok(result) => result,
        Err(job) => Err(reason(&context, &job).await),
    };
    let returned = result.map_err(|why| format!("Script error: {why}"))?;
    let written = std::mem::replace(
        &mut *store.lock().unwrap_or_else(|p| p.into_inner()),
        Store::new(HashMap::new()),
    )
    .into_written();
    Ok((returned, written))
}

/// Settles once the script waits with nothing open and nothing happening.
async fn watch(activity: &Activity) {
    let mut seen = activity.steps.load(Ordering::SeqCst);
    let mut quiet = 0;
    loop {
        tokio::time::sleep(TICK).await;
        let steps = activity.steps.load(Ordering::SeqCst);
        if activity.open.load(Ordering::SeqCst) == 0 && steps == seen {
            quiet += 1;
            if quiet >= QUIET_TICKS {
                return;
            }
        } else {
            quiet = 0;
        }
        seen = steps;
    }
}

/// What a failed job threw. After its first `await` a script runs in jobs, and what it throws there rejects its promise
/// like anywhere; a job fails only by what nobody could catch: in a callback of `queueMicrotask` or of a
/// `FinalizationRegistry`. It ends the script, which did not return: what it stored is dropped.
async fn reason(context: &AsyncContext, job: &JobError) -> String {
    context
        .with(|ctx| match job.into_value(&ctx) {
            Ok(thrown) => said(CaughtError::from_error(&ctx, ctx.throw(thrown))),
            Err(_) => job.to_string(),
        })
        .await
}

/// An error as the model reads it. A thrown value that is no `Error` is named only if it is a string: `rquickjs` would
/// print its address in memory.
fn said(error: CaughtError<'_>) -> String {
    match error {
        CaughtError::Value(value) => value
            .as_string()
            .and_then(|text| text.to_string_lossy().ok())
            .unwrap_or_else(|| "it threw a value that is no Error".into()),
        error => error.to_string(),
    }
}

/// What the script's globals reach on the Rust side.
struct Globals {
    catalog: Catalog,
    store: Arc<Mutex<Store>>,
    host: Arc<Link>,
    activity: Arc<Activity>,
    max_calls: usize,
    max_buffered: usize,
    max_argument_bytes: usize,
    max_wait_secs: f64,
}

/// The script, run: `Ok(Some(text))` for a returned value, `Ok(None)` for none, `Err` with the error's message.
async fn evaluate<'js>(
    ctx: Ctx<'js>,
    source: String,
    globals: Globals,
) -> Result<Option<String>, String> {
    install(&ctx, globals).map_err(|err| format!("the script runtime could not start: {err}"))?;
    let promise: Promise = ctx.eval(source).catch(&ctx).map_err(said)?;
    let value: JsValue = promise.into_future().await.catch(&ctx).map_err(said)?;
    if value.is_undefined() {
        return Ok(None);
    }
    let shown: Function = ctx.globals().get("__str").map_err(|err| err.to_string())?;
    let text: String = shown.call((value,)).catch(&ctx).map_err(said)?;
    Ok(Some(text))
}

/// The Rust side of the globals, then the prelude that takes it off them.
fn install(ctx: &Ctx<'_>, reached: Globals) -> rquickjs::Result<()> {
    let globals = ctx.globals();
    globals.set("__max_calls", reached.max_calls)?;
    globals.set("__max_waits", MAX_WAITS)?;
    install_output(ctx, &reached)?;
    install_call(ctx, &reached)?;
    install_wait(ctx, &reached)?;
    install_catalog(ctx, reached.catalog)?;
    install_store(ctx, reached.store)?;
    ctx.eval::<(), _>(PRELUDE)
}

/// What the script prints.
fn install_output<'js>(ctx: &Ctx<'js>, reached: &Globals) -> rquickjs::Result<()> {
    let globals = ctx.globals();
    let max_buffered = reached.max_buffered;
    let printing = Arc::clone(&reached.activity);
    let printer = Arc::clone(&reached.host);
    let printed = Mutex::new(Printed::default());
    globals.set(
        "__emit",
        Function::new(ctx.clone(), move |line: String| {
            printing.step();
            let kept = printed
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .keep(line, max_buffered);
            if let Some(line) = kept {
                printer.tell(&FromScript::Line(line));
            }
        })?,
    )
}

/// Its calls of the host's tools.
fn install_call<'js>(ctx: &Ctx<'js>, reached: &Globals) -> rquickjs::Result<()> {
    let globals = ctx.globals();
    let max_argument_bytes = reached.max_argument_bytes;
    let calling = Arc::clone(&reached.activity);
    let caller = Arc::clone(&reached.host);
    globals.set(
        "__call",
        Function::new(
            ctx.clone(),
            // `[true, text]` or `[false, why]`.
            Async(move |name: String, arguments: String| {
                let activity = Arc::clone(&calling);
                let host = Arc::clone(&caller);
                async move {
                    // The host checks it again; here only what would be too much to send.
                    let answer = if arguments.len() > max_argument_bytes {
                        Err(too_large(max_argument_bytes))
                    } else {
                        let _open = Open::new(&activity);
                        let name = name.chars().take(MAX_NAME_CHARS + 1).collect();
                        host.call(name, arguments).await
                    };
                    let (ok, text) = match answer {
                        Ok(text) => (true, text),
                        Err(why) => (false, why),
                    };
                    Ok::<String, rquickjs::Error>(json!([ok, text]).to_string())
                }
            }),
        )?,
    )
}

/// Its waits.
fn install_wait<'js>(ctx: &Ctx<'js>, reached: &Globals) -> rquickjs::Result<()> {
    let globals = ctx.globals();
    let max_wait_secs = reached.max_wait_secs;
    let waiting = Arc::clone(&reached.activity);
    let waiter = Arc::clone(&reached.host);
    globals.set(
        "__wait",
        Function::new(
            ctx.clone(),
            // `[true, woken]` when it waited — `woken` when the host cut it short — or `[false, why]`.
            Async(move |seconds: f64| {
                let activity = Arc::clone(&waiting);
                let host = Arc::clone(&waiter);
                async move {
                    if !seconds.is_finite() || seconds < 0.0 {
                        return Ok::<String, rquickjs::Error>(
                            json!([false, "wait needs a number of seconds"]).to_string(),
                        );
                    }
                    if seconds > max_wait_secs {
                        let why =
                            format!("wait at most {} seconds at a time", max_wait_secs.trunc());
                        return Ok(json!([false, why]).to_string());
                    }
                    let _open = Open::new(&activity);
                    Ok(json!([true, host.wait(seconds).await]).to_string())
                }
            }),
        )?,
    )
}

/// What it can learn of the tools.
fn install_catalog<'js>(ctx: &Ctx<'js>, catalog: Catalog) -> rquickjs::Result<()> {
    let globals = ctx.globals();
    let catalog = Arc::new(catalog);
    let search = Arc::clone(&catalog);
    globals.set(
        "__search",
        Function::new(ctx.clone(), move |query: String| {
            search.search(&query).to_string()
        })?,
    )?;
    let describe = Arc::clone(&catalog);
    globals.set(
        "__describe",
        Function::new(ctx.clone(), move |name: String| {
            describe.describe(&name).to_string()
        })?,
    )?;
    globals.set(
        "__names",
        Function::new(ctx.clone(), move || catalog.names().to_string())?,
    )
}

/// The values it keeps.
fn install_store<'js>(ctx: &Ctx<'js>, store: Arc<Mutex<Store>>) -> rquickjs::Result<()> {
    let globals = ctx.globals();
    let writing = Arc::clone(&store);
    globals.set(
        "__store",
        Function::new(
            ctx.clone(),
            move |key: String, value: String| -> Option<String> {
                let mut store = writing.lock().unwrap_or_else(|p| p.into_inner());
                store.store(key, value).err().map(str::to_owned)
            },
        )?,
    )?;
    globals.set(
        "__load",
        Function::new(ctx.clone(), move |key: String| -> Option<String> {
            store.lock().unwrap_or_else(|p| p.into_inner()).load(&key)
        })?,
    )
}
