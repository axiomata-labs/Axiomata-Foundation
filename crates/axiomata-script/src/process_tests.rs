//! Tests of the script's process and of its host against one that misbehaves. The process under test is this test
//! program, started again as an app is; a script whose source starts with `!` makes it act a part instead ([`act`]).

use std::ffi::{CStr, c_char, c_int};
use std::fs::File;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::json;
use tokio::sync::mpsc;

use super::*;
use crate::child::leave;
use crate::host::{NotReady, Process, ready, served};
use crate::wire::{self, End, FromScript, PROTOCOL};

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
    let ways: [(&'static str, bool); 15] = [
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
    let echo = ToolSpec {
        name: "echo".into(),
        description: String::new(),
        parameters: json!({}),
    };
    let ended = run(
        Script::javascript(part),
        Arc::new(Catalog::new(vec![echo])),
        Arc::clone(kept),
        Limits::default(),
        Interrupt::until(Instant::now() + time),
        requests,
    )
    .await;
    (ended, tools.await.unwrap())
}

const LONG: Duration = Duration::from_secs(30);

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
    assert_eq!(open.len(), 15, "{open:?}");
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

#[test]
fn a_program_that_does_not_serve_scripts_is_never_started() {
    assert_eq!(served(None), Err(Unavailable::NotServed));
    assert_eq!(served(Some(&None)), Err(Unavailable::NoProgram));
}

#[tokio::test]
async fn another_program_in_its_place_runs_nothing_and_says_to_restart() {
    for other in ["/bin/echo", "/usr/bin/true", "/bin/cat"] {
        let mut process = Process::start(Path::new(other), &Limits::default()).unwrap();
        match ready(&mut process, soon()).await {
            Err(NotReady::Failed(why)) => {
                assert!(why.contains("restart the app"), "{other}: {why}")
            }
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn a_dropped_run_ends_its_process_and_cancels_its_calls() {
    let (requests, mut asked) = mpsc::channel::<Request>(8);
    let echo = ToolSpec {
        name: "echo".into(),
        description: String::new(),
        parameters: json!({}),
    };
    let running = run(
        Script::javascript("await tools.echo({})"),
        Arc::new(Catalog::new(vec![echo])),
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
}

#[test]
fn the_start_is_not_the_scripts_time() {
    let interrupt = Interrupt::until(Instant::now());
    assert!(interrupt.over());
    assert!(!interrupt.moved_on(Duration::from_secs(60)).over());
}

fn soon() -> Interrupt {
    Interrupt::until(Instant::now() + LONG)
}
