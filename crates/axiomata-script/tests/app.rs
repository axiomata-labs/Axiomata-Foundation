//! An app as it is meant: a program with a `main` of its own that calls `serve_child` first. The crate's other tests
//! run in a test program, whose scripts start before its `main`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axiomata_script::{
    Catalog, Ending, Interrupt, Kept, Limits, Script, Unavailable, available, run, serve_child,
};

fn main() {
    // A script's process comes this far and no further; only the app goes on.
    let before = available();
    serve_child();
    assert_eq!(before, Err(Unavailable::NotServed));
    assert_eq!(available(), Ok(()));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("a runtime");
    let play = |code: &str, time| {
        let (requests, _asked) = tokio::sync::mpsc::channel(1);
        runtime.block_on(run(
            Script::javascript(code),
            Arc::new(Catalog::new(Vec::new())),
            Kept::default(),
            Limits::default(),
            Interrupt::until(Instant::now() + time),
            requests,
        ))
    };
    let ended = play("await wait(0.01); return 6 * 7", Duration::from_secs(30));
    assert_eq!(
        (ended.ending, ended.text.as_str()),
        (Ending::Returned, "42")
    );
    let ended = play("for (;;) {}", Duration::from_millis(100));
    assert_eq!(ended.ending, Ending::Interrupted);
    println!("an app's scripts run and end");
}
