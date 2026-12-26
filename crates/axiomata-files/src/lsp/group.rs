//! A program run in a process group of its own, ended with everything it started.
//!
//! A server is often a wrapper: a shell script or a `node` launcher that starts the real one. Killing the wrapper
//! alone leaves that running, and holding the pipes: whoever reads or writes them then waits for ever. What a program
//! puts into yet another group (rust-analyzer does so with `cargo`) is that program's to end.
//!
//! The price: a signal to the app's own group, a Ctrl-C in the terminal it was started from, no longer reaches these
//! programs. They end when the app ends them, or by themselves once the app is gone and their input with it.

use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus};

use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};

/// A running program and the process group it leads.
///
/// Its number stays its own, and so does the group's, until it is reaped, which only [`Group::end`] does: a signal
/// never reaches another process that was given the number since.
pub(crate) struct Group {
    leader: Child,
}

impl Group {
    /// Starts `command` as the leader of a new group.
    pub(crate) fn spawn(command: &mut Command) -> io::Result<Self> {
        let leader = command.process_group(0).spawn()?;
        Ok(Self { leader })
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

    /// The program's process, the group's number too.
    #[cfg(test)]
    pub(crate) fn id(&self) -> u32 {
        self.leader.id()
    }

    /// Whether the program itself has exited. It is not reaped by asking.
    pub(crate) fn has_exited(&self) -> bool {
        !matches!(self.look(), Ok(false) | Err(rustix::io::Errno::INTR))
    }

    /// Kills the program and what is left of its group, without waiting.
    pub(crate) fn kill(&mut self) {
        // Reaped by someone else (an app that ignores its children's ends): the number may be another's by now, so
        // nothing is signalled, and what is left of the group stays.
        if self.look() == Err(rustix::io::Errno::CHILD) {
            return;
        }
        // Fails when only the exited program itself is left, which is as well.
        let _ = kill_process_group(self.pid(), Signal::KILL);
        let _ = self.leader.kill();
    }

    /// Kills what is left of the group and reaps the program: how it exited, if it had, or that it was killed.
    pub(crate) fn end(mut self) -> io::Result<ExitStatus> {
        self.kill();
        self.leader.wait()
    }

    /// Whether the program waits to be reaped, leaving it so.
    fn look(&self) -> rustix::io::Result<bool> {
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        waitid(WaitId::Pid(self.pid()), options).map(|exited| exited.is_some())
    }

    fn pid(&self) -> Pid {
        Pid::from_child(&self.leader)
    }
}
