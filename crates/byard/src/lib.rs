//! The `byard` façade crate: the single dependency an application adds to write
//! the Rust half of a two-layer Byard app (RFC-0001 §1, RFC-0028 §2).
//!
//! It re-exports the controller boundary from `byard-core` and the
//! `#[byard_controller]` attribute from `byard-macro`, so the macro's generated
//! code, which references `::byard::bridge::*`, resolves against the *app's*
//! dependency graph (`app → byard → byard-core`, a forward edge; the direction holds:
//! `byard-macro` still has no dependency on core/compiler).
//!
//! ```
//! use byard::bridge::HostValue;
//!
//! #[byard::byard_controller]
//! #[derive(Clone)]
//! struct WeatherApi { base_url: String }
//!
//! #[byard::byard_controller]
//! impl WeatherApi {
//!     async fn forecast(&self, city: String) -> Result<HostValue, HostValue> {
//!         Ok(HostValue::Record(vec![("city".into(), HostValue::Str(city))]))
//!     }
//! }
//! ```

pub mod app;
mod command;
mod controllers;
mod extensions;
pub mod host;
#[cfg(all(unix, feature = "inside"))]
mod inside;
#[cfg(feature = "inspect")]
mod inspect;
mod report;
mod shot;
mod system;
pub use shot::Shot;

pub use app::App;
pub use byard_platform::{MainReply, MainThreadClosed, on_main};
pub use host::{AppletSpec, HostSession};

/// The native window a view is drawn in (RFC-0069 §1): [`WindowContext`], the
/// `raw-window-handle` 0.6 handle it carries, the [`Windows`] a main-thread
/// closure asks by name, and the [`WindowView`] a host tells when a window is
/// made or goes.
pub use byard_core::window::{
    WindowContext, WindowEntry, WindowHandleSource, WindowView, WindowViews, Windows,
};

/// The `raw-window-handle` 0.6 traits and types [`WindowContext`] speaks:
/// [`HasWindowHandle`](byard_core::raw_window_handle::HasWindowHandle),
/// [`HasDisplayHandle`](byard_core::raw_window_handle::HasDisplayHandle) and the
/// borrowed handles they return.
pub use byard_core::raw_window_handle;

/// Where the app named `app_id` keeps its data: the directory `Store` writes in.
/// See [`byard_core::cap::data_dir`].
pub use byard_core::cap::data_dir;
pub use report::{ByardErrorExt, CompileReport, Fault};

/// What a project failure holds (RFC-0043): [`ByardErrorExt::as_project`]
/// gives one back from a [`ByardError::Project`].
pub use byard_project::{ProjectError, ResolveError};

/// Whether this process was started to be shown in a panel of another program
/// (RFC-0097): [`App::run`] then opens no window.
#[must_use]
pub fn is_inside() -> bool {
    std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == byard_project::extension::INSIDE)
}

/// What [`App::with`] takes, and what it is given of the app it extends.
pub use byard_project::extension::{Extension, Setup};

/// What a [`ByardError::Project`] holds when [`Shot::preview`] names no
/// preview of the app (RFC-0077 §7): the address, and the closest ones.
pub use byard_compiler::preview::PreviewNotFound;
/// What an app is read in, in a language other than the one it is written in, and
/// what says which: see [`App::words`].
pub use byard_compiler::words::Catalog;
pub use byard_core::i18n;
pub use byard_project::words::Words;

/// Re-exported so an app's `main` can name the error `App::run` returns
/// without depending on `byard-core` directly.
pub use byard_core::ByardError;
/// Pointer cursor shapes an element or native view can request (RFC-0073 §4).
pub use byard_core::CursorIcon;
/// Which names an app registered that it may not, in a
/// [`ByardError::Registration`].
pub use byard_core::RegistrationError;

/// Severity of an OS memory-pressure notification passed to
/// [`App::on_memory_pressure`].
pub use byard_core::MemoryPressure;

/// The controller boundary: [`HostValue`](bridge::HostValue), the
/// [`Controller`](bridge::Controller) trait, [`ControllerRegistry`](bridge::ControllerRegistry),
/// the `From`/`IntoHostValue` conversions, and the reply/timer wire types.
pub use byard_core::bridge;

/// A stream a controller method can return (RFC-0070 §1):
/// [`Stream`], [`feed`] and the [`Sender`] it hands the producer.
pub use byard_core::bridge::{Sender, Stream, feed};

/// Marks a Rust struct as a byard controller and, on its `impl` block, generates
/// the method dispatch shim (`impl Controller`) for every method that takes
/// `&self`, `async` or not, and the description of those methods that
/// `byard controllers` writes to a file (RFC-0080).
pub use byard_macro::byard_controller;

/// Derives for a struct that crosses the controller boundary as a record, or an
/// enum that crosses as its case: [`FromHostValue`] (the argument side),
/// [`IntoHostValue`] (the reply side) and [`HostValue`], both. They share their
/// names with the traits in [`bridge`], which they implement. [`HostError`]
/// makes an enum the error of a method, with a kind and a message for each of
/// its variants.
///
/// [`FromHostValue`]: byard_macro::FromHostValue
/// [`IntoHostValue`]: byard_macro::IntoHostValue
/// [`HostValue`]: byard_macro::HostValue
/// [`HostError`]: byard_macro::HostError
pub use byard_macro::{FromHostValue, HostError, HostValue, IntoHostValue};

/// The accessibility tree (RFC-0042): the roles a native view can declare with
/// `#[native_view(role = "…")]`.
pub use byard_core::access;

/// The native render extension ABI (RFC-0039): [`NativeView`](render::NativeView)
/// and the bounded [`RenderCtx`](render::RenderCtx) it draws through, plus the
/// catalog types `#[native_view]` generates.
pub use byard_core::render;

/// Marks a Rust struct as a native view (RFC-0039): generates its catalog entry
/// and the prop assignment behind it, leaving the drawing to the author.
pub use byard_macro::native_view;

/// Exposes `#[command]` methods on a native or platform view's `impl` block to
/// byld as `name.method(args)` (RFC-0070 §4).
pub use byard_macro::commands;
/// Marks a Rust struct as a platform view (RFC-0069 §2): the Rust half of an OS
/// view Byard places but never draws. Generates the same catalog entry as
/// `#[native_view]`, so `byld` treats both alike.
pub use byard_macro::platform_view;

/// A `Send + Sync + Clone` handle for waking the app from another thread
/// (RFC-0070 §3).
pub use byard_core::Wake;

/// A code editor's documents, shared with `CodeEditor` elements with
/// [`App::share`] (RFC-0079).
#[cfg(feature = "code-editor")]
pub use byard_compiler::code;

/// Image decoding (RFC-0074): [`decode`](image::decode) turns PNG or JPEG
/// bytes into RGBA8 on Byard's decode threads, off the IO pool, in a pooled
/// buffer that a view can hand straight to `write_layer`.
pub use byard_core::imaging as image;

#[cfg(all(target_os = "linux", feature = "wayland"))]
pub use byard_platform::wayland;
