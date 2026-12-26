//! The question, and the value an app keeps with a session.

use std::path::{Component, Path, PathBuf};

use axiomata_files::path_for_programs;
use serde::{Deserialize, Serialize};

use crate::git;

/// The stored form this crate writes. It rises only when an older reader would misread the new form; a form that
/// changes keeps its old reading in [`Project`]'s `TryFrom`.
const VERSION: u32 = 1;

/// The project of a session started in `folder`: the folder itself or, where it lies in a git repository, the
/// repository, by its main folder — the same one for its subfolders and its worktrees.
///
/// `None` only where `folder` is no folder (any more), or its path is no text.
///
/// `home` is the owner's home folder: a repository that is the home folder or holds it does not make everything below
/// it one project, so a folder there stands for itself, and so does a worktree of such a repository.
///
/// A worktree counts as one only where its repository knows it; copied, moved by hand or pruned, it stands for itself.
/// So does a worktree of a repository whose git folder is not the `.git` in its main folder: a bare one, a submodule,
/// or one made with `--separate-git-dir`. A submodule is a project of its own, the same one in every worktree of the
/// repository around it; where the main folder does not have it checked out, it belongs to that repository.
///
/// What cannot be read counts as not there: for a worktree whose repository lies on a volume that is not mounted, the
/// answer is the worktree. The disk is asked on every call; an app that lists many folders keeps the answers.
#[must_use]
pub fn project_of(folder: &Path, home: &Path) -> Option<Project> {
    let folder = folder
        .canonicalize()
        .ok()
        .filter(|folder| folder.is_dir())?;
    let home = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    let found = git::tree_around(&folder).and_then(|tree| {
        [tree.main, tree.top]
            .into_iter()
            .find(|found| !home.starts_with(found))
    });
    Project::at(found.unwrap_or(folder))
}

/// A project: a folder sessions are started in, or the git repository it lies in, by its main folder.
///
/// Two sessions belong together when their projects are equal; the [`name`](Self::name) is for showing only. The
/// folder is where the project was when it was asked for: it may be gone by now, and a project read from a file is what
/// that file says, not proof that anything is there.
///
/// # Stored
///
/// `{"version":1,"folder":"/…/Glut"}`. Reading fails for a version this build does not know and for a folder
/// [`Project::at`] does not take — and with it, unless the app sees to it, the reading of the whole session around it:
/// an app that must open a session a newer build wrote reads this field on its own.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "Stored", into = "Stored")]
pub struct Project {
    /// As [`Project::at`] takes it, so storing a project never fails.
    folder: PathBuf,
}

impl Project {
    /// The project whose main folder the app already knows, from a database or an older session of its own. The disk is
    /// not asked; for a folder a session starts in, that is [`project_of`].
    ///
    /// `None` for a path that names no one place for good: one that is relative, has a `..` in it, or is no text.
    #[must_use]
    pub fn at(folder: PathBuf) -> Option<Self> {
        let plain = folder.is_absolute()
            && folder
                .components()
                .all(|part| !matches!(part, Component::ParentDir));
        let text = folder.to_str().is_some_and(|text| !text.contains('\0'));
        // One spelling for one folder, and one that programs take.
        let folder = if cfg!(windows) {
            path_for_programs(&folder).into_owned()
        } else {
            folder
        };
        (plain && text).then_some(Self { folder })
    }

    /// The project's main folder, its links resolved; a repository's is the one its worktrees were made from. On
    /// Windows it is written as programs take it (`C:\Users\me\Glut`).
    #[must_use]
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// The project's name: its main folder's own. Whoever made the folder chose it: two projects can have the same one,
    /// and it can hold any character a file name can.
    #[must_use]
    pub fn name(&self) -> &str {
        self.folder
            .file_name()
            .unwrap_or(self.folder.as_os_str())
            .to_str()
            .unwrap_or_default()
    }
}

/// A [`Project`] as it is written down.
#[derive(Serialize, Deserialize)]
struct Stored {
    version: u32,
    folder: PathBuf,
}

/// Why a stored project is not read.
#[derive(Debug, thiserror::Error)]
enum Unreadable {
    #[error("a project of version {0}, newer than this build knows")]
    Version(u32),
    #[error("a project's folder must be an absolute path without `..`")]
    Folder,
}

impl TryFrom<Stored> for Project {
    type Error = Unreadable;

    fn try_from(stored: Stored) -> Result<Self, Unreadable> {
        match stored.version {
            VERSION => Self::at(stored.folder).ok_or(Unreadable::Folder),
            other => Err(Unreadable::Version(other)),
        }
    }
}

impl From<Project> for Stored {
    fn from(project: Project) -> Self {
        Self {
            version: VERSION,
            folder: project.folder,
        }
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn a_folder_has_a_drive_and_one_spelling() {
        let project = Project::at(r"C:\dev\Glut".into()).unwrap();
        assert_eq!(
            Project::at(r"\\?\C:\dev\Glut".into()),
            Some(project.clone())
        );
        assert_eq!(project.name(), "Glut");
        let text = serde_json::to_string(&project).unwrap();
        assert_eq!(text, r#"{"version":1,"folder":"C:\\dev\\Glut"}"#);
        assert_eq!(serde_json::from_str::<Project>(&text).unwrap(), project);
        for other in [r"dev\Glut", r"\dev\Glut", "C:dev", r"C:\dev\..\Glut"] {
            assert_eq!(Project::at(other.into()), None, "{other}");
            let stored = serde_json::json!({"version": 1, "folder": other});
            assert!(
                serde_json::from_value::<Project>(stored).is_err(),
                "{other}"
            );
        }
        let newer = r#"{"version":2,"folder":"C:\\dev\\Glut"}"#;
        assert!(serde_json::from_str::<Project>(newer).is_err());
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::ffi::OsStr;

    use super::*;

    #[test]
    fn a_stored_project_is_read_back_and_its_form_stays() {
        let project = Project::at("/dev/Glut".into()).unwrap();
        let text = serde_json::to_string(&project).unwrap();
        // What sessions on disk hold: a change here needs a new version and the reading of this one.
        assert_eq!(text, r#"{"version":1,"folder":"/dev/Glut"}"#);
        assert_eq!(serde_json::from_str::<Project>(&text).unwrap(), project);
        assert_eq!(project.name(), "Glut");
        // A field added later without a new version does not stop this build.
        let wider = r#"{"version":1,"folder":"/dev/Glut","added":true}"#;
        assert_eq!(serde_json::from_str::<Project>(wider).unwrap(), project);
    }

    #[test]
    fn a_version_not_known_and_a_folder_not_plain_are_not_read() {
        for text in [
            r#"{"version":2,"folder":"/dev/Glut"}"#,
            r#"{"version":0,"folder":"/dev/Glut"}"#,
            r#"{"folder":"/dev/Glut"}"#,
            r#"{"version":1,"folder":"dev/Glut"}"#,
            r#"{"version":1,"folder":""}"#,
            r#"{"version":1,"folder":"/dev/../Glut"}"#,
            r#"{"version":1,"folder":"/dev/Glut\u0000"}"#,
            r#""/dev/Glut""#,
        ] {
            assert!(serde_json::from_str::<Project>(text).is_err(), "{text}");
        }
    }

    #[test]
    fn a_folder_that_is_no_text_is_no_project_a_session_could_keep() {
        use std::os::unix::ffi::OsStrExt as _;
        let odd = Path::new(OsStr::from_bytes(b"/dev/\xff")).to_path_buf();
        assert_eq!(Project::at(odd), None);
    }
}
