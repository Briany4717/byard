//! Where the server listens (RFC-0077 §1, "Where"): a Unix socket in a
//! directory only the user can open, or a named pipe whose security
//! descriptor admits only the user.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::{Listener, bind, prepare_dir};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{Listener, bind, prepare_dir};

// Built and tested on every platform, used only by the pipe.
#[cfg_attr(not(windows), allow(dead_code))]
mod sddl;
