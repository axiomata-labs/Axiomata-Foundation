//! The memory of the engine: counted here, and never refused.
//!
//! `QuickJS` has had many errors in what it does after memory was refused to it: it went on with half a result and read
//! or wrote past it (GHSA-rxpx-wj25-jhqq, quickjs-ng 2000, 2003 and 2008). A script cannot go on without memory
//! anyway, so the engine never hears of it: the script ends where it stands.

use std::sync::Arc;

use rquickjs::allocator::{Allocator, RustAllocator};

use crate::child::leave;
use crate::link::Link;
use crate::wire::{End, FromScript};

/// Hands out memory up to a bound; the request past it ends the script, and the process with it.
pub(crate) struct Bounded {
    host: Arc<Link>,
    most: usize,
    taken: usize,
}

impl Bounded {
    /// At most `most` bytes; `host` hears when a script asks for more.
    pub(crate) fn new(host: Arc<Link>, most: usize) -> Self {
        Self {
            host,
            most,
            taken: 0,
        }
    }

    /// Makes sure that `size` more bytes may be taken.
    fn expect(&self, size: usize) {
        if self.taken.saturating_add(size) > self.most {
            self.used_up();
        }
    }

    /// Counts what was given at `place`: the system has none left either where that is nowhere.
    fn given(&mut self, place: *mut u8) -> *mut u8 {
        if place.is_null() {
            self.used_up();
        }
        // SAFETY: the allocator has just given this place.
        self.taken += unsafe { RustAllocator::usable_size(place) };
        place
    }

    fn used_up(&self) -> ! {
        let why = "Script error: out of memory".to_owned();
        self.host.tell(&FromScript::End(End::Failed(why)));
        leave(0)
    }
}

// SAFETY: every place comes from `RustAllocator` and goes back to it; this only counts, or does not return.
unsafe impl Allocator for Bounded {
    fn alloc(&mut self, size: usize) -> *mut u8 {
        self.expect(size);
        let place = RustAllocator.alloc(size);
        self.given(place)
    }

    fn calloc(&mut self, count: usize, size: usize) -> *mut u8 {
        self.expect(count.saturating_mul(size));
        let place = RustAllocator.calloc(count, size);
        self.given(place)
    }

    unsafe fn dealloc(&mut self, place: *mut u8) {
        // SAFETY: the caller's promise, that this allocator gave the place.
        unsafe {
            self.taken -= RustAllocator::usable_size(place);
            RustAllocator.dealloc(place);
        }
    }

    unsafe fn realloc(&mut self, place: *mut u8, size: usize) -> *mut u8 {
        if place.is_null() {
            return self.alloc(size);
        }
        // SAFETY: as above. The old place is counted off first: where it grows, only the difference is new.
        unsafe {
            let before = RustAllocator::usable_size(place);
            self.expect(size.saturating_sub(before));
            self.taken -= before;
            let place = RustAllocator.realloc(place, size);
            self.given(place)
        }
    }

    unsafe fn usable_size(place: *mut u8) -> usize {
        // SAFETY: as above.
        unsafe { RustAllocator::usable_size(place) }
    }
}
