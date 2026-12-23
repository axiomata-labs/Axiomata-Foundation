//! The script's own process: the app's program, started again by the host ([`crate::host`]) with [`ARGUMENT`]. Before
//! it reads anything it lets go of all it was started with and locks itself in; then it runs one script and ends.

use std::ffi::c_int;
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::sync::Arc;
use std::time::Duration;

use crate::link::Link;
use crate::wire::{self, End, FromScript, PROTOCOL, ToScript};
use crate::{engine, platform};

/// The first argument that makes the app's program a script's process.
pub(crate) const ARGUMENT: &str = "axiomata-script-process";
/// How often the process looks whether its host is still there.
const HOST_TICK: Duration = Duration::from_millis(250);

/// The processor time a script's process may take, in seconds: its host ends it long before, unless the host hangs.
const CPU_SECS: libc::rlim_t = 600;
/// The stack a crash is answered on: the smallest the system takes is 32 KiB.
const CRASH_STACK_BYTES: usize = 128 * 1024;

/// Runs this process as a script's: `host` is the process that started it.
pub(crate) fn serve(host: Option<c_int>) -> ! {
    quiet_crashes();
    let Ok((mut from_host, mut to_host)) = take_pipes() else {
        leave(1);
    };
    let locked = close_all_but(&[from_host.as_raw_fd(), to_host.as_raw_fd()])
        .map_err(|err| format!("its open files could not be closed: {err}"))
        .and_then(|()| before_a_runtime())
        .and_then(|()| limit())
        .map(|()| learn_time_zone())
        .and_then(|()| platform::lock_in());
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
    #[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
    crate::process_tests::act(&start.code, &mut to_host);
    let link = Arc::new(Link::new(to_host));
    let listening = Arc::clone(&link);
    std::thread::spawn(move || listening.listen(from_host));
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
    else {
        leave(1);
    };
    let end = match runtime.block_on(engine::source(&start)) {
        // Every thread it needs has started by now, and nothing of the script has run yet.
        Ok(source) => match platform::no_more_threads() {
            Ok(()) => {
                #[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
                crate::process_tests::act_settled(&start.code, &link);
                runtime.block_on(engine::run(source, *start, Arc::clone(&link)))
            }
            Err(why) => End::Failed(format!("error: {why}")),
        },
        Err(end) => end,
    };
    link.tell(&FromScript::End(end));
    leave(0)
}

/// The script needs a runtime of its own, and none can start inside another.
fn before_a_runtime() -> Result<(), String> {
    match tokio::runtime::Handle::try_current() {
        Ok(_) => Err("`serve_child` must be called before the async runtime starts, not under `#[tokio::main]`".into()),
        Err(_) => Ok(()),
    }
}

/// Has the C library read the user's time zone while files can still be read: a script's `Date` asks it for local time.
fn learn_time_zone() {
    unsafe extern "C" {
        fn tzset();
    }
    let now = 0;
    // SAFETY: no other thread runs yet that could change the environment; both places are this function's own.
    unsafe {
        tzset();
        let mut local: libc::tm = std::mem::zeroed();
        libc::localtime_r(&raw const now, &raw mut local);
    }
}

/// Gives up what the lock leaves: files and processor time beyond any script's need, and an image of its memory after
/// a crash. Before the lock, as it may keep the process from its limits.
fn limit() -> Result<(), String> {
    for (what, most) in [
        (libc::RLIMIT_CORE, 0),
        (libc::RLIMIT_NOFILE, 32),
        (libc::RLIMIT_CPU, CPU_SECS),
    ] {
        // SAFETY: a plain value the calls only fill and read. A limit the app itself has below ours stays.
        let set = unsafe {
            let mut limit: libc::rlimit = std::mem::zeroed();
            libc::getrlimit(what, &raw mut limit) == 0 && {
                limit.rlim_max = limit.rlim_max.min(most);
                limit.rlim_cur = limit.rlim_max;
                libc::setrlimit(what, &raw const limit) == 0
            }
        };
        if !set {
            let err = io::Error::last_os_error();
            return Err(format!("its limits could not be set: {err}"));
        }
    }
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
