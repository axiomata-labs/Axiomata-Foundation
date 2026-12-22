//! An app that calls `serve_child` too late, inside its async runtime: its scripts fail and say what is wrong.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axiomata_script::{Catalog, Ending, Interrupt, Kept, Limits, Script, run, serve_child};

#[tokio::main]
async fn main() {
    serve_child();
    let (requests, _asked) = tokio::sync::mpsc::channel(1);
    let ended = run(
        Script::javascript("return 1"),
        Arc::new(Catalog::new(Vec::new())),
        Kept::default(),
        Limits::default(),
        Interrupt::until(Instant::now() + Duration::from_secs(30)),
        requests,
    )
    .await;
    assert_eq!(ended.ending, Ending::Failed);
    assert!(
        ended.text.contains("before the async runtime"),
        "{}",
        ended.text
    );
    println!("a late call is named");
}
