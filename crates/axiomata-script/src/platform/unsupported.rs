//! A system whose lock is not built: no script starts on it, so nothing here is ever reached but [`supported`] and what
//! [`crate::serve_child`] asks for.

use std::ffi::OsString;
use std::path::PathBuf;

pub(crate) fn supported() -> bool {
    false
}

pub(crate) fn program() -> Option<PathBuf> {
    None
}

pub(crate) fn arguments() -> Vec<OsString> {
    std::env::args_os().collect()
}

pub(crate) fn sandboxed() -> bool {
    false
}

pub(crate) fn lock_in() -> Result<(), String> {
    Err("it cannot be locked in on this system yet".to_owned())
}

pub(crate) fn no_more_threads() -> Result<(), String> {
    Ok(())
}

pub(crate) fn memory(_process: u32) -> Option<u64> {
    None
}
