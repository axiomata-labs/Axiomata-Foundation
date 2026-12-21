//! Running terminal sessions without any app: each a shell in a PTY, the screen model fed by its output, and the
//! threads that keep both moving. Whoever runs them — a webview's glue, an app's service — hands in a [`Sink`] and
//! hears every [`Event`] of every session there.
//!
//! Per session one thread reads the PTY and feeds the parser; it only marks the session dirty. One ticker thread per
//! [`Sessions`] builds a frame of each dirty session at most every [`FLUSH_INTERVAL`] — a full-screen repaint that
//! spans many reads becomes one frame, never a half-drawn one — and holds a session back while its program draws a
//! synchronized frame (`?2026`, at most [`SYNC_HOLD`]). Input is written by a thread of the session's own, in the
//! order it came: a program that does not read its input blocks that thread, never the caller. Answers the terminal
//! gives the program (cursor position, colours) go through another such thread.
//!
//! The sink is called under the registry's lock, so the frames of a session reach it in order and [`Sessions::attach`]
//! can slot a whole frame for a new viewer exactly between two of them. It must not call back into [`Sessions`].
//! Every session ends with exactly one [`Event::Exited`], after its last frame — whether the shell ended or it was
//! closed. Dropping the last handle to [`Sessions`] ends every session (each [`PtySession`] kills its shell).

use std::collections::HashMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use crate::input::{self, HistoryMove, InputAction, KeyPress, MouseKind, MouseModifiers};
use crate::wire::{
    Frame, HistoryWindow, InputAnswer, KeyInput, MouseInput, MouseInputKind, PaneColors, SessionId,
};
use crate::{Cell, PtySession, PtyWriter, Screen, Terminal};

/// How often the ticker looks for unsent output: ~125 Hz, above any display's refresh, while a burst of reads from
/// one repaint still collapses into one frame.
pub const FLUSH_INTERVAL: Duration = Duration::from_millis(8);
/// The longest a program's synchronized frame (`?2026`) holds its session back: one that never ends it still gets
/// drawn.
pub const SYNC_HOLD: Duration = Duration::from_millis(150);
/// How long the ticker sleeps while no session runs; a new one wakes it at once.
const IDLE_WAIT: Duration = Duration::from_secs(1);
/// How many answers may wait for the writer: past it they are dropped — a stale answer is worth nothing, and a flood
/// of queries must not queue without bound.
const PENDING_REPLIES: usize = 16;
/// How many inputs may wait for a program that does not read before mouse and wheel reports are dropped: a report
/// that waits is stale, keys and text never are.
const PENDING_MOTION: usize = 64;
/// The most input bytes that may wait for a program that does not read: past it a paste is refused, not queued.
pub const MAX_PENDING_BYTES: usize = 8 * 1024 * 1024;
/// The most bytes of link addresses one frame carries: a program that opens thousands of long links must not make a
/// frame larger than a view's link takes. Links past it are sent empty (their text is still drawn).
const MAX_LINK_BYTES: usize = 256 * 1024;
/// The longest key name or code taken: `KeyboardEvent` names are short words.
const MAX_KEY_BYTES: usize = 64;
/// How much of a PTY's output one read takes.
const READ_BYTES: usize = 4096;
/// The most rows a session's screen takes: with [`MAX_COLS`], past any display, and a cell grid of that size is a few
/// megabytes — a size a view asks for beyond it is cut to it, never allocated.
pub const MAX_ROWS: u16 = 1000;
/// The most columns a session's screen takes; see [`MAX_ROWS`].
pub const MAX_COLS: u16 = 2000;
/// The most history lines a session keeps when its starter asks for more.
pub const MAX_SCROLLBACK: usize = 100_000;

/// What happens to a session.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// What its screen shows now.
    Frame(Frame),
    /// The shell ended or the session was closed; nothing follows.
    Exited,
}

/// Where every session's events go.
pub type Sink = Arc<dyn Fn(SessionId, Event) + Send + Sync>;

/// Why a session could not be used.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    /// No session has this id (it ended, or never was).
    #[error("no terminal session {0}")]
    Unknown(SessionId),
    /// The session takes no more input: its writer ended.
    #[error("terminal session {0} takes no more input")]
    Ended(SessionId),
    /// Too much input waits for a program that does not read it.
    #[error("terminal session {0} does not read its input; nothing more is queued")]
    Busy(SessionId),
    /// A key name or code longer than any a keyboard has.
    #[error("no key has a name that long")]
    KeyTooLong,
    /// The shell could not be started, or the PTY refused.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// What runs in the terminal cannot be told; never read as "nothing".
    #[error("cannot tell what runs in the terminal: {0}")]
    Foreground(String),
}

/// How a session starts.
#[derive(Debug, Clone, Default)]
pub struct SpawnOptions {
    /// The screen's rows; cut to 1–[`MAX_ROWS`].
    pub rows: u16,
    /// The screen's columns; cut to 1–[`MAX_COLS`].
    pub cols: u16,
    /// The shell; `None` is `$SHELL`, else `/bin/zsh`.
    pub shell: Option<String>,
    /// Where it starts; a path that is no folder is an error, never a quiet fallback.
    pub cwd: Option<PathBuf>,
    /// Variables beyond `TERM` and friends, applied in order (a later one wins).
    pub env: Vec<(String, String)>,
    /// History lines kept; `None` is the screen model's default.
    pub scrollback_limit: Option<usize>,
    /// The pane's colours, for OSC 10/11 queries; `None` leaves them unanswered.
    pub colors: Option<PaneColors>,
    /// A line typed into the shell once it runs (a session's harness, a task); a newline is added.
    pub start_line: Option<String>,
}

/// The running sessions; clones share them.
#[derive(Clone)]
pub struct Sessions {
    inner: Arc<Inner>,
}

struct Inner {
    sessions: Mutex<HashMap<SessionId, Session>>,
    sink: Sink,
    next: AtomicU64,
    /// The ticker, woken when a session starts while it sleeps.
    ticker: OnceLock<thread::Thread>,
}

/// One running session: the PTY and the screen model reading it, kept together so one lock reaches both.
struct Session {
    pty: PtySession,
    terminal: Terminal,
    dirty: bool,
    sent: Sent,
    /// Since when the program has held a synchronized frame the ticker waits out.
    held_since: Option<Instant>,
    replies: SyncSender<Vec<u8>>,
    input: InputQueue,
}

/// What the viewers already have: the rows of the last frame and how many links.
#[derive(Default)]
struct Sent {
    rows: Vec<Vec<Cell>>,
    links: usize,
}

impl Sessions {
    /// No sessions yet; every event of the ones started goes to `sink`.
    ///
    /// # Errors
    ///
    /// When the ticker thread cannot be started.
    pub fn new(sink: Sink) -> io::Result<Self> {
        let inner = Arc::new(Inner {
            sessions: Mutex::default(),
            sink,
            next: AtomicU64::new(1),
            ticker: OnceLock::new(),
        });
        let weak = Arc::downgrade(&inner);
        let ticker = thread::Builder::new()
            .name("terminal-ticker".into())
            .spawn(move || tick(&weak))?;
        let _ = inner.ticker.set(ticker.thread().clone());
        Ok(Self { inner })
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<SessionId, Session>> {
        self.inner.lock()
    }

    /// Starts a session. Blocks until the shell is spawned — run it off an async runtime, with a time limit of the
    /// caller's: a child stuck between `fork` and `exec` is not given up on by the system.
    ///
    /// # Errors
    ///
    /// When the shell cannot be started or `cwd` is no folder.
    pub fn spawn(&self, options: SpawnOptions) -> Result<SessionId, SessionError> {
        let (rows, cols) = bounded(options.rows, options.cols);
        let pty = PtySession::spawn(
            rows,
            cols,
            options.shell.as_deref(),
            options.cwd.as_deref().map(Path::new),
            &options.env,
        )?;
        let reader = pty.try_clone_reader()?;
        let mut terminal = match options.scrollback_limit {
            Some(limit) => {
                Terminal::new(rows, cols).with_scrollback_limit(limit.min(MAX_SCROLLBACK))
            }
            None => Terminal::new(rows, cols),
        };
        if let Some(colors) = options.colors {
            terminal.set_colors(colors.foreground, colors.background);
        }
        let id = SessionId(self.inner.next.fetch_add(1, Ordering::Relaxed));
        let input = InputQueue::spawn(pty.writer())?;
        if let Some(line) = options.start_line.as_deref().map(str::trim)
            && !line.is_empty()
        {
            input.push(format!("{line}\n").into_bytes(), false);
        }
        let session = Session {
            replies: spawn_reply_writer(pty.writer())?,
            input,
            pty,
            terminal,
            dirty: false,
            sent: Sent::default(),
            held_since: None,
        };
        // Registered before its reader runs: the reader finds it by its id from the first byte on.
        self.lock().insert(id, session);
        let weak = Arc::downgrade(&self.inner);
        let reading = thread::Builder::new()
            .name(format!("terminal-reader-{}", id.0))
            .spawn(move || read_until_end(&weak, id, reader));
        if let Err(err) = reading {
            // No reader, no end: the session would wait for ever. Dropping it kills the shell.
            let removed = self.lock().remove(&id);
            drop(removed);
            return Err(err.into());
        }
        self.inner.wake_ticker();
        Ok(id)
    }

    /// The ids of the running sessions.
    #[must_use]
    pub fn ids(&self) -> Vec<SessionId> {
        self.lock().keys().copied().collect()
    }

    /// Whether session `id` runs.
    #[must_use]
    pub fn contains(&self, id: SessionId) -> bool {
        self.lock().contains_key(&id)
    }

    /// Hands a new viewer of session `id` its first, whole frame: what waits for the viewers is sent to the sink
    /// first, then `deliver` gets the screen as they have it — both under the lock, so the next frame the sink gets
    /// follows on exactly. `false` when the session is gone.
    pub fn attach(&self, id: SessionId, deliver: impl FnOnce(Frame)) -> bool {
        let mut sessions = self.lock();
        let Some(session) = sessions.get_mut(&id) else {
            return false;
        };
        if session.dirty {
            session.dirty = false;
            let frame = next_frame(&mut session.terminal, &mut session.sent);
            tell(&self.inner.sink, id, Event::Frame(frame));
        }
        deliver(whole_frame(session.terminal.screen()));
        true
    }

    /// Writes `bytes` (pasted text, a typed line) to the program, after what waits.
    ///
    /// # Errors
    ///
    /// When the session is gone or takes no more input.
    pub fn write(&self, id: SessionId, bytes: Vec<u8>) -> Result<(), SessionError> {
        let sink = self.input_of(id)?;
        match sink.push(bytes, false) {
            Pushed::Queued | Pushed::Dropped => Ok(()),
            Pushed::Ended => Err(SessionError::Ended(id)),
            Pushed::Full => Err(SessionError::Busy(id)),
        }
    }

    /// A key the pane took: encoded in the modes the program holds now and queued, or where the history goes
    /// (Shift+PageUp …). A session that is gone is [`InputAnswer::Gone`].
    ///
    /// # Errors
    ///
    /// A key name or code longer than any keyboard has.
    pub fn key(&self, id: SessionId, press: &KeyInput) -> Result<InputAnswer, SessionError> {
        if press.key.len() > MAX_KEY_BYTES || press.code.len() > MAX_KEY_BYTES {
            return Err(SessionError::KeyTooLong);
        }
        let key = KeyPress {
            key: &press.key,
            code: &press.code,
            ctrl: press.ctrl,
            alt: press.alt,
            shift: press.shift,
            meta: press.meta,
        };
        Ok(self.send_input(id, false, |screen| {
            input::key_input(&key, press.typing, screen)
        }))
    }

    /// A click, drag or move the pane gives to the program: reported if the program asked for that kind.
    #[must_use]
    pub fn mouse(&self, id: SessionId, event: MouseInput) -> InputAnswer {
        let kind = match event.kind {
            MouseInputKind::Press => MouseKind::Press,
            MouseInputKind::Release => MouseKind::Release,
            MouseInputKind::Drag => MouseKind::Drag,
            MouseInputKind::Move => MouseKind::Move,
        };
        let mods = MouseModifiers {
            shift: event.shift,
            alt: event.alt,
            ctrl: event.ctrl,
        };
        // A press or a release must arrive, or the program waits for the button for ever; drags and moves may go.
        let droppable = matches!(kind, MouseKind::Drag | MouseKind::Move);
        self.send_input(id, droppable, |screen| {
            input::mouse_input(kind, event.button, mods, event.row, event.col, screen)
        })
    }

    /// `lines` of wheel (positive = up) at a 0-based cell: to the program as reports, as arrow keys on the alternate
    /// screen, or the pane's history.
    #[must_use]
    pub fn wheel(&self, id: SessionId, lines: i32, row: i32, col: i32) -> InputAnswer {
        self.send_input(id, true, |screen| {
            input::wheel_input(lines, row, col, screen)
        })
    }

    /// The pane gained or lost the focus: reported if the program asked (`?1004`).
    #[must_use]
    pub fn focus(&self, id: SessionId, focused: bool) -> InputAnswer {
        self.send_input(id, false, |screen| input::focus_input(focused, screen))
    }

    /// Resizes the PTY (`SIGWINCH` for the program) and the screen model together.
    ///
    /// # Errors
    ///
    /// When the session is gone or the PTY refuses.
    pub fn resize(&self, id: SessionId, rows: u16, cols: u16) -> Result<(), SessionError> {
        let mut sessions = self.lock();
        let session = sessions.get_mut(&id).ok_or(SessionError::Unknown(id))?;
        let (rows, cols) = bounded(rows, cols);
        session.pty.resize(rows, cols)?;
        session.terminal.resize(rows, cols);
        session.dirty = true;
        Ok(())
    }

    /// The colours the pane is drawn with now: OSC 10/11 queries are answered with them.
    ///
    /// # Errors
    ///
    /// When the session is gone.
    pub fn set_colors(&self, id: SessionId, colors: PaneColors) -> Result<(), SessionError> {
        let mut sessions = self.lock();
        let session = sessions.get_mut(&id).ok_or(SessionError::Unknown(id))?;
        session
            .terminal
            .set_colors(colors.foreground, colors.background);
        Ok(())
    }

    /// Ends session `id` (its shell is killed) and sends its [`Event::Exited`]. `false` when it was not there.
    ///
    /// The end is told here, not when the reader sees the PTY close: a job sent to the background may keep the
    /// terminal open after its shell is gone, and the session must still end for its viewers.
    pub fn close(&self, id: SessionId) -> bool {
        let removed = self.lock().remove(&id);
        let Some(session) = removed else {
            return false;
        };
        // The shell is killed and reaped on a thread of its own (`PtySession`'s drop), outside the lock.
        drop(session);
        tell(&self.inner.sink, id, Event::Exited);
        true
    }

    /// A window of the history, `offset` lines up from the live bottom (see [`Screen::history_window`]), with the
    /// offset really used and the history count it was taken at ([`HistoryWindow`]).
    ///
    /// # Errors
    ///
    /// When the session is gone.
    pub fn scrollback(&self, id: SessionId, offset: u64) -> Result<HistoryWindow, SessionError> {
        let sessions = self.lock();
        let session = sessions.get(&id).ok_or(SessionError::Unknown(id))?;
        let screen = session.terminal.screen();
        let (rows, used) = screen.history_window(usize::try_from(offset).unwrap_or(usize::MAX));
        Ok(HistoryWindow {
            rows,
            offset: u64::try_from(used).unwrap_or(u64::MAX),
            history_pushed: screen.history_pushed(),
        })
    }

    /// What would end with the session: the program in the terminal's foreground when that is not the shell at its
    /// prompt, else the programs still on its terminal in the background, else `None`.
    ///
    /// # Errors
    ///
    /// When the session is gone or it cannot be told — never read that as "nothing runs".
    pub fn foreground(&self, id: SessionId) -> Result<Option<String>, SessionError> {
        let (job, tty, shell) = {
            let sessions = self.lock();
            let session = sessions.get(&id).ok_or(SessionError::Unknown(id))?;
            (
                session.pty.foreground_job(),
                session.pty.tty_name(),
                session.pty.shell_pid(),
            )
        };
        // `ps` takes a moment: it runs after the lock is let go, so the sessions' output does not wait on it.
        if let Some(pid) = job.map_err(|err| SessionError::Foreground(err.to_string()))? {
            return Ok(Some(program_name(pid)));
        }
        let (Some(tty), Some(shell)) = (tty, shell) else {
            return Err(SessionError::Foreground("no terminal device".into()));
        };
        let names = background_programs(&tty, shell)?;
        Ok((!names.is_empty()).then(|| format!("{} (in the background)", names.join(", "))))
    }

    /// The program in the terminal's foreground, when that is not the shell at its prompt. Programs the shell keeps
    /// in the background are left out: a prompt's helpers (a git status daemon) run there for as long as the shell
    /// does, and a view naming the terminal or asking before closing it goes by what the owner started in front.
    ///
    /// # Errors
    ///
    /// When the session is gone or it cannot be told.
    pub fn foreground_program(&self, id: SessionId) -> Result<Option<String>, SessionError> {
        let job = {
            let sessions = self.lock();
            let session = sessions.get(&id).ok_or(SessionError::Unknown(id))?;
            session.pty.foreground_job()
        };
        let pid = job.map_err(|err| SessionError::Foreground(err.to_string()))?;
        // `ps` takes a moment: it runs after the lock is let go, so the sessions' output does not wait on it.
        Ok(pid.map(program_name))
    }

    /// The folder the session's shell is in now, after the owner's `cd`s; `None` when it cannot be told (the shell
    /// ended, the system would not say). A view keeps it so the terminal opens there again.
    ///
    /// # Errors
    ///
    /// When there is no session `id`.
    pub fn folder(&self, id: SessionId) -> Result<Option<PathBuf>, SessionError> {
        let shell = {
            let sessions = self.lock();
            let session = sessions.get(&id).ok_or(SessionError::Unknown(id))?;
            session.pty.shell_pid()
        };
        // Asking the system takes a moment: after the lock is let go, so the sessions' output does not wait on it.
        Ok(shell.and_then(folder_of))
    }

    /// Reads the session's screen under the lock and queues what `input` makes of it.
    fn send_input(
        &self,
        id: SessionId,
        droppable: bool,
        input: impl FnOnce(&Screen) -> InputAction,
    ) -> InputAnswer {
        let (action, queue) = {
            let sessions = self.lock();
            let Some(session) = sessions.get(&id) else {
                return InputAnswer::Gone;
            };
            (input(session.terminal.screen()), session.input.clone())
        };
        match action {
            InputAction::Send(bytes) => match queue.push(bytes, droppable) {
                Pushed::Queued => InputAnswer::Sent,
                Pushed::Dropped => InputAnswer::Nothing,
                Pushed::Ended => InputAnswer::Gone,
                Pushed::Full => InputAnswer::Nothing,
            },
            InputAction::Nothing => InputAnswer::Nothing,
            InputAction::History(HistoryMove::Lines(lines)) => InputAnswer::History { lines },
            InputAction::History(HistoryMove::Top) => InputAnswer::Top,
            InputAction::History(HistoryMove::Bottom) => InputAnswer::Bottom,
        }
    }

    fn input_of(&self, id: SessionId) -> Result<InputQueue, SessionError> {
        self.lock()
            .get(&id)
            .map(|session| session.input.clone())
            .ok_or(SessionError::Unknown(id))
    }
}

impl Inner {
    /// Locks the registry; a panic elsewhere leaves a usable map (nothing is left half-done under the lock).
    fn lock(&self) -> MutexGuard<'_, HashMap<SessionId, Session>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wakes the ticker if it sleeps: a session has something to show.
    fn wake_ticker(&self) {
        if let Some(ticker) = self.ticker.get() {
            ticker.unpark();
        }
    }
}

/// Hands `event` to the sink; a sink that panics loses this event, never the thread that calls it (the ticker serves
/// every session).
fn tell(sink: &Sink, id: SessionId, event: Event) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sink(id, event))).is_err() {
        // Nothing to tell anyone: the sink is the only way out, and it just failed.
    }
}

/// The ticker: every [`FLUSH_INTERVAL`], a frame of each dirty session that is not held; asleep while nothing waits
/// (a reader wakes it), until the sessions are gone.
fn tick(weak: &Weak<Inner>) {
    loop {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let (flushed, waiting) = {
            let mut sessions = inner.lock();
            let now = Instant::now();
            let (mut flushed, mut waiting) = (false, false);
            for (id, session) in sessions.iter_mut() {
                // `held` runs on every tick, so the end of one synchronized frame is seen even when the next one
                // starts before anything else changed.
                if held(&session.terminal, &mut session.held_since, now) {
                    waiting |= session.dirty;
                    continue;
                }
                if !session.dirty {
                    continue;
                }
                session.dirty = false;
                flushed = true;
                let frame = next_frame(&mut session.terminal, &mut session.sent);
                tell(&inner.sink, *id, Event::Frame(frame));
            }
            (flushed, waiting)
        };
        drop(inner);
        if flushed || waiting {
            // What comes within the next interval goes out as one frame.
            thread::sleep(FLUSH_INTERVAL);
        } else {
            thread::park_timeout(IDLE_WAIT);
        }
    }
}

/// Feeds what session `id`'s program writes into its screen until the program ends, then sends its last frame and
/// [`Event::Exited`] and forgets it — unless it was closed, which told its end itself.
fn read_until_end(weak: &Weak<Inner>, id: SessionId, mut reader: Box<dyn Read + Send>) {
    let mut buf = [0_u8; READ_BYTES];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let Some(inner) = weak.upgrade() else {
            return;
        };
        {
            let mut sessions = inner.lock();
            let Some(session) = sessions.get_mut(&id) else {
                return;
            };
            session.terminal.feed(&buf[..n]);
            session.dirty = true;
            // What the program asked the terminal is answered at once (a TUI waits for these before it draws), by
            // the session's writer thread: a program that does not read must not stop this thread draining its
            // output.
            let replies = session.terminal.take_replies();
            if !replies.is_empty() {
                let _ = session.replies.try_send(replies);
            }
        }
        inner.wake_ticker();
    }
    let Some(inner) = weak.upgrade() else {
        return;
    };
    // The last frame before the session goes, under the same lock as its removal: the ticker cannot flush a session
    // that is gone, and the viewers see the program's true last screen.
    let removed = {
        let mut sessions = inner.lock();
        if let Some(session) = sessions.get_mut(&id)
            && session.dirty
        {
            session.dirty = false;
            let frame = next_frame(&mut session.terminal, &mut session.sent);
            tell(&inner.sink, id, Event::Frame(frame));
        }
        sessions.remove(&id)
    };
    let Some(session) = removed else {
        // Closed: `close` told the end.
        return;
    };
    // The shell is killed and reaped on a thread of its own (`PtySession`'s drop), outside the lock.
    drop(session);
    tell(&inner.sink, id, Event::Exited);
}

/// The links as a view gets them: only `http`, `https` and `mailto` addresses — what a program writes is not to open
/// a file or another app at a click —, and at most [`MAX_LINK_BYTES`] of them; any other is sent empty, so the cells
/// that name it still find their place in the table.
fn safe_links(links: &[String]) -> Vec<String> {
    let mut budget = MAX_LINK_BYTES;
    links
        .iter()
        .map(|link| {
            let lower = link.to_ascii_lowercase();
            let allowed = ["http://", "https://", "mailto:"]
                .iter()
                .any(|scheme| lower.starts_with(scheme));
            if allowed && link.len() <= budget {
                budget -= link.len();
                link.clone()
            } else {
                String::new()
            }
        })
        .collect()
}

/// `rows` × `cols` within [`MAX_ROWS`] × [`MAX_COLS`], at least one of each.
fn bounded(rows: u16, cols: u16) -> (u16, u16) {
    (rows.clamp(1, MAX_ROWS), cols.clamp(1, MAX_COLS))
}

/// Whether a session's frame waits for its program to finish drawing it (`?2026` on, for at most [`SYNC_HOLD`]).
fn held(terminal: &Terminal, held_since: &mut Option<Instant>, now: Instant) -> bool {
    if !terminal.screen().synchronized() {
        *held_since = None;
        return false;
    }
    let since = *held_since.get_or_insert(now);
    now.duration_since(since) < SYNC_HOLD
}

/// The next frame of a session: only what `sent` does not have yet, and `sent` brought up to it. The bell and the
/// clipboard are taken from the terminal, told once.
fn next_frame(terminal: &mut Terminal, sent: &mut Sent) -> Frame {
    let bell = terminal.take_bell();
    let clipboard = terminal.take_clipboard();
    let screen = terminal.screen();
    let now = screen.rows();
    // A resize or a first frame: every row, the viewers start over.
    let whole = sent.rows.len() != now.len()
        || sent.rows.first().map(Vec::len) != now.first().map(Vec::len);
    let rows = now
        .iter()
        .enumerate()
        .map(|(at, row)| (whole || sent.rows[at] != *row).then(|| row.clone()))
        .collect();
    sent.rows = now.to_vec();
    let links_from = sent.links;
    let new_links = safe_links(&screen.links()[links_from.min(screen.links().len())..]);
    sent.links = screen.links().len();
    frame(screen, whole, rows, links_from, new_links, bell, clipboard)
}

/// The screen whole, every link with it — for a viewer that begins to follow. Takes nothing from the terminal.
fn whole_frame(screen: &Screen) -> Frame {
    let rows = screen.rows().iter().cloned().map(Some).collect();
    frame(
        screen,
        true,
        rows,
        0,
        safe_links(screen.links()),
        false,
        None,
    )
}

fn frame(
    screen: &Screen,
    whole: bool,
    rows: Vec<Option<Vec<Cell>>>,
    links_from: usize,
    new_links: Vec<String>,
    bell: bool,
    clipboard: Option<String>,
) -> Frame {
    let (cursor_row, cursor_col) = screen.cursor();
    Frame {
        whole,
        rows,
        cursor_row,
        cursor_col,
        bracketed_paste: screen.bracketed_paste(),
        bell,
        mouse: screen.mouse_reporting(),
        alt_screen: screen.in_alt_screen(),
        scrollback: u64::try_from(screen.scrollback_len()).unwrap_or(u64::MAX),
        history_pushed: screen.history_pushed(),
        cursor_visible: screen.cursor_visible(),
        cursor_shape: screen.cursor_shape(),
        mouse_tracking: screen.mouse_tracking(),
        links_from: u64::try_from(links_from).unwrap_or(u64::MAX),
        new_links,
        clipboard,
    }
}

/// Starts the thread that writes a session's answers to its PTY; it ends when the session (its sender) goes.
fn spawn_reply_writer(writer: PtyWriter) -> io::Result<SyncSender<Vec<u8>>> {
    let (sender, receiver) = mpsc::sync_channel::<Vec<u8>>(PENDING_REPLIES);
    thread::Builder::new()
        .name("terminal-answers".into())
        .spawn(move || {
            for replies in receiver {
                if writer.write(&replies).is_err() {
                    break;
                }
            }
        })?;
    Ok(sender)
}

/// A session's input queue: one thread writes what the callers queue, in the order they queued it, so keys, text,
/// mouse and focus never overtake each other and a caller never waits on a program that does not read.
#[derive(Clone)]
struct InputQueue {
    sender: Sender<Vec<u8>>,
    /// Inputs queued and not yet written.
    pending: Arc<AtomicUsize>,
    /// Their bytes.
    bytes: Arc<AtomicUsize>,
}

/// What became of an input.
#[derive(Debug, PartialEq, Eq)]
enum Pushed {
    /// On its way to the program.
    Queued,
    /// A mouse or wheel report dropped: the program has not read what waits.
    Dropped,
    /// The session takes no more input: its writer ended.
    Ended,
    /// Refused: [`MAX_PENDING_BYTES`] wait for a program that does not read.
    Full,
}

impl InputQueue {
    /// Starts the writer thread; it ends when the session (its sender) goes or a write fails.
    ///
    /// # Errors
    ///
    /// When the thread cannot be started.
    fn spawn(writer: PtyWriter) -> io::Result<Self> {
        let (sender, receiver) = mpsc::channel::<Vec<u8>>();
        let pending = Arc::new(AtomicUsize::new(0));
        let waiting = Arc::new(AtomicUsize::new(0));
        let (left, left_bytes) = (Arc::clone(&pending), Arc::clone(&waiting));
        thread::Builder::new()
            .name("terminal-input".into())
            .spawn(move || {
                for bytes in receiver {
                    let written = writer.write(&bytes);
                    left.fetch_sub(1, Ordering::Relaxed);
                    left_bytes.fetch_sub(bytes.len(), Ordering::Relaxed);
                    if written.is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            sender,
            pending,
            bytes: waiting,
        })
    }

    /// Hands `bytes` on; a `droppable` one (mouse, wheel) is dropped while [`PENDING_MOTION`] inputs wait, any one
    /// refused while [`MAX_PENDING_BYTES`] would wait.
    fn push(&self, bytes: Vec<u8>, droppable: bool) -> Pushed {
        if droppable && self.pending.load(Ordering::Relaxed) >= PENDING_MOTION {
            return Pushed::Dropped;
        }
        let size = bytes.len();
        if self.bytes.load(Ordering::Relaxed).saturating_add(size) > MAX_PENDING_BYTES {
            return Pushed::Full;
        }
        self.pending.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(size, Ordering::Relaxed);
        if self.sender.send(bytes).is_ok() {
            Pushed::Queued
        } else {
            self.pending.fetch_sub(1, Ordering::Relaxed);
            self.bytes.fetch_sub(size, Ordering::Relaxed);
            Pushed::Ended
        }
    }
}

/// The programs on terminal `tty` other than its shell (`ps -o pid=,comm= -t`). An error when `ps` cannot be run —
/// not knowing is no "nothing".
fn background_programs(tty: &Path, shell: u32) -> Result<Vec<String>, SessionError> {
    let device = tty.strip_prefix("/dev").unwrap_or(tty);
    let out = std::process::Command::new("/bin/ps")
        .args(["-o", "pid=,comm=", "-t"])
        .arg(device)
        .output()
        .map_err(|err| SessionError::Foreground(err.to_string()))?;
    // `ps` exits non-zero when nothing matched; its output is then empty, which reads as "nothing".
    Ok(others_on_tty(&String::from_utf8_lossy(&out.stdout), shell))
}

/// The command names in `ps -o pid=,comm=` lines, the shell's own line left out, each named once.
fn others_on_tty(listing: &str, shell: u32) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for line in listing.lines() {
        let mut parts = line.split_whitespace();
        let (Some(pid), Some(comm)) = (parts.next(), parts.next()) else {
            continue;
        };
        if pid.parse::<u32>().ok() == Some(shell) {
            continue;
        }
        let name = command_name(comm);
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// A `comm` as the owner reads it: the last path part, a login shell's leading `-` dropped.
fn command_name(comm: &str) -> String {
    comm.rsplit('/')
        .next()
        .unwrap_or_default()
        .trim_start_matches('-')
        .to_owned()
}

/// The working folder of process `pid`: Linux links it under `/proc`, macOS says it through `lsof`.
fn folder_of(pid: u32) -> Option<PathBuf> {
    if cfg!(target_os = "linux") {
        return std::fs::read_link(format!("/proc/{pid}/cwd")).ok();
    }
    let out = std::process::Command::new("/usr/sbin/lsof")
        .args(["-a", "-d", "cwd", "-Fn", "-p", &pid.to_string()])
        .output()
        .ok()
        .filter(|out| out.status.success())?;
    cwd_in_lsof(&String::from_utf8_lossy(&out.stdout))
}

/// The path of the first `n` field of `lsof -F` output: its `p` (process) and `f` (descriptor) lines come first.
fn cwd_in_lsof(listing: &str) -> Option<PathBuf> {
    listing
        .lines()
        .find_map(|line| line.strip_prefix('n'))
        .filter(|path| path.starts_with('/'))
        .map(PathBuf::from)
}

/// A process's command name (`ps -o comm=`), or its id when it cannot be read.
fn program_name(pid: u32) -> String {
    std::process::Command::new("/bin/ps")
        .args(["-o", "comm=", "-p", &pid.to_string()])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| command_name(String::from_utf8_lossy(&out.stdout).trim()))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| format!("process {pid}"))
}

#[cfg(test)]
mod tests;
