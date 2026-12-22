//! The host's side of a script: starts its process ([`crate::child`]), answers what it asks for and ends it. The
//! process is taken for hostile: what it sends is bounded before it is read, checked before it is used, and anything
//! it should not send ends it.

use std::ffi::OsString;
use std::future::{Future, poll_fn};
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, OnceLock};
use std::task::Poll;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

use crate::catalog::Catalog;
use crate::wire::{
    self, End, FromScript, MAX_NAME_CHARS, MAX_WAITS, PROTOCOL, Start, ToScript, Tool,
};
use crate::{
    Ended, Ending, Interrupt, Kept, Language, Limits, Printed, Reply, Request, Script, bounded,
    buffered, child, store, too_large,
};

/// How often the host looks whether a script was stopped, ran out of time or takes too much memory.
const TICK: Duration = Duration::from_millis(50);
/// How long the process may take until it is ready. Its time does not count as the script's: the first start of a
/// program after it was installed takes the system over a second, more under load.
const START: Duration = Duration::from_secs(20);
/// The memory the process may take beside its script's: the program itself, and TypeScript's removal of types.
const ROOM_BYTES: u64 = 512 * 1024 * 1024;
/// Answers to calls kept for a process that does not read them yet; no more, however many calls a host allows.
const MAX_ANSWERS: usize = 1024;
/// Messages read ahead of the host: few, as each may be large.
const READ_AHEAD: usize = 4;

/// This program, once it has called [`serve_child`]; its path is asked for then, as an update may move it later.
static PROGRAM: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Makes this program one that can run scripts: **the first thing in `main`**.
///
/// In a script's process, which is this program started again by [`run`], it does not return. In the app itself it
/// only notes that it was called, and returns at once.
pub fn serve_child() {
    let mut arguments = std::env::args_os().skip(1);
    if arguments
        .next()
        .is_some_and(|first| first == child::ARGUMENT)
    {
        let host = arguments.next().and_then(|pid| pid.to_str()?.parse().ok());
        child::serve(host);
    }
    // Absolute, as the process starts in another folder.
    PROGRAM.get_or_init(|| std::path::absolute(std::env::current_exe().ok()?).ok());
}

/// Why no script can run in this program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Unavailable {
    /// Its `main` does not call [`serve_child`]: started again, it would open as a second app.
    #[error("this program does not serve scripts")]
    NotServed,
    /// The system does not say where the program lies.
    #[error("this program's own file is not known")]
    NoProgram,
    /// It already runs in a sandbox, in which a script's process could not lock itself in.
    #[error("this program runs in a sandbox itself")]
    Sandboxed,
    /// Locking a process in is not built for this system.
    #[error("scripts cannot be locked in on this system yet")]
    System,
}

/// Whether scripts can run in this program. A host asks before it offers them to a model.
///
/// # Errors
///
/// [`Unavailable`] says why not; [`run`] then fails with the same reason.
pub fn available() -> Result<(), Unavailable> {
    program().map(|_| ())
}

fn program() -> Result<&'static PathBuf, Unavailable> {
    if !cfg!(target_os = "macos") {
        return Err(Unavailable::System);
    }
    let program = served(PROGRAM.get())?;
    if sandboxed() {
        return Err(Unavailable::Sandboxed);
    }
    Ok(program)
}

/// The program to start, from what [`serve_child`] noted, if it was called.
pub(crate) fn served(noted: Option<&Option<PathBuf>>) -> Result<&PathBuf, Unavailable> {
    noted
        .ok_or(Unavailable::NotServed)?
        .as_ref()
        .ok_or(Unavailable::NoProgram)
}

/// Whether this process runs in a sandbox: a second one is refused inside it.
#[cfg(target_os = "macos")]
fn sandboxed() -> bool {
    use std::ffi::{c_char, c_int};
    unsafe extern "C" {
        fn sandbox_check(pid: libc::pid_t, operation: *const c_char, filter: c_int, ...) -> c_int;
    }
    // SAFETY: without an operation it only answers whether the process, this one, has a sandbox.
    unsafe { sandbox_check(libc::getpid(), std::ptr::null(), 0) != 0 }
}

#[cfg(not(target_os = "macos"))]
fn sandboxed() -> bool {
    false
}

/// Runs `script` in a process of its own; every tool call goes out through `requests` and is answered by the host.
/// Returns how it ended.
///
/// The script's time starts once its process is ready: `interrupt`'s deadline moves on by what that took. A script
/// sees the `kept` values as they were when it started. Dropping the future ends the script.
pub async fn run(
    script: Script,
    catalog: Arc<Catalog>,
    kept: Kept,
    limits: Limits,
    interrupt: Interrupt,
    requests: mpsc::Sender<Request>,
) -> Ended {
    if script.code.chars().count() > limits.max_source_chars {
        return failed(
            &format!(
                "the script is longer than {} characters",
                limits.max_source_chars
            ),
            &limits,
        );
    }
    if interrupt.over() {
        return Shown::default().ended(Ending::Interrupted, Some(why_over(&interrupt)), &limits, 0);
    }
    let program = match program() {
        Ok(program) => program,
        Err(why) => return failed(&format!("scripts cannot run here: {why}"), &limits),
    };
    let (process, interrupt) = match ready(program, &limits, interrupt).await {
        Ok(ready) => ready,
        Err(NotReady::Stopped) => {
            let why = Some(STOPPED.to_owned());
            return Shown::default().ended(Ending::Interrupted, why, &limits, 0);
        }
        Err(NotReady::Failed(why)) => return failed(&why, &limits),
    };
    let start = Start {
        code: script.code,
        typescript: script.language == Language::TypeScript,
        memory_bytes: limits.memory_bytes,
        max_calls: limits.max_calls,
        max_output_chars: limits.max_output_chars,
        max_argument_bytes: limits.max_argument_bytes,
        max_wait_secs: limits.max_wait.as_secs_f64(),
        tools: catalog
            .specs
            .iter()
            .map(|spec| Tool {
                name: spec.name.clone(),
                description: spec.description.clone(),
                parameters: spec.parameters.clone(),
            })
            .collect(),
        kept: kept.lock().unwrap_or_else(|p| p.into_inner()).clone(),
    };
    let running = Running {
        process,
        catalog,
        limits,
        interrupt,
        requests,
        shown: Shown::default(),
        open: Open::default(),
        asked: 0,
        calls: 0,
    };
    running.serve(start, &kept).await
}

/// Why a script's process is not ready.
#[derive(Debug)]
pub(crate) enum NotReady {
    Stopped,
    Failed(String),
}

/// Starts `program` as a script's process and waits until it has locked itself in and speaks this program's protocol;
/// the deadline moves on by what that took.
pub(crate) async fn ready(
    program: &Path,
    limits: &Limits,
    interrupt: Interrupt,
) -> Result<(Process, Interrupt), NotReady> {
    let since = Instant::now();
    // On a thread of its own: the system may take a second over a program it has not started before. Nobody there to
    // take the process, it is dropped, and so ended.
    let (give, take) = oneshot::channel();
    let (program, limits) = (program.to_owned(), *limits);
    let starting = std::thread::Builder::new()
        .name("script-start".into())
        .spawn(move || give.send(Process::start(&program, &limits)));
    if let Err(err) = starting {
        return Err(NotReady::Failed(format!(
            "the script's process could not start: {err}"
        )));
    }
    let first = async move {
        let mut process = take
            .await
            .unwrap_or_else(|_| Err(io::ErrorKind::BrokenPipe.into()))
            .map_err(|err| format!("the script's process could not start: {err}"))?;
        let first = process.heard.recv().await;
        Ok::<_, String>((process, first))
    };
    tokio::pin!(first);
    let (process, first) = loop {
        tokio::select! {
            biased;
            () = tokio::time::sleep(TICK) => {
                if interrupt.stopped() {
                    return Err(NotReady::Stopped);
                }
                if since.elapsed() > START {
                    return Err(NotReady::Failed("the script's process did not start in time".into()));
                }
            }
            first = &mut first => break first.map_err(NotReady::Failed)?,
        }
    };
    match first {
        Some(FromScript::Ready { protocol }) if protocol == PROTOCOL => {
            Ok((process, interrupt.moved_on(since.elapsed())))
        }
        Some(FromScript::Refused { why }) => Err(NotReady::Failed(format!(
            "the script's process runs nothing: {}",
            bounded(why, MAX_WHY_CHARS).0
        ))),
        // Another program in this one's place, or none it could start: an update while the app ran.
        _ => Err(NotReady::Failed(
            "the script's process is of another version; restart the app".into(),
        )),
    }
}

/// The longest reason a process may give, in characters.
const MAX_WHY_CHARS: usize = 300;

/// A script's running process and the pipes to it. Dropped, it is ended.
pub(crate) struct Process {
    child: Child,
    tell: SyncSender<Vec<u8>>,
    pub(crate) heard: mpsc::Receiver<FromScript>,
}

impl Process {
    pub(crate) fn start(program: &Path, limits: &Limits) -> io::Result<Self> {
        use std::os::unix::process::CommandExt;
        let mut child = Command::new(program)
            .arg(child::ARGUMENT)
            .arg(OsString::from(std::process::id().to_string()))
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            // Its own group: a Ctrl-C in the app's terminal is the app's to answer.
            .process_group(0)
            .spawn()?;
        let (Some(mut input), Some(mut output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(io::ErrorKind::BrokenPipe.into());
        };
        // Room for every answer it can have open: more waiting means that it does not read.
        let answers = limits.max_calls.min(MAX_ANSWERS) + MAX_WAITS;
        let (tell, told) = sync_channel::<Vec<u8>>(answers + 1);
        let (hear, heard) = mpsc::channel(READ_AHEAD);
        let process = Self { child, tell, heard };
        let most = longest(limits);
        // Threads of their own, so that the host's runtime needs no more than its timer. Both end with the process.
        std::thread::Builder::new()
            .name("script-tell".into())
            .spawn(move || {
                use std::io::Write;
                for message in told {
                    if input.write_all(&message).is_err() {
                        return;
                    }
                }
            })?;
        std::thread::Builder::new()
            .name("script-hear".into())
            .spawn(move || {
                while let Ok(Some(message)) = wire::read(&mut output, most) {
                    if hear.blocking_send(message).is_err() {
                        return;
                    }
                }
            })?;
        Ok(process)
    }

    /// Sends a message; `false` when the process does not read what it asked for. One that has ended already is no
    /// such case: its last message may still wait to be heard.
    pub(crate) fn tell(&self, message: &ToScript) -> bool {
        wire::encode(message)
            .is_ok_and(|framed| !matches!(self.tell.try_send(framed), Err(TrySendError::Full(_))))
    }

    /// The memory the process takes, if the system says.
    #[cfg(target_os = "macos")]
    fn memory(&self) -> Option<u64> {
        let pid = libc::pid_t::try_from(self.child.id()).ok()?;
        // SAFETY: the buffer is a whole `rusage_info_v2`, as the flavour says, all zeros being valid for it; the
        // process is not reaped yet, so the number is still its own.
        unsafe {
            let mut usage: libc::rusage_info_v2 = std::mem::zeroed();
            let answered = libc::proc_pid_rusage(
                pid,
                libc::RUSAGE_INFO_V2,
                (&raw mut usage).cast::<libc::rusage_info_t>(),
            );
            (answered == 0).then_some(usage.ri_phys_footprint)
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn memory(&self) -> Option<u64> {
        None
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // It can start no other process, so there is no group to end; and killed, it is gone at once.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The longest message a process may send, in bytes: the largest of what it may print, store or pass to a tool, each
/// character escaped.
fn longest(limits: &Limits) -> usize {
    buffered(limits.max_output_chars)
        .max(limits.max_argument_bytes)
        .max(store::MAX_TOTAL_CHARS)
        .saturating_mul(6)
        .saturating_add(64 * 1024)
}

/// What a script printed, as the host keeps it.
#[derive(Default)]
struct Shown {
    lines: Vec<String>,
    printed: Printed,
}

impl Shown {
    fn line(&mut self, line: String, limits: &Limits) {
        let kept = self.printed.keep(line, buffered(limits.max_output_chars));
        self.lines.extend(kept);
    }

    /// The script's end: its lines, then `last`.
    fn ended(
        mut self,
        ending: Ending,
        last: Option<String>,
        limits: &Limits,
        calls: usize,
    ) -> Ended {
        self.lines.extend(last);
        let mut text = self.lines.join("\n");
        if text.trim().is_empty() {
            text = "(the script printed and returned nothing)".into();
        }
        let (text, cut) = bounded(text, limits.max_output_chars);
        Ended {
            ending,
            text,
            cut,
            calls,
        }
    }
}

fn failed(reason: &str, limits: &Limits) -> Ended {
    let last = Some(format!("error: {reason}"));
    Shown::default().ended(Ending::Failed, last, limits, 0)
}

/// The output's last line when the host stopped a script.
const STOPPED: &str = "Script stopped.";

/// Why an interrupted script ended, for its output.
fn why_over(interrupt: &Interrupt) -> String {
    if interrupt.stopped() {
        STOPPED.into()
    } else {
        "Script interrupted: its time ran out.".into()
    }
}

/// The calls and waits the host has open for a script, each settling to its answer. Dropped with the script: whoever
/// works on a call then sees it cancelled.
#[derive(Default)]
struct Open {
    calls: Vec<Pin<Box<dyn Future<Output = ToScript> + Send>>>,
    waits: Vec<Pin<Box<dyn Future<Output = ToScript> + Send>>>,
}

impl Open {
    /// The next answer; never, while nothing is open.
    async fn next(&mut self) -> ToScript {
        poll_fn(|context| {
            for open in [&mut self.calls, &mut self.waits] {
                for at in 0..open.len() {
                    if let Poll::Ready(answer) = open[at].as_mut().poll(context) {
                        drop(open.swap_remove(at));
                        return Poll::Ready(answer);
                    }
                }
            }
            Poll::Pending
        })
        .await
    }
}

/// A script that runs, as its host sees it.
struct Running {
    process: Process,
    catalog: Arc<Catalog>,
    limits: Limits,
    interrupt: Interrupt,
    requests: mpsc::Sender<Request>,
    shown: Shown,
    open: Open,
    /// Calls it asked for, refused ones included.
    asked: usize,
    /// Calls that went out.
    calls: usize,
}

impl Running {
    /// Serves the script until it ends or is ended.
    async fn serve(mut self, start: Start, kept: &Kept) -> Ended {
        let mut told = self.process.tell(&ToScript::Start(Box::new(start)));
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let (ending, last) = loop {
            if !told {
                break broken();
            }
            tokio::select! {
                // Biased: a script that keeps the host busy is stopped all the same.
                biased;
                _ = tick.tick() => {
                    if self.interrupt.over() {
                        break (Ending::Interrupted, Some(why_over(&self.interrupt)));
                    }
                    let most = ROOM_BYTES.saturating_add(self.limits.memory_bytes as u64);
                    if self.process.memory().is_some_and(|taken| taken > most) {
                        break (Ending::Failed, Some("Script error: it took too much memory".into()));
                    }
                }
                answer = self.open.next() => told = self.process.tell(&answer),
                heard = self.process.heard.recv() => match heard {
                    Some(FromScript::Line(line)) => self.shown.line(line, &self.limits),
                    Some(FromScript::Call { id, name, arguments }) => told = self.call(id, name, &arguments),
                    Some(FromScript::Wait { id, seconds }) => told = self.wait(id, seconds),
                    Some(FromScript::End(end)) => break self.end(end, kept),
                    Some(FromScript::Ready { .. } | FromScript::Refused { .. }) | None => break broken(),
                },
            }
        };
        self.shown.ended(ending, last, &self.limits, self.calls)
    }

    /// The script ended by itself: its last line, and what it stored joins the kept values if it returned.
    fn end(&mut self, end: End, kept: &Kept) -> (Ending, Option<String>) {
        // Stopped or late since the last look: it did not end by itself in time.
        if self.interrupt.over() {
            return (Ending::Interrupted, Some(why_over(&self.interrupt)));
        }
        match end {
            End::Returned { text, stored } => {
                if store::keep(&mut kept.lock().unwrap_or_else(|p| p.into_inner()), stored) {
                    (Ending::Returned, text)
                } else {
                    broken()
                }
            }
            End::Failed(why) => (Ending::Failed, Some(why)),
            End::Stuck => (
                Ending::Stuck,
                Some(
                    "Script ended: it waits for something no tool call and no wait will bring."
                        .into(),
                ),
            ),
        }
    }

    /// One tool call: checked, then on its way to the host's tools, or refused. `false` when the process does what no
    /// script can.
    fn call(&mut self, id: u64, name: String, arguments: &str) -> bool {
        // The script's own side counts its calls and stops there.
        self.asked += 1;
        if self.asked > self.limits.max_calls {
            return false;
        }
        let arguments = match self.checked(&name, arguments) {
            Ok(arguments) => arguments,
            Err(why) => {
                return self.process.tell(&ToScript::Answer {
                    id,
                    answer: Err(why),
                });
            }
        };
        // No tool starts for a script stopped since the last look; the next one ends it.
        if self.interrupt.over() {
            return true;
        }
        self.calls += 1;
        let requests = self.requests.clone();
        let interrupt = self.interrupt.clone();
        self.open.calls.push(Box::pin(async move {
            let (reply, answer) = oneshot::channel();
            let request = Request {
                name,
                arguments,
                reply,
                interrupt,
            };
            let answer = match requests.send(request).await {
                Ok(()) => answer.await.ok(),
                Err(_) => None,
            };
            let answer = match answer {
                Some(Reply::Done(text)) => Ok(text),
                Some(Reply::Failed(why)) => Err(why),
                None => Err("the host ended".into()),
            };
            ToScript::Answer { id, answer }
        }));
        true
    }

    /// The arguments of a call as the host's tools get them, or why it is refused: a tool the catalog does not hold,
    /// arguments that are no JSON object or too large.
    fn checked(&self, name: &str, arguments: &str) -> Result<String, String> {
        let plain = !name.is_empty()
            && name.chars().count() <= MAX_NAME_CHARS
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
        if !plain || !self.catalog.specs.iter().any(|spec| spec.name == name) {
            let shown: String = name
                .chars()
                .take(MAX_NAME_CHARS)
                .filter(|c| !c.is_control())
                .collect();
            return Err(format!("there is no tool {shown} for scripts"));
        }
        if arguments.len() > self.limits.max_argument_bytes {
            return Err(too_large(self.limits.max_argument_bytes));
        }
        // Read once and written anew: the host gets one plain JSON object, never text two parsers could read apart.
        match serde_json::from_str::<Value>(arguments) {
            Ok(object @ Value::Object(_)) => Ok(object.to_string()),
            Ok(_) => Err("the arguments must be an object".into()),
            Err(err) => Err(format!("the arguments are no JSON: {err}")),
        }
    }

    /// One wait. `false` when the process asks for one no script can.
    fn wait(&mut self, id: u64, seconds: f64) -> bool {
        let longest = self.limits.max_wait.as_secs_f64();
        if !(0.0..=longest).contains(&seconds) || self.open.waits.len() >= MAX_WAITS {
            return false;
        }
        let wake = Arc::clone(&self.interrupt.wake);
        self.open.waits.push(Box::pin(async move {
            let woken = tokio::select! {
                () = tokio::time::sleep(Duration::from_secs_f64(seconds)) => false,
                () = wake.notified() => true,
            };
            ToScript::Waited { id, woken }
        }));
        true
    }
}

/// The process ended without a word, or sent what no script's process sends.
fn broken() -> (Ending, Option<String>) {
    let why = "Script error: its process ended unexpectedly";
    (Ending::Failed, Some(why.into()))
}
