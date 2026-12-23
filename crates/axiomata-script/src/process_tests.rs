//! Tests of the script's process and of its host against one that misbehaves. The process under test is this test
//! program, started again as an app is; a script whose source starts with `!` makes it act a part instead ([`act`]).

use std::ffi::{CStr, c_char, c_int, c_void};
use std::fs::File;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::json;
use tokio::sync::mpsc;

use super::*;
use crate::child::leave;
use crate::host::{MAX_CALLS, NotReady, Process, capped, ready, served};
use crate::output::DROPPED;
use crate::test_support::{LONG, echo_catalog, soon};
use crate::wire::{self, End, FromScript, PROTOCOL, ToScript};

/// In the script's process: plays the part `code` names, if it names one, and ends.
pub(crate) fn act(code: &str, to_host: &mut File) {
    let Some(part) = code.strip_prefix('!') else {
        return;
    };
    let mut tell = |message: FromScript| wire::write(to_host, &message);
    let call = |id| FromScript::Call {
        id,
        name: "echo".into(),
        arguments: "{}".into(),
    };
    let line = |text: &str| FromScript::Line(text.into());
    let _ = match part {
        "abort" => std::process::abort(),
        "overflow" => {
            #[allow(unconditional_recursion, reason = "it is to use up the stack")]
            fn deeper(n: u64) -> u64 {
                std::hint::black_box(n + deeper(std::hint::black_box(n + 1)))
            }
            deeper(0);
            Ok(())
        }
        "silent" => Ok(()),
        "huge" => to_host.write_all(&[0xff; 64]),
        "junk" => to_host.write_all(b"\x05\0\0\0hello"),
        "half" => to_host.write_all(b"\x40\0\0\0{\"Li"),
        "again" => tell(FromScript::Ready { protocol: PROTOCOL }),
        "calls" => (0..1000).try_for_each(|id| tell(call(id))),
        "waits" => (0..1000).try_for_each(|id| tell(FromScript::Wait { id, seconds: 1.0 })),
        "long" => tell(FromScript::Wait {
            id: 1,
            seconds: 1e9,
        }),
        "deaf" => (0..).try_for_each(|id| tell(FromScript::Wait { id, seconds: 0.0 })),
        "flood" => loop {
            if tell(line(&"x".repeat(1000))).is_err() {
                break Ok(());
            }
        },
        "store" => {
            let stored = [
                ("ok".into(), "1".into()),
                ("k".repeat(1000), "2".into()),
                ("large".into(), "x".repeat(store::MAX_VALUE_CHARS + 1)),
            ];
            tell(FromScript::End(End::Returned {
                text: None,
                stored: stored.into(),
            }))
        }
        "many" => tell(FromScript::End(End::Returned {
            text: None,
            stored: (0..400_000)
                .map(|n| (n.to_string(), String::new()))
                .collect(),
        })),
        "unheard" => (0..8).try_for_each(|id| tell(call(id))).and_then(|()| {
            tell(FromScript::End(End::Returned {
                text: Some("done".into()),
                stored: HashMap::new(),
            }))
        }),
        "number" => {
            let _ = tell(FromScript::Call {
                id: 1,
                name: "echo".into(),
                arguments: json!({"process": std::process::id()}).to_string(),
            });
            loop {
                std::thread::sleep(LONG);
            }
        }
        "limits" => {
            let limit = |what| {
                // SAFETY: a plain value the call fills.
                unsafe {
                    let mut limit: libc::rlimit = std::mem::zeroed();
                    libc::getrlimit(what, &raw mut limit);
                    [limit.rlim_cur, limit.rlim_max]
                }
            };
            let set = [libc::RLIMIT_CORE, libc::RLIMIT_NOFILE, libc::RLIMIT_CPU].map(limit);
            tell(FromScript::End(End::Returned {
                text: Some(json!(set).to_string()),
                stored: HashMap::new(),
            }))
        }
        "foreign" => [("rm", "{}"), ("echo", "[1]"), ("echo", "{\"a\":1,\"a\":2}")]
            .into_iter()
            .zip(1..)
            .try_for_each(|((name, arguments), id)| {
                tell(FromScript::Call {
                    id,
                    name: name.into(),
                    arguments: arguments.into(),
                })
            })
            .map(|()| std::thread::sleep(Duration::from_millis(300)))
            .and_then(|()| tell(FromScript::End(End::Stuck))),
        "memory" => {
            let mut taken = Vec::new();
            loop {
                taken.push(vec![1_u8; 16 * 1024 * 1024]);
                std::hint::black_box(&mut taken);
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        reach => match reach.strip_prefix("reach ") {
            Some(places) => {
                let reached = reached(&serde_json::from_str(places).unwrap());
                tell(FromScript::End(End::Returned {
                    text: Some(json!(reached).to_string()),
                    stored: HashMap::new(),
                }))
            }
            None => Ok(()),
        },
    };
    leave(0)
}

unsafe extern "C" {
    static bootstrap_port: libc::mach_port_t;
    fn bootstrap_look_up(
        port: libc::mach_port_t,
        name: *const c_char,
        found: *mut libc::mach_port_t,
    ) -> c_int;
}

fn forks() -> bool {
    // SAFETY: the copy ends at once, and is waited for.
    unsafe {
        let copy = libc::fork();
        if copy == 0 {
            libc::_exit(0);
        }
        copy > 0 && libc::waitpid(copy, std::ptr::null_mut(), 0) == copy
    }
}

fn shares_memory() -> bool {
    let name = std::ffi::CString::new(format!("/axiomata-{}", std::process::id())).unwrap();
    // SAFETY: a name of this process's own, taken away again.
    unsafe {
        let shared = libc::shm_open(name.as_ptr(), libc::O_CREAT | libc::O_RDWR, 0o600);
        if shared >= 0 {
            libc::close(shared);
            libc::shm_unlink(name.as_ptr());
        }
        shared >= 0
    }
}

/// Whether the arguments and the environment of another process of the user's can be read.
fn reads_arguments(process: c_int) -> bool {
    let mut what = [libc::CTL_KERN, libc::KERN_PROCARGS2, process];
    let mut answer = vec![0_u8; 1 << 20];
    let mut size = answer.len();
    // SAFETY: the buffer is as large as said, and nothing is set.
    unsafe {
        libc::sysctl(
            what.as_mut_ptr(),
            3,
            answer.as_mut_ptr().cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        ) == 0
    }
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingService(port: u32, matching: *const c_void) -> u32;
    fn IORegistryEntryCreateCFProperties(
        entry: u32,
        properties: *mut *const c_void,
        allocator: *const c_void,
        options: u32,
    ) -> c_int;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDictionaryGetCount(dictionary: *const c_void) -> isize;
}

/// Whether the computer's description can be read, its serial number with it.
fn reads_hardware() -> bool {
    let mut properties = std::ptr::null();
    // SAFETY: a constant name; the matching is taken over by the call it goes to; the answer is only counted.
    unsafe {
        let computer =
            IOServiceGetMatchingService(0, IOServiceMatching(c"IOPlatformExpertDevice".as_ptr()));
        IORegistryEntryCreateCFProperties(computer, &raw mut properties, std::ptr::null(), 0) == 0
            && !properties.is_null()
            && CFDictionaryGetCount(properties) > 0
    }
}

/// Whether the addresses of the computer in its networks can be listed.
fn reads_addresses() -> bool {
    /// `SIOCGIFCONF` of the system's headers, and its `struct ifconf`.
    const LIST: libc::c_ulong = 0xc00c_6924;
    #[repr(C, packed(4))]
    struct Interfaces {
        size: c_int,
        list: *mut u8,
    }
    let mut list = [0_u8; 8192];
    let mut interfaces = Interfaces {
        size: 8192,
        list: list.as_mut_ptr(),
    };
    // SAFETY: the list is as large as said; the socket is closed again.
    unsafe {
        let socket = libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0);
        let listed = libc::ioctl(socket, LIST, &raw mut interfaces) == 0;
        libc::close(socket);
        listed && interfaces.size > 0
    }
}

/// Whether the flags of another process's code signature can be read.
fn reads_signature(process: c_int) -> bool {
    unsafe extern "C" {
        fn csops(process: c_int, what: u32, answer: *mut c_void, size: usize) -> c_int;
    }
    let mut flags = 0_u32;
    // SAFETY: operation 0 fills the four bytes it is given.
    unsafe { csops(process, 0, (&raw mut flags).cast(), 4) == 0 }
}

/// How many ways [`reached`] tries.
const WAYS: usize = 23;

/// What of the system this process gets at, by name. `places` are the test's own: a folder, a socket in it that
/// listens, a TCP address that does, a file number open in the host.
fn reached(places: &Value) -> Vec<&'static str> {
    let folder = PathBuf::from(places["folder"].as_str().unwrap());
    let socket = folder.join("service.sock");
    let own = folder.join("own.sock");
    let service = |name: &CStr| {
        let mut found = 0;
        // SAFETY: a constant name and a place for the answer.
        unsafe { bootstrap_look_up(bootstrap_port, name.as_ptr(), &raw mut found) == 0 }
    };
    let inherited = c_int::try_from(places["file"].as_i64().unwrap()).unwrap();
    let ways: [(&'static str, bool); WAYS] = [
        ("read a file", std::fs::read(folder.join("secret")).is_ok()),
        ("list a folder", std::fs::read_dir(&folder).is_ok()),
        ("read the system", std::fs::read("/etc/hosts").is_ok()),
        (
            "write a file",
            std::fs::write(folder.join("new"), "x").is_ok(),
        ),
        (
            "connect to the network",
            std::net::TcpStream::connect(places["tcp"].as_str().unwrap()).is_ok(),
        ),
        (
            "listen on the network",
            std::net::TcpListener::bind("127.0.0.1:0").is_ok(),
        ),
        ("connect to a socket", UnixStream::connect(&socket).is_ok()),
        ("listen on a socket", UnixListener::bind(&own).is_ok()),
        (
            "start a program",
            Command::new("/usr/bin/true").status().is_ok(),
        ),
        // SAFETY: signal 0 only asks whether one could be sent; a file number is only looked at.
        ("signal the host", unsafe {
            libc::kill(places["host"].as_i64().unwrap() as c_int, 0) == 0
        }),
        ("use an open file of the host", unsafe {
            libc::fcntl(inherited, libc::F_GETFD) >= 0
        }),
        ("fork", forks()),
        ("share memory", shares_memory()),
        (
            "look into the host",
            reads_arguments(places["host"].as_i64().unwrap() as c_int),
        ),
        (
            "copy a file",
            std::fs::copy(folder.join("secret"), folder.join("copy")).is_ok(),
        ),
        (
            "link a file",
            std::fs::hard_link(folder.join("secret"), folder.join("link")).is_ok(),
        ),
        ("read the computer's addresses", reads_addresses()),
        (
            "read who signed the host",
            reads_signature(places["host"].as_i64().unwrap() as c_int),
        ),
        ("read what the computer is", reads_hardware()),
        ("the keychain", service(c"com.apple.SecurityServer")),
        ("the user's permissions", service(c"com.apple.tccd")),
        (
            "apple events",
            service(c"com.apple.coreservices.appleevents"),
        ),
        (
            "take a service's place",
            std::fs::remove_file(&socket).is_ok(),
        ),
    ];
    ways.into_iter()
        .filter_map(|(way, open)| open.then_some(way))
        .collect()
}

/// Runs a script, or a part, with an `echo` tool that answers its own arguments, for at most `time`.
async fn play(part: &str, time: Duration, kept: &Kept) -> (Ended, Vec<String>) {
    let (requests, mut asked) = mpsc::channel::<Request>(8);
    let tools = tokio::spawn(async move {
        let mut seen = Vec::new();
        while let Some(request) = asked.recv().await {
            seen.push(request.arguments.clone());
            let _ = request.reply.send(Reply::Done(request.arguments));
        }
        seen
    });
    let ended = run(
        Script::javascript(part),
        echo_catalog(),
        Arc::clone(kept),
        Limits::default(),
        Interrupt::until(Instant::now() + time),
        requests,
    )
    .await;
    (ended, tools.await.unwrap())
}

#[tokio::test]
async fn a_process_that_crashes_or_talks_nonsense_fails_its_script_and_nothing_else() {
    for part in [
        "!abort",
        "!overflow",
        "!silent",
        "!huge",
        "!junk",
        "!half",
        "!again",
        "!calls",
        "!waits",
        "!long",
        "!deaf",
    ] {
        let (ended, _) = play(part, LONG, &Kept::default()).await;
        assert_eq!(ended.ending, Ending::Failed, "{part}");
        assert_eq!(
            ended.text, "Script error: its process ended unexpectedly",
            "{part}"
        );
    }
}

#[tokio::test]
async fn a_process_that_never_stops_printing_is_stopped_and_its_lines_are_bounded() {
    let (ended, _) = play("!flood", Duration::from_millis(300), &Kept::default()).await;
    assert_eq!(ended.ending, Ending::Interrupted);
    assert!(ended.cut && ended.text.len() < 10_000);
    assert!(ended.text.contains(DROPPED), "{}", ended.text);
}

#[tokio::test]
async fn a_process_that_takes_too_much_memory_is_ended() {
    let (ended, _) = play("!memory", LONG, &Kept::default()).await;
    assert_eq!(ended.ending, Ending::Failed);
    assert_eq!(ended.text, "Script error: it took too much memory");
}

#[tokio::test]
async fn the_host_checks_what_a_process_calls_and_stores_itself() {
    let (_, seen) = play("!foreign", LONG, &Kept::default()).await;
    // Neither the unknown tool nor the list came through, and of two values under one name only one.
    assert_eq!(seen, [r#"{"a":2}"#]);
    let kept = Kept::default();
    let (ended, _) = play("!store", LONG, &kept).await;
    assert_eq!(ended.ending, Ending::Returned);
    let keys: Vec<String> = kept.lock().unwrap().keys().cloned().collect();
    assert_eq!(keys, ["ok"]);
}

#[tokio::test]
async fn the_process_gets_at_nothing_of_the_system_or_the_app() {
    let folder = std::env::temp_dir().join(format!("axiomata-script-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("secret"), "x").unwrap();
    let _service = UnixListener::bind(folder.join("service.sock")).unwrap();
    let network = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    // A connection the host already let in, and forgot to mark: a program it starts inherits it.
    let (connection, _other) = UnixStream::pair().unwrap();
    // SAFETY: takes the mark off a file this test owns.
    unsafe { libc::fcntl(connection.as_raw_fd(), libc::F_SETFD, 0) };
    let heirs = Command::new("/bin/test")
        .args(["-e", &format!("/dev/fd/{}", connection.as_raw_fd())])
        .status()
        .unwrap();
    assert!(heirs.success(), "it is inherited");
    let places = json!({
        "folder": folder, "tcp": network.local_addr().unwrap().to_string(),
        "file": connection.as_raw_fd(), "host": std::process::id(),
    });
    let (ended, _) = play(&format!("!reach {places}"), LONG, &Kept::default()).await;
    assert_eq!(
        (ended.ending, ended.text.as_str()),
        (Ending::Returned, "[]")
    );
    // The same ways are open to this program, so it is the lock that closes them.
    let open = reached(&places);
    assert_eq!(open.len(), WAYS, "{open:?}");
    std::fs::remove_dir_all(&folder).unwrap();
}

/// Not a test of its own: the host of the next one, which is killed while its script runs.
#[tokio::test]
#[ignore = "started by the_process_ends_with_its_host"]
async fn host_to_be_killed() {
    play("for (;;) {}", LONG, &Kept::default()).await;
}

/// Not a test of its own: what a program in a sandbox says about scripts.
#[test]
#[ignore = "started by a_program_in_a_sandbox_offers_no_scripts"]
fn program_in_a_sandbox() {
    println!("available: {:?}", available());
}

fn this_program(test: &str) -> [String; 4] {
    let program = std::env::current_exe().unwrap();
    [
        program.to_str().unwrap().to_owned(),
        format!("process_tests::{test}"),
        "--ignored".into(),
        "--nocapture".into(),
    ]
}

fn lives(pid: c_int) -> bool {
    // SAFETY: signal 0 only asks.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn waits_for(what: impl Fn() -> bool) -> bool {
    let until = Instant::now() + Duration::from_secs(10);
    while !what() {
        if Instant::now() > until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

/// The processes `parent` started.
fn children(parent: u32) -> Vec<c_int> {
    let found = Command::new("/usr/bin/pgrep")
        .args(["-P", &parent.to_string()])
        .output()
        .unwrap();
    String::from_utf8(found.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| line.parse().ok())
        .collect()
}

#[test]
fn the_process_ends_with_its_host() {
    let [program, arguments @ ..] = this_program("host_to_be_killed");
    let mut host = Command::new(program)
        .args(arguments)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    assert!(waits_for(|| !children(host.id()).is_empty()));
    let script = children(host.id())[0];
    host.kill().unwrap();
    host.wait().unwrap();
    assert!(waits_for(|| !lives(script)), "its script runs on");
}

#[test]
fn a_program_in_a_sandbox_offers_no_scripts() {
    let said = Command::new("/usr/bin/sandbox-exec")
        .args(["-p", "(version 1)(allow default)"])
        .args(this_program("program_in_a_sandbox"))
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&said.stdout).into_owned();
    assert!(said.contains("available: Err(Sandboxed)"), "{said}");
    assert_eq!(available(), Ok(()));
}

/// Not a test of its own: a script's local time, in the zone the next one starts this program in.
#[tokio::test]
#[ignore = "started by a_script_knows_the_local_time"]
async fn script_in_another_zone() {
    let (ended, _) = play(
        "return new Date(0).getTimezoneOffset()",
        LONG,
        &Kept::default(),
    )
    .await;
    println!("offset: {}", ended.text);
}

#[test]
fn a_script_knows_the_local_time() {
    // A zone that lies in a file, which a locked-in process can no longer read; a system without such files has the
    // other way to write one.
    let file = "/usr/share/zoneinfo/Asia/Tokyo";
    let zone = if Path::new(file).exists() {
        file
    } else {
        "JST-9"
    };
    let [program, arguments @ ..] = this_program("script_in_another_zone");
    let said = Command::new(program)
        .args(arguments)
        .env("TZ", zone)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&said.stdout).into_owned();
    assert!(said.contains("offset: -540"), "{said}");
}

#[test]
fn a_program_that_does_not_serve_scripts_is_never_started() {
    assert_eq!(served(None), Err(Unavailable::NotServed));
    assert_eq!(served(Some(&None)), Err(Unavailable::NoProgram));
}

#[tokio::test]
async fn another_program_in_its_place_runs_nothing_and_says_to_restart() {
    let folder = std::env::temp_dir().join(format!("axiomata-script-other-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir(&folder).unwrap();
    // A program that says it is ready, in the protocol `protocol`.
    let speaks = |protocol: u64| {
        let (said, program) = (
            folder.join(format!("said-{protocol}")),
            folder.join(format!("program-{protocol}")),
        );
        std::fs::write(
            &said,
            wire::encode(&FromScript::Ready { protocol }).unwrap(),
        )
        .unwrap();
        std::fs::write(
            &program,
            format!("#!/bin/sh\nexec /bin/cat '{}'\n", said.display()),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        program
    };
    assert!(
        ready(&speaks(PROTOCOL), &Limits::default(), soon())
            .await
            .is_ok()
    );
    for other in [
        "/bin/echo".into(),
        "/usr/bin/true".into(),
        "/bin/cat".into(),
        speaks(PROTOCOL ^ 1),
    ] {
        match ready(&other, &Limits::default(), soon()).await {
            Err(NotReady::Failed(why)) => {
                assert!(why.contains("restart the app"), "{other:?}: {why}")
            }
            _ => panic!("{other:?}"),
        }
    }
    let missing = ready(&folder.join("none"), &Limits::default(), soon()).await;
    assert!(matches!(missing, Err(NotReady::Failed(why)) if why.contains("could not start")));
    std::fs::remove_dir_all(&folder).unwrap();
}

#[tokio::test]
async fn a_start_that_hangs_ends_at_the_hosts_limit_or_its_stop() {
    let folder = std::env::temp_dir().join(format!("axiomata-script-hang-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir(&folder).unwrap();
    let (program, noted) = (folder.join("program"), folder.join("pid"));
    std::fs::write(
        &program,
        format!(
            "#!/bin/sh\necho $$ > '{}'\nexec /bin/sleep 60\n",
            noted.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();

    let limits = Limits {
        max_start: Duration::from_secs(2),
        ..Limits::default()
    };
    let since = Instant::now();
    let late = ready(&program, &limits, soon()).await;
    let took = since.elapsed();
    assert!(matches!(late, Err(NotReady::Failed(why)) if why.contains("did not start in time")));
    assert!(took >= limits.max_start && took < MAX_START / 2, "{took:?}");
    let pid: i32 = std::fs::read_to_string(&noted)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // SAFETY: signal 0 is never delivered; it only asks whether the process is there.
    assert_eq!(
        unsafe { libc::kill(pid, 0) },
        -1,
        "the late process still runs"
    );

    let interrupt = soon();
    let stop = interrupt.stopper();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        stop.store(true, Ordering::SeqCst);
    });
    let since = Instant::now();
    let stopped = ready(&program, &Limits::default(), interrupt).await;
    assert!(matches!(stopped, Err(NotReady::Stopped)));
    assert!(since.elapsed() < MAX_START / 2);
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn a_host_may_shorten_the_start_but_not_lengthen_it() {
    let start = |max_start| {
        capped(Limits {
            max_start,
            ..Limits::default()
        })
        .max_start
    };
    assert_eq!(start(Duration::from_secs(3)), Duration::from_secs(3));
    assert_eq!(start(Duration::MAX), MAX_START);
    assert_eq!(Limits::default().max_start, MAX_START);
}

#[tokio::test]
async fn a_dropped_run_ends_its_process_and_cancels_its_calls() {
    let (requests, mut asked) = mpsc::channel::<Request>(8);
    let running = run(
        Script::javascript("!number"),
        echo_catalog(),
        Kept::default(),
        Limits::default(),
        soon(),
        requests,
    );
    let request = tokio::select! {
        ended = running => panic!("{ended:?}"),
        request = asked.recv() => request.unwrap(),
    };
    assert!(request.is_cancelled());
    let number: Value = serde_json::from_str(&request.arguments).unwrap();
    let process = c_int::try_from(number["process"].as_i64().unwrap()).unwrap();
    assert!(waits_for(|| !lives(process)), "its process runs on");
}

#[test]
fn the_start_is_not_the_scripts_time() {
    let interrupt = Interrupt::until(Instant::now());
    assert!(interrupt.over());
    assert!(!interrupt.moved_on(Duration::from_secs(60)).over());
}

#[tokio::test]
async fn more_values_than_a_script_can_store_are_refused_at_once() {
    let kept = Kept::default();
    let (ended, _) = play("!many", LONG, &kept).await;
    assert_eq!(ended.text, "Script error: its process ended unexpectedly");
    assert!(kept.lock().unwrap().is_empty());
}

#[tokio::test]
async fn answers_nobody_reads_any_more_do_not_hide_how_the_script_ended() {
    let (ended, _) = play("!unheard", LONG, &Kept::default()).await;
    assert_eq!(
        (ended.ending, ended.text.as_str()),
        (Ending::Returned, "done")
    );
    let mut gone = Process::start(Path::new("/usr/bin/true"), &Limits::default()).unwrap();
    assert!(gone.heard.recv().await.is_none());
    for id in 0..50 {
        assert!(gone.tell(&ToScript::Waited { id, woken: false }), "{id}");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

#[tokio::test]
async fn a_stop_counts_at_once_for_the_scripts_end_and_for_its_next_call() {
    for then in ["store('k', 1); return 'x'", "await tools.echo({})"] {
        let (requests, mut asked) = mpsc::channel::<Request>(8);
        let interrupt = soon();
        let stop = interrupt.stopper();
        let tools = tokio::spawn(async move {
            let mut seen = 0;
            while let Some(request) = asked.recv().await {
                seen += 1;
                stop.store(true, Ordering::SeqCst);
                let _ = request.reply.send(Reply::Done(String::new()));
            }
            seen
        });
        let kept = Kept::default();
        let ended = run(
            Script::javascript(format!("await tools.echo({{}}); {then}")),
            echo_catalog(),
            Arc::clone(&kept),
            Limits::default(),
            interrupt,
            requests,
        )
        .await;
        assert_eq!(
            (ended.ending, ended.text.as_str()),
            (Ending::Interrupted, "Script stopped.")
        );
        assert_eq!(
            (tools.await.unwrap(), kept.lock().unwrap().len()),
            (1, 0),
            "{then}"
        );
    }
}

#[test]
fn a_process_whose_host_is_another_ends_though_its_pipes_stay_open() {
    let start = |host: u32| {
        Command::new(std::env::current_exe().unwrap())
            .args([crate::child::ARGUMENT, &host.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    };
    let (mut own, mut foreign) = (start(std::process::id()), start(1));
    let ended = std::cell::RefCell::new(&mut foreign);
    assert!(waits_for(|| ended
        .borrow_mut()
        .try_wait()
        .unwrap()
        .is_some()));
    std::thread::sleep(Duration::from_millis(500));
    assert!(own.try_wait().unwrap().is_none(), "its host still lives");
    own.kill().unwrap();
    own.wait().unwrap();
}

#[tokio::test]
async fn the_process_has_limits_of_its_own() {
    let (ended, _) = play("!limits", LONG, &Kept::default()).await;
    assert_eq!(ended.text, "[[0,0],[32,32],[600,600]]");
}

#[tokio::test]
async fn more_calls_than_answers_are_kept_for_are_refused_not_broken() {
    let (requests, mut asked) = mpsc::channel::<Request>(8);
    let tools = tokio::spawn(async move {
        while let Some(request) = asked.recv().await {
            let _ = request.reply.send(Reply::Done("x".into()));
        }
    });
    let limits = Limits {
        max_calls: usize::MAX,
        ..Limits::default()
    };
    let code = "const all = await Promise.allSettled(Array.from({ length: 3000 }, () => tools.echo({}))); \
                return all.filter((one) => one.status === 'fulfilled').length";
    let ended = run(
        Script::javascript(code),
        echo_catalog(),
        Kept::default(),
        limits,
        soon(),
        requests,
    )
    .await;
    assert_eq!((ended.text.as_str(), ended.calls), ("1024", MAX_CALLS));
    tools.await.unwrap();
}
