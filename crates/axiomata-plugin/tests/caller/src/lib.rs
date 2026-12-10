//! The tests' second plugin (`../caller.wasm`): it calls the app's own import `host`.

wit_bindgen::generate!({ path: "wit", world: "caller", generate_all });

use axiomata::caller::host;
use axiomata::plugin::ui::{Block, Event, Node, Page};
use exports::axiomata::caller::hooks;
use exports::axiomata::plugin::page;

struct Caller;

impl hooks::Guest for Caller {
    fn ask(ms: u32, off_the_clock: bool) -> String {
        let said = host::wait(ms, off_the_clock);
        // Work after the wait: the plugin's own code is where the time limit is looked at.
        let mut x = 1u64;
        for i in 0..10_000u64 {
            x = std::hint::black_box(x.wrapping_mul(31).wrapping_add(i));
        }
        std::hint::black_box(x);
        said
    }

    fn pester() {
        loop {
            host::wait(0, true);
        }
    }
}

impl page::Guest for Caller {
    fn show() -> Page {
        Page { nodes: vec![Node { parent: None, block: Block::Text("Caller".into()) }] }
    }

    fn handle(_: Event) -> Page {
        Self::show()
    }
}

export!(Caller);
