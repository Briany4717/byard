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

/// Returns freed heap pages back to the OS on platforms where the system
/// allocator retains them (`malloc_trim(0)` on Linux glibc,
/// `malloc_zone_pressure_relief(NULL, 0)` on macOS, and
/// `HeapCompact` over every process heap plus a working set trim on
/// Windows).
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
            fn GetCurrentProcess() -> *mut core::ffi::c_void;
            fn SetProcessWorkingSetSize(
                process: *mut core::ffi::c_void,
                minimum: usize,
                maximum: usize,
            ) -> i32;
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
        // SAFETY: `GetProcessHeaps` writes at most `number_of_heaps` handles
        // into the buffer, which is a live `Vec` of exactly that length. Each
        // handle it returns names a heap of this process, so optimizing and
        // compacting it is valid: the runtime, the GPU driver and the
        // graphics stack each keep their own heap, and all of them hold
        // decommittable pages after a trim.
        unsafe {
            let mut heaps: Vec<*mut core::ffi::c_void> = Vec::new();
            for _ in 0..4 {
                let wanted =
                    GetProcessHeaps(u32::try_from(heaps.len()).unwrap_or(0), heaps.as_mut_ptr());
                let wanted = wanted as usize;
                if wanted <= heaps.len() {
                    heaps.truncate(wanted);
                    break;
                }
                heaps.resize(wanted + 8, core::ptr::null_mut());
            }
            for heap in heaps {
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
            // Windows keeps freed pages in the working set until memory is
            // tight, so a heap compaction alone leaves them resident. With
            // both bounds at `usize::MAX` the system trims every page it can
            // from the working set and they fault back in only if touched.
            let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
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

    #[test]
    fn resident_bytes_reports_live_process_footprint() {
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
}
