//! Where the engine says what went wrong with a program that keeps running:
//! an image that is missing, a frame it had to skip.
//!
//! Standard error on native targets. A page has none (writing to it goes
//! nowhere, silently), so there it is the browser's console.

use std::fmt::Arguments;

/// Prints one line for the developer. Used through [`tell!`](crate::tell).
#[cfg(not(target_family = "wasm"))]
pub fn line(text: Arguments<'_>) {
    eprintln!("{text}");
}

/// Prints one line for the developer. Used through [`tell!`](crate::tell).
#[cfg(target_family = "wasm")]
pub fn line(text: Arguments<'_>) {
    web_sys::console::warn_1(&text.to_string().into());
}

/// `eprintln!`, wherever the program runs: see [`console`](crate::console).
#[macro_export]
macro_rules! tell {
    ($($text:tt)*) => {
        $crate::console::line(::std::format_args!($($text)*))
    };
}
