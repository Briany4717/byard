//! Whose keyboard the user has (RFC-0041 §Q5): on a Mac `Cmd` is the shortcut
//! key and `Option` moves by word, everywhere else `Ctrl` is both.
//!
//! A native build knows it when it is compiled. A page is one build for every
//! system, so there the host says it once, before the first event.

#[cfg(not(target_family = "wasm"))]
mod here {
    /// Whether the keyboard is a Mac's.
    #[inline]
    #[must_use]
    pub const fn is_mac() -> bool {
        cfg!(target_os = "macos")
    }
}

#[cfg(target_family = "wasm")]
mod here {
    use std::sync::atomic::{AtomicBool, Ordering};

    static MAC: AtomicBool = AtomicBool::new(false);

    /// Whether the keyboard is a Mac's.
    #[inline]
    #[must_use]
    pub fn is_mac() -> bool {
        MAC.load(Ordering::Relaxed)
    }

    /// Says whether it is.
    pub fn set_mac(mac: bool) {
        MAC.store(mac, Ordering::Relaxed);
    }
}

pub use here::*;
