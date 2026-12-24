//! Cross-platform process resident memory measurement (RFC-0072 §1).
//!
//! - macOS: `task_info(TASK_VM_INFO).phys_footprint`, matching Activity Monitor.
//! - Linux: `/proc/self/statm` resident pages times page size, minus shared file
//!   pages (`RssFile` from `/proc/self/status`, leaving `RssAnon + RssShmem`).
//! - Windows: `PROCESS_MEMORY_COUNTERS_EX.PrivateUsage` via
//!   `K32GetProcessMemoryInfo`.

#![cfg_attr(
    any(target_os = "macos", target_os = "windows", target_os = "linux"),
    allow(unsafe_code)
)]

use crate::time::{Duration, Instant};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::{self, JoinHandle, Thread};

/// Settle delay before running `trim_os_heap()` so concurrent render and logic
/// pressure handlers both finish dropping their caches first.
const TRIM_SETTLE_DELAY: Duration = Duration::from_millis(50);

/// Cooldown window after a trim during which additional requests are coalesced.
const TRIM_COOLDOWN_DELAY: Duration = Duration::from_secs(1);

/// The malloc arenas a Byard process lets glibc keep (RFC-0072 §4).
#[cfg(all(target_os = "linux", target_env = "gnu"))]
const HEAP_ARENAS: core::ffi::c_int = 2;

/// Whether the person running the program already set a glibc allocator
/// parameter, through its own environment variable or `GLIBC_TUNABLES`, which
/// Byard then leaves as they set it.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn heap_set_by_user(variable: &str, tunable: &str) -> bool {
    set_in(
        std::env::var_os(variable).is_some(),
        std::env::var("GLIBC_TUNABLES").ok().as_deref(),
        tunable,
    )
}

/// The decision behind [`heap_set_by_user`], from what the environment holds:
/// the variable is set, or the tunables list names the parameter.
#[cfg(any(test, all(target_os = "linux", target_env = "gnu")))]
fn set_in(variable_set: bool, tunables: Option<&str>, tunable: &str) -> bool {
    variable_set
        || tunables.is_some_and(|list| {
            list.split(':').any(|entry| {
                entry
                    .split_once('=')
                    .is_some_and(|(name, _)| name == tunable)
            })
        })
}

/// Caps glibc's malloc arenas for this process at two, once, so that what a
/// pressure drop frees can go back to the system (RFC-0072 §4).
///
/// glibc gives a thread that finds the arenas busy an arena of its own, up to
/// eight per core. The logic, render, relay and driver threads then each
/// dirty pages in arenas of their own, which [`trim_os_heap`] rarely hands
/// back because a few live blocks keep every page in use: a window that drops
/// its caches under `critical` pressure kept nearly all the memory it had grown
/// by. Two arenas keep the logic and render threads off one lock (small blocks
/// come from each thread's cache without it either way), and the freed memory
/// sits in arenas a trim can return.
///
/// Hosts call this before they start any thread, and so does the
/// interpreter, which every program builds first. It leaves the limit alone
/// when `MALLOC_ARENA_MAX` or `GLIBC_TUNABLES` already sets one, and does
/// nothing on other platforms, whose allocators do not keep arenas per thread.
pub fn limit_heap_arenas() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            // From `<malloc.h>`.
            const M_ARENA_MAX: core::ffi::c_int = -8;
            unsafe extern "C" {
                fn mallopt(param: core::ffi::c_int, value: core::ffi::c_int) -> core::ffi::c_int;
            }
            if heap_set_by_user("MALLOC_ARENA_MAX", "glibc.malloc.arena_max") {
                return;
            }
            // SAFETY: `mallopt(M_ARENA_MAX, n)` only bounds how many arenas
            // glibc creates from now on; arenas that exist keep working.
            unsafe {
                let _ = mallopt(M_ARENA_MAX, HEAP_ARENAS);
            }
        });
    }
}

/// Returns freed heap pages back to the OS on platforms where the system
/// allocator retains them (`malloc_trim(0)` on Linux glibc,
/// `malloc_zone_pressure_relief(NULL, 0)` on macOS, and
/// `HeapOptimizeResources` + `HeapCompact` on every process heap on Windows).
pub fn trim_os_heap() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> core::ffi::c_int;
        }
        // SAFETY: `malloc_trim(0)` is thread-safe in glibc and releases unused
        // top-of-heap / free-bin pages back to the kernel via `madvise`.
        unsafe {
            let _ = malloc_trim(0);
        }
    }
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn malloc_zone_pressure_relief(zone: *mut core::ffi::c_void, goal: usize) -> usize;
        }
        // SAFETY: Passing a null zone relieves pressure across all malloc
        // zones, and `goal = 0` releases as many free pages as possible.
        unsafe {
            let _ = malloc_zone_pressure_relief(core::ptr::null_mut(), 0);
        }
    }
    #[cfg(target_os = "windows")]
    {
        // `HeapOptimizeResources` (`HEAP_INFORMATION_CLASS` = 3) with
        // `HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION` = 1 and `Flags` = 0.
        const HEAP_OPTIMIZE_RESOURCES: i32 = 3;
        const HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION: u32 = 1;

        #[repr(C)]
        struct HeapOptimizeResourcesInformation {
            version: u32,
            flags: u32,
        }

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetProcessHeaps(
                number_of_heaps: u32,
                process_heaps: *mut *mut core::ffi::c_void,
            ) -> u32;
            fn HeapCompact(h_heap: *mut core::ffi::c_void, dw_flags: u32) -> usize;
            fn HeapSetInformation(
                heap_handle: *mut core::ffi::c_void,
                heap_information_class: i32,
                heap_information: *const core::ffi::c_void,
                heap_information_length: usize,
            ) -> i32;
        }
        let info = HeapOptimizeResourcesInformation {
            version: HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION,
            flags: 0,
        };
        // `GetProcessHeaps` writes up to the buffer size and returns the real
        // count, which may have grown between sizing and filling; retry with
        // the larger count until every active heap fits.
        let mut capacity = 32_usize;
        loop {
            let mut heaps = vec![core::ptr::null_mut::<core::ffi::c_void>(); capacity];
            // SAFETY: `heaps` holds `capacity` writable handle slots.
            let count = unsafe {
                GetProcessHeaps(
                    u32::try_from(capacity).unwrap_or(u32::MAX),
                    heaps.as_mut_ptr(),
                )
            };
            if count == 0 {
                break;
            }
            let Ok(count) = usize::try_from(count) else {
                break;
            };
            if count > capacity {
                capacity = count;
                continue;
            }
            // SAFETY: `GetProcessHeaps` filled `count` non-null handle slots,
            // and each is a live heap of this process. `HeapOptimizeResources`
            // (class 3) decommits unused LFH and segment/backend pages of that
            // heap, then `HeapCompact` coalesces its remaining free blocks.
            unsafe {
                for heap in heaps.into_iter().take(count) {
                    if heap.is_null() {
                        continue;
                    }
                    let _ = HeapSetInformation(
                        heap,
                        HEAP_OPTIMIZE_RESOURCES,
                        (&raw const info).cast::<core::ffi::c_void>(),
                        core::mem::size_of::<HeapOptimizeResourcesInformation>(),
                    );
                    let _ = HeapCompact(heap, 0);
                }
            }
            break;
        }
    }
}

/// Returns the current process's private resident memory footprint in bytes,
/// or `None` if the platform does not support it or the OS query failed.
///
/// - macOS: `task_info(TASK_VM_INFO).phys_footprint`
/// - Linux: `/proc/self/statm` resident bytes minus `RssFile` from `/proc/self/status`
/// - Windows: `PROCESS_MEMORY_COUNTERS_EX.PrivateUsage`
#[must_use]
pub fn resident_bytes() -> Option<u64> {
    platform_resident_bytes()
}

struct TrimState {
    pending: AtomicBool,
    in_flight: AtomicBool,
    in_cooldown: AtomicBool,
    stop: AtomicBool,
    done_lock: Mutex<u64>,
    done_cvar: Condvar,
}

struct HeapTrimScheduler {
    state: Arc<TrimState>,
    worker: Option<(Thread, JoinHandle<()>)>,
}

impl HeapTrimScheduler {
    fn new(
        settle: Duration,
        cooldown: Duration,
        mut trim_fn: impl FnMut() + Send + 'static,
    ) -> Self {
        let state = Arc::new(TrimState {
            pending: AtomicBool::new(false),
            in_flight: AtomicBool::new(false),
            in_cooldown: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            done_lock: Mutex::new(0),
            done_cvar: Condvar::new(),
        });
        let worker_state = Arc::clone(&state);
        let worker = thread::Builder::new()
            .name("byard-heap-trim".into())
            .spawn(move || {
                lower_current_thread_priority();
                loop {
                    while !worker_state.pending.load(Ordering::Acquire) {
                        if worker_state.stop.load(Ordering::Acquire) {
                            return;
                        }
                        thread::park();
                    }
                    if worker_state.stop.load(Ordering::Acquire) {
                        return;
                    }
                    if !settle.is_zero() {
                        thread::sleep(settle);
                    }
                    if worker_state.stop.load(Ordering::Acquire) {
                        return;
                    }
                    // Set `in_flight` before clearing `pending` so `wait_for_trim`
                    // never observes both flags false while a trim is still due.
                    worker_state.in_flight.store(true, Ordering::Release);
                    worker_state.pending.store(false, Ordering::Release);
                    trim_fn();
                    {
                        let mut done = worker_state
                            .done_lock
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if !cooldown.is_zero() {
                            worker_state.in_cooldown.store(true, Ordering::Release);
                        }
                        worker_state.in_flight.store(false, Ordering::Release);
                        *done = done.wrapping_add(1);
                        worker_state.done_cvar.notify_all();
                    }
                    if !cooldown.is_zero() {
                        thread::sleep(cooldown);
                        worker_state.in_cooldown.store(false, Ordering::Release);
                    }
                }
            })
            .ok()
            .map(|handle| (handle.thread().clone(), handle));
        Self { state, worker }
    }

    fn request(&self) {
        let Some((worker_thread, _)) = self.worker.as_ref() else {
            return;
        };
        if self.state.in_cooldown.load(Ordering::Acquire) {
            return;
        }
        self.state.pending.store(true, Ordering::Release);
        worker_thread.unpark();
    }

    fn wait_for_trim(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut guard = self
            .state
            .done_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while self.state.pending.load(Ordering::Acquire)
            || self.state.in_flight.load(Ordering::Acquire)
        {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, res) = self
                .state
                .done_cvar
                .wait_timeout(guard, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard = next;
            if res.timed_out()
                && (self.state.pending.load(Ordering::Acquire)
                    || self.state.in_flight.load(Ordering::Acquire))
            {
                return false;
            }
        }
        true
    }
}

impl Drop for HeapTrimScheduler {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::Release);
        if let Some((worker_thread, handle)) = self.worker.take() {
            worker_thread.unpark();
            let _ = handle.join();
        }
    }
}

fn lower_current_thread_priority() {
    #[cfg(target_os = "linux")]
    {
        const PRIO_PROCESS: core::ffi::c_int = 0;
        unsafe extern "C" {
            fn setpriority(
                which: core::ffi::c_int,
                who: core::ffi::c_uint,
                prio: core::ffi::c_int,
            ) -> core::ffi::c_int;
        }
        // SAFETY: On Linux, `setpriority(PRIO_PROCESS, 0, 10)` lowers only the
        // calling thread's scheduling priority.
        unsafe {
            let _ = setpriority(PRIO_PROCESS, 0, 10);
        }
    }
    #[cfg(target_os = "macos")]
    {
        const QOS_CLASS_UTILITY: u32 = 0x11;
        unsafe extern "C" {
            fn pthread_set_qos_class_self_np(
                qos_class: u32,
                relative_priority: core::ffi::c_int,
            ) -> core::ffi::c_int;
        }
        // SAFETY: `QOS_CLASS_UTILITY` is a valid QoS class for the current thread.
        unsafe {
            let _ = pthread_set_qos_class_self_np(QOS_CLASS_UTILITY, 0);
        }
    }
    #[cfg(target_os = "windows")]
    {
        const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentThread() -> *mut core::ffi::c_void;
            fn SetThreadPriority(h_thread: *mut core::ffi::c_void, n_priority: i32) -> i32;
        }
        // SAFETY: `GetCurrentThread` returns a pseudo-handle to the calling thread.
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        }
    }
}

/// Fixes the size from which glibc serves an allocation with its own
/// `mmap` at 128 KiB, the default, and with it the trim threshold.
///
/// Left alone, glibc raises the threshold to the size of every mmapped block
/// that is freed, up to 32 MiB, and the trim threshold to twice that. After a
/// few large frees (a font, a shader module, a decoded image) every block
/// below the new size lands inside an arena instead, and a worker thread's
/// arena only returns the top of its heap past the raised trim threshold:
/// `malloc_trim` does not touch it. Under memory pressure the caches let go
/// of their buffers and the pages stay resident. With the threshold fixed, a
/// large block goes back to the kernel the moment it is freed, and the
/// buffers that are worth keeping are pooled on purpose (RFC-0074 §3).
///
/// Called once, before the runtime starts its worker threads; later calls do
/// nothing. It leaves the threshold alone when `MALLOC_MMAP_THRESHOLD_` or
/// `GLIBC_TUNABLES` already sets one, as [`limit_heap_arenas`] does for the
/// arenas. A no-op off glibc, whose allocators do not move the threshold.
pub fn fix_heap_thresholds() {
    static FIXED: std::sync::Once = std::sync::Once::new();
    FIXED.call_once(|| {
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        {
            const M_MMAP_THRESHOLD: core::ffi::c_int = -3;
            const MMAP_THRESHOLD: core::ffi::c_int = 128 * 1024;
            unsafe extern "C" {
                fn mallopt(param: core::ffi::c_int, value: core::ffi::c_int) -> core::ffi::c_int;
            }
            if heap_set_by_user("MALLOC_MMAP_THRESHOLD_", "glibc.malloc.mmap_threshold") {
                return;
            }
            // SAFETY: `mallopt` only sets allocator parameters, under the
            // allocator's own lock; setting `M_MMAP_THRESHOLD` also turns off
            // the dynamic adjustment, which is the point.
            unsafe {
                let _ = mallopt(M_MMAP_THRESHOLD, MMAP_THRESHOLD);
            }
        }
    });
}

static HEAP_TRIM: OnceLock<HeapTrimScheduler> = OnceLock::new();

/// Requests a background OS heap trim without blocking the caller.
///
/// Spawns a single low-priority `"byard-heap-trim"` worker thread lazily on
/// the first request and coalesces bursts arriving within about one second into
/// a single [`trim_os_heap()`] call after caches have been dropped.
pub fn request_heap_trim() {
    let scheduler = HEAP_TRIM.get_or_init(|| {
        HeapTrimScheduler::new(TRIM_SETTLE_DELAY, TRIM_COOLDOWN_DELAY, trim_os_heap)
    });
    scheduler.request();
}

/// Waits up to `timeout` for any pending or in-flight background heap trim to
/// finish. Returns `true` if idle before the deadline, or `false` on timeout.
#[must_use]
pub fn wait_for_heap_trim(timeout: Duration) -> bool {
    let Some(scheduler) = HEAP_TRIM.get() else {
        return true;
    };
    scheduler.wait_for_trim(timeout)
}

#[cfg(target_os = "macos")]
fn platform_resident_bytes() -> Option<u64> {
    // From `<mach/task_info.h>`: `TASK_VM_INFO` = 22, and `TASK_VM_INFO_REV1_COUNT`
    // covers the fields up through `phys_footprint` (38 `natural_t` words).
    const KERN_SUCCESS: i32 = 0;
    const TASK_VM_INFO: u32 = 22;

    #[repr(C)]
    struct TaskVmInfoRev1 {
        virtual_size: u64,
        region_count: i32,
        page_size: i32,
        resident_size: u64,
        resident_size_peak: u64,
        device: u64,
        device_peak: u64,
        internal: u64,
        internal_peak: u64,
        external: u64,
        external_peak: u64,
        reusable: u64,
        reusable_peak: u64,
        purgeable_volatile_pmap: u64,
        purgeable_volatile_resident: u64,
        purgeable_volatile_virtual: u64,
        compressed: u64,
        compressed_peak: u64,
        compressed_lifetime: u64,
        phys_footprint: u64,
    }

    unsafe extern "C" {
        static mach_task_self_: u32;
        fn task_info(
            target_task: u32,
            flavor: u32,
            task_info_out: *mut TaskVmInfoRev1,
            task_info_out_cnt: *mut u32,
        ) -> i32;
    }

    let expected_count =
        u32::try_from(std::mem::size_of::<TaskVmInfoRev1>() / std::mem::size_of::<u32>()).ok()?;
    let mut count = expected_count;
    let mut info = std::mem::MaybeUninit::<TaskVmInfoRev1>::zeroed();

    // SAFETY: `mach_task_self_` is a valid Mach port for the current task,
    // `info` points to writable `TaskVmInfoRev1` storage, and `count` matches
    // `TASK_VM_INFO_REV1_COUNT` so the kernel writes at most that many words.
    let kr = unsafe {
        task_info(
            mach_task_self_,
            TASK_VM_INFO,
            info.as_mut_ptr(),
            &raw mut count,
        )
    };
    if kr != KERN_SUCCESS || count < expected_count {
        return None;
    }

    // SAFETY: `task_info` returned `KERN_SUCCESS` and wrote all `expected_count`
    // words of `TaskVmInfoRev1`.
    let info = unsafe { info.assume_init() };
    Some(info.phys_footprint)
}

#[cfg(target_os = "linux")]
fn platform_resident_bytes() -> Option<u64> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let page_size = std::fs::read("/proc/self/auxv")
        .ok()
        .and_then(|bytes| parse_auxv_page_size(&bytes))
        .unwrap_or(4096);
    parse_linux_resident(&statm, &status, page_size)
}

#[cfg(target_os = "windows")]
fn platform_resident_bytes() -> Option<u64> {
    #[repr(C)]
    struct ProcessMemoryCountersEx {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
        private_usage: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut core::ffi::c_void,
            ppsmem_counters: *mut ProcessMemoryCountersEx,
            cb: u32,
        ) -> i32;
    }

    let cb = u32::try_from(std::mem::size_of::<ProcessMemoryCountersEx>()).ok()?;
    let mut counters = std::mem::MaybeUninit::<ProcessMemoryCountersEx>::zeroed();
    // SAFETY: `counters` is valid writable storage for `ProcessMemoryCountersEx`.
    unsafe {
        (*counters.as_mut_ptr()).cb = cb;
    }

    // SAFETY: `GetCurrentProcess` returns a pseudo-handle to the current
    // process, and `counters` points to `cb` bytes of valid `ProcessMemoryCountersEx`
    // storage.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), counters.as_mut_ptr(), cb) };
    if ok == 0 {
        return None;
    }

    // SAFETY: `K32GetProcessMemoryInfo` returned nonzero, initializing all
    // fields of `ProcessMemoryCountersEx`.
    let counters = unsafe { counters.assume_init() };
    u64::try_from(counters.private_usage).ok()
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn platform_resident_bytes() -> Option<u64> {
    None
}

/// Extracts `AT_PAGESZ` (type 6) from Linux `/proc/self/auxv` bytes.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_auxv_page_size(bytes: &[u8]) -> Option<u64> {
    const AT_PAGESZ: usize = 6;
    let word = std::mem::size_of::<usize>();
    let mut chunks = bytes.chunks_exact(word * 2);
    for pair in &mut chunks {
        let key_bytes: [u8; std::mem::size_of::<usize>()] = pair[..word].try_into().ok()?;
        let val_bytes: [u8; std::mem::size_of::<usize>()] = pair[word..].try_into().ok()?;
        let key = usize::from_ne_bytes(key_bytes);
        let val = usize::from_ne_bytes(val_bytes);
        if key == 0 {
            break;
        }
        if key == AT_PAGESZ && val > 0 {
            return u64::try_from(val).ok();
        }
    }
    None
}

/// Computes private+shmem resident bytes on Linux from `/proc/self/statm` and
/// `/proc/self/status`: `statm.resident * page_size - RssFile`, falling back to
/// `(statm.resident - statm.shared) * page_size` if `RssFile` is absent.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_linux_resident(statm: &str, status: &str, page_size: u64) -> Option<u64> {
    let mut fields = statm.split_whitespace();
    let _total_pages: u64 = fields.next()?.parse().ok()?;
    let resident_pages: u64 = fields.next()?.parse().ok()?;
    let shared_pages: u64 = fields.next()?.parse().ok()?;

    let resident_total = resident_pages.saturating_mul(page_size);
    if let Some(rss_file_bytes) = parse_status_kb(status, "RssFile:") {
        return Some(resident_total.saturating_sub(rss_file_bytes));
    }
    Some(
        resident_pages
            .saturating_sub(shared_pages)
            .saturating_mul(page_size),
    )
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_status_kb(status: &str, prefix: &str) -> Option<u64> {
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix(prefix) {
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kb.saturating_mul(1024));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether this process runs the test `name` of this module and nothing
    /// else. When it does not, a process that does is run here, and must pass.
    ///
    /// The allocator and the pages of the process belong to every test of this
    /// binary, so one that measures them does it where no other test runs.
    fn runs_alone(name: &str) -> bool {
        const PROBE: &str = "BYARD_RESIDENT_PROBE";
        if std::env::var_os(PROBE).is_some() {
            return true;
        }
        let path = format!("telemetry::resident::tests::{name}");
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &path, "--test-threads=1", "--nocapture"])
            .env(PROBE, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "{stdout}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(stdout.contains("1 passed"), "the probe did not run");
        false
    }

    /// After a large mmapped block is freed, a smaller one past 128 KiB is
    /// still served by `mmap`, not from an arena that would keep its pages.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    fn a_freed_large_block_does_not_raise_the_mmap_threshold() {
        unsafe extern "C" {
            fn malloc(size: usize) -> *mut core::ffi::c_void;
            fn free(ptr: *mut core::ffi::c_void);
        }
        /// glibc's chunk header flag for a block that has its own mapping.
        const IS_MMAPPED: usize = 0x2;
        // A test that freed a large block before the threshold was fixed leaves
        // free arena chunks a 512 KiB request can be served from.
        if !runs_alone("a_freed_large_block_does_not_raise_the_mmap_threshold") {
            return;
        }
        // SAFETY: glibc keeps each block's size and flags in the word just
        // before the pointer it returns, which is 16-byte aligned; both blocks
        // are freed exactly once.
        let is_mmapped = |p: *mut core::ffi::c_void| unsafe {
            p.cast::<usize>().sub(1).read() & IS_MMAPPED != 0
        };

        fix_heap_thresholds();
        unsafe {
            let large = malloc(4 * 1024 * 1024);
            assert!(!large.is_null());
            assert!(is_mmapped(large));
            // In glibc's default dynamic mode this raises the threshold to 4 MiB.
            free(large);
            let mid = malloc(512 * 1024);
            assert!(!mid.is_null());
            let mapped = is_mmapped(mid);
            free(mid);
            assert!(
                mapped,
                "a 512 KiB block came from an arena after a 4 MiB free"
            );
        }
    }

    #[test]
    fn resident_bytes_reports_live_process_footprint() {
        if !runs_alone("resident_bytes_reports_live_process_footprint") {
            return;
        }
        let initial = resident_bytes().expect("resident_bytes is supported on this OS");
        assert!(initial > 0);

        // Touch 32 MiB across every 4 KiB page so the OS commits physical pages
        // before dropping the buffer.
        let mut buf = vec![0_u8; 32 * 1024 * 1024];
        for i in (0..buf.len()).step_by(4096) {
            buf[i] = 1;
        }
        let with_buf = resident_bytes().expect("resident_bytes");
        assert!(
            with_buf > initial,
            "touching 32 MiB should raise resident_bytes: before {initial}, during {with_buf}"
        );
        std::hint::black_box(&buf);
    }

    #[test]
    fn linux_proc_parsers_subtract_shared_file_pages() {
        // 10000 resident pages @ 4 KiB = 40 MiB, with 12000 KiB RssFile -> 28 MiB - ~0.
        let statm = "20000 10000 3500 500 0 6000 0\n";
        let status = "Name:\tbyard\nVmRSS:\t   40000 kB\nRssAnon:\t   26000 kB\nRssFile:\t   12000 kB\nRssShmem:\t    2000 kB\n";
        assert_eq!(
            parse_linux_resident(statm, status, 4096),
            Some(10000 * 4096 - 12000 * 1024)
        );
        // Without RssFile (older kernel): falls back to (resident - shared) * page_size.
        assert_eq!(
            parse_linux_resident(statm, "", 4096),
            Some((10000 - 3500) * 4096)
        );
    }

    #[test]
    fn auxv_parser_reads_page_size() {
        let word = std::mem::size_of::<usize>();
        let mut auxv = Vec::with_capacity(word * 6);
        // Entry 1: key 3 (AT_PHDR), val 0x1000
        auxv.extend_from_slice(&3_usize.to_ne_bytes());
        auxv.extend_from_slice(&0x1000_usize.to_ne_bytes());
        // Entry 2: key 6 (AT_PAGESZ), val 16384
        auxv.extend_from_slice(&6_usize.to_ne_bytes());
        auxv.extend_from_slice(&16384_usize.to_ne_bytes());
        // Terminator: 0, 0
        auxv.extend_from_slice(&0_usize.to_ne_bytes());
        auxv.extend_from_slice(&0_usize.to_ne_bytes());

        assert_eq!(parse_auxv_page_size(&auxv), Some(16384));
    }

    #[test]
    fn heap_trim_coalesces_burst_and_returns_immediately() {
        use std::sync::atomic::AtomicUsize;

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_worker = Arc::clone(&calls);
        let scheduler = HeapTrimScheduler::new(
            Duration::from_millis(30),
            Duration::from_millis(400),
            move || {
                calls_worker.fetch_add(1, Ordering::SeqCst);
                thread::sleep(Duration::from_millis(40));
            },
        );

        let start = Instant::now();
        for _ in 0..50 {
            scheduler.request();
        }
        assert!(
            start.elapsed() < Duration::from_millis(20),
            "requesting a burst of trims must not block the caller"
        );

        assert!(
            scheduler.wait_for_trim(Duration::from_secs(2)),
            "background trim should finish within timeout"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Requests arriving during the cooldown window are coalesced and do not
        // block either.
        let cooldown_start = Instant::now();
        scheduler.request();
        assert!(cooldown_start.elapsed() < Duration::from_millis(10));
        assert!(scheduler.wait_for_trim(Duration::from_secs(1)));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_heap_parameter_the_user_set_is_left_alone() {
        assert!(set_in(true, None, "glibc.malloc.mmap_threshold"));
        assert!(set_in(
            false,
            Some("glibc.malloc.arena_max=4:glibc.malloc.mmap_threshold=65536"),
            "glibc.malloc.mmap_threshold"
        ));
        assert!(!set_in(
            false,
            Some("glibc.malloc.arena_max=4"),
            "glibc.malloc.mmap_threshold"
        ));
        assert!(
            !set_in(
                false,
                Some("glibc.malloc.mmap_threshold_x=1"),
                "glibc.malloc.mmap_threshold"
            ),
            "a longer name is another parameter"
        );
        assert!(!set_in(false, None, "glibc.malloc.arena_max"));
    }
}
