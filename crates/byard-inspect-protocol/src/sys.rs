//! What a client asks the operating system: whether the process a discovery
//! file names is still running, and, on Windows, which process serves the
//! pipe it opened (RFC-0077 §1).

/// Whether process `pid` is running, or `None` where this platform cannot
/// tell.
#[cfg(unix)]
pub(crate) fn is_alive(pid: u32) -> Option<bool> {
    // No process has the number 0 or one past `i32::MAX`.
    let Some(pid) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    else {
        return Some(false);
    };
    match rustix::process::test_kill_process(pid) {
        // A process of another user answers EPERM: it is running.
        Ok(()) | Err(rustix::io::Errno::PERM) => Some(true),
        Err(rustix::io::Errno::SRCH) => Some(false),
        Err(_) => None,
    }
}

/// Whether process `pid` is running, or `None` where this platform cannot
/// tell.
#[cfg(windows)]
pub(crate) fn is_alive(pid: u32) -> Option<bool> {
    win::is_alive(pid)
}

/// Whether process `pid` is running, or `None` where this platform cannot
/// tell.
#[cfg(not(any(unix, windows)))]
pub(crate) fn is_alive(_pid: u32) -> Option<bool> {
    None
}

#[cfg(windows)]
pub(crate) use win::pipe_server_pid;

#[cfg(windows)]
#[allow(unsafe_code)]
mod win {
    use std::os::windows::io::AsRawHandle;

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, HANDLE, STILL_ACTIVE,
    };
    use windows::Win32::System::Pipes::GetNamedPipeServerProcessId;
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    /// Closes a process handle when dropped.
    struct Process(HANDLE);

    impl Drop for Process {
        fn drop(&mut self) {
            // SAFETY: the handle came from `OpenProcess` and is closed once.
            // Nothing useful can be done if closing fails.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    pub(super) fn is_alive(pid: u32) -> Option<bool> {
        // SAFETY: plain call; the handle it returns is closed by `Process`.
        let handle = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
            Ok(handle) => Process(handle),
            // A process of another user, or a protected one: it is running.
            Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => return Some(true),
            Err(e) if e.code() == ERROR_INVALID_PARAMETER.to_hresult() => return Some(false),
            Err(_) => return None,
        };
        let mut code = 0u32;
        // SAFETY: `handle` is open with query rights and `code` outlives
        // the call.
        unsafe { GetExitCodeProcess(handle.0, &raw mut code) }.ok()?;
        #[allow(clippy::cast_sign_loss)]
        let still_active = STILL_ACTIVE.0 as u32;
        Some(code == still_active)
    }

    /// The process that serves the pipe `file` is connected to.
    pub(crate) fn pipe_server_pid(file: &std::fs::File) -> std::io::Result<u32> {
        let handle = HANDLE(file.as_raw_handle());
        let mut pid = 0u32;
        // SAFETY: `handle` is the open pipe `file` owns, which outlives the
        // call, and `pid` outlives it too.
        unsafe { GetNamedPipeServerProcessId(handle, &raw mut pid) }
            .map_err(std::io::Error::other)?;
        Ok(pid)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn this_process_is_alive_and_a_finished_one_is_not() {
        assert_eq!(is_alive(std::process::id()), Some(true));
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        assert_eq!(is_alive(pid), Some(false));
    }
}
