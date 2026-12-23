//! Being told that a process ended, without a thread that waits for it and
//! without a signal, which is the whole program's and not ours to take.

use std::io;

use rustix::fd::OwnedFd;
use rustix::process::Pid;

/// A descriptor that can be read once the process `pid` has ended. The caller
/// knows that the number is still that process's.
#[cfg(target_os = "linux")]
pub(crate) fn of(pid: Pid) -> io::Result<OwnedFd> {
    use rustix::process::{PidfdFlags, pidfd_open};

    Ok(pidfd_open(pid, PidfdFlags::empty())?)
}

/// A descriptor that can be read once the process `pid` has ended. The caller
/// knows that the number is still that process's.
#[cfg(not(target_os = "linux"))]
#[allow(unsafe_code)]
pub(crate) fn of(pid: Pid) -> io::Result<OwnedFd> {
    use rustix::event::kqueue::{Event, EventFilter, EventFlags, ProcessEvents, kevent, kqueue};

    let queue = kqueue()?;
    let ended = EventFilter::Proc {
        pid,
        flags: ProcessEvents::EXIT,
    };
    // One that ended already is told of by a timer that is over at once.
    let over = EventFilter::Timer {
        ident: 0,
        timer: Some(std::time::Duration::from_millis(1)),
    };
    let register = |what| {
        let event = Event::new(what, EventFlags::ADD, std::ptr::null_mut());
        // SAFETY: the event names a process or a timer, and no descriptor.
        unsafe { kevent(&queue, &[event], &mut [] as &mut [Event], None) }
    };
    match register(ended) {
        Err(rustix::io::Errno::SRCH) => register(over)?,
        told => told?,
    };
    Ok(queue)
}
