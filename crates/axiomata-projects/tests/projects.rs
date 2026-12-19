//! The answers for repositories git itself made. The crate never starts git; these tests do, so that the files read
//! are the ones git writes today and not only the ones we believe it does.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use axiomata_projects::{Places, Project, project_of};

/// A folder of the test's own in the temp folder, gone with it.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("axiomata-projects-{}-{number}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir_all(&dir).unwrap();
        Self(dir.canonicalize().unwrap())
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

    /// The places without the real temp folders, where these repositories lie.
    fn places(&self) -> Places {
        Places::new(Some(&self.0.join("home")), &[self.0.join("temp")])
    }

    /// The main folder of `folder`'s project.
    fn main_of(&self, folder: &Path) -> Option<PathBuf> {
        self.places()
            .project_of(folder)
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
    let project = scratch.places().project_of(&main).unwrap();
    assert_eq!(project.folder(), main);
    assert_eq!(project.name(), "Glut");
    assert_eq!(scratch.places().project_of(&inner), Some(project));
    // Through a link from elsewhere it is the same one.
    let link = scratch.0.join("link");
    std::os::unix::fs::symlink(&inner, &link).unwrap();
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
fn a_worktree_its_repository_does_not_know_belongs_to_none() {
    let scratch = Scratch::new();
    let main = scratch.repository("dev/Glut");
    let tree = scratch.0.join("worktrees/feature");
    git(&main, &["worktree", "add", "--quiet", text(&tree)]);
    // Another folder with the same `.git` file: a copy of the worktree, or one that only claims to be it.
    let copy = scratch.folder("worktrees/copy");
    fs::copy(tree.join(".git"), copy.join(".git")).unwrap();
    assert_eq!(scratch.main_of(&copy), None);
    assert_eq!(scratch.main_of(&tree), Some(main.clone()));
    // Inside a repository it is not that one's either: git does not look further up past a `.git` file.
    let within = scratch.folder("dev/Glut/copy");
    fs::copy(tree.join(".git"), within.join(".git")).unwrap();
    assert_eq!(scratch.main_of(&within), None);
    // The record gone, as after `git worktree prune`: the folder still stands, the repository forgot it.
    fs::remove_dir_all(main.join(".git/worktrees/feature")).unwrap();
    assert_eq!(scratch.main_of(&tree), None);
}

#[test]
fn a_deleted_worktree_is_no_folder_and_the_kept_project_stays() {
    let scratch = Scratch::new();
    let main = scratch.repository("dev/Glut");
    let tree = scratch.0.join("worktrees/feature");
    git(&main, &["worktree", "add", "--quiet", text(&tree)]);
    let kept = serde_json::to_string(&scratch.places().project_of(&tree)).unwrap();
    git(&main, &["worktree", "remove", text(&tree)]);
    assert_eq!(scratch.main_of(&tree), None);
    let kept: Option<Project> = serde_json::from_str(&kept).unwrap();
    assert_eq!(kept, scratch.places().project_of(&main));
    // Deleted inside the repository, it is not guessed from the folders above either.
    let inside = main.join("trees/x");
    git(&main, &["worktree", "add", "--quiet", text(&inside)]);
    fs::remove_dir_all(&inside).unwrap();
    assert_eq!(scratch.main_of(&inside), None);
}

#[test]
fn a_worktree_whose_repository_is_gone_belongs_to_none() {
    let scratch = Scratch::new();
    let main = scratch.repository("dev/Glut");
    let tree = scratch.0.join("worktrees/feature");
    git(&main, &["worktree", "add", "--quiet", text(&tree)]);
    fs::remove_dir_all(&main).unwrap();
    assert_eq!(scratch.main_of(&tree), None);
}

#[test]
fn a_copy_without_git_and_a_plain_folder_belong_to_none() {
    let scratch = Scratch::new();
    let main = scratch.repository("dev/Glut");
    fs::write(main.join("Cargo.toml"), "").unwrap();
    let copy = scratch.folder("copies/Glut");
    fs::copy(main.join("Cargo.toml"), copy.join("Cargo.toml")).unwrap();
    assert_eq!(scratch.main_of(&copy), None);
    assert_eq!(scratch.main_of(&scratch.0.join("dev")), None);
    assert_eq!(scratch.main_of(&main.join("Cargo.toml")), None, "a file");
    assert_eq!(scratch.main_of(&scratch.0.join("nowhere")), None);
}

#[test]
fn a_temp_folder_belongs_to_none() {
    let scratch = Scratch::new();
    let probe = scratch.repository("temp/probe");
    assert_eq!(scratch.main_of(&probe), None);
    // A worktree in a temp folder of a repository that is none, and the other way round.
    let main = scratch.repository("dev/Glut");
    let tree = scratch.0.join("temp/tree");
    git(&main, &["worktree", "add", "--quiet", text(&tree)]);
    assert_eq!(scratch.main_of(&tree), None);
    let outside = scratch.0.join("outside");
    git(&probe, &["worktree", "add", "--quiet", text(&outside)]);
    assert_eq!(scratch.main_of(&outside), None);
    // A folder that only begins with the same letters is no temp folder.
    let near = scratch.repository("temporary");
    assert_eq!(scratch.main_of(&near), Some(near));
    // On this machine, the folder all of this lies in is one.
    assert_eq!(project_of(&main), None);
    assert!(Places::new(None, &[]).project_of(&main).is_some());
}

#[test]
fn a_home_folder_kept_in_git_is_no_project() {
    let scratch = Scratch::new();
    let home = scratch.repository("home");
    let plain = scratch.folder("home/Documents/notes");
    let project = scratch.repository("home/dev/Glut");
    assert_eq!(scratch.main_of(&home), None);
    assert_eq!(scratch.main_of(&plain), None);
    assert_eq!(scratch.main_of(&project), Some(project));
    // Nor a repository above the home folder.
    git(&scratch.0, &["init", "--quiet"]);
    assert_eq!(scratch.main_of(&scratch.folder("elsewhere")), None);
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
    std::os::unix::fs::symlink(main.join(".git"), linked.join(".git")).unwrap();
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
