//! What a held folder promises on every system.

use std::fs;
use std::io::{Read as _, Write as _};
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::testing::symlink;

/// A folder of the test's own in the temp folder, its links resolved, gone with it.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("axiomata-files-held-{}-{number}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir_all(&dir).unwrap();
        Self(dir.canonicalize().unwrap())
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn held(&self) -> Dir {
        Dir::open_without_links(&self.0).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn n(name: &str) -> &OsStr {
    OsStr::new(name)
}

fn why<T>(result: Result<T>) -> Why {
    result.err().expect("it should fail").why
}

fn names(dir: &Dir) -> Vec<String> {
    let mut names: Vec<_> = dir
        .entries()
        .unwrap()
        .map(|entry| entry.unwrap().name.into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn a_folder_is_opened_through_no_link() {
    let folder = Folder::new();
    fs::create_dir_all(folder.at("real/deep")).unwrap();
    fs::write(folder.at("file"), "").unwrap();
    symlink(folder.at("real"), folder.at("link")).unwrap();
    assert!(Dir::open_without_links(&folder.at("real").join("deep")).is_ok());
    for (path, expected) in [
        (folder.at("link"), Why::NotPlain),
        (folder.at("link").join("deep"), Why::NotPlain),
        (folder.at("file"), Why::NotPlain),
        (folder.at("missing"), Why::NotFound),
        ("real".into(), Why::Alias),
        ("".into(), Why::Alias),
    ] {
        assert_eq!(why(Dir::open_without_links(&path)), expected, "{path:?}");
    }
    let up = PathBuf::from(format!("{}/real/../real", folder.0.display()));
    assert_eq!(why(Dir::open_without_links(&up)), Why::Alias);
}

#[test]
fn a_name_is_one_entry_and_never_a_path() {
    let folder = Folder::new();
    fs::create_dir(folder.at("inner")).unwrap();
    fs::write(folder.at("inner/file"), "x").unwrap();
    fs::write(folder.at("own"), "x").unwrap();
    let dir = folder.held();
    let whole = folder.at("own");
    let odd = ["", ".", "..", "inner/file", "../own", "inner/", "/"].map(OsStr::new);
    for name in odd.into_iter().chain([whole.as_os_str()]) {
        for (call, result) in [
            ("open_dir", dir.open_dir(name).map(drop)),
            ("open_file", dir.open_file(name).map(drop)),
            ("create_new", dir.create_new(name).map(drop)),
            ("stat", dir.stat(name).map(drop)),
            ("make_dir", dir.make_dir(name)),
            ("rename", dir.rename(name, &dir, n("new"), Existing::Refuse)),
            (
                "rename to",
                dir.rename(n("own"), &dir, name, Existing::Replace),
            ),
            ("hard_link", dir.hard_link(name, &dir, n("new"))),
            ("hard_link to", dir.hard_link(n("own"), &dir, name)),
            ("read_link", dir.read_link(name).map(drop)),
            ("copy_link", dir.copy_link(name, &dir, n("new"))),
            ("remove_file", dir.remove_file(name)),
            ("remove_dir", dir.remove_dir(name)),
        ] {
            assert_eq!(why(result), Why::Alias, "{call} {name:?}");
        }
    }
    assert_eq!(names(&dir), ["inner", "own"]);
    assert!(folder.at("inner/file").exists());
}

#[test]
fn a_held_folder_stays_the_same_when_another_takes_its_place() {
    let folder = Folder::new();
    fs::create_dir(folder.at("work")).unwrap();
    fs::create_dir(folder.at("elsewhere")).unwrap();
    let work = folder.held().open_dir(n("work")).unwrap();
    fs::rename(folder.at("work"), folder.at("moved")).unwrap();
    symlink(folder.at("elsewhere"), folder.at("work")).unwrap();
    work.create_new(n("made")).unwrap().write_all(b"x").unwrap();
    assert!(folder.at("moved/made").exists());
    assert!(!folder.at("elsewhere/made").exists());
}

#[test]
fn an_entry_moves_from_one_held_folder_to_another() {
    let folder = Folder::new();
    for name in ["from", "to"] {
        fs::create_dir(folder.at(name)).unwrap();
    }
    fs::write(folder.at("from/a"), "a").unwrap();
    fs::write(folder.at("to/there"), "old").unwrap();
    symlink(folder.at("from/a"), folder.at("from/link")).unwrap();
    let dir = folder.held();
    let (from, to) = (
        dir.open_dir(n("from")).unwrap(),
        dir.open_dir(n("to")).unwrap(),
    );
    let refused = from.rename(n("a"), &to, n("there"), Existing::Refuse);
    assert_eq!(why(refused), Why::Exists);
    assert_eq!(fs::read_to_string(folder.at("to/there")).unwrap(), "old");
    from.rename(n("a"), &to, n("there"), Existing::Replace)
        .unwrap();
    assert_eq!(fs::read_to_string(folder.at("to/there")).unwrap(), "a");
    // A link moves itself, though what it leads to is gone.
    from.rename(n("link"), &to, n("link"), Existing::Refuse)
        .unwrap();
    assert_eq!(to.stat(n("link")).unwrap().kind, Kind::Link);
    assert_eq!(
        why(from.rename(n("a"), &to, n("b"), Existing::Refuse)),
        Why::NotFound
    );
    assert_eq!(
        (names(&from), names(&to)),
        (vec![], vec!["link".into(), "there".into()])
    );
}

#[test]
fn what_an_entry_is_is_told_of_itself() {
    let folder = Folder::new();
    fs::write(folder.at("file"), "four").unwrap();
    fs::create_dir(folder.at("dir")).unwrap();
    symlink(folder.at("file"), folder.at("link")).unwrap();
    let dir = folder.held();
    let file = dir.stat(n("file")).unwrap();
    assert_eq!((file.kind, file.size, file.links), (Kind::File, 4, 1));
    let meta = fs::metadata(folder.at("file")).unwrap();
    assert_eq!(file.modified, meta.modified().unwrap());
    let open = dir.open_file(n("file")).unwrap();
    assert_eq!(stat_of(&open).unwrap(), file);
    assert_eq!(dir.stat(n("dir")).unwrap().kind, Kind::Dir);
    let link = dir.stat(n("link")).unwrap();
    assert_eq!(link.kind, Kind::Link);
    assert_ne!(link.id, file.id);
    assert_eq!(link.id.volume, file.id.volume);
    assert_eq!(why(dir.open_file(n("link"))), Why::NotPlain);
    assert_eq!(why(dir.open_dir(n("link"))), Why::NotPlain);

    // The time of the content can be set to any; the time of the last change follows the clock.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let old = std::time::UNIX_EPOCH - std::time::Duration::from_millis(1500);
    let writable = fs::File::options()
        .write(true)
        .open(folder.at("file"))
        .unwrap();
    writable.set_modified(old).unwrap();
    drop(writable);
    let later = dir.stat(n("file")).unwrap();
    assert_eq!((later.id, later.modified), (file.id, old));
    assert!(later.changed > file.changed);
}

#[test]
fn a_second_name_is_the_same_file() {
    let folder = Folder::new();
    fs::write(folder.at("file"), "x").unwrap();
    fs::create_dir(folder.at("dir")).unwrap();
    symlink(folder.at("file"), folder.at("link")).unwrap();
    let dir = folder.held();
    let inner = dir.open_dir(n("dir")).unwrap();
    dir.hard_link(n("file"), &inner, n("second")).unwrap();
    let (first, second) = (
        dir.stat(n("file")).unwrap(),
        inner.stat(n("second")).unwrap(),
    );
    assert_eq!((first.id, first.links), (second.id, 2));
    assert_eq!(
        why(dir.hard_link(n("file"), &inner, n("second"))),
        Why::Exists
    );
    for other in ["link", "dir"] {
        assert_eq!(
            why(dir.hard_link(n(other), &inner, n("new"))),
            Why::NotPlain,
            "{other}"
        );
    }
}

#[test]
fn a_link_is_read_and_copied_as_it_is_written() {
    let folder = Folder::new();
    fs::create_dir(folder.at("dir")).unwrap();
    fs::write(folder.at("file"), "x").unwrap();
    symlink("file", folder.at("near")).unwrap();
    symlink(folder.at("missing"), folder.at("far")).unwrap();
    symlink(folder.at("dir"), folder.at("folder")).unwrap();
    let dir = folder.held();
    let inner = dir.open_dir(n("dir")).unwrap();
    assert_eq!(dir.read_link(n("near")).unwrap(), Path::new("file"));
    let far = folder.at("missing");
    assert_eq!(
        dir.read_link(n("far")).unwrap(),
        *crate::path_for_programs(&far)
    );
    for name in ["near", "far", "folder"] {
        dir.copy_link(n(name), &inner, n(name)).unwrap();
        assert_eq!(
            inner.read_link(n(name)).unwrap(),
            dir.read_link(n(name)).unwrap()
        );
        assert_eq!(why(dir.copy_link(n(name), &inner, n(name))), Why::Exists);
        let std_reads = fs::read_link(folder.at("dir").join(name)).unwrap();
        let there = fs::read_link(folder.at(name)).unwrap();
        assert_eq!(std_reads, there);
    }
    assert!(fs::metadata(folder.at("dir/folder")).unwrap().is_dir());
    for no_link in ["file", "dir"] {
        assert!(dir.read_link(n(no_link)).is_err());
        assert!(dir.copy_link(n(no_link), &inner, n("new")).is_err());
    }
    assert_eq!(names(&inner), ["far", "folder", "near"]);
}

#[test]
fn a_link_to_nothing_holds_its_name() {
    let folder = Folder::new();
    fs::create_dir(folder.at("dir")).unwrap();
    symlink(folder.at("outside"), folder.at("dir/link")).unwrap();
    let dir = folder.held().open_dir(n("dir")).unwrap();
    assert_eq!(why(dir.create_new(n("link"))), Why::Exists);
    assert_eq!(why(dir.create_new_private(n("link"))), Why::Exists);
    assert_eq!(why(dir.make_dir(n("link"))), Why::Exists);
    // Refused as a link, not taken for a file that is missing.
    assert_eq!(why(dir.open_file(n("link"))), Why::NotPlain);
    assert_eq!(why(dir.open_dir(n("link"))), Why::NotPlain);
    assert!(!folder.at("outside").exists());
}

#[cfg(unix)]
#[test]
fn a_pipe_is_opened_without_waiting_and_told_apart() {
    let folder = Folder::new();
    let made = std::process::Command::new("mkfifo")
        .arg(folder.at("pipe"))
        .status();
    assert!(made.unwrap().success());
    let dir = folder.held();
    assert_eq!(dir.stat(n("pipe")).unwrap().kind, Kind::Other);
    let pipe = dir.open_file(n("pipe")).unwrap();
    assert_eq!(stat_of(&pipe).unwrap().kind, Kind::Other);
    assert_eq!(why(dir.hard_link(n("pipe"), &dir, n("new"))), Why::NotPlain);
}

#[cfg(unix)]
#[test]
fn a_private_file_is_its_owner_s_alone_from_the_start() {
    use std::os::unix::fs::PermissionsExt as _;
    let folder = Folder::new();
    let file = folder.held().create_new_private(n("mine")).unwrap();
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn removing_takes_the_entry_itself() {
    let folder = Folder::new();
    fs::create_dir_all(folder.at("full/inner")).unwrap();
    fs::create_dir(folder.at("empty")).unwrap();
    symlink(folder.at("full"), folder.at("link")).unwrap();
    let dir = folder.held();
    assert!(dir.remove_file(n("empty")).is_err());
    assert_eq!(why(dir.remove_dir(n("full"))), Why::NotEmpty);
    assert_eq!(why(dir.remove_dir(n("link"))), Why::NotPlain);
    dir.remove_file(n("link")).unwrap();
    dir.remove_dir(n("empty")).unwrap();
    assert_eq!(names(&dir), ["full"]);
    assert!(folder.at("full/inner").exists());
    assert_eq!(why(dir.make_dir(n("full"))), Why::Exists);
    assert_eq!(why(dir.create_new(n("full"))), Why::Exists);
}

#[test]
fn two_listings_of_one_folder_do_not_take_from_each_other() {
    let folder = Folder::new();
    // More than one read of the system's.
    let count = 1500;
    for number in 0..count {
        fs::write(
            folder.at(&format!("a-file-with-a-rather-long-name-{number:05}")),
            "",
        )
        .unwrap();
    }
    let dir = folder.held();
    let mut first = dir.entries().unwrap();
    let begun = first.by_ref().take(3).count();
    assert_eq!(dir.entries().unwrap().count(), count);
    drop(dir);
    assert_eq!(begun + first.filter(|entry| entry.is_ok()).count(), count);
}

#[test]
fn a_file_is_read_by_its_folder() {
    let folder = Folder::new();
    fs::write(folder.at("file"), "text").unwrap();
    let mut text = String::new();
    let mut file = folder.held().open_file(n("file")).unwrap();
    file.read_to_string(&mut text).unwrap();
    assert_eq!(text, "text");
}

/// Linux has a second file system everyone may write to; elsewhere there is none to rely on.
#[cfg(target_os = "linux")]
#[test]
fn another_volume_is_told_apart() {
    let other = Path::new("/dev/shm").canonicalize().unwrap();
    let there = other.join(format!("axiomata-files-held-{}", std::process::id()));
    fs::create_dir(&there).unwrap();
    let folder = Folder::new();
    fs::write(folder.at("file"), "x").unwrap();
    let (dir, target) = (folder.held(), Dir::open_without_links(&there).unwrap());
    let is_other = target.stat(n("file")).is_err()
        && stat_of(&fs::File::open(&there).unwrap()).unwrap().id.volume
            != dir.stat(n("file")).unwrap().id.volume;
    let moved = dir.rename(n("file"), &target, n("file"), Existing::Replace);
    let linked = dir.hard_link(n("file"), &target, n("file"));
    fs::remove_dir_all(&there).unwrap();
    assert!(is_other, "this test needs /dev/shm on a volume of its own");
    assert_eq!(
        (why(moved), why(linked)),
        (Why::OtherVolume, Why::OtherVolume)
    );
}
