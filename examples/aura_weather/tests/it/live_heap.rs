//! How many bytes the program holds on the heap, counted as they are taken
//! and given back.
//!
//! Resident memory says what a program costs. It cannot say that it leaks
//! until the leak is large: the allocator, the kernel and the graphics driver
//! all move it by more. This count is exact, so what a screen forgets to free
//! shows the first time it is opened twice.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Bytes asked for and not yet given back, by every thread of the process.
static LIVE: AtomicUsize = AtomicUsize::new(0);

/// `System`, counting.
struct Counted;

// SAFETY: every method hands its arguments unchanged to the method of `System`
// of the same name, which is a valid `GlobalAlloc`, and adds or subtracts on
// an atomic, which does not allocate.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's `layout`, unchanged.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            LIVE.fetch_add(layout.size(), Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's `layout`, unchanged. Forwarded, and not left to
        // `alloc` and a fill, which would touch pages the program never does.
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            LIVE.fetch_add(layout.size(), Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: `ptr` came from `System` above, with this `layout`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: `ptr` came from `System` above, with this `layout`.
        let new = unsafe { System.realloc(ptr, layout, new_size) };
        if !new.is_null() {
            LIVE.fetch_add(new_size, Ordering::Relaxed);
            LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        }
        new
    }
}

#[global_allocator]
static ALLOCATOR: Counted = Counted;

/// The bytes held once nothing is under way: a server thread that is ending,
/// or a connection being put away, still holds its own for a moment after the
/// answer arrived. That is when the count stops moving, and at most 5 s.
pub fn settled_bytes() -> u64 {
    const STILL: Duration = Duration::from_millis(50);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut bytes = LIVE.load(Ordering::Relaxed);
    let mut since = Instant::now();
    while since.elapsed() < STILL && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
        let now = LIVE.load(Ordering::Relaxed);
        if now != bytes {
            bytes = now;
            since = Instant::now();
        }
    }
    u64::try_from(bytes).unwrap_or(u64::MAX)
}

#[test]
fn a_buffer_counts_while_it_is_held() {
    // Far more than the tests beside this one take or free in the meantime.
    const BIG: usize = 256 * 1024 * 1024;
    let before = LIVE.load(Ordering::Relaxed);
    let buffer: Vec<u8> = Vec::with_capacity(BIG);
    let held = LIVE.load(Ordering::Relaxed);
    assert!(held > before + BIG / 2, "{before} then {held}");
    drop(buffer);
    let after = LIVE.load(Ordering::Relaxed);
    assert!(after < held - BIG / 2, "{held} then {after}");
}
