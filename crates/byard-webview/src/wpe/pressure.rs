//! `WebKitMemoryPressureSettings` configured from the host's available memory.

use super::ffi::{Api, Ptr};

const MIN_LIMIT_MB: u32 = 64;
const CONSERVATIVE_THRESHOLD: f64 = 0.33;
const STRICT_THRESHOLD: f64 = 0.75;
const POLL_INTERVAL_SECS: f64 = 5.0;

pub(super) struct MemoryPressureSettings {
    api: &'static Api,
    ptr: Ptr,
}

impl MemoryPressureSettings {
    pub fn new(api: &'static Api) -> Option<Self> {
        // SAFETY: webkit_memory_pressure_settings_new allocates a boxed struct
        // owned until webkit_memory_pressure_settings_free runs on Drop.
        let ptr = unsafe { (api.webkit_memory_pressure_settings_new)() };
        if ptr.is_null() {
            return None;
        }
        let limit = available_memory_mb();
        // SAFETY: `ptr` is valid and owned by this wrapper. Setting kill
        // threshold to 0.0 disables WPE's own process kill so Byard sleeps
        // hidden tabs instead.
        unsafe {
            (api.webkit_memory_pressure_settings_set_memory_limit)(ptr, limit);
            (api.webkit_memory_pressure_settings_set_conservative_threshold)(
                ptr,
                CONSERVATIVE_THRESHOLD,
            );
            (api.webkit_memory_pressure_settings_set_strict_threshold)(ptr, STRICT_THRESHOLD);
            (api.webkit_memory_pressure_settings_set_kill_threshold)(ptr, 0.0);
            (api.webkit_memory_pressure_settings_set_poll_interval)(ptr, POLL_INTERVAL_SECS);
        }
        Some(Self { api, ptr })
    }

    pub fn ptr(&self) -> Ptr {
        self.ptr
    }

    #[cfg(test)]
    pub fn kill_threshold(&self) -> f64 {
        let test = super::ffi::test_api(self.api);
        // SAFETY: `ptr` is valid for the lifetime of `self`.
        unsafe { (test.webkit_memory_pressure_settings_get_kill_threshold)(self.ptr) }
    }

    #[cfg(test)]
    pub fn memory_limit(&self) -> u32 {
        let test = super::ffi::test_api(self.api);
        // SAFETY: `ptr` is valid for the lifetime of `self`.
        unsafe { (test.webkit_memory_pressure_settings_get_memory_limit)(self.ptr) }
    }
}

impl Drop for MemoryPressureSettings {
    fn drop(&mut self) {
        // SAFETY: `ptr` was returned by `webkit_memory_pressure_settings_new`.
        unsafe { (self.api.webkit_memory_pressure_settings_free)(self.ptr) };
    }
}

pub(super) fn available_memory_mb() -> u32 {
    let proc_mb = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|text| meminfo_mb(&text));
    let cgroup_mb = std::fs::read_to_string("/sys/fs/cgroup/memory.max")
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok())
        .and_then(|bytes| u32::try_from(bytes / (1024 * 1024)).ok());
    let limit = match (proc_mb, cgroup_mb) {
        (Some(a), Some(b)) => a.min(b),
        (Some(a), None) | (None, Some(a)) => a,
        (None, None) => 512,
    };
    limit.max(MIN_LIMIT_MB)
}

fn meminfo_mb(text: &str) -> Option<u32> {
    let parse_kb = |prefix: &str| {
        text.lines()
            .find(|line| line.starts_with(prefix))
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|kb| kb.parse::<u64>().ok())
            .and_then(|kb| u32::try_from(kb / 1024).ok())
    };
    parse_kb("MemAvailable:").or_else(|| parse_kb("MemTotal:"))
}
