//! What only Windows has: other names for an entry, junctions, access lists.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{
    FilesError, GrantStore, LinkPolicy, Root, delete, delete_tree, list_dir, make_dir, make_dirs,
    read_text, rename_entry, write_text,
};

const MOST: u64 = 1024;

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "axiomata-files-windows-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("root")).unwrap();
        Self(dir)
    }

    fn root(&self, policy: LinkPolicy) -> Root {
        Root::dir(&self.0.join("root"), policy).unwrap()
    }

    fn at(&self, inside: &str) -> PathBuf {
        self.0.join("root").join(inside)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(program: &str, args: &[&str]) -> String {
    let out = Command::new(program).args(args).output().unwrap();
    assert!(out.status.success(), "{program} {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn junction(link: &Path, target: &Path) {
    // `mklink` takes what follows a `/` for a switch.
    let [link, target] = [link, target].map(|path| path.to_str().unwrap().replace('/', r"\"));
    run("cmd", &["/c", "mklink", "/J", &link, &target]);
}

fn is_refused<T: std::fmt::Debug>(result: Result<T, FilesError>) -> bool {
    matches!(result, Err(FilesError::Refused { .. }))
}

/// The short name of the entry `name` in `dir`, as `dir /x` lists it.
fn short_name(dir: &Path, name: &str) -> Option<String> {
    let listed = run("cmd", &["/c", "dir", "/x", "/a", dir.to_str().unwrap()]);
    let line = listed
        .lines()
        .find(|line| line.ends_with(&format!(" {name}")))?;
    line.split_whitespace()
        .map(str::to_owned)
        .find(|word| word.contains('~'))
}

#[test]
fn an_entry_is_reached_by_its_own_name_alone() {
    let folder = Folder::new("names");
    fs::create_dir(folder.at(".git")).unwrap();
    fs::write(folder.at(".git/config"), "x").unwrap();
    fs::write(folder.at(".environment"), "secret").unwrap();
    for policy in [LinkPolicy::Strict, LinkPolicy::Contained] {
        let root = folder.root(policy);
        assert_eq!(
            read_text(&root, ".environment", MOST).unwrap().content,
            "secret"
        );
        assert_eq!(
            read_text(&root, ".ENVIRONMENT", MOST).unwrap().content,
            "secret"
        );
        for other in [
            ".environment::$DATA",
            ".environment:x",
            ".environment.",
            ".environment ",
            ".git./config",
            ".git::$INDEX_ALLOCATION/config",
            "NUL",
            "con.txt",
            r"\\?\C:\Windows\win.ini",
            r"C:\Windows\win.ini",
            "C:win.ini",
            r"\Windows\win.ini",
        ] {
            assert!(is_refused(root.resolve(other)), "resolve {other}");
            assert!(is_refused(read_text(&root, other, MOST)), "read {other}");
            assert!(
                is_refused(write_text(&root, other, "y", None, MOST)),
                "write {other}"
            );
            assert!(is_refused(make_dir(&root, other)), "make {other}");
            assert!(is_refused(delete_tree(&root, other)), "delete {other}");
        }
    }
}

#[test]
fn a_short_name_is_refused() {
    let folder = Folder::new("short");
    fs::create_dir(folder.at(".gitfolder")).unwrap();
    fs::write(folder.at(".gitfolder/config"), "x").unwrap();
    fs::write(folder.at(".environment"), "secret").unwrap();
    let names =
        short_name(&folder.at(""), ".environment").zip(short_name(&folder.at(""), ".gitfolder"));
    let Some((file, dir)) = names else {
        // A volume may be set to make none. Where they must be there, the variable says so.
        assert!(
            std::env::var_os("SHORT_NAMES_EXPECTED").is_none(),
            "no short names here"
        );
        return;
    };
    let root = folder.root(LinkPolicy::Contained);
    let inside = format!("{dir}/config");
    for other in [&file, &inside] {
        assert!(folder.at(other).exists(), "Windows knows {other}");
        assert!(is_refused(root.resolve(other)), "resolve {other}");
        assert!(is_refused(read_text(&root, other, MOST)), "read {other}");
        assert!(
            is_refused(write_text(&root, other, "y", None, MOST)),
            "write {other}"
        );
        assert!(is_refused(delete(&root, other)), "delete {other}");
    }
    assert!(is_refused(list_dir(&root, &dir)));
    assert!(is_refused(delete_tree(&root, &dir)));
    assert!(is_refused(rename_entry(&root, &dir, "moved")));
    assert!(is_refused(make_dirs(&root, &format!("{dir}/new"))));
    assert_eq!(
        fs::read_to_string(folder.at(".environment")).unwrap(),
        "secret"
    );
}

#[test]
fn a_junction_is_a_link() {
    let folder = Folder::new("junction");
    let outside = folder.0.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("secret"), "x").unwrap();
    junction(&folder.at("out"), &outside);
    let root = folder.root(LinkPolicy::Contained);
    let listed = list_dir(&root, "").unwrap();
    assert_eq!(listed.entries[0].kind, crate::EntryKind::Link);
    assert!(is_refused(list_dir(&root, "out")));
    assert!(is_refused(read_text(&root, "out/secret", MOST)));
    assert!(is_refused(write_text(&root, "out/new", "x", None, MOST)));
    assert!(is_refused(make_dirs(&root, "out/new")));
    // Past the guard, as if it was put there after it: the walk itself refuses it.
    let path = root.path().join("out").join("secret");
    assert!(is_refused(crate::pinned::open_read(
        &root,
        "out/secret",
        &path
    )));
    // Removing it removes the junction, not what it leads to.
    delete_tree(&root, "out").unwrap();
    assert!(!folder.at("out").exists());
    assert_eq!(fs::read_to_string(outside.join("secret")).unwrap(), "x");
}

#[test]
fn a_folder_with_a_junction_in_it_goes_without_what_it_leads_to() {
    let folder = Folder::new("tree");
    let outside = folder.0.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("kept"), "x").unwrap();
    fs::create_dir_all(folder.at("tree/deep")).unwrap();
    junction(&folder.at("tree/deep/out"), &outside);
    delete_tree(&folder.root(LinkPolicy::Contained), "tree").unwrap();
    assert!(!folder.at("tree").exists());
    assert!(outside.join("kept").exists());
}

/// What `icacls` says of `path`, without the path itself.
fn access(path: &Path) -> String {
    let path = path.to_str().unwrap();
    run("icacls", &[path])
        .replace(path, "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn a_write_keeps_who_may_read_the_file_and_that_it_is_read_only() {
    let folder = Folder::new("access");
    let root = folder.root(LinkPolicy::Strict);
    let file = folder.at("private.txt");
    fs::write(&file, "old").unwrap();
    let user = std::env::var("USERNAME").unwrap();
    run(
        "icacls",
        &[
            file.to_str().unwrap(),
            "/inheritance:r",
            "/grant:r",
            &format!("{user}:F"),
        ],
    );
    let before = access(&file);
    write_text(&root, "private.txt", "new", None, MOST).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "new");
    assert_eq!(access(&file), before);

    run("attrib", &["+R", file.to_str().unwrap()]);
    write_text(&root, "private.txt", "newer", None, MOST).unwrap();
    assert!(fs::metadata(&file).unwrap().permissions().readonly());
    delete(&root, "private.txt").unwrap();
    assert!(!file.exists());
}

#[test]
fn the_list_of_grants_is_its_owner_s_alone() {
    let folder = Folder::new("grants");
    let list = folder.0.join("state").join("file-grants.json");
    GrantStore::new(list.clone()).grant(&folder.at("")).unwrap();
    let access = access(&list);
    // One entry: the user, everything, not taken from the folder.
    assert_eq!(access.matches(":(").count(), 1, "{access}");
    assert!(access.contains(":(F)"), "{access}");
}

#[test]
fn a_rename_never_takes_a_place_and_a_write_does_while_the_file_is_read() {
    let folder = Folder::new("rename");
    let root = folder.root(LinkPolicy::Strict);
    fs::write(folder.at("a"), "a").unwrap();
    fs::write(folder.at("b"), "b").unwrap();
    assert!(is_refused(rename_entry(&root, "a", "b")));
    assert_eq!(fs::read_to_string(folder.at("b")).unwrap(), "b");
    let reading = fs::File::open(folder.at("b")).unwrap();
    write_text(&root, "b", "new", None, MOST).unwrap();
    drop(reading);
    assert_eq!(fs::read_to_string(folder.at("b")).unwrap(), "new");
    rename_entry(&root, "a", "c").unwrap();
    assert!(!folder.at("a").exists() && folder.at("c").exists());
    let left: Vec<_> = fs::read_dir(folder.at("")).unwrap().collect();
    assert_eq!(left.len(), 2, "no temporary file stays");
}

fn n(name: &str) -> &std::ffi::OsStr {
    std::ffi::OsStr::new(name)
}

fn held(folder: &Folder) -> super::Dir {
    super::Dir::open_without_links(&folder.at("").canonicalize().unwrap()).unwrap()
}

#[test]
fn a_whole_path_has_a_drive_and_no_junction() {
    let folder = Folder::new("whole");
    fs::create_dir_all(folder.at("real/deep")).unwrap();
    junction(&folder.at("link"), &folder.at("real"));
    let root = folder.at("").canonicalize().unwrap();
    let plain = crate::path_for_programs(&root).into_owned();
    for path in [root.join("real"), plain.join("real")] {
        super::Dir::open_without_links(&path).unwrap();
    }
    let through = super::Dir::open_without_links(&root.join("link").join("deep"));
    assert_eq!(through.unwrap_err().why, super::Why::NotPlain);
    let text = plain.to_str().unwrap();
    for odd in [
        &text[2..],
        &format!("{}x", &text[..2]),
        r"\\.\C:\Windows",
        r"\\?\Volume{1}\x",
    ] {
        let opened = super::Dir::open_without_links(Path::new(odd));
        assert_eq!(opened.unwrap_err().why, super::Why::Alias, "{odd}");
    }
}

#[test]
fn a_letter_that_stands_for_a_folder_is_a_link() {
    let folder = Folder::new("subst");
    fs::create_dir(folder.at("inner")).unwrap();
    let Some(letter) = ('H'..='Z').find(|letter| !Path::new(&format!(r"{letter}:\")).exists())
    else {
        return;
    };
    let drive = format!("{letter}:");
    run(
        "subst",
        &[
            &drive,
            folder.at("").to_str().unwrap().trim_end_matches('\\'),
        ],
    );
    let opened = super::Dir::open_without_links(Path::new(&format!(r"{drive}\inner")));
    run("subst", &[&drive, "/D"]);
    assert_eq!(opened.unwrap_err().why, super::Why::NotPlain);
}

#[test]
fn a_junction_is_read_and_copied_as_one() {
    let folder = Folder::new("copy");
    fs::create_dir_all(folder.at("real/deep")).unwrap();
    junction(&folder.at("link"), &folder.at("real"));
    let dir = held(&folder);
    dir.copy_link(n("link"), &dir, n("second")).unwrap();
    let leads = dir.read_link(n("second")).unwrap();
    assert_eq!(leads, dir.read_link(n("link")).unwrap());
    assert!(leads.canonicalize().unwrap().ends_with("real"), "{leads:?}");
    assert!(folder.at("second/deep").is_dir());
    assert!(
        run(
            "cmd",
            &["/c", "dir", "/al", folder.at("").to_str().unwrap()]
        )
        .matches("<JUNCTION>")
        .count()
            == 2
    );
}

#[test]
fn what_is_held_in_place_stays_there() {
    let folder = Folder::new("hold");
    fs::create_dir_all(folder.at("outer/inner")).unwrap();
    fs::write(folder.at("outer/inner/file"), "x").unwrap();
    junction(&folder.at("outer/link"), &folder.at("outer/inner"));
    let dir = held(&folder);
    let outer = dir.open_dir(n("outer")).unwrap();
    let inner = outer.open_dir(n("inner")).unwrap();
    for (parent, name) in [(&inner, "file"), (&outer, "inner"), (&outer, "link")] {
        let kept = parent.hold_in_place(n(name)).unwrap();
        for existing in [super::Existing::Refuse, super::Existing::Replace] {
            assert!(
                parent.rename(n(name), &dir, n("gone"), existing).is_err(),
                "{name}"
            );
            assert!(
                dir.rename(n("outer"), &dir, n("gone"), existing).is_err(),
                "{name}'s folder"
            );
        }
        assert!(parent.remove_file(n(name)).is_err());
        drop(kept);
    }
    // Others go on reading and writing it.
    let kept = inner.hold_in_place(n("file")).unwrap();
    fs::write(folder.at("outer/inner/file"), "new").unwrap();
    assert_eq!(
        fs::read_to_string(folder.at("outer/inner/file")).unwrap(),
        "new"
    );
    drop(kept);
    drop((outer, inner));
    dir.rename(n("outer"), &dir, n("gone"), super::Existing::Refuse)
        .unwrap();
}

#[test]
fn every_name_of_a_file_is_told() {
    let folder = Folder::new("links");
    fs::create_dir(folder.at("deep")).unwrap();
    fs::write(folder.at("harmless.txt"), "x").unwrap();
    let dir = held(&folder);
    let deep = dir.open_dir(n("deep")).unwrap();
    let root = folder.at("").canonicalize().unwrap();
    let told = || {
        let mut names = super::names_of(&dir.open_file(n("harmless.txt")).unwrap()).unwrap();
        names.sort();
        names
    };
    assert_eq!(told(), [root.join("harmless.txt")]);
    dir.hard_link(n("harmless.txt"), &deep, n(".env")).unwrap();
    assert_eq!(
        told(),
        [root.join("deep").join(".env"), root.join("harmless.txt")]
    );
    // More than the first try has room for.
    for number in 0..60 {
        dir.hard_link(
            n("harmless.txt"),
            &deep,
            n(&format!("a-longer-name-{number:03}")),
        )
        .unwrap();
    }
    assert_eq!(told().len(), 62);
}
