//! The script's end of the pipes to its host: what the script tells it, asks it for, and the answers.

use std::collections::HashMap;
use std::fs::File;
use std::sync::Mutex;

use tokio::sync::oneshot;

use crate::child::leave;
use crate::wire::{self, FromScript, ToScript};

/// The way to the host, and the answers awaited from it.
pub(crate) struct Link {
    pipe: Mutex<File>,
    awaited: Mutex<Awaited>,
}

#[derive(Default)]
struct Awaited {
    last: u64,
    answers: HashMap<u64, oneshot::Sender<Result<String, String>>>,
    waits: HashMap<u64, oneshot::Sender<bool>>,
}

impl Link {
    pub(crate) fn new(pipe: File) -> Self {
        Self {
            pipe: Mutex::new(pipe),
            awaited: Mutex::default(),
        }
    }

    /// Tells the host; a host that no longer listens ends the process.
    pub(crate) fn tell(&self, message: &FromScript) {
        let mut pipe = self.pipe.lock().unwrap_or_else(|p| p.into_inner());
        if wire::write(&mut *pipe, message).is_err() {
            leave(1);
        }
    }

    /// Asks the host to call a tool.
    pub(crate) async fn call(&self, name: String, arguments: String) -> Result<String, String> {
        let asked = self.ask(
            |awaited| &mut awaited.answers,
            |id| FromScript::Call {
                id,
                name,
                arguments,
            },
        );
        asked
            .await
            .unwrap_or_else(|_| Err("the host ended".to_owned()))
    }

    /// Asks the host to wait: `true` when it cut the wait short.
    pub(crate) async fn wait(&self, seconds: f64) -> bool {
        let asked = self.ask(
            |awaited| &mut awaited.waits,
            |id| FromScript::Wait { id, seconds },
        );
        asked.await.unwrap_or(true)
    }

    /// Sends the question `asks` makes of a new number, its answer awaited in the `place` for its kind.
    fn ask<A>(
        &self,
        place: impl FnOnce(&mut Awaited) -> &mut HashMap<u64, oneshot::Sender<A>>,
        asks: impl FnOnce(u64) -> FromScript,
    ) -> oneshot::Receiver<A> {
        let (give, take) = oneshot::channel();
        let id = {
            let mut awaited = self.awaited.lock().unwrap_or_else(|p| p.into_inner());
            awaited.last += 1;
            let id = awaited.last;
            place(&mut awaited).insert(id, give);
            id
        };
        self.tell(&asks(id));
        take
    }

    /// Hands the host's answers to who awaits them, until the host is gone — which ends the process, busy or not.
    pub(crate) fn listen(&self, mut pipe: File) -> ! {
        while let Ok(Some(message)) = wire::read(&mut pipe, usize::MAX) {
            let mut awaited = self.awaited.lock().unwrap_or_else(|p| p.into_inner());
            match message {
                ToScript::Answer { id, answer } => {
                    if let Some(give) = awaited.answers.remove(&id) {
                        let _ = give.send(answer);
                    }
                }
                ToScript::Waited { id, woken } => {
                    if let Some(give) = awaited.waits.remove(&id) {
                        let _ = give.send(woken);
                    }
                }
                ToScript::Start(_) => break,
            }
        }
        leave(1)
    }
}
