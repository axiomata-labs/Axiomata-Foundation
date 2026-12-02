//! What waits to be sent on one connection (Lohe `docs/plans/lohe.md` L2-3).
//!
//! A reader that falls behind must not make the service's memory grow: of a topic's states only the newest waits
//! (an older one is worth nothing once a newer exists), and a stream keeps at most `limit` pieces per topic — past
//! that its waiting pieces are dropped and [`Down::Resync`] tells the reader to fetch the whole state again. Replies
//! are never dropped: there is one per call the reader made itself. Everything is encoded when it is put in, so the
//! outbox knows its size: past its byte budget the connection is given up — the reader is gone or hopelessly behind,
//! and a view that comes back starts afresh.
//!
//! One reader only: [`Outbox::next`] is for the one task that writes the connection.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::Notify;

use crate::{Down, Protocol, frame};

/// The pieces of one stream that may wait on one connection, by default.
pub const STREAM_LIMIT: usize = 4096;
/// The bytes that may wait on one connection, by default, before it is given up.
pub const BYTE_BUDGET: usize = 64 * 1024 * 1024;

/// The queue of one connection; clones share it.
pub struct Outbox<P: Protocol> {
    shared: Arc<Shared<P>>,
}

impl<P: Protocol> Clone for Outbox<P> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

struct Shared<P: Protocol> {
    inner: Mutex<Inner<P>>,
    wake: Notify,
}

/// An encoded reply, piece or resync, with the stream it belongs to (none for a reply).
struct Queued<T> {
    stream: Option<T>,
    piece: bool,
    bytes: Vec<u8>,
}

struct Inner<P: Protocol> {
    /// Replies, pieces and resyncs, in the order they came.
    queue: VecDeque<Queued<P::Topic>>,
    /// The topics whose state waits, in the order they first changed.
    changed: VecDeque<P::Topic>,
    /// The newest waiting state of each topic in `changed`, encoded.
    states: HashMap<P::Topic, Vec<u8>>,
    /// The highest revision taken of each topic: an older one coming late is dropped.
    newest: HashMap<P::Topic, u64>,
    /// How many pieces of each stream wait.
    pieces: HashMap<P::Topic, usize>,
    /// The streams whose resync waits.
    resyncing: HashSet<P::Topic>,
    /// The bytes waiting in `queue` and `states`.
    bytes: usize,
    limit: usize,
    budget: usize,
    closed: bool,
    given_up: bool,
}

impl<P: Protocol> Outbox<P> {
    /// An empty outbox keeping at most `limit` pieces per stream and `budget` bytes in all.
    #[must_use]
    pub fn new(limit: usize, budget: usize) -> Self {
        let inner = Inner {
            queue: VecDeque::new(),
            changed: VecDeque::new(),
            states: HashMap::new(),
            newest: HashMap::new(),
            pieces: HashMap::new(),
            resyncing: HashSet::new(),
            bytes: 0,
            limit: limit.max(1),
            budget,
            closed: false,
            given_up: false,
        };
        Self {
            shared: Arc::new(Shared {
                inner: Mutex::new(inner),
                wake: Notify::new(),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner<P>> {
        // Nothing is left half-done under the lock: a panic elsewhere leaves a usable queue.
        self.shared
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Encodes `message` and lets `change` put it in; a message that cannot be encoded, or one past the budget, gives
    /// the connection up — the reader would otherwise wait for it forever.
    fn push(&self, message: &Down<P>, change: impl FnOnce(&mut Inner<P>, Vec<u8>)) {
        let encoded = frame::encode(message);
        {
            let mut inner = self.lock();
            if inner.closed {
                return;
            }
            match encoded {
                Ok(bytes) => {
                    change(&mut inner, bytes);
                    if inner.bytes > inner.budget {
                        inner.give_up();
                    }
                }
                Err(_) => inner.give_up(),
            }
        }
        self.shared.wake.notify_one();
    }

    /// Sends the answer to call `id`.
    pub fn reply(&self, id: u64, reply: P::Reply) {
        self.push(&Down::Reply { id, reply }, |inner, bytes| {
            inner.bytes += bytes.len();
            inner.queue.push_back(Queued {
                stream: None,
                piece: false,
                bytes,
            });
        });
    }

    /// Sends `topic`'s state at `revision`, unless a newer one was taken already; a state of the same topic that
    /// still waits is replaced. Waiting states go out after the replies and pieces that wait with them.
    pub fn state(&self, topic: P::Topic, revision: u64, state: P::State) {
        if self
            .lock()
            .newest
            .get(&topic)
            .is_some_and(|&newest| newest >= revision)
        {
            return;
        }
        let key = topic.clone();
        self.push(
            &Down::State {
                topic,
                revision,
                state,
            },
            |inner, bytes| {
                let topic = key;
                // A newer one may have come in while this one was encoded.
                if inner
                    .newest
                    .get(&topic)
                    .is_some_and(|&newest| newest >= revision)
                {
                    return;
                }
                inner.newest.insert(topic.clone(), revision);
                inner.bytes += bytes.len();
                match inner.states.insert(topic.clone(), bytes) {
                    Some(old) => inner.bytes -= old.len(),
                    None => inner.changed.push_back(topic),
                }
            },
        );
    }

    /// Sends piece `seq` of `topic`'s stream; past the limit, the stream's waiting pieces are dropped for a resync.
    pub fn chunk(&self, topic: P::Topic, seq: u64, chunk: P::Chunk) {
        let Ok(resync) = frame::encode(&Down::<P>::Resync {
            topic: topic.clone(),
        }) else {
            self.lock().give_up();
            self.shared.wake.notify_one();
            return;
        };
        let stream = topic.clone();
        self.push(&Down::Chunk { topic, seq, chunk }, move |inner, bytes| {
            let waiting = inner.pieces.entry(stream.clone()).or_default();
            if *waiting < inner.limit {
                *waiting += 1;
                inner.bytes += bytes.len();
                inner.queue.push_back(Queued {
                    stream: Some(stream),
                    piece: true,
                    bytes,
                });
                return;
            }
            let mut dropped = 0;
            inner.queue.retain(|queued| {
                let drop = queued.piece && queued.stream.as_ref() == Some(&stream);
                if drop {
                    dropped += queued.bytes.len();
                }
                !drop
            });
            inner.bytes -= dropped;
            inner.pieces.remove(&stream);
            if inner.resyncing.insert(stream.clone()) {
                inner.bytes += resync.len();
                inner.queue.push_back(Queued {
                    stream: Some(stream),
                    piece: false,
                    bytes: resync,
                });
            }
        });
    }

    /// Forgets everything of `topic` that waits, and its revision: a new subscription starts afresh.
    pub fn forget(&self, topic: &P::Topic) {
        let mut inner = self.lock();
        if let Some(old) = inner.states.remove(topic) {
            inner.bytes -= old.len();
        }
        inner.changed.retain(|other| other != topic);
        inner.newest.remove(topic);
        inner.pieces.remove(topic);
        inner.resyncing.remove(topic);
        let mut dropped = 0;
        inner.queue.retain(|queued| {
            let drop = queued.stream.as_ref() == Some(topic);
            if drop {
                dropped += queued.bytes.len();
            }
            !drop
        });
        inner.bytes -= dropped;
    }

    /// Ends the outbox: nothing more is taken, [`Outbox::next`] gives what waits and then `None`.
    pub fn close(&self) {
        self.lock().closed = true;
        self.shared.wake.notify_one();
    }

    /// Whether the outbox was closed.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.lock().closed
    }

    /// Whether the connection was given up: over its budget, or a message could not be encoded.
    #[must_use]
    pub fn given_up(&self) -> bool {
        self.lock().given_up
    }

    /// Takes everything that waits, as soon as anything does, as the bytes to write: the queue in its order, then the
    /// waiting states. `None` when the outbox is closed and empty.
    pub async fn next(&self) -> Option<Vec<u8>> {
        loop {
            {
                let mut inner = self.lock();
                let batch = inner.take();
                if !batch.is_empty() {
                    return Some(batch);
                }
                if inner.closed {
                    return None;
                }
            }
            self.shared.wake.notified().await;
        }
    }
}

impl<P: Protocol> Inner<P> {
    fn take(&mut self) -> Vec<u8> {
        let mut batch = Vec::with_capacity(self.bytes);
        for queued in self.queue.drain(..) {
            batch.extend(queued.bytes);
        }
        self.pieces.clear();
        self.resyncing.clear();
        for topic in self.changed.drain(..) {
            if let Some(bytes) = self.states.remove(&topic) {
                batch.extend(bytes);
            }
        }
        self.bytes = 0;
        batch
    }

    /// Drops everything and ends: the writer stops and the connection closes.
    fn give_up(&mut self) {
        self.queue.clear();
        self.changed.clear();
        self.states.clear();
        self.bytes = 0;
        self.closed = true;
        self.given_up = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Test;
    impl Protocol for Test {
        const APP: &'static str = "test";
        const VERSION: u32 = 1;
        type Command = String;
        type Reply = String;
        type Topic = u32;
        type State = String;
        type Chunk = u8;
    }

    /// The messages of one batch, decoded again.
    fn shown(mut batch: &[u8]) -> Vec<String> {
        let mut shown = Vec::new();
        while !batch.is_empty() {
            let length = u32::from_be_bytes(batch[..4].try_into().unwrap()) as usize;
            let down: Down<Test> = ciborium::from_reader(&batch[4..4 + length]).unwrap();
            shown.push(match down {
                Down::Reply { id, reply } => format!("reply {id} {reply}"),
                Down::State {
                    topic,
                    revision,
                    state,
                } => format!("state {topic}@{revision} {state}"),
                Down::Chunk { topic, seq, chunk } => format!("chunk {topic}#{seq} {chunk}"),
                Down::Resync { topic } => format!("resync {topic}"),
            });
            batch = &batch[4 + length..];
        }
        shown
    }

    fn outbox(limit: usize) -> Outbox<Test> {
        Outbox::new(limit, BYTE_BUDGET)
    }

    #[tokio::test]
    async fn only_the_newest_state_of_a_topic_waits_and_a_late_older_one_is_dropped() {
        let outbox = outbox(8);
        outbox.state(1, 1, "a".into());
        outbox.state(2, 1, "x".into());
        outbox.state(1, 3, "c".into());
        outbox.state(1, 2, "b".into());
        assert_eq!(
            shown(&outbox.next().await.unwrap()),
            ["state 1@3 c", "state 2@1 x"]
        );
        outbox.state(1, 3, "again".into());
        outbox.reply(9, "ok".into());
        assert_eq!(shown(&outbox.next().await.unwrap()), ["reply 9 ok"]);
    }

    #[tokio::test]
    async fn replies_and_pieces_go_out_before_the_states_that_wait_with_them() {
        let outbox = outbox(8);
        outbox.state(1, 1, "s".into());
        outbox.reply(1, "r".into());
        assert_eq!(
            shown(&outbox.next().await.unwrap()),
            ["reply 1 r", "state 1@1 s"]
        );
    }

    #[tokio::test]
    async fn a_stream_past_its_limit_is_cut_and_told_to_resync_once() {
        let outbox = outbox(2);
        outbox.reply(1, "first".into());
        for seq in 0..5 {
            outbox.chunk(7, seq, 0);
        }
        outbox.chunk(8, 0, 1);
        assert_eq!(
            shown(&outbox.next().await.unwrap()),
            [
                "reply 1 first",
                "resync 7",
                "chunk 7#3 0",
                "chunk 7#4 0",
                "chunk 8#0 1"
            ]
        );
        // Once taken, the stream may fill up again.
        outbox.chunk(7, 5, 0);
        outbox.chunk(7, 6, 0);
        assert_eq!(
            shown(&outbox.next().await.unwrap()),
            ["chunk 7#5 0", "chunk 7#6 0"]
        );
    }

    #[tokio::test]
    async fn forgetting_a_topic_drops_what_waits_and_lets_its_revisions_start_again() {
        let outbox = outbox(8);
        outbox.state(1, 5, "old".into());
        outbox.chunk(1, 0, 0);
        outbox.reply(2, "kept".into());
        outbox.forget(&1);
        outbox.state(1, 1, "new".into());
        assert_eq!(
            shown(&outbox.next().await.unwrap()),
            ["reply 2 kept", "state 1@1 new"]
        );
    }

    #[tokio::test]
    async fn a_closed_outbox_ends_after_what_waited_and_takes_nothing_more() {
        let outbox = outbox(8);
        outbox.reply(1, "last".into());
        outbox.close();
        outbox.reply(2, "late".into());
        assert_eq!(shown(&outbox.next().await.unwrap()), ["reply 1 last"]);
        assert!(outbox.next().await.is_none());
    }

    #[tokio::test]
    async fn a_reader_past_the_byte_budget_is_given_up_with_nothing_left_to_send() {
        let outbox = Outbox::<Test>::new(8, 64);
        outbox.reply(1, "x".repeat(100));
        assert!(outbox.given_up() && outbox.is_closed());
        assert!(outbox.next().await.is_none());
    }

    #[tokio::test]
    async fn a_waiting_reader_wakes_for_what_comes_later() {
        let outbox = outbox(8);
        let reader = outbox.clone();
        let waiting = tokio::spawn(async move { reader.next().await });
        tokio::task::yield_now().await;
        outbox.reply(3, "later".into());
        assert_eq!(shown(&waiting.await.unwrap().unwrap()), ["reply 3 later"]);
    }
}
