//! The demo as a user runs it, a process with a window.

// It presses buttons in the window, which the test support does on X11.
#[cfg(all(unix, not(target_os = "macos")))]
mod calls;
mod descriptor;
mod inspect;
