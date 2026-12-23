//! What the tests of the script's process need of macOS, and the ways out only it has.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::process::Command;

use super::this_program;
use crate::available;

/// A program that does nothing.
pub(super) const TRUE: &str = "/usr/bin/true";
/// Whether a locked-in process may start threads: the system bounds how many.
pub(super) const STARTS_THREADS: bool = true;

unsafe extern "C" {
    static bootstrap_port: libc::mach_port_t;
    fn bootstrap_look_up(
        port: libc::mach_port_t,
        name: *const c_char,
        found: *mut libc::mach_port_t,
    ) -> c_int;
}

/// Whether the arguments and the environment of another process of the user's can be read.
fn reads_arguments(process: c_int) -> bool {
    let mut what = [libc::CTL_KERN, libc::KERN_PROCARGS2, process];
    let mut answer = vec![0_u8; 1 << 20];
    let mut size = answer.len();
    // SAFETY: the buffer is as large as said, and nothing is set.
    unsafe {
        libc::sysctl(
            what.as_mut_ptr(),
            3,
            answer.as_mut_ptr().cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        ) == 0
    }
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingService(port: u32, matching: *const c_void) -> u32;
    fn IORegistryEntryCreateCFProperties(
        entry: u32,
        properties: *mut *const c_void,
        allocator: *const c_void,
        options: u32,
    ) -> c_int;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDictionaryGetCount(dictionary: *const c_void) -> isize;
}

/// Whether the computer's description can be read, its serial number with it.
fn reads_hardware() -> bool {
    let mut properties = std::ptr::null();
    // SAFETY: a constant name; the matching is taken over by the call it goes to; the answer is only counted.
    unsafe {
        let computer =
            IOServiceGetMatchingService(0, IOServiceMatching(c"IOPlatformExpertDevice".as_ptr()));
        IORegistryEntryCreateCFProperties(computer, &raw mut properties, std::ptr::null(), 0) == 0
            && !properties.is_null()
            && CFDictionaryGetCount(properties) > 0
    }
}

/// Whether the addresses of the computer in its networks can be listed.
fn reads_addresses() -> bool {
    /// `SIOCGIFCONF` of the system's headers, and its `struct ifconf`.
    const LIST: libc::c_ulong = 0xc00c_6924;
    #[repr(C, packed(4))]
    struct Interfaces {
        size: c_int,
        list: *mut u8,
    }
    let mut list = [0_u8; 8192];
    let mut interfaces = Interfaces {
        size: 8192,
        list: list.as_mut_ptr(),
    };
    // SAFETY: the list is as large as said; the socket is closed again.
    unsafe {
        let socket = libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0);
        let listed = libc::ioctl(socket, LIST, &raw mut interfaces) == 0;
        libc::close(socket);
        listed && interfaces.size > 0
    }
}

/// Whether the flags of another process's code signature can be read.
fn reads_signature(process: c_int) -> bool {
    unsafe extern "C" {
        fn csops(process: c_int, what: u32, answer: *mut c_void, size: usize) -> c_int;
    }
    let mut flags = 0_u32;
    // SAFETY: operation 0 fills the four bytes it is given.
    unsafe { csops(process, 0, (&raw mut flags).cast(), 4) == 0 }
}

/// No part of its own to play here.
pub(super) fn act(_part: &str) {}

/// The ways only this system has, tried on the process `host`.
pub(super) fn ways(host: c_int) -> Vec<(&'static str, bool)> {
    let service = |name: &CStr| {
        let mut found = 0;
        // SAFETY: a constant name and a place for the answer.
        unsafe { bootstrap_look_up(bootstrap_port, name.as_ptr(), &raw mut found) == 0 }
    };
    vec![
        ("look into the host", reads_arguments(host)),
        ("read the computer's addresses", reads_addresses()),
        ("read who signed the host", reads_signature(host)),
        ("read what the computer is", reads_hardware()),
        ("the keychain", service(c"com.apple.SecurityServer")),
        ("the user's permissions", service(c"com.apple.tccd")),
        (
            "apple events",
            service(c"com.apple.coreservices.appleevents"),
        ),
    ]
}

pub(super) fn lives(pid: c_int) -> bool {
    // SAFETY: signal 0 only asks.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// The processes `parent` started.
pub(super) fn children(parent: u32) -> Vec<c_int> {
    let found = Command::new("/usr/bin/pgrep")
        .args(["-P", &parent.to_string()])
        .output()
        .unwrap();
    String::from_utf8(found.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| line.parse().ok())
        .collect()
}

/// Not a test of its own: what a program in a sandbox says about scripts.
#[test]
#[ignore = "started by a_program_in_a_sandbox_offers_no_scripts"]
fn program_in_a_sandbox() {
    println!("available: {:?}", available());
}

#[test]
fn a_program_in_a_sandbox_offers_no_scripts() {
    let said = Command::new("/usr/bin/sandbox-exec")
        .args(["-p", "(version 1)(allow default)"])
        .args(this_program("system::program_in_a_sandbox"))
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&said.stdout).into_owned();
    assert!(said.contains("available: Err(Sandboxed)"), "{said}");
    assert_eq!(available(), Ok(()));
}
