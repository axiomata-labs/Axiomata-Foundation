//! The answers for repositories git itself made. The crate never starts git; these tests do, so that the files read
//! are the ones git writes today and not only the ones we believe it does.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use axiomata_files::path_for_programs;
use axiomata_projects::{Project, project_of};

#[cfg(unix)]
use std::os::unix::fs::symlink;
// Every link these tests make leads to a folder.
#[cfg(windows)]
use std::os::windows::fs::symlink_dir as symlink;

/// A folder of the test's own in the temp folder, gone with it.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("axiomata-projects-{}-{number}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        Self(path_for_programs(&dir).into_owned())
    }

    /// A folder below it, made.
    fn folder(&self, rel: &str) -> PathBuf {
        let folder = self.0.join(rel);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    /// A repository with one commit.
    fn repository(&self, rel: &str) -> PathBuf {
        let folder = self.folder(rel);
        git(&folder, &["init", "--quiet"]);
        git(
            &folder,
            &["commit", "--quiet", "--allow-empty", "-m", "first"],
        );
        folder
    }

    /// The project of a session started in `folder`, for an owner whose home is `home` below.
    fn project_of(&self, folder: &Path) -> Option<Project> {
        project_of(folder, &self.0.join("home"))
    }

    /// The main folder of `folder`'s project.
    fn main_of(&self, folder: &Path) -> Option<PathBuf> {
        self.project_of(folder)
            .map(|project| project.folder().to_path_buf())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Runs git in `folder` with nothing of the owner's: no configuration, and no repository a hook running these tests
/// may have named.
fn git(folder: &Path, args: &[&str]) {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    let done = command
        .env("HOME", folder)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(["-c", "protocol.file.allow=always"])
        .args(args)
        .current_dir(folder)
        .output()
        .unwrap();
    assert!(done.status.success(), "git {args:?}: {done:?}");
}

fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}

#[test]
fn a_repositorys_main_folder_and_its_subfolders_are_one_project() {
    let scratch = Scratch::new();
    let main = scratch.repository("dev/Glut");
    let inner = scratch.folder("dev/Glut/crates/glut/src");
    let project = scratch.project_of(&main).unwrap();
    assert_eq!(project.folder(), main);
    assert_eq!(project.name(), "Glut");
    assert_eq!(scratch.project_of(&inner), Some(project));
    // Through a link from elsewhere it is the same one.
    let link = scratch.0.join("link");
    symlink(&inner, &link).unwrap();
    assert_eq!(scratch.main_of(&link), Some(main.clone()));
    // A repository inside is one of its own.
    let nested = scratch.repository("dev/Glut/vendor/other");
    assert_eq!(scratch.main_of(&nested), Some(nested));
    assert_eq!(scratch.main_of(&main.join("vendor")), Some(main));
}

#[test]
fn a_worktree_belongs_to_the_repository_it_was_made_from() {
    let scratch = Scratch::new();
    let main = scratch.repository("dev/Glut");
    let tree = scratch.0.join("worktrees/feature");
    git(&main, &["worktree", "add", "--quiet", text(&tree)]);
    let inner = scratch.folder("worktrees/feature/src");
    assert_eq!(scratch.main_of(&tree), Some(main.clone()));
    assert_eq!(scratch.main_of(&inner), Some(main.clone()));
    // One inside the repository too.
    let inside = main.join(".claude/worktrees/x");
    git(&main, &["worktree", "add", "--quiet", text(&inside)]);
    assert_eq!(scratch.main_of(&inside), Some(main.clone()));
    // And one whose files name each other by relative paths, as git can write them since 2.48.
    for (file, path) in [
        (
            tree.join(".git"),
            "gitdir: ../../dev/Glut/.git/worktrees/feature\n",
        ),
        (
            main.join(".git/worktrees/feature/gitdir"),
            "../../../../../worktrees/feature/.git\n",
        ),
    ] {
        fs::write(file, path).unwrap();
    }
    assert_eq!(scratch.main_of(&tree), Some(main));
}

#[test]
fn a_worktree_its_repository_does_not_know_stands_for_itself() {
    let scratch = Scratch::new();
    let main = scratch.repository("dev/Glut");
    let tree = scratch.0.join("worktrees/feature");
    git(&main, &["worktree", "add", "--quiet", text(&tree)]);
    // Another folder with the same `.git` file: a copy of the worktree, or one that only claims to be it.
    let copy = scratch.folder("worktrees/copy");
    fs::copy(tree.join(".git"), copy.join(".git")).unwrap();
    assert_eq!(scratch.main_of(&copy), Some(copy.clone()));
    assert_eq!(
        scratch.main_of(&scratch.folder("worktrees/copy/src")),
        Some(copy)
    );
    assert_eq!(scratch.main_of(&tree), Some(main.clone()));
    // Inside a repository it is not that one's either: git does not look further up past a `.git` file.
    let within = scratch.folder("dev/Glut/copy");
    fs::copy(tree.join(".git"), within.join(".git")).unwrap();
    assert_eq!(scratch.main_of(&within), Some(within));
    // The record gone, as after `git worktree prune`: the folder still stands, the repository forgot it.
    fs::remove_dir_all(main.join(".git/worktrees/feature")).unwrap();
    assert_eq!(scratch.main_of(&tree), Some(tree));
}

#[test]
fn a_deleted_worktree_is_no_folder_and_the_kept_project_stays() {
    let scratch = Scratch::new();
    let main = scratch.repository("dev/Glut");
    let tree = scratch.0.join("worktrees/feature");
    git(&main, &["worktree", "add", "--quiet", text(&tree)]);
    let kept = serde_json::to_string(&scratch.project_of(&tree)).unwrap();
    git(&main, &["worktree", "remove", text(&tree)]);
    assert_eq!(scratch.main_of(&tree), None);
    let kept: Option<Project> = serde_json::from_str(&kept).unwrap();
    assert_eq!(kept, scratch.project_of(&main));
    // Deleted inside the repository, it is not guessed from the folders above either.
    let inside = main.join("trees/x");
    git(&main, &["worktree", "add", "--quiet", text(&inside)]);
    fs::remove_dir_all(&inside).unwrap();
    assert_eq!(scratch.main_of(&inside), None);
}

#[test]
fn a_worktree_whose_repository_is_gone_stands_for_itself() {
    let scratch = Scratch::new();
    let main = scratch.repository("dev/Glut");
    let tree = scratch.0.join("worktrees/feature");
    git(&main, &["worktree", "add", "--quiet", text(&tree)]);
    fs::remove_dir_all(&main).unwrap();
    assert_eq!(scratch.main_of(&tree), Some(tree));
}

#[test]
fn a_folder_without_git_is_its_own_project() {
    let scratch = Scratch::new();
    let research = scratch.folder("home/Documents/research");
    let project = scratch.project_of(&research).unwrap();
    assert_eq!(project.folder(), research);
    assert_eq!(project.name(), "research");
    // Every session started there has the same one; a folder inside it is a project of its own.
    assert_eq!(scratch.project_of(&research), Some(project));
    let inner = scratch.folder("home/Documents/research/sources");
    assert_eq!(scratch.main_of(&inner), Some(inner));
    // So is a repository's copy without its `.git`, and the folder repositories lie in.
    let main = scratch.repository("dev/Glut");
    fs::write(main.join("Cargo.toml"), "").unwrap();
    let copy = scratch.folder("copies/Glut");
    fs::copy(main.join("Cargo.toml"), copy.join("Cargo.toml")).unwrap();
    assert_eq!(scratch.main_of(&copy), Some(copy));
    let dev = scratch.0.join("dev");
    assert_eq!(scratch.main_of(&dev), Some(dev));
}

#[test]
fn what_is_no_folder_has_no_project() {
    let scratch = Scratch::new();
    let main = scratch.repository("dev/Glut");
    fs::write(main.join("Cargo.toml"), "").unwrap();
    assert_eq!(scratch.main_of(&main.join("Cargo.toml")), None);
    assert_eq!(scratch.main_of(&scratch.0.join("nowhere")), None);
}

#[test]
fn a_home_folder_kept_in_git_is_not_one_project_with_all_below_it() {
    let scratch = Scratch::new();
    let home = scratch.repository("home");
    let plain = scratch.folder("home/Documents/notes");
    let project = scratch.repository("home/dev/Glut");
    assert_eq!(scratch.main_of(&home), Some(home.clone()));
    assert_eq!(scratch.main_of(&plain), Some(plain.clone()));
    assert_eq!(scratch.main_of(&project), Some(project));
    // A home folder given through a link is the same one.
    let link = scratch.0.join("link");
    symlink(&home, &link).unwrap();
    let found = project_of(&plain, &link).unwrap();
    assert_eq!(found.folder(), plain);
    // A worktree of it is one project all the same, with its subfolders.
    let tree = scratch.0.join("worktrees/dotfiles");
    git(&home, &["worktree", "add", "--quiet", text(&tree)]);
    let inner = scratch.folder("worktrees/dotfiles/src");
    assert_eq!(scratch.main_of(&tree), Some(tree.clone()));
    assert_eq!(scratch.main_of(&inner), Some(tree));
    // Nor is a repository above the home folder.
    git(&scratch.0, &["init", "--quiet"]);
    let elsewhere = scratch.folder("elsewhere");
    assert_eq!(scratch.main_of(&elsewhere), Some(elsewhere));
}

#[test]
fn a_submodule_and_a_repository_with_its_git_folder_elsewhere_are_their_own() {
    let scratch = Scratch::new();
    let library = scratch.repository("dev/library");
    let main = scratch.repository("dev/Glut");
    git(
        &main,
        &[
            "submodule",
            "--quiet",
            "add",
            text(&library),
            "vendor/library",
        ],
    );
    let module = main.join("vendor/library");
    assert!(module.join(".git").is_file());
    assert_eq!(scratch.main_of(&module), Some(module));
    let apart = scratch.folder("dev/apart");
    let store = format!("--separate-git-dir={}", text(&scratch.0.join("store")));
    git(&apart, &["init", "--quiet", &store]);
    assert_eq!(scratch.main_of(&apart), Some(apart));
}

#[test]
fn a_submodule_is_the_same_project_in_every_worktree() {
    let scratch = Scratch::new();
    let library = scratch.repository("dev/library");
    let main = scratch.repository("dev/Glut");
    let add = [
        "submodule",
        "--quiet",
        "add",
        text(&library),
        "vendor/library",
    ];
    git(&main, &add);
    git(&main, &["commit", "--quiet", "-m", "library"]);
    let tree = scratch.0.join("worktrees/feature");
    git(&main, &["worktree", "add", "--quiet", text(&tree)]);
    git(&tree, &["submodule", "--quiet", "update", "--init"]);
    let module = tree.join("vendor/library");
    let inner = scratch.folder("worktrees/feature/vendor/library/src");
    assert!(module.join(".git").is_file());
    assert_eq!(scratch.main_of(&module), Some(main.join("vendor/library")));
    assert_eq!(scratch.main_of(&inner), Some(main.join("vendor/library")));
    // A repository made in the worktree by hand is no submodule of it.
    let own = scratch.repository("worktrees/feature/own");
    assert_eq!(scratch.main_of(&own), Some(own));
    let store = format!("--separate-git-dir={}", text(&scratch.0.join("store")));
    let apart = scratch.folder("worktrees/feature/apart");
    git(&apart, &["init", "--quiet", &store]);
    assert_eq!(scratch.main_of(&apart), Some(apart));
    // Not checked out in the main folder, it is the main folder's project: never one inside the worktree.
    git(
        &main,
        &["submodule", "--quiet", "deinit", "--force", "--all"],
    );
    assert_eq!(scratch.main_of(&module), Some(main));
}

#[test]
fn a_worktree_of_a_submodule_stands_for_itself() {
    let scratch = Scratch::new();
    let library = scratch.repository("dev/library");
    let main = scratch.repository("dev/Glut");
    git(
        &main,
        &["submodule", "--quiet", "add", text(&library), "library"],
    );
    let tree = scratch.0.join("worktrees/library");
    let add = ["worktree", "add", "--quiet", "-b", "x", text(&tree)];
    git(&main.join("library"), &add);
    assert_eq!(scratch.main_of(&tree), Some(tree));
}

#[test]
fn a_git_link_to_another_repositorys_git_folder_claims_only_its_own_folder() {
    let scratch = Scratch::new();
    let main = scratch.repository("dev/Glut");
    let linked = scratch.folder("dev/linked");
    symlink(main.join(".git"), linked.join(".git")).unwrap();
    assert_eq!(scratch.main_of(&linked), Some(linked));
}

#[test]
fn a_bare_repositorys_worktree_stands_for_itself() {
    let scratch = Scratch::new();
    let main = scratch.repository("dev/Glut");
    let bare = scratch.0.join("dev/Glut.git");
    git(&main, &["clone", "--quiet", "--bare", ".", text(&bare)]);
    let tree = scratch.0.join("dev/feature");
    git(
        &bare,
        &["worktree", "add", "--quiet", "-b", "feature", text(&tree)],
    );
    assert_eq!(scratch.main_of(&tree), Some(tree));
}
