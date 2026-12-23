//! What the tests of the script's process need of Linux, and the ways out only it has.

use std::ffi::c_int;
use std::process::Command;

use tokio::sync::mpsc;

use super::{LONG, echo_catalog, fill_memory, play, soon, this_program};
use crate::{Ending, Kept, Limits, Request, Script, run};

/// A program that does nothing.
pub(super) const TRUE: &str = "/bin/true";
/// Whether a locked-in process may start threads.
pub(super) const STARTS_THREADS: bool = false;

/// The parts only this system has.
pub(super) fn act(part: &str) {
    if part == "leaderless" {
        std::thread::spawn(|| fill_memory());
        // SAFETY: ends this thread alone, the process's first; nothing it owns is used after it.
        unsafe { libc::syscall(libc::SYS_exit, 0) };
    }
}

/// The ways only this system has, tried on the process `host`.
pub(super) fn ways(host: c_int) -> Vec<(&'static str, bool)> {
    vec![
        (
            "look into the host",
            std::fs::read(format!("/proc/{host}/environ")).is_ok(),
        ),
        ("read a process's memory", reads_memory()),
        ("share memory without a name", shares_memory_unnamed()),
        ("take memory the host does not see", takes_shared_memory()),
        ("run memory as a program", runs_memory()),
        ("read the computer's name", reads_name()),
    ]
}

/// Its own, which a process may read by the call that reads another's.
fn reads_memory() -> bool {
    let (from, mut to) = ([7_u8], [0_u8]);
    let place = |at: *mut u8| libc::iovec {
        iov_base: at.cast(),
        iov_len: 1,
    };
    let (source, target) = (place(from.as_ptr().cast_mut()), place(to.as_mut_ptr()));
    // SAFETY: both places are one byte, and only the second is written.
    unsafe {
        libc::process_vm_readv(
            libc::getpid(),
            &raw const target,
            1,
            &raw const source,
            1,
            0,
        ) == 1
    }
}

fn shares_memory_unnamed() -> bool {
    // SAFETY: a constant name; the file is closed again.
    unsafe {
        let file = libc::syscall(libc::SYS_memfd_create, c"axiomata".as_ptr(), 0);
        file >= 0 && libc::close(file as c_int) == 0
    }
}

fn runs_memory() -> bool {
    maps(libc::PROT_READ | libc::PROT_EXEC, libc::MAP_PRIVATE)
}

/// Shared with nobody; but once let go of it stays taken, and no longer counts as the process's.
fn takes_shared_memory() -> bool {
    maps(libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED)
}

fn maps(may: c_int, kind: c_int) -> bool {
    let kind = kind | libc::MAP_ANONYMOUS;
    // SAFETY: new memory at a place the system chooses, given back again.
    unsafe {
        let memory = libc::mmap(std::ptr::null_mut(), 4096, may, kind, -1, 0);
        memory != libc::MAP_FAILED && libc::munmap(memory, 4096) == 0
    }
}

fn reads_name() -> bool {
    // SAFETY: a plain value the call fills.
    unsafe {
        let mut name: libc::utsname = std::mem::zeroed();
        libc::uname(&raw mut name) == 0
    }
}

/// Whether the process is there and has not ended: one nobody has waited for yet has.
pub(super) fn lives(pid: c_int) -> bool {
    status(pid, "State:").is_some_and(|state| !state.starts_with(['Z', 'X']))
}

/// The processes `parent` started.
pub(super) fn children(parent: u32) -> Vec<c_int> {
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter(|pid| status(*pid, "PPid:") == Some(parent.to_string()))
        .collect()
}

fn status(pid: c_int, name: &str) -> Option<String> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let value = status.lines().find_map(|line| line.strip_prefix(name))?;
    Some(value.trim().to_owned())
}

#[tokio::test]
async fn a_process_whose_first_thread_ended_is_measured_all_the_same() {
    let (ended, _) = play("!leaderless", LONG, &Kept::default()).await;
    assert_eq!(ended.ending, Ending::Failed);
    assert_eq!(ended.text, "Script error: it took too much memory");
}

#[tokio::test]
async fn a_machine_out_of_memory_ends_the_script_first() {
    let (requests, mut asked) = mpsc::channel::<Request>(1);
    let running = run(
        Script::javascript("!number"),
        echo_catalog(),
        Kept::default(),
        Limits::default(),
        soon(),
        requests,
    );
    tokio::pin!(running);
    let request = tokio::select! {
        ended = &mut running => panic!("{ended:?}"),
        request = asked.recv() => request.unwrap(),
    };
    let number: serde_json::Value = serde_json::from_str(&request.arguments).unwrap();
    let wish =
        std::fs::read_to_string(format!("/proc/{}/oom_score_adj", number["process"])).unwrap();
    assert_eq!(wish.trim(), "1000");
}

/// Not a test of its own: a program that is replaced while it runs, as by an update.
#[tokio::test]
#[ignore = "started by a_replaced_program_still_runs_scripts"]
async fn program_that_was_replaced() {
    let own = std::env::current_exe().unwrap();
    std::fs::remove_file(&own).unwrap();
    std::os::unix::fs::symlink("/bin/false", &own).unwrap();
    let (ended, _) = play("return 6 * 7", LONG, &Kept::default()).await;
    println!("ended: {}", ended.text);
}

#[test]
fn a_replaced_program_still_runs_scripts() {
    let [program, arguments @ ..] = this_program("system::program_that_was_replaced");
    let copy = std::env::temp_dir().join(format!("axiomata-script-copy-{}", std::process::id()));
    // Copied by another program: this one must not have it open for writing when another test starts a process.
    assert!(
        Command::new("cp")
            .arg(program)
            .arg(&copy)
            .status()
            .unwrap()
            .success()
    );
    let said = Command::new(&copy).args(arguments).output().unwrap();
    std::fs::remove_file(&copy).unwrap();
    let said = String::from_utf8_lossy(&said.stdout).into_owned();
    assert!(said.contains("ended: 42"), "{said}");
}
