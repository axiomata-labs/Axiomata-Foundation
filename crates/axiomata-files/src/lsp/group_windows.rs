//! A program run in a job of its own, ended with everything it started.
//!
//! A server is often a wrapper: a `.cmd` file or a `node` launcher that starts the real one. Killing the wrapper alone
//! leaves that running, and holding the pipes. Windows keeps what a program starts in the program's job, which nothing
//! in it can leave, and ends all of it when the job is closed: so it goes with the app too, however the app ends.

use std::io;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::os::windows::process::CommandExt as _;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus};

use windows_sys::Win32::Foundation::{INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
    WaitForSingleObject,
};

/// A running program and the job it runs in.
pub(crate) struct Group {
    leader: Child,
    job: OwnedHandle,
}

impl Group {
    /// Starts `command` in a new job. It does nothing before it is in it: what it starts is in the job as well.
    pub(crate) fn spawn(command: &mut Command) -> io::Result<Self> {
        let job = job()?;
        let mut leader = command
            .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
            .spawn()?;
        // SAFETY: both handles are open.
        let assigned =
            unsafe { AssignProcessToJobObject(job.as_raw_handle(), leader.as_raw_handle()) };
        let started = if assigned == 0 {
            Err(io::Error::last_os_error())
        } else {
            resume(leader.id())
        };
        if let Err(err) = started {
            let _ = leader.kill();
            let _ = leader.wait();
            return Err(err);
        }
        Ok(Self { leader, job })
    }

    /// The program's input, if it was piped and not taken yet.
    pub(crate) fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.leader.stdin.take()
    }

    /// The program's output, if it was piped and not taken yet.
    pub(crate) fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.leader.stdout.take()
    }

    /// What the program says of errors, if it was piped and not taken yet.
    pub(crate) fn take_stderr(&mut self) -> Option<ChildStderr> {
        self.leader.stderr.take()
    }

    /// Whether the program itself has exited.
    pub(crate) fn has_exited(&self) -> bool {
        // SAFETY: the handle is open for as long as `leader` is held.
        unsafe { WaitForSingleObject(self.leader.as_raw_handle(), 0) == WAIT_OBJECT_0 }
    }

    /// Kills the program and what is left of its job, without waiting.
    pub(crate) fn kill(&mut self) {
        // SAFETY: the handle is this group's own.
        unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) };
    }

    /// Kills what is left of the job: how the program exited, if it had, or that it was killed.
    pub(crate) fn end(mut self) -> io::Result<ExitStatus> {
        self.kill();
        self.leader.wait()
    }
}

/// A new job whose processes end when its last handle is closed.
fn job() -> io::Result<OwnedHandle> {
    // SAFETY: no name and no access list: a job only this process knows.
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call succeeded, so the handle is open and nobody else's.
    let job = unsafe { OwnedHandle::from_raw_handle(job) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: the structure this class takes, by its size.
    let set = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if set == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

/// Lets the process `id`, started suspended, run. The standard library does not give out the handle of its first
/// thread, so the thread is found by its process.
fn resume(id: u32) -> io::Result<()> {
    // SAFETY: takes no pointers.
    let threads = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if threads == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call succeeded, so the handle is open and nobody else's.
    let threads = unsafe { OwnedHandle::from_raw_handle(threads) };
    let mut entry = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..THREADENTRY32::default()
    };
    // SAFETY: the entry says its own size.
    let mut found = unsafe { Thread32First(threads.as_raw_handle(), &raw mut entry) };
    while found != 0 {
        if entry.th32OwnerProcessID == id {
            // SAFETY: takes no pointers.
            let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
            if thread.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: the call succeeded, so the handle is open and nobody else's.
            let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
            // SAFETY: the handle is open and may resume the thread.
            if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                return Err(io::Error::last_os_error());
            }
            return Ok(());
        }
        // SAFETY: as above.
        found = unsafe { Thread32Next(threads.as_raw_handle(), &raw mut entry) };
    }
    Err(io::Error::other("the program has no thread to start"))
}

#[cfg(test)]
mod tests {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn a_program_ends_with_what_it_started() {
        // What the inner program started holds the output open: only its end closes it.
        let mut command = Command::new("cmd");
        command
            .args(["/c", "ping -n 60 127.0.0.1"])
            .stdout(Stdio::piped());
        let started = Instant::now();
        let mut group = Group::spawn(&mut command).unwrap();
        let mut out = group.take_stdout().unwrap();
        // It runs: something is written.
        let mut first = [0];
        io::Read::read_exact(&mut out, &mut first).unwrap();
        assert!(!group.has_exited());
        assert!(!group.end().unwrap().success());
        io::copy(&mut out, &mut io::sink()).unwrap();
        assert!(started.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn how_a_program_exited_is_told_and_a_dropped_group_leaves_nothing() {
        let mut quick = Group::spawn(Command::new("cmd").args(["/c", "exit 3"])).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while !quick.has_exited() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        quick.kill();
        assert_eq!(quick.end().unwrap().code(), Some(3));

        let mut command = Command::new("ping");
        command
            .args(["-n", "60", "127.0.0.1"])
            .stdout(Stdio::piped());
        let mut dropped = Group::spawn(&mut command).unwrap();
        let mut out = dropped.take_stdout().unwrap();
        // It runs: something is written.
        io::Read::read_exact(&mut out, &mut [0]).unwrap();
        assert!(!dropped.has_exited());
        let started = Instant::now();
        drop(dropped);
        io::copy(&mut out, &mut io::sink()).unwrap();
        assert!(started.elapsed() < Duration::from_secs(30));
    }
}
