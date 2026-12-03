//! The parse of an open file on a thread of its own (Lohe `lohe.md` L3d-11): tree-sitter's incremental parse costs
//! time in the number of a file's top-level items — 5 ms at 100 000 lines, over 20 ms at 10 MB — so a keystroke must
//! not wait for it. The pane's highlighter keeps the last tree, edited along every change (cheap), and colours with
//! it; this thread parses the text as it stands and hands the new tree over, which is edited along what was typed
//! meanwhile before it replaces the old one.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::time::Duration;

use tree_sitter::Tree;

use crate::document::TextChange;
use crate::fold::FoldRange;
use crate::multicursor::map_pos;
use crate::position::Pos;
use crate::rope::Rope;
use crate::syntax::{Highlighter, edit_tree};

/// Called on the parse thread when a tree is ready: a host wakes its window with it.
pub type SyntaxWaker = Arc<dyn Fn() + Send + Sync>;

/// What the file sends its parse thread.
enum Job {
    /// The text changed by `changes` and is `rope` at `revision` now.
    Edit {
        revision: u64,
        rope: Rope,
        changes: Vec<TextChange>,
    },
    /// A host to wake from now on.
    Waker(SyntaxWaker),
}

/// The answer for the text at `revision`: its tree, or none when the parse failed — an answer all the same, so the
/// file never waits for one that does not come.
struct Parsed {
    revision: u64,
    tree: Option<Tree>,
    /// The blocks the tree folds: worked out here, since it walks the whole tree (L3d-11).
    folds: Vec<FoldRange>,
}

/// A tree that came back, edited to fit the text as it is, and the blocks it folds (of the text it was parsed from).
pub(crate) struct Fresh {
    pub(crate) tree: Tree,
    pub(crate) folds: Vec<FoldRange>,
}

/// The parse thread of one open file. Dropping it ends the thread once it is done with what it does.
pub(crate) struct SyntaxThread {
    to: Sender<Job>,
    from: Receiver<Parsed>,
    /// The batches of changes sent and not yet in a tree that came back, by the revision they lead to.
    waiting: VecDeque<(u64, Vec<TextChange>)>,
}

impl SyntaxThread {
    /// A thread parsing `rope` (at `revision`) in `language`; `None` when the editor has no grammar for it or no
    /// thread can be started.
    pub(crate) fn start(language: &str, rope: Rope, revision: u64) -> Option<Self> {
        let mut highlighter = Highlighter::new(language, rope)?;
        let (to, jobs) = channel::<Job>();
        let (done, from) = channel::<Parsed>();
        std::thread::Builder::new()
            .name(format!("syntax-{language}"))
            .spawn(move || run(&mut highlighter, revision, &jobs, &done))
            .ok()?;
        Some(Self {
            to,
            from,
            waiting: VecDeque::from([(revision, Vec::new())]),
        })
    }

    /// Wakes `waker` whenever a tree is ready.
    pub(crate) fn set_waker(&self, waker: SyntaxWaker) {
        let _ = self.to.send(Job::Waker(waker));
    }

    /// Sends what changed: the text is `rope` at `revision` now.
    pub(crate) fn send(&mut self, revision: u64, rope: Rope, changes: Vec<TextChange>) {
        if changes.is_empty() {
            return;
        }
        self.waiting.push_back((revision, changes.clone()));
        let _ = self.to.send(Job::Edit {
            revision,
            rope,
            changes,
        });
    }

    /// Whether a parse is still on its way.
    pub(crate) fn busy(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// The newest tree that came back, edited along the changes sent after its text; `None` when none came since
    /// the last call (or the parse failed). Waits up to `wait` for one. Should the thread be gone, nothing is waited
    /// for any more: the colours stay those of the last tree.
    pub(crate) fn take(&mut self, wait: Duration) -> Option<Fresh> {
        let first = match self.from.try_recv() {
            Ok(parsed) => Ok(parsed),
            Err(TryRecvError::Empty) if !wait.is_zero() => {
                self.from.recv_timeout(wait).map_err(|e| match e {
                    RecvTimeoutError::Timeout => TryRecvError::Empty,
                    RecvTimeoutError::Disconnected => TryRecvError::Disconnected,
                })
            }
            Err(e) => Err(e),
        };
        let mut newest = match first {
            Ok(parsed) => parsed,
            Err(TryRecvError::Disconnected) => {
                self.waiting.clear();
                return None;
            }
            Err(TryRecvError::Empty) => return None,
        };
        while let Ok(parsed) = self.from.try_recv() {
            newest = parsed;
        }
        while self
            .waiting
            .front()
            .is_some_and(|(revision, _)| *revision <= newest.revision)
        {
            self.waiting.pop_front();
        }
        let mut tree = newest.tree?;
        let mut folds = newest.folds;
        for (_, changes) in &self.waiting {
            edit_tree(&mut tree, changes);
            // The folds move along the same changes, so they name the lines they fold in the text as it is.
            for change in changes {
                for fold in &mut folds {
                    fold.start = map_pos(Pos::new(fold.start, 0), change).line;
                    fold.end = map_pos(Pos::new(fold.end, 0), change).line;
                }
            }
        }
        folds.retain(|fold| fold.end > fold.start);
        Some(Fresh { tree, folds })
    }
}

/// The thread: parse what it was given, take every edit that came meanwhile in one go, parse again — until the file
/// is dropped and its sender with it.
fn run(highlighter: &mut Highlighter, revision: u64, jobs: &Receiver<Job>, done: &Sender<Parsed>) {
    let mut revision = revision;
    let mut waker: Option<SyntaxWaker> = None;
    let mut changed = true;
    loop {
        if changed {
            let tree = highlighter.tree().cloned();
            let folds = highlighter.fold_ranges();
            if done
                .send(Parsed {
                    revision,
                    tree,
                    folds,
                })
                .is_err()
            {
                return;
            }
            if let Some(wake) = &waker {
                wake();
            }
        }
        changed = false;
        // Wait for the next change, then take all that came with it.
        let Ok(first) = jobs.recv() else {
            return;
        };
        let mut next = Some(first);
        while let Some(job) = next {
            match job {
                Job::Edit {
                    revision: now,
                    rope,
                    changes,
                } => {
                    highlighter.edit(&changes, rope, now);
                    revision = now;
                    changed = true;
                }
                Job::Waker(w) => waker = Some(w),
            }
            next = jobs.try_recv().ok();
        }
    }
}
