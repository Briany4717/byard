//! Glowjar, Byard's design and inspection tool (RFC-0077, RFC-0078).
//!
//! The window is written in byld, under `src/`: the toolbar, the tool window
//! stripes, the Project and Structure tool windows, the editor, the Live tool
//! window and the status bar, arranged as the `JetBrains` New UI arranges an
//! IDE. What byld cannot do is in [`controller`]: read the project's files,
//! colour them with the compiler, keep the layout, and find the apps that are
//! running.
//!
//! The running apps come through [`running::AppSource`], the boundary
//! between Glowjar and the inspect protocol: it lists the apps, and connects
//! to one. [`live`] keeps an attached app's element tree from what it sends.

pub mod buffers;
pub mod canvas;
pub mod controller;
pub mod designer;
pub mod editor;
pub mod editor_link;
pub mod finder;
pub mod layout;
pub mod live;
pub mod problems;
pub mod running;
pub mod source;
pub mod sticky;
pub mod tree;

pub use controller::{Glowjar, Start};
pub use designer::Designer;
pub use finder::Finder;

/// Glowjar's application id: its window class, and the name of its data
/// directory.
pub const APP_ID: &str = "dev.byard.glowjar";

/// Glowjar as it runs for this user, starting as `start` says, in step with
/// the user's editor through the project's language server when one runs
/// (G16).
#[must_use]
pub fn app(start: Start) -> byard::App {
    let data = byard::data_dir(APP_ID);
    // Without the link's thread Glowjar still runs, and edits files on disk.
    // The places of Recent Locations are kept between runs.
    let finder = Finder::new(std::sync::Arc::new(finder::locations::Locations::at(
        data.join("locations.json"),
    )));
    let Ok(link) = editor_link::EditorLink::start().map(std::sync::Arc::new) else {
        return with_parts(Glowjar::new(data, start), Designer::new(), finder);
    };
    // The language features of the code come from `byld-lsp`: Glowjar
    // starts one for its project when no editor runs one (RFC-0079 §6).
    if let Some(program) = editor_link::own::find() {
        link.serve_language_with(program);
    }
    let jar = Glowjar::with_source_and_link(
        data,
        std::sync::Arc::new(running::DiscoverySource::for_user()),
        start,
        Some(std::sync::Arc::clone(&link)),
    );
    with_parts(jar, Designer::linked(link), finder)
}

/// Glowjar with the controller `jar`, for a test that gives it a data
/// directory and a source of running apps of its own.
#[must_use]
pub fn with(jar: Glowjar) -> byard::App {
    with_designer(jar, Designer::new())
}

/// Glowjar with the controllers `jar` and `designer`, for a test that
/// reaches the canvas's previews and selection.
#[must_use]
pub fn with_designer(jar: Glowjar, designer: Designer) -> byard::App {
    with_parts(jar, designer, Finder::in_memory())
}

/// Glowjar with its three controllers: `jar`, the canvas's `designer`, and
/// the `finder` of Search Everywhere and Recent Locations, whose places the
/// canvas's edits are noted in.
#[must_use]
pub fn with_parts(jar: Glowjar, designer: Designer, finder: Finder) -> byard::App {
    designer.note_edits_in(finder.locations());
    designer.edit_buffers_of(jar.buffers());
    let documents = jar.buffers().documents();
    let app = byard::App::new(env!("CARGO_MANIFEST_DIR"))
        .title("Glowjar")
        .size(1280, 800)
        .app_id(APP_ID)
        .native_view::<canvas::view::PreviewCanvas>()
        .share(documents)
        .provide(jar)
        .provide(finder);
    // The canvas's native views draw the frames of the controller's preview
    // thread. Without one, the canvas says the previews cannot run.
    let app = app.share(designer.selection());
    match designer.host() {
        Some(host) => app.share(host).provide(designer),
        None => app.provide(designer),
    }
}
