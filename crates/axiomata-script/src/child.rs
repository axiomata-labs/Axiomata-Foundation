//! The script's own process: the app's program, started again by the host ([`crate::host`]) with [`ARGUMENT`]. Before
//! it reads anything it lets go of all it was started with and locks itself in; then it runs one script and ends.

use std::collections::HashMap;
use std::ffi::c_int;
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::oneshot;

use crate::engine;
use crate::wire::{self, FromScript, PROTOCOL, ToScript};

/// The first argument that makes the app's program a script's process.
pub(crate) const ARGUMENT: &str = "axiomata-script-process";
/// How often the process looks whether its host is still there.
const HOST_TICK: Duration = Duration::from_millis(250);

/// The processor time a script's process may take, in seconds: its host ends it long before, unless the host hangs.
const CPU_SECS: libc::rlim_t = 600;
/// The stack a crash is answered on: the smallest the system takes is 32 KiB.
const CRASH_STACK_BYTES: usize = 128 * 1024;

/// The way to the host, and the answers awaited from it.
pub(crate) struct Host {
    pipe: Mutex<File>,
    awaited: Mutex<Awaited>,
}

#[derive(Default)]
struct Awaited {
    last: u64,
    answers: HashMap<u64, oneshot::Sender<Result<String, String>>>,
    waits: HashMap<u64, oneshot::Sender<bool>>,
}

impl Host {
    fn new(pipe: File) -> Self {
        Self {
            pipe: Mutex::new(pipe),
            awaited: Mutex::default(),
        }
    }

    /// Tells the host; a host that no longer listens ends the process.
    pub(crate) fn tell(&self, message: &FromScript) {
        let mut pipe = self.pipe.lock().unwrap_or_else(|p| p.into_inner());
        if wire::write(&mut *pipe, message).is_err() {
            leave(1);
        }
    }

    /// Asks the host to call a tool.
    pub(crate) async fn call(&self, name: String, arguments: String) -> Result<String, String> {
        let (give, take) = oneshot::channel();
        let id = {
            let mut awaited = self.awaited.lock().unwrap_or_else(|p| p.into_inner());
            awaited.last += 1;
            let id = awaited.last;
            awaited.answers.insert(id, give);
            id
        };
        self.tell(&FromScript::Call {
            id,
            name,
            arguments,
        });
        take.await
            .unwrap_or_else(|_| Err("the host ended".to_owned()))
    }

    /// Asks the host to wait: `true` when it cut the wait short.
    pub(crate) async fn wait(&self, seconds: f64) -> bool {
        let (give, take) = oneshot::channel();
        let id = {
            let mut awaited = self.awaited.lock().unwrap_or_else(|p| p.into_inner());
            awaited.last += 1;
            let id = awaited.last;
            awaited.waits.insert(id, give);
            id
        };
        self.tell(&FromScript::Wait { id, seconds });
        take.await.unwrap_or(true)
    }

    /// Hands the host's answers to who awaits them, until the host is gone — which ends the process, busy or not.
    fn listen(&self, mut pipe: File) -> ! {
        while let Ok(Some(message)) = wire::read(&mut pipe, usize::MAX) {
            let mut awaited = self.awaited.lock().unwrap_or_else(|p| p.into_inner());
            match message {
                ToScript::Answer { id, answer } => {
                    if let Some(give) = awaited.answers.remove(&id) {
                        let _ = give.send(answer);
                    }
                }
                ToScript::Waited { id, woken } => {
                    if let Some(give) = awaited.waits.remove(&id) {
                        let _ = give.send(woken);
                    }
                }
                ToScript::Start(_) => break,
            }
        }
        leave(1)
    }
}

/// Runs this process as a script's: `host` is the process that started it.
pub(crate) fn serve(host: Option<c_int>) -> ! {
    quiet_crashes();
    let Ok((mut from_host, mut to_host)) = take_pipes() else {
        leave(1);
    };
    let locked = close_all_but(&[from_host.as_raw_fd(), to_host.as_raw_fd()])
        .map_err(|err| format!("its open files could not be closed: {err}"))
        .and_then(|()| lock_in())
        .and_then(|()| let_go());
    let ready = match locked {
        Ok(()) => FromScript::Ready { protocol: PROTOCOL },
        Err(why) => FromScript::Refused { why },
    };
    let refused = matches!(ready, FromScript::Refused { .. });
    if wire::write(&mut to_host, &ready).is_err() || refused {
        leave(1);
    }
    std::thread::spawn(move || watch_host(host));
    let Ok(Some(ToScript::Start(start))) = wire::read(&mut from_host, usize::MAX) else {
        leave(1);
    };
    #[cfg(test)]
    crate::process_tests::act(&start.code, &mut to_host);
    let host = Arc::new(Host::new(to_host));
    let listening = Arc::clone(&host);
    std::thread::spawn(move || listening.listen(from_host));
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
    else {
        leave(1);
    };
    let end = runtime.block_on(engine::run(*start, Arc::clone(&host)));
    host.tell(&FromScript::End(end));
    leave(0)
}

/// Gives up what the lock leaves: files and processor time beyond any script's need, an image of its memory after a
/// crash, and the ways to the system's services and to a crash reporter of the app that come with every process.
fn let_go() -> Result<(), String> {
    for (what, most) in [
        (libc::RLIMIT_CORE, 0),
        (libc::RLIMIT_NOFILE, 32),
        (libc::RLIMIT_CPU, CPU_SECS),
    ] {
        let limit = libc::rlimit {
            rlim_cur: most,
            rlim_max: most,
        };
        // SAFETY: a plain value the call only reads.
        if unsafe { libc::setrlimit(what, &raw const limit) } != 0 {
            let err = io::Error::last_os_error();
            return Err(format!("its limits could not be set: {err}"));
        }
    }
    let_ports_go()
}

#[cfg(target_os = "macos")]
fn let_ports_go() -> Result<(), String> {
    use libc::mach_port_t;
    /// `EXC_MASK_ALL` and `EXC_MASK_CRASH`, `EXCEPTION_DEFAULT`, `THREAD_STATE_NONE` and `TASK_BOOTSTRAP_PORT` of the
    /// system's headers.
    const EVERY_EXCEPTION: u32 = 0x1ffe;
    const EXCEPTION_DEFAULT: c_int = 1;
    const THREAD_STATE_NONE: c_int = 5;
    const TASK_BOOTSTRAP_PORT: c_int = 4;
    unsafe extern "C" {
        static mach_task_self_: mach_port_t;
        fn task_set_exception_ports(
            task: mach_port_t,
            exceptions: u32,
            port: mach_port_t,
            behavior: c_int,
            flavor: c_int,
        ) -> c_int;
        fn task_set_special_port(task: mach_port_t, which: c_int, port: mach_port_t) -> c_int;
        fn mach_ports_register(task: mach_port_t, ports: *const mach_port_t, count: u32) -> c_int;
    }
    // SAFETY: this process's own task, no port in place of each, and an empty list.
    let answers = unsafe {
        [
            task_set_exception_ports(
                mach_task_self_,
                EVERY_EXCEPTION,
                0,
                EXCEPTION_DEFAULT,
                THREAD_STATE_NONE,
            ),
            task_set_special_port(mach_task_self_, TASK_BOOTSTRAP_PORT, 0),
            mach_ports_register(mach_task_self_, std::ptr::null(), 0),
        ]
    };
    if answers == [0; 3] {
        Ok(())
    } else {
        Err(format!("its ports could not be given up: {answers:?}"))
    }
}

#[cfg(not(target_os = "macos"))]
fn let_ports_go() -> Result<(), String> {
    Ok(())
}

/// Ends the process where it stands: nothing is taken apart, so nothing of the engine runs or fails any more.
pub(crate) fn leave(code: c_int) -> ! {
    // SAFETY: `_exit` takes any code and does not return.
    unsafe { libc::_exit(code) }
}

/// Ends the process once its host is gone. The pipe's end says so too, but another program started at the same moment
/// may have inherited the pipe's other end and hold it open.
fn watch_host(host: Option<c_int>) -> ! {
    loop {
        // SAFETY: `getppid` has no preconditions.
        if Some(unsafe { libc::getppid() }) != host {
            leave(1);
        }
        std::thread::sleep(HOST_TICK);
    }
}

/// Takes the pipes off standard input and output, which then lead nowhere as standard error does: a library that
/// prints must not write between the messages.
fn take_pipes() -> io::Result<(File, File)> {
    let mut pipes = [0, 1].into_iter().map(|standard| {
        // SAFETY: plain numbers; the copy is owned by nobody else, so the `File` may close it.
        unsafe {
            let pipe = libc::dup(standard);
            if pipe < 0 || libc::dup2(2, standard) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(File::from_raw_fd(pipe))
        }
    });
    match (pipes.next(), pipes.next()) {
        (Some(from_host), Some(to_host)) => Ok((from_host?, to_host?)),
        _ => Err(io::ErrorKind::NotFound.into()),
    }
}

/// Closes every file but the standard three and `kept`: whatever the app had open and did not mark to be closed — a
/// connection already let in, a terminal, a database — is not the script's.
fn close_all_but(kept: &[RawFd]) -> io::Result<()> {
    let open: Vec<RawFd> = std::fs::read_dir("/dev/fd")?
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter(|file| *file > 2 && !kept.contains(file))
        .collect();
    for file in open {
        // SAFETY: at the very start of the process nothing of it uses these numbers; one closed already only fails.
        // Were one guarded by a library, the system would end the process, which then runs nothing.
        unsafe { libc::close(file) };
    }
    Ok(())
}

/// A crash of the engine ends the process without a word: the host says what happened, and the system must not report
/// to the user that their app quit unexpectedly.
fn quiet_crashes() {
    extern "C" fn end(_: c_int) {
        leave(70)
    }
    // The main thread may have no such stack yet; the others get one from Rust.
    let stack = Box::leak(vec![0_u8; CRASH_STACK_BYTES].into_boxed_slice());
    // SAFETY: the memory is this thread's for as long as the process lives.
    unsafe {
        let mut place: libc::stack_t = std::mem::zeroed();
        place.ss_sp = stack.as_mut_ptr().cast();
        place.ss_size = stack.len();
        libc::sigaltstack(&raw const place, std::ptr::null_mut());
    }
    for signal in [
        libc::SIGABRT,
        libc::SIGSEGV,
        libc::SIGBUS,
        libc::SIGILL,
        libc::SIGFPE,
        libc::SIGTRAP,
        libc::SIGSYS,
    ] {
        // SAFETY: the action is all zeros but for its handler, which only calls `_exit`, and its flags: on the
        // alternative stack, as the crash may be the stack's own end.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = end as extern "C" fn(c_int) as libc::sighandler_t;
            action.sa_flags = libc::SA_ONSTACK;
            libc::sigaction(signal, &raw const action, std::ptr::null_mut());
        }
    }
}

/// The sandbox a script's process puts itself in. "Everything" leaves out what has a default of its own; of that, what
/// tells of the user or the computer is named: other processes with their arguments and environment, in which keys
/// often stand, the computer's serial number and its NVRAM. An operation the system does not know fails the lock.
#[cfg(target_os = "macos")]
const PROFILE: &std::ffi::CStr = c"(version 1)
(deny default)
(deny process-info* process-info-codesignature process-codesigning*)
(deny iokit-get-properties iokit-open-service nvram*)
(deny darwin-notification-post)";

/// Locks this process in, for good: from here on it can compute, and use what it has open.
#[cfg(target_os = "macos")]
fn lock_in() -> Result<(), String> {
    use std::ffi::{CStr, c_char};
    unsafe extern "C" {
        fn sandbox_init(profile: *const c_char, flags: u64, error: *mut *mut c_char) -> c_int;
    }
    let mut error = std::ptr::null_mut();
    // SAFETY: the profile is a constant text, `error` a place for the message, which stays valid (it is not freed: the
    // process ends right after).
    unsafe {
        if sandbox_init(PROFILE.as_ptr(), 0, &raw mut error) == 0 {
            return Ok(());
        }
        let why = if error.is_null() {
            io::Error::last_os_error().to_string()
        } else {
            CStr::from_ptr(error).to_string_lossy().into_owned()
        };
        Err(format!("it could not be locked in: {why}"))
    }
}

/// Locks this process in: not built yet for this system, so no script runs on it.
#[cfg(not(target_os = "macos"))]
fn lock_in() -> Result<(), String> {
    Err("it cannot be locked in on this system yet".to_owned())
}
