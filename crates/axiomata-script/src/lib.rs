//! Scripts for the Axiomata apps: a model writes a short JavaScript or TypeScript that calls the host's tools as
//! functions, and only what the script prints or returns comes back — a large result is filtered inside the script
//! instead of riding along in every later step. Started as Glut's code mode (`../Axiomata-Glut`, `codemode.rs`, after
//! Pi's); planned in `docs/plans/plugins.md` and Lirvel's `companion.md` §8x.
//!
//! * **A process of its own**: the host starts its own program again for every script ([`serve_child`]), which lets go
//!   of all it was started with, locks itself in — no file, no network, no other program — and only then reads the
//!   script. When the script is stopped or its time is up the host ends that process, whatever the script does; a crash
//!   of the engine ends the script and nothing else. Where the process cannot be locked in, no script runs
//!   ([`available`]).
//! * **`QuickJS` through `rquickjs`**: the script is the body of an async function, so `await` and `return` work at the
//!   top. TypeScript loses its types first (oxc). No Node, no `fetch`, no `require`, no file system, no timers but
//!   `wait(seconds)` ([`Limits::max_wait`]), which the host may cut short ([`Nudge`]) — the only way out is
//!   `tools.<name>(args)`.
//! * **The host answers every call** ([`Request`]): this crate calls no tool of its own. Whatever guards a host has —
//!   its switches, its gate, asking its owner — a call from a script passes them as a direct call would. What comes
//!   from the script's process is checked here, in the host, as if the script had written it itself.
//! * **No regular expressions**: neither `RegExp` nor regex literals; scripts use the string methods. Compiling one
//!   could write past its buffer after an out-of-memory (GHSA-rxpx-wj25-jhqq, 2026-07; the bundled engine has the fix).
//! * **Ending** ([`Ending`]): a script ends when it returns or throws, when the host stops it or its deadline passes,
//!   or when it waits for nothing — a promise no call and no wait will ever settle.
//!
//! **An app calls [`serve_child`] first thing in `main`**, before a window, a log or a thread: without it [`run`] runs
//! nothing. A test program has no `main` of its own; [`serve_child_in_tests`] is for that.
//!
//! [`run`] needs a tokio runtime with its timer. The host answers its [`Request`]s off the task that runs it (another
//! task or thread): a tool that blocks it would hold up the deadline and the stop. How many scripts run at once is the
//! host's to decide: each is a process with up to [`Limits::memory_bytes`] for its JavaScript.
//!
//! TypeScript is parsed as a module and then run inside a function: `namespace` is not supported.

mod catalog;
mod child;
mod engine;
mod host;
mod store;
mod typescript;
mod wire;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::{Notify, oneshot};

pub use catalog::{Catalog, ToolSpec, declarations};
pub use host::{Unavailable, available, run, serve_child};

/// The line that stands for output dropped once the buffer is full.
const DROPPED: &str = "[… more output dropped: the script printed too much]";
/// The longest tool name a call may carry.
const MAX_NAME_CHARS: usize = 64;
/// How many waits a script may have running at once.
const MAX_WAITS: usize = 16;

/// The language a script is written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Language {
    /// JavaScript as `QuickJS` runs it.
    #[default]
    JavaScript,
    /// TypeScript: its types are removed before it runs; nothing else changes.
    TypeScript,
}

/// A script to run: its source and its language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    /// The body of an async function: `await` and `return` work at the top.
    pub code: String,
    /// What `code` is written in.
    pub language: Language,
}

/// Why a tool call's arguments hold no script.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ArgumentsError {
    /// The arguments are no JSON object.
    #[error("the arguments must be a JSON object")]
    NotAnObject,
    /// `code` is missing or empty.
    #[error("`code` (the script to run) is required")]
    NoCode,
    /// `language` names neither JavaScript nor TypeScript.
    #[error("`language` must be \"javascript\" or \"typescript\", not {0:?}")]
    Language(String),
}

impl Script {
    /// A JavaScript script.
    #[must_use]
    pub fn javascript(code: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            language: Language::JavaScript,
        }
    }

    /// A TypeScript script.
    #[must_use]
    pub fn typescript(code: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            language: Language::TypeScript,
        }
    }

    /// The script in a tool call's arguments, `{"code": "...", "language": "typescript"}` (`language` may be left
    /// out, or be `javascript`/`js`/`typescript`/`ts`). A markdown fence around the code is forgiven.
    ///
    /// # Errors
    ///
    /// [`ArgumentsError`] when the arguments are no object, hold no code or name another language.
    pub fn from_arguments(arguments: &Value) -> Result<Self, ArgumentsError> {
        let Value::Object(fields) = arguments else {
            return Err(ArgumentsError::NotAnObject);
        };
        let code = fields
            .get("code")
            .and_then(Value::as_str)
            .filter(|code| !code.trim().is_empty());
        let Some(code) = code else {
            return Err(ArgumentsError::NoCode);
        };
        let named = fields.get("language").and_then(Value::as_str);
        let language = match named.map(str::to_lowercase).as_deref() {
            None | Some("javascript" | "js") => Language::JavaScript,
            Some("typescript" | "ts") => Language::TypeScript,
            Some(_) => {
                return Err(ArgumentsError::Language(
                    named.unwrap_or_default().to_owned(),
                ));
            }
        };
        let code = strip_fence(code);
        if code.trim().is_empty() {
            return Err(ArgumentsError::NoCode);
        }
        Ok(Self {
            code: code.to_owned(),
            language,
        })
    }
}

/// A model that wraps the code in a markdown fence anyway is forgiven.
fn strip_fence(code: &str) -> &str {
    let trimmed = code.trim();
    let Some(rest) = trimmed.strip_prefix("```") else {
        return code;
    };
    let body = rest.split_once('\n').map_or("", |(_, body)| body);
    body.trim_end()
        .strip_suffix("```")
        .unwrap_or(body)
        .trim_end()
}

/// How far one script may go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The memory its JavaScript runtime may take, in bytes.
    pub memory_bytes: usize,
    /// Tool calls it may make; past them a call is refused, the script goes on.
    pub max_calls: usize,
    /// Characters of its output the host gets; beyond them head and tail stay, with one line between that says how
    /// much was left out, and [`Ended::cut`] says so.
    pub max_output_chars: usize,
    /// The longest script, in characters.
    pub max_source_chars: usize,
    /// The longest one `wait(seconds)` may ask for; a longer one is refused.
    pub max_wait: Duration,
    /// The largest arguments of one tool call, in bytes: text the host holds while it works.
    pub max_argument_bytes: usize,
}

impl Default for Limits {
    /// Lirvel's limits for a script in a conversation (`companion.md` §8x Q7, Q16).
    fn default() -> Self {
        Self {
            memory_bytes: 64 * 1024 * 1024,
            max_calls: 30,
            max_output_chars: 8_000,
            max_source_chars: 100_000,
            max_wait: Duration::from_secs(30),
            max_argument_bytes: 1024 * 1024,
        }
    }
}

/// What a script tells a model about itself — the host puts it into its tool's description, with its own rules and
/// [`declarations`] of its tools.
#[must_use]
pub fn guide(limits: &Limits) -> String {
    format!(
        "Run JavaScript or TypeScript — the body of an async function: use `await` and `return` — in a sandbox \
         without file system, network or timers. Call tools as `await tools.<name>({{...args}})`: each resolves to \
         the tool's text output — JSON.parse it when it is JSON — and rejects with an Error when the call fails or is \
         refused. Only what you print (`text(...)`, `console.log(...)`) and `return` comes back to you — filter and \
         sum up large results inside the script, and run independent calls together with `Promise.all`. At most {} \
         tool calls per script. `await wait(seconds)` pauses, at most {} s at a time; it resolves to `true` when the \
         host cut it short (go on at once), else `false`. `store(key, value)` / `load(key)` keep small JSON values \
         for later scripts. `searchTools(query)` → [{{name, description}}], \
         `describeTool(name)` → its argument schema, `ALL_TOOLS` → every name. Regular expressions are not available, \
         and with them neither `match`, `matchAll` nor `search` — use `includes`, `indexOf`, `split` and \
         `replaceAll`. Error lines count from your first line (in TypeScript only roughly).",
        limits.max_calls,
        limits.max_wait.as_secs()
    )
}

/// One tool call a script makes: the tool, its arguments as JSON text, and where the host sends its answer.
///
/// A call the script never awaits may never be sent; one sent just before the script was stopped or ended arrives
/// with nobody left to hear it — a host asks [`Request::is_cancelled`] right before a tool that changes anything.
#[derive(Debug)]
pub struct Request {
    /// The tool's name: one of the [`Catalog`]'s, checked before it is sent.
    pub name: String,
    /// Its arguments: a JSON object, parsed and written anew before it is sent — never text a host's parsers could
    /// read two ways.
    pub arguments: String,
    /// Where the answer goes; dropping it fails the call with "the host ended".
    pub reply: oneshot::Sender<Reply>,
    interrupt: Interrupt,
}

impl Request {
    /// Whether nobody waits for this call any more: the script was stopped, ran out of time or ended.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.reply.is_closed() || self.interrupt.over()
    }
}

/// The host's answer to a [`Request`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// The tool's text output: the call resolves to it.
    Done(String),
    /// Why it failed or was refused: the call rejects with it.
    Failed(String),
}

/// What stops a script from outside: the host's stop flag and the deadline — and what cuts its waits short.
#[derive(Debug, Clone)]
pub struct Interrupt {
    stop: Arc<AtomicBool>,
    deadline: Instant,
    wake: Arc<Notify>,
}

/// Ends the `wait` a script is in at once, or its next one should it be in none — a host's "go on" (a speaker's
/// "weiter" during a slideshow). The `wait` then resolves to `true`. Nudges given while no wait runs count once.
#[derive(Debug, Clone)]
pub struct Nudge(Arc<Notify>);

impl Nudge {
    /// Cuts the script's current or next wait short.
    pub fn nudge(&self) {
        self.0.notify_one();
    }
}

impl Interrupt {
    /// A script that may run until `deadline`.
    #[must_use]
    pub fn until(deadline: Instant) -> Self {
        Self {
            stop: Arc::default(),
            deadline,
            wake: Arc::default(),
        }
    }

    /// A script that may run until `deadline` or until `stop` is set — the host's own flag, set from anywhere.
    #[must_use]
    pub fn with_stop(stop: Arc<AtomicBool>, deadline: Instant) -> Self {
        Self {
            stop,
            deadline,
            wake: Arc::default(),
        }
    }

    /// The flag that stops the script when set.
    #[must_use]
    pub fn stopper(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stop)
    }

    /// What cuts the script's waits short.
    #[must_use]
    pub fn nudge(&self) -> Nudge {
        Nudge(Arc::clone(&self.wake))
    }

    /// The same with a deadline `by` later.
    fn moved_on(mut self, by: Duration) -> Self {
        self.deadline += by;
        self
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn over(&self) -> bool {
        self.stopped() || Instant::now() >= self.deadline
    }
}

/// The values scripts keep with `store()`, shared between the scripts a host runs; a script's writes count only
/// when it ends well.
pub type Kept = Arc<Mutex<HashMap<String, String>>>;

/// How a script ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// It returned (or ran to its end).
    Returned,
    /// It threw, or could not start — the text says why.
    Failed,
    /// The host stopped it, or its deadline passed.
    Interrupted,
    /// It waited for something no call and no wait would ever bring.
    Stuck,
}

/// A script's end: how, its output for the model, whether that was cut, and how many tool calls it made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    /// How it ended.
    pub ending: Ending,
    /// What it printed and returned, or why it failed — never empty.
    pub text: String,
    /// Whether `text` was cut to [`Limits::max_output_chars`].
    pub cut: bool,
    /// The tool calls it made (refused ones past the limit not counted).
    pub calls: usize,
}

impl Ended {
    /// Whether it returned.
    #[must_use]
    pub fn ok(&self) -> bool {
        self.ending == Ending::Returned
    }
}

/// How much of a script's output is kept until it ends, in characters: the host gets less anyway, and a loop printing
/// for ever must not fill the memory.
fn buffered(max_output_chars: usize) -> usize {
    max_output_chars.saturating_mul(10)
}

/// Why a call with too large arguments is refused.
fn too_large(max_argument_bytes: usize) -> String {
    format!("the arguments are larger than {max_argument_bytes} bytes")
}

/// What a script printed so far, in characters, a newline for each line. Both sides count: the script's process so as
/// not to send what is dropped anyway, the host because it trusts no process.
#[derive(Default)]
struct Printed {
    chars: usize,
    dropped: bool,
}

impl Printed {
    /// `line` while all stay within `max` characters, then once [`DROPPED`] for the rest until a line fits again.
    fn keep(&mut self, line: String, max: usize) -> Option<String> {
        let size = line.chars().count() + 1;
        if self.chars + size <= max {
            self.chars += size;
            self.dropped = false;
            Some(line)
        } else if self.dropped {
            None
        } else {
            self.dropped = true;
            Some(DROPPED.to_owned())
        }
    }
}

/// The output within `max` characters: whole when it fits; else two thirds head, one third tail and a line between
/// that says how much was left out.
fn bounded(text: String, max: usize) -> (String, bool) {
    let length = text.chars().count();
    if length <= max {
        return (text, false);
    }
    let head = max * 2 / 3;
    let tail = max - head;
    let left_out = length - head - tail;
    let first: String = text.chars().take(head).collect();
    let last: String = text.chars().skip(length - tail).collect();
    (
        format!("{first}\n[… {left_out} characters left out …]\n{last}"),
        true,
    )
}

/// Lets a test program run scripts: once per crate whose tests do, in a `#[cfg(test)]` module.
///
/// A test program is started again for each script as an app is, but its `main` belongs to the test harness. This puts
/// [`serve_child`] before that `main`.
#[macro_export]
macro_rules! serve_child_in_tests {
    () => {
        const _: () = {
            extern "C" fn serve() {
                $crate::serve_child();
            }
            // SAFETY: a list of functions without arguments the loader calls before `main`, on every system a script
            // runs on.
            #[used]
            #[cfg_attr(
                target_vendor = "apple",
                unsafe(link_section = "__DATA,__mod_init_func")
            )]
            #[cfg_attr(target_os = "linux", unsafe(link_section = ".init_array"))]
            static SERVE: extern "C" fn() = serve;
        };
    };
}

#[cfg(test)]
mod process_tests;
#[cfg(test)]
mod tests;
