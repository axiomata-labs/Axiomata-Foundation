//! What the tests share across the systems.

use std::path::Path;

/// Makes `link` a symbolic link to `target`, which need not exist.
#[cfg(unix)]
pub(crate) fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// Makes `link` a symbolic link to `target`, which need not exist. Windows wants an administrator or its developer mode
/// for it, `\` between the parts of a target, and to know whether that is a folder.
#[cfg(windows)]
pub(crate) fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> std::io::Result<()> {
    let target = target.as_ref().to_str().unwrap().replace('/', r"\");
    let link = link.as_ref();
    if link.parent().unwrap().join(&target).is_dir() {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    }
}

/// Removes `link`, a symbolic link to a folder.
pub(crate) fn remove_dir_link(link: impl AsRef<Path>) -> std::io::Result<()> {
    if cfg!(windows) {
        std::fs::remove_dir(link)
    } else {
        std::fs::remove_file(link)
    }
}
