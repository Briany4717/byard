//! OS memory pressure notifications (RFC-0072 §4).
//!
//! Each supported platform registers a blocking kernel notification source
//! with zero polling while memory is healthy:
//!
//! - **macOS**: `DISPATCH_SOURCE_TYPE_MEMORYPRESSURE` watching `WARN` and
//!   `CRITICAL`.
//! - **Windows**: `CreateMemoryResourceNotification(LowMemoryResourceNotification)`
//!   refined via `GlobalMemoryStatusEx` (`< 5%` available physical RAM ->
//!   `Critical`, otherwise `Moderate`).
//! - **Linux**: `/proc/pressure/memory` PSI triggers (`some 150000 1000000` ->
//!   `Moderate`, `full 100000 1000000` -> `Critical`) waited via `poll(POLLPRI,
//!   -1)`. When PSI is unavailable or denied, logs once and stays passive.
//!
//! All platforms route through the same callback (`PressureMonitor::inject`),
//! giving integration tests a direct injection seam.

use byard_core::MemoryPressure;
use std::sync::Arc;

/// Callback invoked when a platform memory-pressure notification arrives or is
/// injected via [`PressureMonitor::inject`].
pub type PressureSink = Arc<dyn Fn(MemoryPressure) + Send + Sync + 'static>;

/// Watches the host OS for memory pressure and emits [`MemoryPressure`] levels.
///
/// Dropping the monitor cancels the underlying OS notification source or wakes
/// and joins its dedicated blocking watcher thread.
pub struct PressureMonitor {
    emit: PressureSink,
    _backend: Backend,
}

#[expect(
    dead_code,
    reason = "inner platform handles are held only for Drop cleanup"
)]
enum Backend {
    Passive,
    #[cfg(target_os = "macos")]
    Macos(os::MacosSource),
    #[cfg(target_os = "linux")]
    Linux(os::LinuxThread),
    #[cfg(target_os = "windows")]
    Windows(os::WindowsThread),
}

impl PressureMonitor {
    /// Starts monitoring OS memory pressure and invokes `emit` whenever the
    /// system signals `Moderate` or `Critical` pressure.
    #[must_use]
    pub fn start(emit: impl Fn(MemoryPressure) + Send + Sync + 'static) -> Self {
        let emit: PressureSink = Arc::new(emit);
        let backend = os::start(Arc::clone(&emit));
        Self {
            emit,
            _backend: backend,
        }
    }

    /// Creates a monitor without attaching OS hooks, for tests that inject
    /// pressure levels directly via [`Self::inject`].
    #[must_use]
    pub fn for_testing(emit: impl Fn(MemoryPressure) + Send + Sync + 'static) -> Self {
        Self {
            emit: Arc::new(emit),
            _backend: Backend::Passive,
        }
    }

    /// Injects a synthetic [`MemoryPressure`] event through the monitor's sink.
    pub fn inject(&self, level: MemoryPressure) {
        (self.emit)(level);
    }
}

/// Maps macOS `dispatch_source_get_data` flags for
/// `DISPATCH_SOURCE_TYPE_MEMORYPRESSURE` into a [`MemoryPressure`] level.
///
/// Returns `None` for normal (`0x01`) or empty flags so no wakeup is emitted.
#[must_use]
pub const fn classify_macos_flags(flags: u64) -> Option<MemoryPressure> {
    const DISPATCH_MEMORYPRESSURE_WARN: u64 = 0x02;
    const DISPATCH_MEMORYPRESSURE_CRITICAL: u64 = 0x04;
    if (flags & DISPATCH_MEMORYPRESSURE_CRITICAL) != 0 {
        Some(MemoryPressure::Critical)
    } else if (flags & DISPATCH_MEMORYPRESSURE_WARN) != 0 {
        Some(MemoryPressure::Moderate)
    } else {
        None
    }
}

/// Maps Windows `GlobalMemoryStatusEx` physical memory counts into
/// [`MemoryPressure`] when `LowMemoryResourceNotification` fires.
#[must_use]
pub const fn classify_windows_memory(avail_phys: u64, total_phys: u64) -> MemoryPressure {
    if total_phys > 0 && avail_phys.saturating_mul(20) < total_phys {
        MemoryPressure::Critical
    } else {
        MemoryPressure::Moderate
    }
}

/// Maps Linux PSI `poll` readiness for the `some` (moderate) and `full`
/// (critical) trigger file descriptors into [`MemoryPressure`].
#[must_use]
pub const fn classify_linux_psi_events(
    moderate_ready: bool,
    critical_ready: bool,
) -> Option<MemoryPressure> {
    if critical_ready {
        Some(MemoryPressure::Critical)
    } else if moderate_ready {
        Some(MemoryPressure::Moderate)
    } else {
        None
    }
}

#[cfg(target_os = "macos")]
#[allow(
    unsafe_code,
    reason = "registers a libdispatch DISPATCH_SOURCE_TYPE_MEMORYPRESSURE handler"
)]
mod os {
    use super::{Backend, PressureSink, classify_macos_flags};
    use byard_core::MemoryPressure;
    use core::ffi::c_void;
    use std::ptr::NonNull;

    const DISPATCH_MEMORYPRESSURE_WARN: usize = 0x02;
    const DISPATCH_MEMORYPRESSURE_CRITICAL: usize = 0x04;
    const QOS_CLASS_DEFAULT: isize = 0;

    unsafe extern "C" {
        static _dispatch_source_type_memorypressure: usize;
        fn dispatch_get_global_queue(identifier: isize, flags: usize) -> *mut c_void;
        fn dispatch_source_create(
            kind: *const usize,
            handle: usize,
            mask: usize,
            queue: *mut c_void,
        ) -> *mut c_void;
        fn dispatch_set_context(object: *mut c_void, context: *mut c_void);
        fn dispatch_source_set_event_handler_f(
            source: *mut c_void,
            handler: extern "C" fn(*mut c_void),
        );
        fn dispatch_source_set_cancel_handler_f(
            source: *mut c_void,
            handler: extern "C" fn(*mut c_void),
        );
        fn dispatch_source_get_data(source: *mut c_void) -> usize;
        fn dispatch_resume(object: *mut c_void);
        fn dispatch_source_cancel(source: *mut c_void);
        fn dispatch_release(object: *mut c_void);
    }

    struct HandlerCtx {
        source: NonNull<c_void>,
        emit: PressureSink,
    }

    // SAFETY: `source` is an opaque dispatch_source_t retained by MacosSource
    // until cancel completes, and dispatch invokes event/cancel handlers serially
    // on the source's target queue.
    unsafe impl Send for HandlerCtx {}

    pub(super) struct MacosSource {
        source: NonNull<c_void>,
    }

    // SAFETY: dispatch_source_cancel and dispatch_release are thread-safe.
    unsafe impl Send for MacosSource {}

    impl Drop for MacosSource {
        fn drop(&mut self) {
            unsafe {
                dispatch_source_cancel(self.source.as_ptr());
                dispatch_release(self.source.as_ptr());
            }
        }
    }

    extern "C" fn on_pressure_event(ctx: *mut c_void) {
        if ctx.is_null() {
            return;
        }
        // SAFETY: `ctx` is a valid Box<HandlerCtx> until `on_pressure_cancel` runs,
        // and libdispatch guarantees cancel does not run concurrently with event.
        let handler = unsafe { &*(ctx as *const HandlerCtx) };
        let flags = unsafe { dispatch_source_get_data(handler.source.as_ptr()) } as u64;
        if let Some(level) = classify_macos_flags(flags) {
            emit_level(&handler.emit, level);
        }
    }

    extern "C" fn on_pressure_cancel(ctx: *mut c_void) {
        if ctx.is_null() {
            return;
        }
        // SAFETY: matches `Box::into_raw` in `start`; libdispatch runs the cancel
        // handler at most once after all event callbacks finish.
        let _ = unsafe { Box::from_raw(ctx.cast::<HandlerCtx>()) };
    }

    fn emit_level(emit: &PressureSink, level: MemoryPressure) {
        (emit)(level);
    }

    pub(super) fn start(emit: PressureSink) -> Backend {
        unsafe {
            let queue = dispatch_get_global_queue(QOS_CLASS_DEFAULT, 0);
            let Some(source) = NonNull::new(dispatch_source_create(
                &raw const _dispatch_source_type_memorypressure,
                0,
                DISPATCH_MEMORYPRESSURE_WARN | DISPATCH_MEMORYPRESSURE_CRITICAL,
                queue,
            )) else {
                return Backend::Passive;
            };
            let ctx = Box::into_raw(Box::new(HandlerCtx { source, emit }));
            dispatch_set_context(source.as_ptr(), ctx.cast());
            dispatch_source_set_event_handler_f(source.as_ptr(), on_pressure_event);
            dispatch_source_set_cancel_handler_f(source.as_ptr(), on_pressure_cancel);
            dispatch_resume(source.as_ptr());
            Backend::Macos(MacosSource { source })
        }
    }
}

#[cfg(target_os = "linux")]
#[allow(
    unsafe_code,
    reason = "waits on /proc/pressure/memory triggers via POSIX poll without polling"
)]
mod os {
    use super::{Backend, PressureSink, classify_linux_psi_events};
    use core::ffi::{c_int, c_short, c_ulong, c_void};
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::os::fd::AsRawFd;
    use std::sync::Once;
    use std::thread::JoinHandle;

    const MODERATE_TRIGGER: &[u8] = b"some 150000 1000000\0";
    const CRITICAL_TRIGGER: &[u8] = b"full 100000 1000000\0";
    const POLLIN: c_short = 0x0001;
    const POLLPRI: c_short = 0x0002;

    static UNAVAILABLE_NOTICE: Once = Once::new();

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct PollFd {
        fd: c_int,
        events: c_short,
        revents: c_short,
    }

    unsafe extern "C" {
        fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
        fn pipe(fds: *mut c_int) -> c_int;
        fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
        fn close(fd: c_int) -> c_int;
    }

    pub(super) struct LinuxThread {
        stop_write_fd: c_int,
        handle: Option<JoinHandle<()>>,
    }

    impl Drop for LinuxThread {
        fn drop(&mut self) {
            let byte: u8 = 1;
            unsafe {
                let _ = write(self.stop_write_fd, (&raw const byte).cast(), 1);
                let _ = close(self.stop_write_fd);
            }
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn log_unavailable_once(reason: &impl std::fmt::Display) {
        UNAVAILABLE_NOTICE.call_once(|| {
            eprintln!(
                "byard: Linux PSI memory pressure notifications unavailable ({reason}); \
                 continuing without OS pressure monitoring"
            );
        });
    }

    pub(super) fn start(emit: PressureSink) -> Backend {
        let mut moderate_file = match OpenOptions::new()
            .read(true)
            .write(true)
            .open("/proc/pressure/memory")
        {
            Ok(file) => file,
            Err(err) => {
                log_unavailable_once(&err);
                return Backend::Passive;
            }
        };
        if let Err(err) = moderate_file.write_all(MODERATE_TRIGGER) {
            log_unavailable_once(&err);
            return Backend::Passive;
        }

        let mut critical_file = match OpenOptions::new()
            .read(true)
            .write(true)
            .open("/proc/pressure/memory")
        {
            Ok(file) => file,
            Err(err) => {
                log_unavailable_once(&err);
                return Backend::Passive;
            }
        };
        if let Err(err) = critical_file.write_all(CRITICAL_TRIGGER) {
            log_unavailable_once(&err);
            return Backend::Passive;
        }

        let mut fds = [0 as c_int; 2];
        if unsafe { pipe(fds.as_mut_ptr()) } != 0 {
            log_unavailable_once(&std::io::Error::last_os_error());
            return Backend::Passive;
        }
        let stop_read_fd = fds[0];
        let stop_write_fd = fds[1];

        let Ok(handle) = std::thread::Builder::new()
            .name("byard-psi-pressure".to_string())
            .spawn(move || {
                let mut pollfds = [
                    PollFd {
                        fd: moderate_file.as_raw_fd(),
                        events: POLLPRI,
                        revents: 0,
                    },
                    PollFd {
                        fd: critical_file.as_raw_fd(),
                        events: POLLPRI,
                        revents: 0,
                    },
                    PollFd {
                        fd: stop_read_fd,
                        events: POLLIN,
                        revents: 0,
                    },
                ];
                loop {
                    for p in &mut pollfds {
                        p.revents = 0;
                    }
                    let rc = unsafe { poll(pollfds.as_mut_ptr(), 3, -1) };
                    if rc < 0 {
                        let err = std::io::Error::last_os_error();
                        if err.kind() == std::io::ErrorKind::Interrupted {
                            continue;
                        }
                        break;
                    }
                    if (pollfds[2].revents & POLLIN) != 0 {
                        break;
                    }
                    let mod_ready = (pollfds[0].revents & POLLPRI) != 0;
                    let crit_ready = (pollfds[1].revents & POLLPRI) != 0;
                    if let Some(level) = classify_linux_psi_events(mod_ready, crit_ready) {
                        (emit)(level);
                    }
                }
                unsafe {
                    let _ = close(stop_read_fd);
                }
            })
        else {
            unsafe {
                let _ = close(stop_read_fd);
                let _ = close(stop_write_fd);
            }
            return Backend::Passive;
        };

        Backend::Linux(LinuxThread {
            stop_write_fd,
            handle: Some(handle),
        })
    }
}

#[cfg(target_os = "windows")]
#[allow(
    unsafe_code,
    reason = "waits on CreateMemoryResourceNotification and reads GlobalMemoryStatusEx"
)]
mod os {
    use super::{Backend, PressureSink, classify_windows_memory};
    use core::ffi::c_void;
    use std::thread::JoinHandle;

    const LOW_MEMORY_RESOURCE_NOTIFICATION: i32 = 0;
    const INFINITE: u32 = u32::MAX;
    const WAIT_OBJECT_0: u32 = 0;
    const COOLDOWN_MS: u32 = 5_000;

    #[repr(C)]
    #[derive(Default)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateMemoryResourceNotification(notification_type: i32) -> *mut c_void;
        fn CreateEventW(
            attrs: *mut c_void,
            manual_reset: i32,
            initial_state: i32,
            name: *const u16,
        ) -> *mut c_void;
        fn SetEvent(handle: *mut c_void) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn WaitForSingleObject(handle: *mut c_void, millis: u32) -> u32;
        fn WaitForMultipleObjects(
            count: u32,
            handles: *const *mut c_void,
            wait_all: i32,
            millis: u32,
        ) -> u32;
        fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
    }

    #[derive(Clone, Copy)]
    struct RawHandle(*mut c_void);

    // SAFETY: Win32 synchronization HANDLEs can be waited on or signaled across
    // threads until explicitly closed after thread join.
    unsafe impl Send for RawHandle {}

    pub(super) struct WindowsThread {
        stop_event: RawHandle,
        handle: Option<JoinHandle<()>>,
    }

    impl Drop for WindowsThread {
        fn drop(&mut self) {
            unsafe {
                let _ = SetEvent(self.stop_event.0);
            }
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
            unsafe {
                let _ = CloseHandle(self.stop_event.0);
            }
        }
    }

    pub(super) fn start(emit: PressureSink) -> Backend {
        unsafe {
            let mem_notify = CreateMemoryResourceNotification(LOW_MEMORY_RESOURCE_NOTIFICATION);
            if mem_notify.is_null() {
                return Backend::Passive;
            }
            let stop_event = CreateEventW(core::ptr::null_mut(), 1, 0, core::ptr::null());
            if stop_event.is_null() {
                let _ = CloseHandle(mem_notify);
                return Backend::Passive;
            }

            let notify_handle = RawHandle(mem_notify);
            let stop_handle = RawHandle(stop_event);
            let Ok(handle) = std::thread::Builder::new()
                .name("byard-win-pressure".to_string())
                .spawn(move || {
                    let notify_handle = notify_handle;
                    let stop_handle = stop_handle;
                    let wait_handles = [notify_handle.0, stop_handle.0];
                    loop {
                        let signaled =
                            WaitForMultipleObjects(2, wait_handles.as_ptr(), 0, INFINITE);
                        if signaled != WAIT_OBJECT_0 {
                            break;
                        }
                        let level = if let Ok(dw_length) =
                            u32::try_from(core::mem::size_of::<MemoryStatusEx>())
                        {
                            let mut status = MemoryStatusEx {
                                dw_length,
                                ..MemoryStatusEx::default()
                            };
                            if GlobalMemoryStatusEx(&raw mut status) != 0 {
                                classify_windows_memory(
                                    status.ull_avail_phys,
                                    status.ull_total_phys,
                                )
                            } else {
                                byard_core::MemoryPressure::Moderate
                            }
                        } else {
                            byard_core::MemoryPressure::Moderate
                        };
                        (emit)(level);

                        // `LowMemoryResourceNotification` stays signaled while
                        // memory remains scarce; cool down without spinning,
                        // waking immediately if `stop_event` is set.
                        if WaitForSingleObject(stop_handle.0, COOLDOWN_MS) == WAIT_OBJECT_0 {
                            break;
                        }
                    }
                    let _ = CloseHandle(notify_handle.0);
                })
            else {
                let _ = CloseHandle(mem_notify);
                let _ = CloseHandle(stop_event);
                return Backend::Passive;
            };

            Backend::Windows(WindowsThread {
                stop_event: stop_handle,
                handle: Some(handle),
            })
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
mod os {
    use super::{Backend, PressureSink};

    pub(super) fn start(_emit: PressureSink) -> Backend {
        Backend::Passive
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn macos_flag_classification_matches_dispatch_constants() {
        assert_eq!(classify_macos_flags(0x01), None);
        assert_eq!(classify_macos_flags(0x02), Some(MemoryPressure::Moderate));
        assert_eq!(classify_macos_flags(0x04), Some(MemoryPressure::Critical));
        assert_eq!(classify_macos_flags(0x06), Some(MemoryPressure::Critical));
    }

    #[test]
    fn windows_memory_classification_uses_five_percent_threshold() {
        assert_eq!(classify_windows_memory(100, 1000), MemoryPressure::Moderate);
        assert_eq!(classify_windows_memory(50, 1000), MemoryPressure::Moderate);
        assert_eq!(classify_windows_memory(49, 1000), MemoryPressure::Critical);
        assert_eq!(classify_windows_memory(0, 0), MemoryPressure::Moderate);
    }

    #[test]
    fn linux_psi_classification_prefers_critical_over_moderate() {
        assert_eq!(classify_linux_psi_events(false, false), None);
        assert_eq!(
            classify_linux_psi_events(true, false),
            Some(MemoryPressure::Moderate)
        );
        assert_eq!(
            classify_linux_psi_events(false, true),
            Some(MemoryPressure::Critical)
        );
        assert_eq!(
            classify_linux_psi_events(true, true),
            Some(MemoryPressure::Critical)
        );
    }

    #[test]
    fn inject_seam_delivers_both_levels_and_real_monitor_starts_cleanly() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let testing = PressureMonitor::for_testing(move |lvl| {
            sink.lock().unwrap().push(lvl);
        });
        testing.inject(MemoryPressure::Moderate);
        testing.inject(MemoryPressure::Critical);
        assert_eq!(
            *seen.lock().unwrap(),
            vec![MemoryPressure::Moderate, MemoryPressure::Critical]
        );

        let os_monitor = PressureMonitor::start(|_| {});
        os_monitor.inject(MemoryPressure::Moderate);
        drop(os_monitor);
    }
}
