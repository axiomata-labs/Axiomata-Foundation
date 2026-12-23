//! Linux: the lock is a list of the few system calls a script's process needs (seccomp); every other one is refused.
//! It takes no helper program and no user namespace, which some distributions keep from programs.

use std::ffi::OsString;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

use libc::{c_long, sock_filter};

/// `AUDIT_ARCH_*` of the machine: a call by another one's numbers means something else.
#[cfg(target_arch = "x86_64")]
const MACHINE: u32 = 0xC000_003E;
#[cfg(target_arch = "aarch64")]
const MACHINE: u32 = 0xC000_00B7;

/// The instructions a filter is made of, and where it finds a call's number and machine.
const LOAD: u16 = (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16;
const AND: u16 = (libc::BPF_ALU | libc::BPF_AND | libc::BPF_K) as u16;
const IF_EQUAL: u16 = (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16;
const ANSWER: u16 = (libc::BPF_RET | libc::BPF_K) as u16;
const NUMBER_AT: u32 = 0;
const MACHINE_AT: u32 = 4;

const REFUSE: u32 = libc::SECCOMP_RET_ERRNO | libc::EPERM as u32;
/// "Not here": the C library then starts a thread by `clone`, whose flags a filter can read.
const ABSENT: u32 = libc::SECCOMP_RET_ERRNO | libc::ENOSYS as u32;

/// What half of an argument, masked, has to be.
#[derive(Clone, Copy)]
struct Half {
    at: u32,
    mask: u32,
    value: u32,
}

/// The low half of argument `index`: all of an `int`, and where the flags are. Both machines are little-endian.
const fn low(index: u32, mask: u32, value: u32) -> Half {
    Half {
        at: 16 + 8 * index,
        mask,
        value,
    }
}

/// Both halves of argument `index` are zero: a null pointer.
const fn null(index: u32) -> [Half; 2] {
    let half = low(index, u32::MAX, 0);
    [
        half,
        Half {
            at: half.at + 4,
            ..half
        },
    ]
}

/// The flags both C libraries start a thread with; musl adds one that means nothing any more. Any other `clone` could
/// make a process, or one that shares less than a thread.
const THREAD: Half = low(
    0,
    !(libc::CLONE_DETACHED as u32),
    (libc::CLONE_VM
        | libc::CLONE_FS
        | libc::CLONE_FILES
        | libc::CLONE_SIGHAND
        | libc::CLONE_THREAD
        | libc::CLONE_SYSVSEM
        | libc::CLONE_SETTLS
        | libc::CLONE_PARENT_SETTID
        | libc::CLONE_CHILD_CLEARTID) as u32,
);
/// Memory that is no program.
const NOT_RUN: Half = low(2, libc::PROT_EXEC as u32, 0);
/// Memory of this process's own, in pages of the usual size: [`memory`] sees no other once it is let go of or huge.
const OWN: Half = low(
    3,
    (MAP_TYPE | libc::MAP_HUGETLB) as u32,
    libc::MAP_PRIVATE as u32,
);
/// The bits of `mmap`'s flags that say whether memory is shared, of the system's headers.
const MAP_TYPE: libc::c_int = 0x0f;
/// One of the system's own clocks; the other numbers stand for the processor time of any process.
const SYSTEM_CLOCK: Half = low(0, !0x0f, 0);
/// A futex's operation without its two modifiers.
const FUTEX: u32 = !((libc::FUTEX_PRIVATE_FLAG | libc::FUTEX_CLOCK_REALTIME) as u32);

/// What a script's process may do once it is locked in: use the files it has open, take and give back memory, wait,
/// tell the time. A call stands here once for each of the ways it is allowed.
const ALLOWED: &[(c_long, &[Half])] = &[
    (libc::SYS_read, &[]),
    (libc::SYS_write, &[]),
    (libc::SYS_close, &[]),
    (libc::SYS_mmap, &[NOT_RUN, OWN]),
    (libc::SYS_mprotect, &[NOT_RUN]),
    (libc::SYS_mremap, &[]),
    (libc::SYS_munmap, &[]),
    (libc::SYS_madvise, &[]),
    (libc::SYS_brk, &[]),
    // Its other operations are none a lock of Rust's or a C library's needs, and have had holes.
    (libc::SYS_futex, &[low(1, FUTEX, libc::FUTEX_WAIT as u32)]),
    (libc::SYS_futex, &[low(1, FUTEX, libc::FUTEX_WAKE as u32)]),
    (
        libc::SYS_futex,
        &[low(1, FUTEX, libc::FUTEX_REQUEUE as u32)],
    ),
    (
        libc::SYS_futex,
        &[low(1, FUTEX, libc::FUTEX_WAIT_BITSET as u32)],
    ),
    (
        libc::SYS_futex,
        &[low(1, FUTEX, libc::FUTEX_WAKE_BITSET as u32)],
    ),
    (libc::SYS_nanosleep, &[]),
    (libc::SYS_clock_nanosleep, &[SYSTEM_CLOCK]),
    (libc::SYS_restart_syscall, &[]),
    (libc::SYS_sched_yield, &[]),
    (libc::SYS_clock_gettime, &[SYSTEM_CLOCK]),
    (libc::SYS_clock_getres, &[SYSTEM_CLOCK]),
    (libc::SYS_gettimeofday, &[]),
    (libc::SYS_getrandom, &[]),
    (libc::SYS_getpid, &[]),
    (libc::SYS_gettid, &[]),
    (libc::SYS_getppid, &[]),
    // About this process only, and its limits are only read.
    (libc::SYS_sched_getaffinity, &[low(0, u32::MAX, 0)]),
    (
        libc::SYS_prlimit64,
        &[low(0, u32::MAX, 0), null(2)[0], null(2)[1]],
    ),
    // What a thread sets up for itself.
    (libc::SYS_rt_sigprocmask, &[]),
    (libc::SYS_sigaltstack, &[]),
    // The way back from a signal's handler, should a library of the app's have set one before `main`.
    (libc::SYS_rt_sigreturn, &[]),
    (libc::SYS_set_robust_list, &[]),
    (libc::SYS_rseq, &[]),
    (libc::SYS_exit, &[]),
    (libc::SYS_exit_group, &[]),
];

/// What it may do on top of that until its own threads run ([`no_more_threads`]): start them, and tighten the lock.
const UNTIL_SETTLED: &[(c_long, &[Half])] = &[
    (libc::SYS_clone, &[THREAD]),
    (
        libc::SYS_seccomp,
        &[
            low(0, u32::MAX, libc::SECCOMP_SET_MODE_FILTER),
            low(1, u32::MAX, libc::SECCOMP_FILTER_FLAG_TSYNC as u32),
        ],
    ),
];

/// The filter that allows `calls` and nothing else.
fn filter<'a>(calls: impl IntoIterator<Item = &'a (c_long, &'a [Half])>) -> Vec<sock_filter> {
    let step = |code, jt, jf, k| sock_filter { code, jt, jf, k };
    let mut steps = vec![
        step(LOAD, 0, 0, MACHINE_AT),
        step(IF_EQUAL, 1, 0, MACHINE),
        step(ANSWER, 0, 0, libc::SECCOMP_RET_KILL_PROCESS),
        step(LOAD, 0, 0, NUMBER_AT),
        step(IF_EQUAL, 0, 1, libc::SYS_clone3 as u32),
        step(ANSWER, 0, 0, ABSENT),
    ];
    for (number, halves) in calls {
        // Each half takes three steps; behind them stand the "yes" and the way on to the next call.
        let mut left = 3 * halves.len() as u8;
        steps.push(step(IF_EQUAL, 0, left + 2, *number as u32));
        for half in *halves {
            left -= 3;
            steps.extend([
                step(LOAD, 0, 0, half.at),
                step(AND, 0, 0, half.mask),
                step(IF_EQUAL, 0, left + 1, half.value),
            ]);
        }
        steps.push(step(ANSWER, 0, 0, libc::SECCOMP_RET_ALLOW));
        steps.push(step(LOAD, 0, 0, NUMBER_AT));
    }
    steps.push(step(ANSWER, 0, 0, REFUSE));
    steps
}

/// Puts `steps` on every thread of this process, for good; of several filters the strictest answer counts.
fn load(mut steps: Vec<sock_filter>) -> io::Result<()> {
    let program = libc::sock_fprog {
        len: steps.len() as u16,
        filter: steps.as_mut_ptr(),
    };
    // SAFETY: the program and its steps live through the call, which copies them.
    let answer = unsafe {
        libc::syscall(
            libc::SYS_seccomp,
            libc::SECCOMP_SET_MODE_FILTER,
            libc::SECCOMP_FILTER_FLAG_TSYNC,
            &raw const program,
        )
    };
    match answer {
        0 => Ok(()),
        -1 => Err(io::Error::last_os_error()),
        thread => Err(io::Error::other(format!(
            "thread {thread} has a lock of its own"
        ))),
    }
}

/// Whether scripts can be locked in on this system: whether its kernel knows such filters.
pub(crate) fn supported() -> bool {
    let strictest = libc::SECCOMP_RET_KILL_PROCESS;
    // SAFETY: the call only reads the number it is given.
    unsafe {
        libc::syscall(
            libc::SYS_seccomp,
            libc::SECCOMP_GET_ACTION_AVAIL,
            0,
            &raw const strictest,
        ) == 0
    }
}

/// Whether this process runs in a sandbox that keeps another from being locked in: here one lock goes into another.
pub(crate) fn sandboxed() -> bool {
    false
}

/// This process's own program, as it runs: also after an update has put another in its place.
pub(crate) fn program() -> Option<PathBuf> {
    let running = PathBuf::from("/proc/self/exe");
    running.exists().then_some(running)
}

/// The arguments this process was started with. Before `main` only glibc hands them to Rust; with musl there are none
/// yet, not even the program's name.
pub(crate) fn arguments() -> Vec<OsString> {
    let known: Vec<_> = std::env::args_os().collect();
    if !known.is_empty() {
        return known;
    }
    let line = std::fs::read("/proc/self/cmdline").unwrap_or_default();
    line.split_inclusive(|byte| *byte == 0)
        .map(|argument| {
            OsString::from_vec(argument.strip_suffix(&[0]).unwrap_or(argument).to_vec())
        })
        .collect()
}

/// Locks this process in, for good: from here on it can compute, and use what it has open.
pub(crate) fn lock_in() -> Result<(), String> {
    // Should the machine run out of memory all the same, the system ends the script first, not the app. Only a wish:
    // where it cannot be written, the host's own bound holds.
    let _ = std::fs::write("/proc/self/oom_score_adj", "1000");
    // SAFETY: both only take plain numbers. No right comes with a program it starts, which the filter asks for, and no
    // image of its memory goes to a collector of crashes, which the limit on the image's size does not keep it from. A
    // huge page given back but for a small part stays taken as a whole, and [`memory`] sees only the part.
    let given_up = unsafe {
        libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) == 0
            && libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) == 0
            && libc::prctl(libc::PR_SET_THP_DISABLE, 1, 0, 0, 0) == 0
    };
    let locked = if given_up {
        load(filter(ALLOWED.iter().chain(UNTIL_SETTLED)))
    } else {
        Err(io::Error::last_os_error())
    };
    locked.map_err(|err| format!("it could not be locked in: {err}"))
}

/// From here on this process starts no thread either: each takes memory of the kernel's that [`memory`] does not see,
/// and one of the numbers all the user's programs share.
pub(crate) fn no_more_threads() -> Result<(), String> {
    load(filter(ALLOWED)).map_err(|err| format!("its lock could not be tightened: {err}"))
}

/// The memory a process this one started takes, with what was swapped out and the tables that hold it: 0 once it has
/// ended, nothing if the system hides it. Its number must still be its own: not reaped yet.
pub(crate) fn memory(process: u32) -> Option<u64> {
    let taken = memory_told_in(&format!("/proc/{process}/status"))?;
    if taken > 0 {
        return Some(taken);
    }
    // Its first thread has ended, but the others may go on: they share the memory, and each tells all of it.
    let threads = std::fs::read_dir(format!("/proc/{process}/task")).ok();
    let told = threads
        .into_iter()
        .flatten()
        .filter_map(|thread| memory_told_in(&format!("{}/status", thread.ok()?.path().display())));
    Some(told.max().unwrap_or(0))
}

/// The memory one of the system's `status` files tells of, in bytes; 0 if it names none.
fn memory_told_in(file: &str) -> Option<u64> {
    let status = std::fs::read_to_string(file).ok()?;
    let kilobytes = |line: &str| {
        let (name, amount) = line.split_once(':')?;
        matches!(name, "VmRSS" | "VmSwap" | "VmPTE").then_some(())?;
        amount.trim().strip_suffix(" kB")?.parse::<u64>().ok()
    };
    Some(status.lines().filter_map(kilobytes).sum::<u64>() * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `steps` answer to a call, as the kernel runs them.
    fn answer(steps: &[sock_filter], machine: u32, number: c_long, arguments: [u64; 6]) -> u32 {
        let mut call = vec![number as u32, machine, 0, 0];
        call.extend(
            arguments
                .iter()
                .flat_map(|a| [*a as u32, (*a >> 32) as u32]),
        );
        let (mut held, mut at) = (0, 0);
        loop {
            let step = steps[at];
            at += 1;
            match step.code {
                LOAD => held = call[step.k as usize / 4],
                AND => held &= step.k,
                IF_EQUAL => at += usize::from(if held == step.k { step.jt } else { step.jf }),
                ANSWER => return step.k,
                other => panic!("instruction {other:#x}"),
            }
        }
    }

    #[test]
    fn the_filter_allows_what_is_listed_and_nothing_else() {
        const YES: u32 = libc::SECCOMP_RET_ALLOW;
        const PRIVATE: u64 = libc::FUTEX_PRIVATE_FLAG as u64;
        let (glibc, musl) = (0x003d_0f00, 0x007d_0f00);
        let first = filter(ALLOWED.iter().chain(UNTIL_SETTLED));
        let settled = filter(ALLOWED);
        let cases: &[(c_long, [u64; 6], u32, u32)] = &[
            (libc::SYS_read, [9, 9, 9, 9, 9, 9], YES, YES),
            (libc::SYS_exit_group, [0; 6], YES, YES),
            (libc::SYS_openat, [0; 6], REFUSE, REFUSE),
            (libc::SYS_socket, [1, 1, 0, 0, 0, 0], REFUSE, REFUSE),
            (libc::SYS_execve, [0; 6], REFUSE, REFUSE),
            (libc::SYS_ptrace, [0; 6], REFUSE, REFUSE),
            (libc::SYS_io_uring_setup, [0; 6], REFUSE, REFUSE),
            (libc::SYS_mmap, [0, 1, 3, 0x22, 0, 0], YES, YES),
            (libc::SYS_mmap, [0, 1, 7, 0x22, 0, 0], REFUSE, REFUSE),
            // Shared, shared in its other spelling, droppable, huge.
            (libc::SYS_mmap, [0, 1, 3, 0x21, 0, 0], REFUSE, REFUSE),
            (libc::SYS_mmap, [0, 1, 3, 0x23, 0, 0], REFUSE, REFUSE),
            (libc::SYS_mmap, [0, 1, 3, 0x28, 0, 0], REFUSE, REFUSE),
            (libc::SYS_mmap, [0, 1, 3, 0x4_0022, 0, 0], REFUSE, REFUSE),
            (libc::SYS_clock_gettime, [7, 0, 0, 0, 0, 0], YES, YES),
            (
                libc::SYS_clock_gettime,
                [-6_i64 as u64, 0, 0, 0, 0, 0],
                REFUSE,
                REFUSE,
            ),
            (libc::SYS_mprotect, [0, 1, 5, 0, 0, 0], REFUSE, REFUSE),
            (libc::SYS_futex, [0, PRIVATE, 0, 0, 0, 0], YES, YES),
            (
                libc::SYS_futex,
                [0, 9 | PRIVATE | 256, 0, 0, 0, 0],
                YES,
                YES,
            ),
            (libc::SYS_futex, [0, 6, 0, 0, 0, 0], REFUSE, REFUSE),
            (libc::SYS_prlimit64, [0, 7, 0, 1, 0, 0], YES, YES),
            (libc::SYS_prlimit64, [0, 7, 1, 0, 0, 0], REFUSE, REFUSE),
            (
                libc::SYS_prlimit64,
                [0, 7, 1 << 32, 0, 0, 0],
                REFUSE,
                REFUSE,
            ),
            (libc::SYS_prlimit64, [1, 7, 0, 0, 0, 0], REFUSE, REFUSE),
            (libc::SYS_clone, [glibc, 0, 0, 0, 0, 0], YES, REFUSE),
            (libc::SYS_clone, [musl, 0, 0, 0, 0, 0], YES, REFUSE),
            (libc::SYS_clone, [17, 0, 0, 0, 0, 0], REFUSE, REFUSE),
            (
                libc::SYS_clone,
                [glibc | 0x1000_0000, 0, 0, 0, 0, 0],
                REFUSE,
                REFUSE,
            ),
            (libc::SYS_clone3, [0; 6], ABSENT, ABSENT),
            (libc::SYS_seccomp, [1, 1, 0, 0, 0, 0], YES, REFUSE),
            (libc::SYS_seccomp, [1, 9, 0, 0, 0, 0], REFUSE, REFUSE),
            // The same calls by x86_64's other numbers.
            (0x4000_0000 | libc::SYS_read, [0; 6], REFUSE, REFUSE),
        ];
        for (number, arguments, before, after) in cases {
            let answers = [&first, &settled].map(|f| answer(f, MACHINE, *number, *arguments));
            assert_eq!(answers, [*before, *after], "{number} {arguments:x?}");
        }
        let foreign = answer(&first, 0x4000_0003, libc::SYS_read, [0; 6]);
        assert_eq!(foreign, libc::SECCOMP_RET_KILL_PROCESS);
    }

    #[test]
    fn a_process_has_memory_until_it_ends_and_one_that_is_not_there_has_none_to_tell_of() {
        assert!(memory(std::process::id()).is_some_and(|taken| taken > 100 * 1024));
        let mut ended = std::process::Command::new("/bin/true").spawn().unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while memory(ended.id()) != Some(0) {
            assert!(
                std::time::Instant::now() < until,
                "ended, but not waited for"
            );
        }
        ended.wait().unwrap();
        assert_eq!(memory(u32::MAX), None);
    }
}
