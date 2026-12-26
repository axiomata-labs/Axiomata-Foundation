//! A repository's main folder, found through git's own files (`gitrepository-layout(5)`); git is never started.

use std::fs;
use std::path::{Path, PathBuf};

use axiomata_files::{LinkPolicy, Root, read_text, resolve_here};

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
pub(crate) struct Tree {
    /// Its top folder, which holds the `.git`.
    pub(crate) top: PathBuf,
    /// Its git folder: the `.git` itself, or where the `.git` file points.
    git: PathBuf,
    /// The main folder of the project it belongs to.
    pub(crate) main: PathBuf,
    /// The worktree it is, or lies in as a submodule.
    worktree: Option<Worktree>,
}

/// A worktree its repository confirmed.
struct Worktree {
    top: PathBuf,
    /// The main folder of the repository it was made from.
    main: PathBuf,
}

/// The working tree `folder` lies in; `None` where no `.git` is around it. `folder` has its links resolved.
pub(crate) fn tree_around(folder: &Path) -> Option<Tree> {
    tree_of(folder, MOST_NESTED)
}

/// [`tree_around`], looking through `nested` submodules at most.
///
/// The nearest `.git` decides, as in git. One that is neither a repository nor a file naming one is a stray: passed
/// over, so that an empty `.git` in a folder does not make everything below that folder one project.
fn tree_of(folder: &Path, nested: usize) -> Option<Tree> {
    for top in folder.ancestors() {
        let git = top.join(DOT_GIT);
        let Ok(found) = resolve_here(top, Path::new(DOT_GIT)).and_then(fs::metadata) else {
            continue;
        };
        if found.is_dir() && is_repository(&git) {
            // A link to another repository's git folder is followed, as git does: it claims no folder but its own.
            return Some(Tree::alone(top, git));
        }
        if found.is_file()
            && let Some(named) = named_git(top)
        {
            // What the file says counts only as far as it is confirmed: else the tree stands for itself.
            return Some(linked_tree(top, &named, nested).unwrap_or_else(|| Tree::alone(top, git)));
        }
    }
    None
}

impl Tree {
    /// The tree `top` that belongs to no other.
    fn alone(top: &Path, git: PathBuf) -> Self {
        Self {
            top: top.to_path_buf(),
            git,
            main: top.to_path_buf(),
            worktree: None,
        }
    }
}

/// The path the `.git` file in `top` names, as it is written there; `None` where it does not have git's form.
fn named_git(top: &Path) -> Option<String> {
    let text = read_line(top, DOT_GIT)?;
    text.strip_prefix(GITDIR_PREFIX).map(str::to_owned)
}

/// The working tree `top`, whose `.git` is a file naming `named`: a worktree, a submodule, or one with its git folder
/// elsewhere. `None` where that is no repository, or one that does not know this worktree.
fn linked_tree(top: &Path, named: &str, nested: usize) -> Option<Tree> {
    let git = resolved(top, named)?;
    if fs::symlink_metadata(git.join("commondir")).is_ok() {
        let main = main_of_worktree(top, &git)?;
        let worktree = (main != top).then(|| Worktree {
            top: top.to_path_buf(),
            main: main.clone(),
        });
        return Some(Tree {
            main,
            worktree,
            ..Tree::alone(top, git)
        });
    }
    if !is_repository(&git) {
        return None;
    }
    let Some(worktree) = worktree_around(top, &git, nested) else {
        // It claims no folder but its own, so nothing has to confirm it.
        return Some(Tree::alone(top, git));
    };
    Some(Tree {
        main: main_of_submodule(top, &worktree),
        worktree: Some(worktree),
        ..Tree::alone(top, git)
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
        // No link in the main folder leads out of it.
        .filter(|there| resolve_here(&worktree.main, there).is_ok_and(|real| real == *there))
        .filter(|there| resolve_here(there, Path::new(DOT_GIT)).is_ok())
        .unwrap_or_else(|| worktree.main.clone())
}

/// Whether `dir` is a repository's git folder, by what git itself looks for.
fn is_repository(dir: &Path) -> bool {
    // `HEAD` may be a symbolic link to a branch not born yet, so it only has to be there.
    fs::symlink_metadata(dir.join("HEAD")).is_ok()
        && ["objects", "refs"]
            .iter()
            .all(|part| resolve_here(dir, Path::new(part)).is_ok_and(|part| part.is_dir()))
}

/// The path git wrote as `text` into a file in `dir`, its links resolved; `None` where nothing is there. The text is
/// anyone's: one that names another machine is not looked up.
fn resolved(dir: &Path, text: &str) -> Option<PathBuf> {
    (!text.is_empty())
        .then(|| resolve_here(dir, Path::new(text)).ok())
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
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    // Every link these tests make stands for a file.
    #[cfg(windows)]
    use std::os::windows::fs::symlink_file as symlink;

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
            tree_around(&self.path(rel)).map(|tree| tree.main)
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
        assert_eq!(scratch.main_of("forged"), Some(scratch.path("forged")));
        // In a `worktrees` folder of its own as well.
        scratch.write("forged/.git", "gitdir: worktrees/record\n");
        scratch.write("forged/worktrees/record/commondir", "../../../main/.git\n");
        scratch.write("forged/worktrees/record/gitdir", "../../.git\n");
        assert_eq!(scratch.main_of("forged"), Some(scratch.path("forged")));
    }

    /// Nothing here may ask for the other machine: the name cannot be one, and to be told so takes Windows seconds.
    #[cfg(windows)]
    #[test]
    fn no_file_of_git_s_sends_the_search_to_another_machine() {
        let scratch = Scratch::new("away");
        let away = r"\\axiomata.invalid\share";
        let started = std::time::Instant::now();
        for named in [away, "//axiomata.invalid/share/x", r"\\.\pipe\x"] {
            scratch.write("tree/.git", &format!("gitdir: {named}\n"));
            assert_eq!(scratch.main_of("tree"), Some(scratch.path("tree")));
        }
        scratch.worktree();
        let record = "main/.git/worktrees/tree";
        for part in ["commondir", "gitdir"] {
            scratch.worktree();
            scratch.write(&format!("{record}/{part}"), &format!("{away}\n"));
            assert_eq!(scratch.main_of("tree"), Some(scratch.path("tree")));
        }
        // A link does no more.
        fs::create_dir_all(scratch.path("linked")).unwrap();
        std::os::windows::fs::symlink_dir(away, scratch.path("linked/.git")).unwrap();
        assert_eq!(scratch.main_of("linked"), None);
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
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
        // It is no file of git's, so it is passed over.
        assert_eq!(scratch.main_of("linked"), None);
        // Nor one to a file inside the same folder, which the reading itself would allow.
        symlink(scratch.path("tree/.git"), scratch.path(".git")).unwrap();
        assert_eq!(scratch.main_of(""), Some(scratch.0.clone()));
    }

    #[cfg(unix)]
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
        assert_eq!(scratch.main_of("tree"), Some(scratch.path("tree")));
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
    fn a_link_in_place_of_a_git_file_inside_a_repository_is_passed_over() {
        let scratch = Scratch::new("link-inside");
        scratch.worktree();
        fs::create_dir_all(scratch.path("main/linked")).unwrap();
        symlink(scratch.path("tree/.git"), scratch.path("main/linked/.git")).unwrap();
        assert_eq!(scratch.main_of("main/linked"), Some(scratch.path("main")));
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
        #[cfg(unix)]
        symlink(scratch.path("main/b"), scratch.path("main/a/b")).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(scratch.path("main/b"), scratch.path("main/a/b"))
            .unwrap();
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

    #[test]
    fn a_git_file_that_names_no_repository_leaves_the_tree_to_itself() {
        let scratch = Scratch::new("odd");
        scratch.worktree();
        for text in [
            "gitdir: \n",
            "gitdir: nowhere",
            "gitdir: ..",
            "gitdir: ../.git/worktrees/tree",
        ] {
            scratch.write("main/odd/.git", text);
            assert_eq!(
                scratch.main_of("main/odd"),
                Some(scratch.path("main/odd")),
                "{text}"
            );
        }
    }

    #[test]
    fn a_file_named_git_without_gits_form_is_passed_over() {
        let scratch = Scratch::new("stray");
        scratch.repository("main/.git");
        fs::create_dir_all(scratch.path("plain/research")).unwrap();
        for text in ["", "gitdir:", "notes", "gitdir: ../.git\0"] {
            scratch.write("main/inner/.git", text);
            assert_eq!(
                scratch.main_of("main/inner"),
                Some(scratch.path("main")),
                "{text}"
            );
            // In a folder of plain folders it does not make them one project.
            scratch.write("plain/.git", text);
            assert_eq!(scratch.main_of("plain/research"), None, "{text}");
        }
    }

    #[test]
    fn a_git_file_longer_than_its_limit_is_not_read() {
        let scratch = Scratch::new("long");
        scratch.worktree();
        let line = "gitdir: ../main/.git/worktrees/tree";
        let limit = usize::try_from(MOST_BYTES).unwrap();
        // Line ends are trimmed after the read, so only the size decides these two.
        let padded = |length: usize| {
            format!(
                "{line}{}",
                "\r\n".repeat(length)[..length - line.len()].to_owned()
            )
        };
        scratch.write("tree/.git", &padded(limit));
        assert_eq!(scratch.main_of("tree"), Some(scratch.path("main")));
        scratch.write("tree/.git", &padded(limit + 1));
        assert_eq!(scratch.main_of("tree"), None);
    }

    #[test]
    fn a_worktree_record_in_a_folder_that_is_no_repository_confirms_nothing() {
        let scratch = Scratch::new("no-common");
        scratch.worktree();
        fs::remove_dir_all(scratch.path("main/.git/objects")).unwrap();
        assert_eq!(scratch.main_of("tree"), Some(scratch.path("tree")));
    }
}
