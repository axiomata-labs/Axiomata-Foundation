//! Tests for the guard and the file operations, on real temporary
//! directories — the guard is only as good as its behaviour on an actual
//! file system with actual links.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;
use crate::root::LinkPolicy;

/// A fresh directory under the system temp dir, unique per call.
fn temp_dir(prefix: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock should be after the Unix epoch")
        .as_nanos();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}-{seq}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A root with `notes/inbox.md` in it, plus a sibling directory outside it.
struct Fixture {
    dir: PathBuf,
    outside: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = temp_dir("axiomata-files-root");
        fs::create_dir_all(dir.join("notes")).unwrap();
        fs::write(dir.join("notes/inbox.md"), "# Inbox\n").unwrap();
        let outside = temp_dir("axiomata-files-outside");
        fs::write(outside.join("secret.md"), "secret").unwrap();
        Self { dir, outside }
    }

    fn root(&self, policy: LinkPolicy) -> Root {
        Root::dir(&self.dir, policy).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
        let _ = fs::remove_dir_all(&self.outside);
    }
}

fn kind<T: std::fmt::Debug>(result: Result<T, FilesError>) -> &'static str {
    result.expect_err("expected an error").kind()
}

#[test]
fn reads_text_with_a_content_version() {
    let fx = Fixture::new();
    let root = fx.root(LinkPolicy::Strict);
    let file = read_text(&root, "notes/inbox.md", MAX_READ_BYTES).unwrap();
    assert_eq!(file.rel, "notes/inbox.md");
    assert_eq!(file.content, "# Inbox\n");
    assert_eq!(file.version, Version::of(b"# Inbox\n"));
    assert!(file.modified.is_some());
    assert!(!file.large);
    assert_eq!(
        kind(read_text(&root, "notes/missing.md", MAX_READ_BYTES)),
        "NotFound"
    );
}

#[test]
fn a_version_follows_the_content_not_the_mtime() {
    assert_eq!(Version::of(b"abc"), Version::of(b"abc"));
    assert_ne!(Version::of(b"abc"), Version::of(b"abd"));
    assert_ne!(Version::of(b""), Version::of(b"\0"));
    // Pinned: the textual form is persisted (recovery files), so it must
    // not drift between builds.
    assert_eq!(Version::of(b"").as_str(), "0-cbf29ce484222325");
    assert_eq!(Version::of(b"a").as_str(), "1-af63dc4c8601ec8c");
}

#[test]
fn flags_a_large_file_and_refuses_one_over_the_limit() {
    let fx = Fixture::new();
    let root = fx.root(LinkPolicy::Contained);
    let big = "x".repeat(LARGE_FILE_BYTES as usize + 1);
    fs::write(fx.dir.join("big.txt"), &big).unwrap();
    assert!(read_text(&root, "big.txt", MAX_READ_BYTES).unwrap().large);
    assert_eq!(kind(read_text(&root, "big.txt", 1024)), "TooLarge");
    // A large file is edited (T2): it can be written back.
    assert!(write_text(&root, "big.txt", &big, None, MAX_WRITE_BYTES).is_ok());
    let too_big = "x".repeat(MAX_WRITE_BYTES as usize + 1);
    assert_eq!(
        kind(write_text(
            &root,
            "new.txt",
            &too_big,
            None,
            MAX_WRITE_BYTES
        )),
        "TooLarge"
    );
    assert!(!fx.dir.join("new.txt").exists());
}

#[test]
fn writes_and_reads_exactly_at_the_16_mib_limit_but_not_one_byte_over() {
    let fx = Fixture::new();
    let root = fx.root(LinkPolicy::Contained);
    // Exactly on the limit must succeed on both sides — `read_capped`'s
    // "one byte more" check must not reject the boundary itself.
    let exactly_at_limit = "x".repeat(MAX_WRITE_BYTES as usize);
    write_text(&root, "exact.txt", &exactly_at_limit, None, MAX_WRITE_BYTES).unwrap();
    let read = read_text(&root, "exact.txt", MAX_READ_BYTES).unwrap();
    assert_eq!(read.content.len() as u64, MAX_WRITE_BYTES);
    assert!(read.large);

    // One byte over refuses on the write side before anything touches disk...
    let one_over = "x".repeat(MAX_WRITE_BYTES as usize + 1);
    assert_eq!(
        kind(write_text(
            &root,
            "over.txt",
            &one_over,
            None,
            MAX_WRITE_BYTES
        )),
        "TooLarge"
    );
    assert!(!fx.dir.join("over.txt").exists());

    // ...and on the read side too, for a file that grew past the cap by other means.
    fs::write(fx.dir.join("over.txt"), one_over.as_bytes()).unwrap();
    assert_eq!(
        kind(read_text(&root, "over.txt", MAX_READ_BYTES)),
        "TooLarge"
    );
}

#[test]
fn refuses_binary_content_as_not_utf8() {
    let fx = Fixture::new();
    fs::write(fx.dir.join("blob.bin"), [0xff, 0xfe, 0x00]).unwrap();
    let root = fx.root(LinkPolicy::Strict);
    assert_eq!(
        kind(read_text(&root, "blob.bin", MAX_READ_BYTES)),
        "NotUtf8"
    );
    // The version does not care about encoding.
    assert!(current_version(&root, "blob.bin").unwrap().is_some());
}

#[test]
fn reads_bytes_whatever_the_name_and_content() {
    let fx = Fixture::new();
    let binary = [0xff, 0xfe, 0x00, b'\r', b'\n'];
    for policy in [LinkPolicy::Strict, LinkPolicy::Contained] {
        let root = fx.root(policy);
        for rel in ["paper.pdf", "blob", "notes/not-a-picture.png"] {
            fs::write(fx.dir.join(rel), binary).unwrap();
            assert_eq!(
                read_bytes(&root, rel, MAX_READ_BYTES).unwrap(),
                binary,
                "{policy:?} {rel}"
            );
        }
        fs::write(fx.dir.join("empty"), "").unwrap();
        assert!(read_bytes(&root, "empty", 0).unwrap().is_empty());
        assert_eq!(
            kind(read_bytes(&root, "missing.pdf", MAX_READ_BYTES)),
            "NotFound"
        );
    }
}

#[test]
fn reads_bytes_up_to_the_callers_limit_and_no_further() {
    let fx = Fixture::new();
    let root = fx.root(LinkPolicy::Strict);
    fs::write(fx.dir.join("ten"), [7; 10]).unwrap();
    assert_eq!(read_bytes(&root, "ten", 10).unwrap(), [7; 10]);
    for limit in [9, 0] {
        assert!(
            matches!(
                read_bytes(&root, "ten", limit),
                Err(FilesError::TooLarge { limit: named, .. }) if named == limit
            ),
            "{limit}"
        );
    }
    // The largest limit there is must not wrap around to nothing.
    assert_eq!(read_bytes(&root, "ten", u64::MAX).unwrap(), [7; 10]);
}

#[test]
fn a_file_that_grows_while_it_is_read_is_still_held_to_the_limit() {
    let grown = [7; 10];
    assert_eq!(read_at_most(&grown[..], 4, 9).unwrap(), None);
    assert_eq!(read_at_most(&grown[..], 4, 10).unwrap().unwrap(), grown);
    // One byte past the limit tells; the rest, which may never end, is not read.
    let mut rest = &grown[..];
    assert_eq!(read_at_most(&mut rest, 4, 5).unwrap(), None);
    assert_eq!(rest.len(), 4);
}

#[test]
fn a_file_no_memory_can_hold_is_an_error_not_the_end_of_the_program() {
    let err = read_at_most(std::io::empty(), u64::MAX, u64::MAX).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::OutOfMemory);
}

#[test]
fn reads_no_bytes_past_the_guard() {
    use crate::testing::symlink;
    let fx = Fixture::new();
    symlink("notes/inbox.md", fx.dir.join("inner.md")).unwrap();
    symlink(fx.outside.join("secret.md"), fx.dir.join("outer.md")).unwrap();
    symlink(&fx.outside, fx.dir.join("dir-link")).unwrap();
    symlink(fx.dir.join("gone.md"), fx.dir.join("dangling.md")).unwrap();

    for policy in [LinkPolicy::Strict, LinkPolicy::Contained] {
        let root = fx.root(policy);
        for rel in [
            "outer.md",
            "dir-link/secret.md",
            "dangling.md",
            "../x.md",
            "/etc/hosts",
            "",
            "notes",
        ] {
            assert_eq!(
                kind(read_bytes(&root, rel, MAX_READ_BYTES)),
                "Refused",
                "{policy:?} {rel:?}"
            );
        }
    }
    // A link that stays inside is the policy's to allow.
    assert_eq!(
        kind(read_bytes(
            &fx.root(LinkPolicy::Strict),
            "inner.md",
            MAX_READ_BYTES
        )),
        "Refused"
    );
    assert_eq!(
        read_bytes(&fx.root(LinkPolicy::Contained), "inner.md", MAX_READ_BYTES).unwrap(),
        b"# Inbox\n"
    );
}

#[test]
fn writes_with_a_matching_version_and_refuses_a_stale_one() {
    let fx = Fixture::new();
    let root = fx.root(LinkPolicy::Strict);
    let read = read_text(&root, "notes/inbox.md", MAX_READ_BYTES).unwrap();

    let v2 = write_text(
        &root,
        "notes/inbox.md",
        "mine",
        Some(&read.version),
        MAX_WRITE_BYTES,
    )
    .unwrap();
    assert_eq!(v2, Version::of(b"mine"));

    // Someone else writes; the old version is now stale.
    fs::write(fx.dir.join("notes/inbox.md"), "agent").unwrap();
    let err = write_text(
        &root,
        "notes/inbox.md",
        "mine again",
        Some(&v2),
        MAX_WRITE_BYTES,
    );
    assert_eq!(kind(err), "Conflict");
    assert_eq!(
        fs::read_to_string(fx.dir.join("notes/inbox.md")).unwrap(),
        "agent"
    );

    // Expecting a version of a file that has vanished is a conflict too.
    fs::remove_file(fx.dir.join("notes/inbox.md")).unwrap();
    assert_eq!(
        kind(write_text(
            &root,
            "notes/inbox.md",
            "x",
            Some(&v2),
            MAX_WRITE_BYTES
        )),
        "Conflict"
    );
    assert!(!fx.dir.join("notes/inbox.md").exists());

    // A blind write creates it, and no temp file is left behind.
    write_text(&root, "notes/inbox.md", "fresh", None, MAX_WRITE_BYTES).unwrap();
    assert_eq!(
        fs::read_to_string(fx.dir.join("notes/inbox.md")).unwrap(),
        "fresh"
    );
    assert!(!fx.dir.join("notes/.inbox.md.axiomata-tmp").exists());
}

#[cfg(unix)]
#[test]
fn a_write_keeps_the_permission_bits() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fixture::new();
    let script = fx.dir.join("run.sh");
    fs::write(&script, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    write_text(
        &fx.root(LinkPolicy::Contained),
        "run.sh",
        "#!/bin/sh\necho hi\n",
        None,
        MAX_WRITE_BYTES,
    )
    .unwrap();
    assert_eq!(
        fs::metadata(&script).unwrap().permissions().mode() & 0o777,
        0o755
    );
}

#[test]
fn refuses_climbing_out_absolute_empty_and_directory_paths() {
    let fx = Fixture::new();
    for policy in [LinkPolicy::Strict, LinkPolicy::Contained] {
        let root = fx.root(policy);
        for rel in [
            "../x.md",
            "notes/../../x.md",
            "/etc/hosts",
            "",
            "  ",
            "notes",
            ".",
        ] {
            assert_eq!(
                kind(read_text(&root, rel, MAX_READ_BYTES)),
                "Refused",
                "{policy:?} {rel:?}"
            );
            assert_eq!(
                kind(write_text(&root, rel, "x", None, MAX_WRITE_BYTES)),
                "Refused",
                "{policy:?} {rel:?}"
            );
        }
    }
    // A missing parent is an I/O error, not a silent `create_dir_all`.
    let root = fx.root(LinkPolicy::Strict);
    assert_eq!(
        kind(write_text(
            &root,
            "no/such/dir.md",
            "x",
            None,
            MAX_WRITE_BYTES
        )),
        "Io"
    );
}

#[cfg(unix)]
#[test]
fn refuses_a_fifo_instead_of_blocking_on_it() {
    let fx = Fixture::new();
    let status = std::process::Command::new("mkfifo")
        .arg(fx.dir.join("pipe"))
        .status()
        .unwrap();
    assert!(status.success());
    let root = fx.root(LinkPolicy::Contained);
    assert_eq!(kind(read_text(&root, "pipe", MAX_READ_BYTES)), "Refused");
    assert_eq!(kind(read_bytes(&root, "pipe", MAX_READ_BYTES)), "Refused");
}

#[test]
fn strict_refuses_every_symlink_and_hard_link() {
    use crate::testing::symlink;
    let fx = Fixture::new();
    symlink(fx.dir.join("notes/inbox.md"), fx.dir.join("inner.md")).unwrap();
    symlink(fx.outside.join("secret.md"), fx.dir.join("outer.md")).unwrap();
    symlink(&fx.outside, fx.dir.join("dir-link")).unwrap();
    fs::hard_link(fx.outside.join("secret.md"), fx.dir.join("notes/linked.md")).unwrap();

    let root = fx.root(LinkPolicy::Strict);
    for rel in [
        "inner.md",
        "outer.md",
        "dir-link/secret.md",
        "notes/linked.md",
    ] {
        assert_eq!(
            kind(read_text(&root, rel, MAX_READ_BYTES)),
            "Refused",
            "{rel}"
        );
        assert_eq!(
            kind(read_bytes(&root, rel, MAX_READ_BYTES)),
            "Refused",
            "{rel}"
        );
        assert_eq!(
            kind(write_text(&root, rel, "x", None, MAX_WRITE_BYTES)),
            "Refused",
            "{rel}"
        );
        assert_eq!(kind(delete(&root, rel)), "Refused", "{rel}");
    }
    assert_eq!(
        fs::read_to_string(fx.outside.join("secret.md")).unwrap(),
        "secret"
    );
}

#[test]
fn contained_follows_an_inner_symlink_and_writes_through_to_its_target() {
    use crate::testing::symlink;
    let fx = Fixture::new();
    symlink("notes/inbox.md", fx.dir.join("CLAUDE.md")).unwrap();
    let root = fx.root(LinkPolicy::Contained);

    assert_eq!(
        read_text(&root, "CLAUDE.md", MAX_READ_BYTES)
            .unwrap()
            .content,
        "# Inbox\n"
    );
    write_text(
        &root,
        "CLAUDE.md",
        "through the link",
        None,
        MAX_WRITE_BYTES,
    )
    .unwrap();
    assert!(
        fs::symlink_metadata(fx.dir.join("CLAUDE.md"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::read_to_string(fx.dir.join("notes/inbox.md")).unwrap(),
        "through the link"
    );

    // Deleting the link removes the link, not what it points to.
    delete(&root, "CLAUDE.md").unwrap();
    assert!(fs::symlink_metadata(fx.dir.join("CLAUDE.md")).is_err());
    assert!(fx.dir.join("notes/inbox.md").exists());
}

#[test]
fn contained_refuses_links_that_leave_the_root_or_dangle() {
    use crate::testing::symlink;
    let fx = Fixture::new();
    symlink(fx.outside.join("secret.md"), fx.dir.join("outer.md")).unwrap();
    symlink(&fx.outside, fx.dir.join("dir-link")).unwrap();
    symlink(fx.dir.join("gone.md"), fx.dir.join("dangling.md")).unwrap();
    symlink(fx.dir.join("notes"), fx.dir.join("notes-link")).unwrap();

    let root = fx.root(LinkPolicy::Contained);
    for rel in [
        "outer.md",
        "dir-link/secret.md",
        "dir-link/new.md",
        "dangling.md",
        "notes-link",
    ] {
        assert_eq!(
            kind(read_text(&root, rel, MAX_READ_BYTES)),
            "Refused",
            "{rel}"
        );
        assert_eq!(
            kind(write_text(&root, rel, "x", None, MAX_WRITE_BYTES)),
            "Refused",
            "{rel}"
        );
    }
    assert!(!fx.dir.join("gone.md").exists());
    assert!(!fx.outside.join("new.md").exists());
    assert_eq!(
        fs::read_to_string(fx.outside.join("secret.md")).unwrap(),
        "secret"
    );

    // A symlinked directory that stays inside is fine.
    assert_eq!(
        read_text(&root, "notes-link/inbox.md", MAX_READ_BYTES)
            .unwrap()
            .content,
        "# Inbox\n"
    );
}

#[test]
fn contained_allows_a_hard_link() {
    let fx = Fixture::new();
    fs::hard_link(fx.dir.join("notes/inbox.md"), fx.dir.join("store-copy.md")).unwrap();
    let root = fx.root(LinkPolicy::Contained);
    assert_eq!(
        read_text(&root, "store-copy.md", MAX_READ_BYTES)
            .unwrap()
            .content,
        "# Inbox\n"
    );
    // The atomic rename replaces the directory entry, so the other name
    // (a package store's file) keeps its content.
    write_text(&root, "store-copy.md", "edited", None, MAX_WRITE_BYTES).unwrap();
    assert_eq!(
        fs::read_to_string(fx.dir.join("notes/inbox.md")).unwrap(),
        "# Inbox\n"
    );
}

#[test]
fn never_follows_a_planted_temp_symlink() {
    use crate::testing::symlink;
    let fx = Fixture::new();
    symlink(
        fx.outside.join("secret.md"),
        fx.dir.join("notes/.inbox.md.axiomata-tmp"),
    )
    .unwrap();
    let root = fx.root(LinkPolicy::Contained);
    assert_eq!(
        kind(write_text(
            &root,
            "notes/inbox.md",
            "clobber",
            None,
            MAX_WRITE_BYTES
        )),
        "Io"
    );
    assert_eq!(
        fs::read_to_string(fx.outside.join("secret.md")).unwrap(),
        "secret"
    );
    assert_eq!(
        fs::read_to_string(fx.dir.join("notes/inbox.md")).unwrap(),
        "# Inbox\n"
    );
    // The planted link is not ours to remove.
    assert!(fs::symlink_metadata(fx.dir.join("notes/.inbox.md.axiomata-tmp")).is_ok());
}

#[test]
fn a_single_file_root_gives_out_that_file_only() {
    let fx = Fixture::new();
    fs::write(fx.dir.join("notes/other.md"), "other").unwrap();
    let root = Root::single_file(&fx.dir.join("notes/inbox.md")).unwrap();
    assert_eq!(root.only_file(), Some(std::path::Path::new("inbox.md")));

    assert_eq!(
        read_text(&root, "inbox.md", MAX_READ_BYTES)
            .unwrap()
            .content,
        "# Inbox\n"
    );
    assert_eq!(
        read_text(&root, "./inbox.md", MAX_READ_BYTES)
            .unwrap()
            .content,
        "# Inbox\n"
    );
    write_text(&root, "inbox.md", "saved", None, MAX_WRITE_BYTES).unwrap();
    for rel in ["other.md", "../notes/inbox.md", "sub/inbox.md", "new.md"] {
        assert_eq!(
            kind(read_text(&root, rel, MAX_READ_BYTES)),
            "Refused",
            "{rel}"
        );
        assert_eq!(
            kind(read_bytes(&root, rel, MAX_READ_BYTES)),
            "Refused",
            "{rel}"
        );
        assert_eq!(
            kind(write_text(&root, rel, "x", None, MAX_WRITE_BYTES)),
            "Refused",
            "{rel}"
        );
    }
    assert_eq!(kind(Root::single_file(&fx.dir.join("notes"))), "Refused");
}

#[test]
fn a_link_in_the_place_of_the_picked_file_is_not_followed() {
    use crate::testing::symlink;
    let fx = Fixture::new();
    let picked = fx.dir.join("notes/inbox.md");
    let beside = fx.dir.join("notes/other.md");
    fs::write(&beside, "never picked").unwrap();
    let root = Root::single_file(&picked).unwrap();

    fs::remove_file(&picked).unwrap();
    symlink(&beside, &picked).unwrap();
    assert_eq!(kind(root.resolve("inbox.md")), "Refused");
    assert_eq!(
        kind(read_text(&root, "inbox.md", MAX_READ_BYTES)),
        "Refused"
    );
    assert_eq!(
        kind(read_bytes(&root, "inbox.md", MAX_READ_BYTES)),
        "Refused"
    );
    assert_eq!(kind(current_version(&root, "inbox.md")), "Refused");
    assert_eq!(
        kind(write_text(&root, "inbox.md", "x", None, MAX_WRITE_BYTES)),
        "Refused"
    );
    assert_eq!(kind(delete(&root, "inbox.md")), "Refused");
    assert_eq!(fs::read_to_string(&beside).unwrap(), "never picked");
    assert!(fs::symlink_metadata(&picked).unwrap().is_symlink());

    // A new file under the name is what an editor's own save leaves there, and is given out.
    fs::remove_file(&picked).unwrap();
    fs::write(&picked, "saved elsewhere").unwrap();
    assert_eq!(
        read_text(&root, "inbox.md", MAX_READ_BYTES)
            .unwrap()
            .content,
        "saved elsewhere"
    );
}

#[test]
fn a_directory_root_must_be_a_directory() {
    let fx = Fixture::new();
    assert_eq!(
        kind(Root::dir(
            &fx.dir.join("notes/inbox.md"),
            LinkPolicy::Strict
        )),
        "Refused"
    );
    assert_eq!(
        kind(Root::dir(&fx.dir.join("missing"), LinkPolicy::Strict)),
        "Io"
    );
    assert_eq!(
        kind(Root::dir(std::path::Path::new("/"), LinkPolicy::Contained)),
        "Refused"
    );
}

#[test]
fn a_write_into_a_new_place_gets_its_folders_on_a_strict_root() {
    let fx = Fixture::new();
    let root = fx.root(LinkPolicy::Strict);
    crate::make_parent_dirs(&root, "Mail/topics.md").unwrap();
    assert!(fx.dir.join("Mail").is_dir());
    crate::make_parent_dirs(&root, "Brand/New/deep.md").unwrap();
    write_text(&root, "Brand/New/deep.md", "x", None, 10).unwrap();
    assert!(fx.dir.join("Brand/New/deep.md").is_file());
    crate::make_parent_dirs(&root, "root.md").unwrap();
    for rel in ["../Escape/x.md", "/etc/Escape/x.md"] {
        assert_eq!(
            kind(crate::make_parent_dirs(&root, rel)),
            "Refused",
            "{rel}"
        );
    }
}

#[test]
#[allow(deprecated)]
fn the_deprecated_way_makes_one_folder_under_the_root_and_leaves_the_rest() {
    let fx = Fixture::new();
    let root = fx.root(LinkPolicy::Strict);
    ensure_top_level_dir(&root, "Mail/topics.md").unwrap();
    assert!(fx.dir.join("Mail").is_dir());
    ensure_top_level_dir(&root, "Mail/topics.md").unwrap();
    ensure_top_level_dir(&root, "Brand/New/deep.md").unwrap();
    assert!(!fx.dir.join("Brand").exists());
    ensure_top_level_dir(&root, "root.md").unwrap();
    ensure_top_level_dir(&root, "./root.md").unwrap();
    for rel in ["../Escape/x.md", "/etc/Escape/x.md", ".git/x", ".GIT/x"] {
        assert_eq!(kind(ensure_top_level_dir(&root, rel)), "Refused", "{rel}");
    }
    assert!(!fx.dir.join(".git").exists());

    // What already has the name is the write's to judge, and no link is followed to make a folder.
    let outside = temp_dir("axiomata-files-outside");
    crate::testing::symlink(outside.join("new"), fx.dir.join("linked")).unwrap();
    fs::write(fx.dir.join("file"), "x").unwrap();
    ensure_top_level_dir(&root, "linked/x.md").unwrap();
    ensure_top_level_dir(&root, "file/x.md").unwrap();
    assert!(!outside.join("new").exists());
    fs::remove_dir_all(outside).unwrap();

    // A single picked file's folder was never granted.
    fs::write(fx.dir.join("picked.md"), "x").unwrap();
    let picked = Root::single_file(&fx.dir.join("picked.md")).unwrap();
    ensure_top_level_dir(&picked, "Beside/x.md").unwrap();
    assert!(!fx.dir.join("Beside").exists());
}

#[test]
fn reads_an_image_and_refuses_unknown_types_before_touching_disk() {
    use base64::Engine as _;
    let fx = Fixture::new();
    let bytes: Vec<u8> = (0..=255).collect();
    fs::write(fx.dir.join("photo.PNG"), &bytes).unwrap();
    let root = fx.root(LinkPolicy::Strict);
    let img = read_image(&root, "photo.PNG", MAX_IMAGE_BYTES).unwrap();
    assert_eq!(img.mime, "image/png");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(&img.base64)
            .unwrap(),
        bytes
    );
    assert_eq!(kind(read_image(&root, "photo.PNG", 10)), "TooLarge");
    assert_eq!(
        kind(read_image(&root, "../outside.svg", MAX_IMAGE_BYTES)),
        "Refused"
    );
    assert_eq!(
        kind(read_image(&root, "missing.jpg", MAX_IMAGE_BYTES)),
        "NotFound"
    );
}

#[test]
fn reads_audio_and_refuses_unknown_types_before_touching_disk() {
    let fx = Fixture::new();
    let bytes: Vec<u8> = (0..=255).collect();
    fs::write(fx.dir.join("episode.MP3"), &bytes).unwrap();
    let root = fx.root(LinkPolicy::Strict);
    let audio = read_audio(&root, "episode.MP3", MAX_AUDIO_BYTES).unwrap();
    assert_eq!((audio.mime, audio.bytes), ("audio/mpeg", bytes));
    assert_eq!(kind(read_audio(&root, "episode.MP3", 10)), "TooLarge");
    assert_eq!(
        kind(read_audio(&root, "notes.md", MAX_AUDIO_BYTES)),
        "Refused"
    );
    assert_eq!(
        kind(read_audio(&root, "../outside.mp3", MAX_AUDIO_BYTES)),
        "Refused"
    );
    assert_eq!(
        kind(read_audio(&root, "missing.m4a", MAX_AUDIO_BYTES)),
        "NotFound"
    );
}

#[test]
fn image_from_bytes_encodes_known_types_and_refuses_the_rest() {
    use base64::Engine as _;
    let bytes: Vec<u8> = (0..=255).collect();
    let img = image_from_bytes("shot.PNG", &bytes).unwrap();
    assert_eq!(img.mime, "image/png");
    assert_eq!(img.rel, "shot.PNG");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(&img.base64)
            .unwrap(),
        bytes
    );
    // A backslash is normalised the same way `read_image` normalises `rel`.
    assert_eq!(
        image_from_bytes("sub\\photo.jpg", &bytes).unwrap().rel,
        "sub/photo.jpg"
    );
    // Not a known image extension: no bytes are ever touched, so garbage
    // content is fine here.
    assert!(image_from_bytes("notes.md", &bytes).is_none());
    assert!(image_from_bytes("noext", &bytes).is_none());
}

#[test]
fn delete_needs_an_existing_file() {
    let fx = Fixture::new();
    let root = fx.root(LinkPolicy::Strict);
    delete(&root, "notes/inbox.md").unwrap();
    assert!(!fx.dir.join("notes/inbox.md").exists());
    assert_eq!(kind(delete(&root, "notes/inbox.md")), "NotFound");
    assert_eq!(kind(delete(&root, "notes")), "Refused");
}

#[test]
fn a_directory_swapped_for_a_symlink_after_the_guard_is_not_followed() {
    use crate::testing::{remove_dir_link, symlink};

    use crate::pinned;

    let fx = Fixture::new();
    fs::write(fx.outside.join("inbox.md"), "outside").unwrap();
    for policy in [LinkPolicy::Strict, LinkPolicy::Contained] {
        let root = fx.root(policy);
        // The guard passes while `notes` is a real directory…
        let target = root.resolve("notes/inbox.md").unwrap();
        // …and then `notes` is swapped for a symlink leading out of the root.
        fs::rename(fx.dir.join("notes"), fx.dir.join("notes-real")).unwrap();
        symlink(&fx.outside, fx.dir.join("notes")).unwrap();

        let rel = "notes/inbox.md";
        let read = pinned::open_read(&root, rel, &target).map(|_| ());
        assert_eq!(kind(read), "Refused", "{policy:?} read");
        assert_eq!(
            kind(pinned::replace(&root, rel, &target, b"x")),
            "Refused",
            "{policy:?} write"
        );
        assert_eq!(
            kind(pinned::unlink(&root, rel, &target)),
            "Refused",
            "{policy:?} delete"
        );
        assert_eq!(
            fs::read_to_string(fx.outside.join("inbox.md")).unwrap(),
            "outside"
        );
        assert!(!fx.outside.join(".inbox.md.axiomata-tmp").exists());

        remove_dir_link(fx.dir.join("notes")).unwrap();
        fs::rename(fx.dir.join("notes-real"), fx.dir.join("notes")).unwrap();
    }
}

#[test]
fn text_from_bytes_refuses_invalid_utf8_and_nul_bytes() {
    assert_eq!(
        text_from_bytes(b"fn main() {}\n".to_vec()).as_deref(),
        Some("fn main() {}\n")
    );
    assert_eq!(
        text_from_bytes("Grüße".as_bytes().to_vec()).as_deref(),
        Some("Grüße")
    );
    assert_eq!(text_from_bytes(vec![0xff, 0xfe]), None);
    assert_eq!(text_from_bytes(b"a\0b".to_vec()), None);
}

#[test]
fn pictures_and_sounds_are_known_by_their_extension_in_any_case() {
    assert_eq!(image_mime("a/B.PNG"), Some("image/png"));
    assert_eq!(image_mime("x.jpeg"), Some("image/jpeg"));
    assert_eq!(image_mime("x.avif"), Some("image/avif"));
    assert_eq!(
        image_mime("x.svg"),
        None,
        "SVG can carry script: never a picture here"
    );
    assert_eq!(image_mime("noext"), None);
    assert_eq!(audio_mime("Folge.MP3"), Some("audio/mpeg"));
    assert_eq!(audio_mime("x.opus"), Some("audio/ogg"));
    assert_eq!(audio_mime("x.png"), None);
    // Every entry of a table is what its lookup answers, and no extension is in both.
    for (ext, mime) in IMAGE_TYPES {
        assert_eq!(image_mime(&format!("f.{ext}")), Some(mime));
        assert_eq!(audio_mime(&format!("f.{ext}")), None);
    }
    for (ext, mime) in AUDIO_TYPES {
        assert_eq!(audio_mime(&format!("f.{ext}")), Some(mime));
    }
}
