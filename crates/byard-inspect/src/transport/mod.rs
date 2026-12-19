//! Where the server listens (RFC-0077 §1, "Where"): a Unix socket in a
//! directory only the user can open.

mod unix;
pub(crate) use unix::{Listener, bind, prepare_dir};
