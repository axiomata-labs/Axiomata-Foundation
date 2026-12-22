//! What a script's process and its host need of the system, in one file per system: each has all of it, so a system
//! that lacks a part does not build rather than run scripts without it.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::{SUPPORTED, give_up_ports, lock_in, memory, sandboxed};

#[cfg(not(target_os = "macos"))]
mod unsupported;
#[cfg(not(target_os = "macos"))]
pub(crate) use unsupported::{SUPPORTED, give_up_ports, lock_in, memory, sandboxed};
