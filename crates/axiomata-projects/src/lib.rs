//! Which project does a session started in this folder belong to? (`docs/plans/projects.md`)
//!
//! The folder an agent is started in is the project, with as many sessions as one likes. Where it lies in a git
//! repository, the repository is: its subfolders and its worktrees are the same project. An app asks once, **when it
//! makes a session**, and keeps the answer with it; it never derives it again, so the session keeps its project when
//! its worktree is gone. A helper's session takes the project of the one that made it — the caller passes it on instead
//! of guessing it from the helper's folder.
//!
//! * **Git is never started.** The folder may be anyone's, and a repository's configuration can name programs git
//!   runs. Only git's own small files are read, through `axiomata-files`.
//! * **A worktree counts only where its repository knows it.** Anyone can write a `.git` file naming any repository;
//!   the repository's own record of the worktree must point back at it.
//!
//! ```no_run
//! use std::path::Path;
//!
//! let home = Path::new("/Users/me");
//! let project = axiomata_projects::project_of(&home.join("Development/Glut/crates"), home);
//! assert_eq!(project.as_ref().map(|project| project.name()), Some("Glut"));
//! ```
//!
//! The calls block on the disk, and a hostile `.git` file can name a place that is slow to answer (a network volume):
//! an app with a window makes them off its UI thread.

#![forbid(unsafe_code)]

mod git;
mod project;

pub use project::{Project, project_of};
