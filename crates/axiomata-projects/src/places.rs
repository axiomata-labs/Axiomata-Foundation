//! The folders no project is found in, and the question itself.

use std::path::{Path, PathBuf};

use crate::git;
use crate::project::Project;

/// Temp folders besides the process's own: an app started from a terminal, the Finder or launchd has another `TMPDIR`
/// each, and tools write to all of these. macOS keeps every user's `TMPDIR` below `/var/folders`.
const TEMP: [&str; 3] = ["/tmp", "/var/tmp", "/var/folders"];

/// The project `folder` belongs to, on this machine: the repository it lies in, by its main folder.
///
/// `None` where `folder` is no folder (any more), lies in no repository or in a temp folder, where the repository is
/// the owner's home folder or holds it or lies in a temp folder, or where the folder only claims to be a worktree of a
/// repository that does not know it: one copied, moved by hand or pruned.
///
/// A submodule is a project of its own, the same one in every worktree of the repository around it; where the main
/// folder does not have it checked out, it belongs to that repository. A worktree of a repository whose git folder is
/// not the `.git` in its main folder — a bare one, a submodule, or one made with `--separate-git-dir` — is a project of
/// its own.
///
/// The disk is asked on every call; an app that lists many folders keeps the answers.
#[must_use]
pub fn project_of(folder: &Path) -> Option<Project> {
    Places::here().project_of(folder)
}

/// The places [`project_of`] goes by: the owner's home folder and the temp folders.
///
/// For an app that is told its home instead of reading `HOME`, and for tests, whose repositories lie in a temp folder
/// and would belong to no project otherwise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Places {
    home: Option<PathBuf>,
    temp: Vec<PathBuf>,
}

impl Places {
    /// This machine's: the process's home and temp folder, and the system's temp folders.
    #[must_use]
    pub fn here() -> Self {
        Self::around(std::env::home_dir().as_deref(), std::env::temp_dir())
    }

    /// The places of a process with this `home` and this temp folder of its `own`.
    fn around(home: Option<&Path>, own: PathBuf) -> Self {
        let mut places = Self::new(home, &TEMP.map(PathBuf::from));
        let own = Self::new(None, &[own]).temp;
        // `TMPDIR` is anyone's to set: one that holds the whole home would leave the owner without a project.
        if !own.iter().any(|own| places.holds_home(own)) {
            places.temp.extend(own);
        }
        places
    }

    /// The owner's `home`, if there is one, and the `temp` folders. A relative path among them counts for nothing.
    #[must_use]
    pub fn new(home: Option<&Path>, temp: &[PathBuf]) -> Self {
        Self {
            home: home.filter(|home| home.is_absolute()).map(real),
            temp: temp
                .iter()
                .filter(|temp| temp.is_absolute())
                .map(|temp| real(temp))
                .collect(),
        }
    }

    /// The project `folder` belongs to, as [`project_of`] finds it, going by these places.
    #[must_use]
    pub fn project_of(&self, folder: &Path) -> Option<Project> {
        let folder = folder
            .canonicalize()
            .ok()
            .filter(|folder| folder.is_dir())?;
        // Before anything in it is read: a temp folder is the likeliest to hold somebody else's files.
        if self.is_temp(&folder) {
            return None;
        }
        let main = git::main_folder(&folder)?;
        (!self.is_temp(&main) && !self.holds_home(&main))
            .then(|| Project::at(main))
            .flatten()
    }

    fn is_temp(&self, folder: &Path) -> bool {
        self.temp.iter().any(|temp| folder.starts_with(temp))
    }

    /// Whether `folder` is the home folder or above it: an owner who keeps their home in git has not made everything
    /// below it one project.
    fn holds_home(&self, folder: &Path) -> bool {
        self.home
            .as_deref()
            .is_some_and(|home| home.starts_with(folder))
    }
}

/// `path` with its links resolved (`/tmp` is `/private/tmp`), or as it is where nothing is there.
fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    // The owner's home here is `/owners/me`, which no system has: `/home` is a link on macOS.

    #[test]
    fn the_systems_temp_folders_and_the_processs_own_are_temp() {
        let places = Places::around(Some(Path::new("/owners/me")), "/owners/me/tmp".into());
        for temp in [
            "/tmp/probe",
            "/var/tmp/probe",
            "/var/folders/ab/cd/T",
            "/owners/me/tmp/x",
        ] {
            // As `project_of` asks: the part that is there has its links resolved.
            let temp = Path::new(temp);
            let base = temp.ancestors().find(|base| base.exists()).unwrap();
            let folder = real(base).join(temp.strip_prefix(base).unwrap());
            // `/var/folders` is macOS's; elsewhere nothing is there to resolve.
            assert!(places.is_temp(&folder), "{}", folder.display());
        }
        for folder in ["/owners/me", "/owners/me/tmpfiles", "/owners/me/dev/Glut"] {
            assert!(!places.is_temp(Path::new(folder)), "{folder}");
        }
    }

    #[test]
    fn a_temp_folder_that_holds_the_home_or_is_relative_counts_for_nothing() {
        let project = Path::new("/owners/me/dev/Glut");
        for own in ["/", "/owners", "/owners/me", "", "dev"] {
            let places = Places::around(Some(Path::new("/owners/me")), own.into());
            assert!(!places.is_temp(project), "{own}");
        }
    }
}
