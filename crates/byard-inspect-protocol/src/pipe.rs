//! The client's end of a named pipe, which one thread reads while another
//! writes.
//!
//! Windows runs the operations on a pipe opened the plain way one at a time,
//! whichever handle they come through: a write waits for the read before it,
//! and a reader waiting for an app's next message may wait for ever. So the
//! pipe is opened for overlapped operations, and each half waits for its own
//! on an event of its own.

#![allow(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use windows::Win32::Foundation::{ERROR_IO_PENDING, HANDLE, WIN32_ERROR};
use windows::Win32::Storage::FileSystem::{FILE_FLAG_OVERLAPPED, ReadFile, WriteFile};
use windows::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::CreateEventW;

/// An open pipe and the event its operations are waited for on.
#[derive(Debug)]
pub struct Pipe {
    file: File,
    done: OwnedHandle,
}

impl Pipe {
    /// Opens the pipe named `endpoint`.
    pub(crate) fn open(endpoint: &str) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OVERLAPPED.0)
            .open(endpoint)?;
        Self::over(file)
    }

    /// A second handle on the same pipe, with an event of its own.
    pub(crate) fn duplicate(&self) -> io::Result<Self> {
        Self::over(self.file.try_clone()?)
    }

    /// The process that serves the pipe.
    pub(crate) fn server_pid(&self) -> io::Result<u32> {
        crate::sys::pipe_server_pid(&self.file)
    }

    fn over(file: File) -> io::Result<Self> {
        // SAFETY: plain call, with no attributes and no name.
        let event = unsafe { CreateEventW(None, true, false, None) }.map_err(|e| os_error(&e))?;
        // SAFETY: the event was just made and nothing else owns it.
        let done = unsafe { OwnedHandle::from_raw_handle(event.0) };
        Ok(Self { file, done })
    }

    /// Starts an operation and waits until it is done, returning how many
    /// bytes it moved.
    fn run(
        &self,
        start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> windows::core::Result<()>,
    ) -> io::Result<usize> {
        let pipe = HANDLE(self.file.as_raw_handle());
        let mut operation = OVERLAPPED {
            hEvent: HANDLE(self.done.as_raw_handle()),
            ..OVERLAPPED::default()
        };
        match start(pipe, &raw mut operation) {
            Err(e) if e.code() != ERROR_IO_PENDING.to_hresult() => return Err(os_error(&e)),
            _ => {}
        }
        let mut moved = 0u32;
        // SAFETY: `operation` was started on `pipe`, and the call returns
        // only once it is over, so neither it nor the caller's buffer is
        // used by the system after this.
        unsafe { GetOverlappedResult(pipe, &raw const operation, &raw mut moved, true) }
            .map_err(|e| os_error(&e))?;
        Ok(moved as usize)
    }
}

/// `error` with the system's own code, which [`io::Error::kind`] reads.
fn os_error(error: &windows::core::Error) -> io::Error {
    match WIN32_ERROR::from_error(error) {
        Some(code) => io::Error::from_raw_os_error(i32::try_from(code.0).unwrap_or(i32::MAX)),
        None => io::Error::other(error.message()),
    }
}

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // SAFETY: `run` returns once the operation is over, and `buf` and
        // the `OVERLAPPED` outlive it.
        self.run(|pipe, operation| unsafe { ReadFile(pipe, Some(buf), None, Some(operation)) })
    }
}

impl Write for Pipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // SAFETY: as in `read`.
        self.run(|pipe, operation| unsafe { WriteFile(pipe, Some(buf), None, Some(operation)) })
    }

    /// Does nothing: a write is with the server's end once it returns.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
