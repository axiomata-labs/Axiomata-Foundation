use std::sync::mpsc::{Receiver, channel};

use super::*;

/// How long a test waits for a real shell.
const WAIT: Duration = Duration::from_secs(10);

/// What a viewer draws, built from the frames it gets the way a view does: nothing before the first whole frame.
#[derive(Default)]
struct Viewer {
    rows: Vec<Vec<Cell>>,
    links: Vec<String>,
    started: bool,
    pushed: u64,
}

impl Viewer {
    fn apply(&mut self, frame: &Frame) {
        if frame.whole {
            self.started = true;
            self.rows = vec![Vec::new(); frame.rows.len()];
        }
        if !self.started {
            return;
        }
        for (at, row) in frame.rows.iter().enumerate() {
            if let Some(row) = row {
                self.rows[at].clone_from(row);
            }
        }
        self.links
            .truncate(usize::try_from(frame.links_from).unwrap());
        self.links.extend(frame.new_links.iter().cloned());
        self.pushed = frame.history_pushed;
    }

    fn text(&self) -> String {
        self.rows
            .iter()
            .map(|row| row.iter().map(|cell| cell.ch).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn recording() -> (Sessions, Receiver<(SessionId, Event)>) {
    let (sender, receiver) = channel();
    let sender = Mutex::new(sender);
    let sink: Sink = Arc::new(move |id, event| {
        let _ = sender.lock().unwrap().send((id, event));
    });
    (Sessions::new(sink).unwrap(), receiver)
}

/// Applies the frames of `id` to `viewer` until its text contains `wanted`; `false` when it ended or time ran out.
fn wait_for(
    receiver: &Receiver<(SessionId, Event)>,
    id: SessionId,
    viewer: &mut Viewer,
    wanted: &str,
) -> bool {
    let until = Instant::now() + WAIT;
    while !viewer.text().contains(wanted) {
        let Some(left) = until.checked_duration_since(Instant::now()) else {
            return false;
        };
        match receiver.recv_timeout(left) {
            Ok((got, Event::Frame(frame))) if got == id => viewer.apply(&frame),
            Ok((got, Event::Exited)) if got == id => return false,
            Ok(_) => {}
            Err(_) => return false,
        }
    }
    true
}

/// Waits for `id`'s `Exited`; the frames before it are dropped. `false` when time ran out.
fn wait_exited(receiver: &Receiver<(SessionId, Event)>, id: SessionId) -> bool {
    let until = Instant::now() + WAIT;
    loop {
        let Some(left) = until.checked_duration_since(Instant::now()) else {
            return false;
        };
        match receiver.recv_timeout(left) {
            Ok((got, Event::Exited)) if got == id => return true,
            Ok(_) => {}
            Err(_) => return false,
        }
    }
}

fn sh(start_line: &str) -> SpawnOptions {
    SpawnOptions {
        rows: 24,
        cols: 80,
        shell: Some("/bin/sh".into()),
        env: vec![
            ("PS1".into(), "$ ".into()),
            ("LOHE_TEST_WORD".into(), "there".into()),
        ],
        start_line: Some(start_line.into()),
        ..SpawnOptions::default()
    }
}

#[test]
fn a_session_runs_its_start_line_shows_it_to_a_new_viewer_and_ends_once_when_closed() {
    let (sessions, events) = recording();
    let id = sessions
        .spawn(sh("printf 'hi-%s\\n' \"$LOHE_TEST_WORD\""))
        .unwrap();
    assert!(sessions.contains(id));

    let mut first = Viewer::default();
    assert!(
        wait_for(&events, id, &mut first, "hi-there"),
        "the start line ran"
    );

    // A viewer that comes later gets the whole screen at once, the same the first one has.
    let mut later = Viewer::default();
    assert!(sessions.attach(id, |frame| later.apply(&frame)));
    assert!(later.text().contains("hi-there"));

    // Input goes to the program, and what it writes reaches both.
    assert_eq!(
        sessions.write(id, b"echo typed-$((40+2))\n".to_vec()).ok(),
        Some(())
    );
    assert!(wait_for(&events, id, &mut first, "typed-42"));
    let key = KeyInput {
        key: "a".into(),
        code: "KeyA".into(),
        ctrl: false,
        alt: false,
        shift: false,
        meta: false,
        typing: false,
    };
    assert!(matches!(
        sessions.key(id, &key),
        Ok(InputAnswer::Sent | InputAnswer::Nothing)
    ));
    let long = KeyInput {
        key: "x".repeat(MAX_KEY_BYTES + 1),
        ..key
    };
    assert!(matches!(
        sessions.key(id, &long),
        Err(SessionError::KeyTooLong)
    ));
    assert!(sessions.resize(id, 30, 100).is_ok());
    assert!(
        sessions
            .scrollback(id, 0)
            .is_ok_and(|window| window.rows.len() == 30)
    );

    assert!(sessions.close(id));
    assert!(
        wait_exited(&events, id),
        "closing ends the session with one Exited"
    );
    assert!(!sessions.contains(id));
    assert!(
        !sessions.close(id),
        "closing again is no error, and nothing"
    );
    assert_eq!(sessions.focus(id, true), InputAnswer::Gone);
    assert!(matches!(
        sessions.write(id, b"x".to_vec()),
        Err(SessionError::Unknown(_))
    ));
    assert!(matches!(
        sessions.resize(id, 1, 1),
        Err(SessionError::Unknown(_))
    ));
    assert!(!sessions.attach(id, |_| panic!("a gone session has nothing to show")));
    // Nothing follows an Exited.
    assert!(events.recv_timeout(Duration::from_millis(200)).is_err());
}

#[test]
fn a_shell_that_ends_by_itself_sends_its_last_frame_and_is_forgotten() {
    let (sessions, events) = recording();
    let id = sessions.spawn(sh("echo bye-now; exit")).unwrap();
    let mut viewer = Viewer::default();
    let mut saw_bye = false;
    let until = Instant::now() + WAIT;
    loop {
        let left = until
            .checked_duration_since(Instant::now())
            .expect("the shell ended in time");
        match events.recv_timeout(left).expect("an event") {
            (got, Event::Frame(frame)) if got == id => {
                viewer.apply(&frame);
                saw_bye |= viewer.text().contains("bye-now");
            }
            (got, Event::Exited) if got == id => break,
            _ => {}
        }
    }
    assert!(saw_bye, "the last frame went out before Exited");
    assert!(!sessions.contains(id));
    assert!(sessions.ids().is_empty());
}

#[test]
fn a_folder_that_is_not_there_is_an_error() {
    let (sessions, _events) = recording();
    let options = SpawnOptions {
        cwd: Some(PathBuf::from("/nonexistent/lohe-terminal-test")),
        ..sh("true")
    };
    assert!(matches!(sessions.spawn(options), Err(SessionError::Io(_))));
    assert!(sessions.ids().is_empty());
}

#[test]
fn the_folder_of_a_shell_follows_its_cd() {
    let (sessions, events) = recording();
    let start = std::fs::canonicalize(std::env::temp_dir()).unwrap();
    let inner_path = start.join(format!("axiomata-terminal-folder-{}", std::process::id()));
    std::fs::create_dir_all(&inner_path).unwrap();
    let options = SpawnOptions {
        cwd: Some(start.clone()),
        ..sh("true")
    };
    let id = sessions.spawn(options).unwrap();
    assert_eq!(sessions.folder(id).unwrap(), Some(start));
    let mut viewer = Viewer::default();
    sessions
        .write(
            id,
            format!("cd '{}' && echo moved\n", inner_path.display()).into_bytes(),
        )
        .unwrap();
    assert!(wait_for(&events, id, &mut viewer, "\nmoved"));
    assert_eq!(sessions.folder(id).unwrap(), Some(inner_path.clone()));
    sessions.close(id);
    std::fs::remove_dir(&inner_path).unwrap();
    assert!(matches!(sessions.folder(id), Err(SessionError::Unknown(_))));
}

#[test]
fn only_a_program_in_front_is_the_foreground_program() {
    let (sessions, events) = recording();
    let id = sessions.spawn(sh("sleep 30 & echo started")).unwrap();
    let mut viewer = Viewer::default();
    assert!(wait_for(&events, id, &mut viewer, "\nstarted"));
    assert_eq!(
        sessions.foreground_program(id).unwrap(),
        None,
        "a job in the background"
    );
    sessions.write(id, b"sleep 30\n".to_vec()).unwrap();
    let until = Instant::now() + WAIT;
    let mut seen = None;
    while seen.is_none() && Instant::now() < until {
        seen = sessions.foreground_program(id).unwrap();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(seen.as_deref(), Some("sleep"));
    sessions.close(id);
}

#[test]
fn the_folder_is_the_path_of_lsofs_name_field() {
    assert_eq!(
        cwd_in_lsof("p123\nfcwd\nn/Users/a b/c\n"),
        Some(PathBuf::from("/Users/a b/c"))
    );
    assert_eq!(cwd_in_lsof("p123\nfcwd\n"), None);
    assert_eq!(cwd_in_lsof("nrelative\n"), None);
}

#[test]
fn a_frame_carries_only_what_changed_and_a_whole_one_everything() {
    let mut terminal = Terminal::new(3, 10);
    let mut sent = Sent::default();
    terminal.feed(b"one\r\ntwo");
    let first = next_frame(&mut terminal, &mut sent);
    assert!(first.whole);
    assert!(first.rows.iter().all(Option::is_some));

    terminal.feed(b"\x1b]8;;https://a.example\x07x\x1b]8;;\x07");
    let second = next_frame(&mut terminal, &mut sent);
    assert!(!second.whole);
    assert_eq!(
        second.rows.iter().filter(|row| row.is_some()).count(),
        1,
        "only the second row changed"
    );
    assert!(second.rows[1].is_some());
    assert_eq!((second.links_from, second.new_links.len()), (0, 1));

    let quiet = next_frame(&mut terminal, &mut sent);
    assert!(quiet.rows.iter().all(Option::is_none));
    assert_eq!((quiet.links_from, quiet.new_links.len()), (1, 0));

    // A viewer that begins now gets every row and every link, and the screen is not marked as sent again.
    let whole = whole_frame(terminal.screen());
    assert!(whole.whole);
    assert!(whole.rows.iter().all(Option::is_some));
    assert_eq!((whole.links_from, whole.new_links.len()), (0, 1));

    // After a resize every row goes again.
    terminal.resize(4, 10);
    assert!(next_frame(&mut terminal, &mut sent).whole);
}

#[test]
fn the_bell_and_the_clipboard_are_told_once() {
    let mut terminal = Terminal::new(2, 10);
    let mut sent = Sent::default();
    terminal.feed(b"\x07\x1b]52;c;aGk=\x07");
    let first = next_frame(&mut terminal, &mut sent);
    assert!(first.bell);
    assert_eq!(first.clipboard.as_deref(), Some("hi"));
    let second = next_frame(&mut terminal, &mut sent);
    assert!(!second.bell);
    assert!(second.clipboard.is_none());
}

#[test]
fn a_synchronized_frame_is_held_for_a_while_and_no_longer() {
    let mut terminal = Terminal::new(2, 10);
    let mut since = None;
    let start = Instant::now();
    assert!(!held(&terminal, &mut since, start));
    terminal.feed(b"\x1b[?2026h");
    assert!(held(&terminal, &mut since, start));
    assert!(held(&terminal, &mut since, start + SYNC_HOLD / 2));
    assert!(!held(&terminal, &mut since, start + SYNC_HOLD));
    terminal.feed(b"\x1b[?2026l");
    assert!(!held(&terminal, &mut since, start + SYNC_HOLD));
    assert!(since.is_none());
}

#[test]
fn the_programs_on_a_terminal_leave_out_its_shell() {
    let listing = "  100 -zsh\n  200 /usr/bin/sleep\n  201 sleep\n  300 /opt/homebrew/bin/node\n";
    assert_eq!(others_on_tty(listing, 100), vec!["sleep", "node"]);
    assert!(others_on_tty("", 1).is_empty());
    assert_eq!(command_name("-zsh"), "zsh");
}

#[test]
fn mouse_and_wheel_reports_are_dropped_while_a_program_does_not_read_keys_never() {
    let (sender, receiver) = mpsc::channel();
    let queue = InputQueue {
        sender,
        pending: Arc::new(AtomicUsize::new(PENDING_MOTION)),
        bytes: Arc::new(AtomicUsize::new(MAX_PENDING_BYTES - 1)),
    };
    assert_eq!(queue.push(b"m".to_vec(), true), Pushed::Dropped);
    assert_eq!(
        queue.push(b"pasted".to_vec(), false),
        Pushed::Full,
        "too much waits"
    );
    assert_eq!(queue.push(b"k".to_vec(), false), Pushed::Queued);
    assert_eq!(receiver.try_recv().unwrap(), b"k");
    drop(receiver);
    assert_eq!(queue.push(Vec::new(), false), Pushed::Ended);
}

#[test]
fn closing_ends_a_session_once_even_while_a_background_job_holds_its_terminal() {
    let (sessions, events) = recording();
    let id = sessions.spawn(sh("sleep 5 & echo started-job")).unwrap();
    let mut viewer = Viewer::default();
    assert!(wait_for(&events, id, &mut viewer, "started-job"));
    assert!(sessions.close(id));
    assert!(wait_exited(&events, id), "the end is told at once");
    // The reader that sees the terminal close later tells nothing more.
    let late = events.recv_timeout(Duration::from_millis(300));
    assert!(
        !matches!(late, Ok((got, Event::Exited)) if got == id),
        "one end only"
    );
}

#[test]
fn a_size_beyond_any_display_is_cut_to_the_largest_one() {
    let (sessions, events) = recording();
    let options = SpawnOptions {
        rows: u16::MAX,
        cols: u16::MAX,
        scrollback_limit: Some(usize::MAX),
        ..sh("true")
    };
    let id = sessions.spawn(options).unwrap();
    let rows = sessions.scrollback(id, 0).unwrap().rows;
    assert_eq!(rows.len(), usize::from(MAX_ROWS));
    assert_eq!(rows[0].len(), usize::from(MAX_COLS));
    sessions.resize(id, 0, 0).unwrap();
    assert_eq!(
        sessions.scrollback(id, 0).unwrap().rows.len(),
        1,
        "never smaller than one cell"
    );
    assert!(sessions.close(id));
    assert!(wait_exited(&events, id));
}

#[test]
fn only_web_and_mail_links_reach_a_view_and_only_so_many_bytes_of_them() {
    let links = vec![
        "https://example.org".to_owned(),
        "file:///etc/passwd".to_owned(),
        "HTTP://EXAMPLE.ORG".to_owned(),
        "x-app://open".to_owned(),
        "mailto:a@example.org".to_owned(),
    ];
    assert_eq!(
        safe_links(&links),
        vec![
            "https://example.org",
            "",
            "HTTP://EXAMPLE.ORG",
            "",
            "mailto:a@example.org"
        ]
    );
    let long = vec![format!("https://{}", "a".repeat(MAX_LINK_BYTES)); 2];
    assert!(
        safe_links(&long).iter().all(String::is_empty),
        "over the budget, sent empty"
    );
}

#[test]
fn a_history_window_says_where_it_starts_and_at_what_count_and_frames_carry_the_count() {
    let (sessions, events) = recording();
    let id = sessions
        .spawn(sh(
            "i=1; while [ $i -le 60 ]; do echo line$i; i=$((i+1)); done; echo FIN''ISHED",
        ))
        .unwrap();
    let mut viewer = Viewer::default();
    // The marker is put together only in the output: the typed line echoed does not match it.
    assert!(wait_for(&events, id, &mut viewer, "FINISHED"));
    assert!(viewer.pushed > 0, "frames count the lines that went up");
    // Far beyond the history: the window starts at its top, and says so.
    let window = sessions.scrollback(id, u64::MAX).unwrap();
    assert!(
        window.offset > 0 && window.offset <= 60,
        "{}",
        window.offset
    );
    assert!(window.history_pushed >= window.offset);
    assert!(viewer.pushed <= window.history_pushed);
    let top: String = window.rows[0].iter().map(|cell| cell.ch).collect();
    assert!(
        top.starts_with("line") || top.trim().is_empty() || top.contains('$'),
        "{top}"
    );
    assert!(sessions.close(id));
}
