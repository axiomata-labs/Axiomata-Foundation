//! A repository's main folder, found through git's own files (`gitrepository-layout(5)`); git is never started.

use std::fs;
use std::path::{Path, PathBuf};

use axiomata_files::{LinkPolicy, Root, read_text};

/// A repository's folder, or the file that names it, at the top of a working tree.
const DOT_GIT: &str = ".git";
/// What a `.git` file starts with.
const GITDIR_PREFIX: &str = "gitdir: ";
/// The most read of a file that holds one path: longer than any path the system opens, and no more.
const MOST_BYTES: u64 = 8 * 1024;

/// How many submodules within submodules are looked through for the worktree around them. Each costs another look at
/// the folders above, and a hostile folder can nest hundreds.
const MOST_NESTED: usize = 8;

/// A working tree, by what its `.git` says.
struct Tree {
    /// Its git folder: the `.git` itself, or where the `.git` file points.
    git: PathBuf,
    /// The main folder of the project it belongs to.
    main: PathBuf,
    /// The worktree it is, or lies in as a submodule.
    worktree: Option<Worktree>,
}

/// A worktree its repository confirmed.
struct Worktree {
    top: PathBuf,
    /// The main folder of the repository it was made from.
    main: PathBuf,
}

/// The main folder of the repository `folder` lies in; `None` outside one. `folder` has its links resolved.
pub(crate) fn main_folder(folder: &Path) -> Option<PathBuf> {
    tree_of(folder, MOST_NESTED).map(|tree| tree.main)
}

/// The working tree `folder` lies in, looking through `nested` submodules at most.
///
/// The nearest `.git` decides, as in git: a `.git` folder that is no repository is passed over, a `.git` file is not.
fn tree_of(folder: &Path, nested: usize) -> Option<Tree> {
    for top in folder.ancestors() {
        let git = top.join(DOT_GIT);
        let Ok(found) = fs::metadata(&git) else {
            continue;
        };
        if found.is_dir() && is_repository(&git) {
            // A link to another repository's git folder is followed, as git does: it claims no folder but its own.
            return Some(Tree {
                git,
                main: top.to_path_buf(),
                worktree: None,
            });
        }
        if found.is_file() {
            return linked_tree(top, nested);
        }
    }
    None
}

/// The working tree `top`, whose `.git` is a file: a worktree, a submodule, or one with its git folder elsewhere.
fn linked_tree(top: &Path, nested: usize) -> Option<Tree> {
    let text = read_line(top, DOT_GIT)?;
    let git = resolved(top, text.strip_prefix(GITDIR_PREFIX)?)?;
    if fs::symlink_metadata(git.join("commondir")).is_ok() {
        let main = main_of_worktree(top, &git)?;
        let worktree = (main != top).then(|| Worktree {
            top: top.to_path_buf(),
            main: main.clone(),
        });
        return Some(Tree {
            git,
            main,
            worktree,
        });
    }
    if !is_repository(&git) {
        return None;
    }
    let worktree = worktree_around(top, &git, nested);
    let main = worktree.as_ref().map_or_else(
        // It claims no folder but its own, so nothing has to confirm it.
        || top.to_path_buf(),
        |worktree| main_of_submodule(top, worktree),
    );
    Some(Tree {
        git,
        main,
        worktree,
    })
}

/// The main folder the worktree `top` was made from; `None` unless the repository's `record` of it confirms it.
fn main_of_worktree(top: &Path, record: &Path) -> Option<PathBuf> {
    let common = resolved(record, &read_line(record, "commondir")?)?;
    // The `.git` file is anyone's to write (and is copied along with the folder); the record in the repository is
    // written by git alone. Only the two together make a worktree.
    let recorded = resolved(record, &read_line(record, "gitdir")?)? == top.join(DOT_GIT);
    let inside = record.parent() == Some(common.join("worktrees").as_path());
    if !(recorded && inside && is_repository(&common)) {
        return None;
    }
    if common.file_name().is_some_and(|name| name == DOT_GIT) {
        common.parent().map(Path::to_path_buf)
    } else {
        // A bare repository has no main folder, and one with its git folder elsewhere names it only in its
        // configuration: each of their worktrees stands for itself.
        Some(top.to_path_buf())
    }
}

/// The worktree the submodule `top` is checked out in, if it is one and lies in a worktree.
fn worktree_around(top: &Path, git: &Path, nested: usize) -> Option<Worktree> {
    let outer = tree_of(top.parent()?, nested.checked_sub(1)?)?;
    // Git keeps the submodules of a worktree within the worktree's own record, and theirs within their git folders.
    git.starts_with(outer.git.join("modules"))
        .then_some(outer.worktree)
        .flatten()
}

/// The project of the submodule `top` in `worktree`: the same submodule in the main folder, or the main folder where it
/// is not checked out there. The worktree goes, and a project inside it would go with it.
fn main_of_submodule(top: &Path, worktree: &Worktree) -> PathBuf {
    top.strip_prefix(&worktree.top)
        .map(|inside| worktree.main.join(inside))
        .ok()
        .filter(|there| there.join(DOT_GIT).exists())
        // No link in the main folder leads out of it.
        .filter(|there| there.canonicalize().is_ok_and(|real| real == *there))
        .unwrap_or_else(|| worktree.main.clone())
}

/// Whether `dir` is a repository's git folder, by what git itself looks for.
fn is_repository(dir: &Path) -> bool {
    // `HEAD` may be a symbolic link to a branch not born yet, so it only has to be there.
    fs::symlink_metadata(dir.join("HEAD")).is_ok()
        && dir.join("objects").is_dir()
        && dir.join("refs").is_dir()
}

/// The path git wrote as `text` into a file in `dir`, its links resolved; `None` where nothing is there.
fn resolved(dir: &Path, text: &str) -> Option<PathBuf> {
    (!text.is_empty())
        .then(|| dir.join(text).canonicalize().ok())
        .flatten()
}

/// The text of git's file `name` in `dir`, without its line end; `None` where it is no small regular text file. The
/// folder is anyone's: a FIFO or a device must not hold the caller up, and no link leads out of it.
fn read_line(dir: &Path, name: &str) -> Option<String> {
    let root = Root::dir(dir, LinkPolicy::Contained).ok()?;
    let text = read_text(&root, name, MOST_BYTES).ok()?.content;
    Some(text.trim_end_matches(['\n', '\r']).to_owned())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    /// A folder of the test's own in the temp folder, gone with it.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let name = format!("axiomata-projects-git-{name}-{}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir.canonicalize().unwrap())
        }

        fn path(&self, rel: &str) -> PathBuf {
            self.0.join(rel)
        }

        fn write(&self, rel: &str, text: &str) {
            let path = self.path(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        /// What makes `rel` a git folder.
        fn repository(&self, rel: &str) {
            self.write(&format!("{rel}/HEAD"), "ref: refs/heads/main\n");
            for part in ["objects", "refs"] {
                fs::create_dir_all(self.path(rel).join(part)).unwrap();
            }
        }

        /// The repository `main` and its worktree `tree`, as git writes both.
        fn worktree(&self) {
            self.repository("main/.git");
            self.write("tree/.git", "gitdir: ../main/.git/worktrees/tree\n");
            self.write("main/.git/worktrees/tree/HEAD", "ref: refs/heads/tree\n");
            self.write("main/.git/worktrees/tree/commondir", "../..\n");
            let back = format!("{}\n", self.path("tree/.git").display());
            self.write("main/.git/worktrees/tree/gitdir", &back);
        }

        fn main_of(&self, rel: &str) -> Option<PathBuf> {
            main_folder(&self.path(rel))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_git_folder_that_is_no_repository_is_passed_over() {
        let scratch = Scratch::new("empty");
        scratch.repository("main/.git");
        fs::create_dir_all(scratch.path("main/inner/.git")).unwrap();
        assert_eq!(scratch.main_of("main/inner"), Some(scratch.path("main")));
    }

    #[test]
    fn a_record_outside_the_repository_it_names_makes_no_worktree() {
        let scratch = Scratch::new("outside");
        scratch.worktree();
        assert_eq!(scratch.main_of("tree"), Some(scratch.path("main")));
        // A record of the claimant's own making, naming the folder that claims and a repository of somebody else's.
        scratch.write("forged/.git", "gitdir: record\n");
        scratch.write("forged/record/commondir", "../../main/.git\n");
        scratch.write("forged/record/gitdir", "../.git\n");
        assert_eq!(scratch.main_of("forged"), None);
        // In a `worktrees` folder of its own as well.
        scratch.write("forged/.git", "gitdir: worktrees/record\n");
        scratch.write("forged/worktrees/record/commondir", "../../../main/.git\n");
        scratch.write("forged/worktrees/record/gitdir", "../../.git\n");
        assert_eq!(scratch.main_of("forged"), None);
    }

    #[test]
    fn a_link_in_place_of_the_git_file_borrows_no_project() {
        let scratch = Scratch::new("link");
        scratch.worktree();
        // By its whole path, so that it names the same record from wherever it is read.
        let record = scratch.path("main/.git/worktrees/tree");
        scratch.write("tree/.git", &format!("gitdir: {}\n", record.display()));
        assert_eq!(scratch.main_of("tree"), Some(scratch.path("main")));
        fs::create_dir_all(scratch.path("linked")).unwrap();
        symlink(scratch.path("tree/.git"), scratch.path("linked/.git")).unwrap();
        assert_eq!(scratch.main_of("linked"), None);
        // Nor one to a file inside the same folder, which the reading itself would allow.
        symlink(scratch.path("tree/.git"), scratch.path(".git")).unwrap();
        assert_eq!(scratch.main_of(""), None);
    }

    #[test]
    fn a_git_file_that_names_nothing_is_no_repository() {
        let scratch = Scratch::new("odd");
        scratch.worktree();
        scratch.repository("store");
        for text in [
            "",
            "gitdir:",
            "gitdir: ",
            "gitdir: \n",
            "store",
            "gitdir: nowhere",
            "gitdir: ../main",
            "gitdir: ../store\0",
            "gitdir: ../store\nmore",
        ] {
            scratch.write("odd/.git", text);
            assert_eq!(scratch.main_of("odd"), None, "{text:.40}");
        }
        scratch.write("odd/.git", "gitdir: ../store\r\n");
        assert_eq!(scratch.main_of("odd"), Some(scratch.path("odd")));
    }

    #[test]
    fn a_fifo_in_place_of_a_git_file_holds_nothing_up() {
        let scratch = Scratch::new("fifo");
        scratch.worktree();
        let record = scratch.path("main/.git/worktrees/tree/gitdir");
        fs::remove_file(&record).unwrap();
        fs::create_dir_all(scratch.path("plain")).unwrap();
        for fifo in [record, scratch.path("plain/.git")] {
            let made = std::process::Command::new("mkfifo").arg(fifo).status();
            assert!(made.unwrap().success());
        }
        assert_eq!(scratch.main_of("tree"), None);
        assert_eq!(scratch.main_of("plain"), None);
    }

    #[test]
    fn a_git_folder_missing_one_of_its_parts_is_passed_over() {
        let scratch = Scratch::new("parts");
        scratch.repository("main/.git");
        for part in ["HEAD", "objects", "refs"] {
            scratch.repository("main/inner/.git");
            let gone = scratch.path(&format!("main/inner/.git/{part}"));
            if gone.is_dir() {
                fs::remove_dir_all(&gone).unwrap();
            } else {
                fs::remove_file(&gone).unwrap();
            }
            assert_eq!(
                scratch.main_of("main/inner"),
                Some(scratch.path("main")),
                "without {part}"
            );
            fs::remove_dir_all(scratch.path("main/inner")).unwrap();
        }
    }

    #[test]
    fn a_head_that_is_a_link_to_an_unborn_branch_still_makes_a_repository() {
        let scratch = Scratch::new("unborn");
        scratch.repository("repo/.git");
        let head = scratch.path("repo/.git/HEAD");
        fs::remove_file(&head).unwrap();
        symlink("refs/heads/unborn", &head).unwrap();
        assert_eq!(scratch.main_of("repo"), Some(scratch.path("repo")));
    }

    #[test]
    fn an_empty_gitdir_line_names_no_repository_even_where_the_folder_is_one() {
        let scratch = Scratch::new("empty-gitdir");
        scratch.repository("odd");
        scratch.write("odd/.git", "gitdir: \n");
        assert_eq!(scratch.main_of("odd"), None);
    }

    #[test]
    fn a_git_file_longer_than_its_limit_is_no_repository() {
        let scratch = Scratch::new("long");
        scratch.repository("store");
        let line = "gitdir: ../store";
        let limit = usize::try_from(MOST_BYTES).unwrap();
        // Trailing line ends are trimmed after the read, so only the size decides these two.
        scratch.write(
            "at/.git",
            &format!("{line}{}", "\n".repeat(limit - line.len())),
        );
        assert_eq!(scratch.main_of("at"), Some(scratch.path("at")));
        scratch.write(
            "over/.git",
            &format!("{line}{}", "\n".repeat(limit - line.len() + 1)),
        );
        assert_eq!(scratch.main_of("over"), None);
    }

    #[test]
    fn a_link_in_place_of_a_git_file_inside_a_repository_is_no_project() {
        let scratch = Scratch::new("link-inside");
        scratch.worktree();
        fs::create_dir_all(scratch.path("main/linked")).unwrap();
        symlink(scratch.path("tree/.git"), scratch.path("main/linked/.git")).unwrap();
        assert_eq!(scratch.main_of("main/linked"), None);
    }

    #[test]
    fn a_git_file_reached_by_a_link_out_of_its_folder_borrows_no_project() {
        let scratch = Scratch::new("link-out");
        scratch.repository("store");
        scratch.write("elsewhere/gitfile", "gitdir: ../store\n");
        fs::create_dir_all(scratch.path("tree")).unwrap();
        symlink(scratch.path("elsewhere/gitfile"), scratch.path("tree/.git")).unwrap();
        assert_eq!(scratch.main_of("tree"), None);
    }

    #[test]
    fn a_worktree_record_in_a_folder_that_is_no_repository_belongs_to_none() {
        let scratch = Scratch::new("no-common");
        scratch.write("common/worktrees/tree/HEAD", "ref: refs/heads/tree\n");
        scratch.write("common/worktrees/tree/commondir", "../..\n");
        let back = format!("{}\n", scratch.path("tree/.git").display());
        scratch.write("common/worktrees/tree/gitdir", &back);
        let record = scratch.path("common/worktrees/tree");
        scratch.write("tree/.git", &format!("gitdir: {}\n", record.display()));
        assert_eq!(scratch.main_of("tree"), None);
    }

    #[test]
    fn submodules_within_submodules_are_looked_for_where_they_lie_in_the_main_folder() {
        let scratch = Scratch::new("nested");
        scratch.worktree();
        let record = scratch.path("main/.git/worktrees/tree");
        for (top, git) in [("tree/a", "modules/a"), ("tree/a/b", "modules/a/modules/b")] {
            scratch.repository(&format!("main/.git/worktrees/tree/{git}"));
            let link = format!("gitdir: {}\n", record.join(git).display());
            scratch.write(&format!("{top}/.git"), &link);
        }
        // Another submodule of the same name at the top of the main folder is not the one in `a`.
        scratch.repository("main/b/.git");
        assert_eq!(scratch.main_of("tree/a/b"), Some(scratch.path("main")));
        scratch.repository("main/a/b/.git");
        assert_eq!(scratch.main_of("tree/a/b"), Some(scratch.path("main/a/b")));
        // A link there leads to no other folder.
        fs::remove_dir_all(scratch.path("main/a/b")).unwrap();
        symlink(scratch.path("main/b"), scratch.path("main/a/b")).unwrap();
        assert_eq!(scratch.main_of("tree/a/b"), Some(scratch.path("main")));
    }

    #[test]
    fn only_so_many_submodules_are_looked_through() {
        let scratch = Scratch::new("deep");
        scratch.worktree();
        let (mut top, mut git) = ("tree".to_owned(), "main/.git/worktrees/tree".to_owned());
        for depth in 1..=MOST_NESTED + 1 {
            top.push_str("/s");
            git.push_str("/modules/s");
            scratch.repository(&git);
            let link = format!("gitdir: {}\n", scratch.path(&git).display());
            scratch.write(&format!("{top}/.git"), &link);
            // Too deep, it stands for itself: the folders above are not looked at once more for each level.
            let expected = if depth <= MOST_NESTED { "main" } else { &top };
            assert_eq!(
                scratch.main_of(&top),
                Some(scratch.path(expected)),
                "{depth}"
            );
        }
    }
}
