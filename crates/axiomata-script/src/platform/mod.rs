//! What a script's process and its host need of the system, in one file per system: each has all of it, so a system
//! that lacks a part does not build rather than run scripts without it.

#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    path = "linux.rs"
)]
#[cfg_attr(
    not(any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )),
    path = "unsupported.rs"
)]
mod system;

pub(crate) use system::{
    arguments, lock_in, memory, no_more_threads, program, sandboxed, supported,
};
