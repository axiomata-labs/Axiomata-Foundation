//! macOS: the lock is a sandbox the process puts on itself; the host measures the memory, as macOS takes no limit.

use std::ffi::{CStr, OsString, c_char, c_int};
use std::io;
use std::path::PathBuf;

use libc::mach_port_t;

/// Whether scripts can be locked in on this system.
pub(crate) fn supported() -> bool {
    true
}

/// This program's file. Its path is noted once, as an update may move it later; absolute, as a script's process starts
/// in another folder.
pub(crate) fn program() -> Option<PathBuf> {
    std::path::absolute(std::env::current_exe().ok()?).ok()
}

/// The arguments this process was started with, known to Rust before `main` too.
pub(crate) fn arguments() -> Vec<OsString> {
    std::env::args_os().collect()
}

/// Whether this process runs in a sandbox: a second one is refused inside it.
pub(crate) fn sandboxed() -> bool {
    unsafe extern "C" {
        fn sandbox_check(pid: libc::pid_t, operation: *const c_char, filter: c_int, ...) -> c_int;
    }
    // SAFETY: without an operation it only answers whether the process, this one, has a sandbox.
    unsafe { sandbox_check(libc::getpid(), std::ptr::null(), 0) != 0 }
}

/// The sandbox a script's process puts itself in. "Everything" leaves out what has a default of its own; of that, what
/// tells of the user or the computer is named: other processes with their arguments and environment, in which keys
/// often stand, the computer's serial number, its NVRAM and its addresses. Cloning and linking files is refused without
/// a line of its own; it stands here so that this is no accident. An operation the system does not know fails the lock.
///
/// Another process's environment stays readable while either `process-info` or `sysctl-read` allows it: neither may be
/// allowed here again.
const PROFILE: &CStr = c"(version 1)
(deny default)
(deny process-info* process-info-codesignature process-codesigning*)
(deny iokit-get-properties iokit-open-service nvram*)
(deny file-clone file-link)
(deny socket-ioctl necp-client-open system-necp-client-action)
(deny darwin-notification-post)";

/// Locks this process in, for good: from here on it can compute, and use what it has open.
pub(crate) fn lock_in() -> Result<(), String> {
    unsafe extern "C" {
        fn sandbox_init(profile: *const c_char, flags: u64, error: *mut *mut c_char) -> c_int;
    }
    let mut error = std::ptr::null_mut();
    // SAFETY: the profile is a constant text, `error` a place for the message, which stays valid (it is not freed: the
    // process ends right after).
    unsafe {
        if sandbox_init(PROFILE.as_ptr(), 0, &raw mut error) == 0 {
            return give_up_ports();
        }
        let why = if error.is_null() {
            io::Error::last_os_error().to_string()
        } else {
            CStr::from_ptr(error).to_string_lossy().into_owned()
        };
        Err(format!("it could not be locked in: {why}"))
    }
}

/// Nothing to do: the system bounds how many threads a process may have.
pub(crate) fn no_more_threads() -> Result<(), String> {
    Ok(())
}

/// Empties the places a process gets its first ways to the system from: the reporter of its crashes, which may be the
/// app's own, and the port services are looked up with. A copy libraries made of that one stays; the lock refuses it.
fn give_up_ports() -> Result<(), String> {
    /// `EXC_MASK_ALL` and `EXC_MASK_CRASH`, `EXCEPTION_DEFAULT`, `THREAD_STATE_NONE` and `TASK_BOOTSTRAP_PORT` of the
    /// system's headers.
    const EVERY_EXCEPTION: u32 = 0x1ffe;
    const EXCEPTION_DEFAULT: c_int = 1;
    const THREAD_STATE_NONE: c_int = if cfg!(target_arch = "aarch64") { 5 } else { 13 };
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

/// The memory a process this one started takes, if the system says. Its number must still be its own: not reaped yet.
pub(crate) fn memory(process: u32) -> Option<u64> {
    let pid = libc::pid_t::try_from(process).ok()?;
    // SAFETY: the buffer is a whole `rusage_info_v2`, as the flavour says, all zeros being valid for it.
    unsafe {
        let mut usage: libc::rusage_info_v2 = std::mem::zeroed();
        let buffer = (&raw mut usage).cast::<libc::rusage_info_t>();
        let answered = libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, buffer);
        (answered == 0).then_some(usage.ri_phys_footprint)
    }
}
