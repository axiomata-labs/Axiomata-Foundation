//! A system whose lock is not built: no script starts on it, so nothing here is ever reached but [`SUPPORTED`].

pub(crate) const SUPPORTED: bool = false;

pub(crate) fn sandboxed() -> bool {
    false
}

pub(crate) fn lock_in() -> Result<(), String> {
    Err("it cannot be locked in on this system yet".to_owned())
}

pub(crate) fn give_up_ports() -> Result<(), String> {
    Ok(())
}

pub(crate) fn memory(_process: u32) -> Option<u64> {
    None
}
