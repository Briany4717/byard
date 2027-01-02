//! Iris, Byard's design and inspection tool (RFC-0077, RFC-0078).
//!
//! The window is written in byld, under `src/`: the bar, the tree of the
//! project, the sheet the file is drawn and written on, and at its right the
//! attributes of what is chosen or the app that runs. Its design is in
//! `docs/design/reference/iris`. What byld cannot do is in [`controller`]: read the project's files,
//! colour them with the compiler, keep the layout, and find the apps that are
//! running.
//!
//! The running apps come through [`running::AppSource`], the boundary
//! between Iris and the inspect protocol: it lists the apps, and connects
//! to one. [`live`] keeps an attached app's element tree from what it sends.

pub mod buffers;
pub mod canvas;
pub mod cargo;
pub mod controller;
pub mod debug;
pub mod designer;
pub mod editor;
pub mod editor_link;
pub mod feedback;
pub mod files;
pub mod finder;
pub mod globs;
pub mod languages;
pub mod layout;
pub mod live;
pub mod lsp;
pub mod plugins;
pub mod problems;
pub mod programs;
pub mod projects;
pub mod running;
pub mod runs;
pub mod rust;
pub mod settings;
pub mod source;
pub mod sticky;
pub mod stops;
pub mod themes;
pub mod tree;
pub mod usage;
pub mod watch;
pub mod words;

pub use byard_tools::aurora;
pub use controller::{Iris, Start};
pub use designer::Designer;
pub use finder::Finder;

/// Generated window module when built with `IRIS_AOT_CLI`.
#[cfg(iris_aot)]
#[allow(
    dead_code,
    missing_docs,
    reason = "Generated window module exposes items for both binary and headless tests"
)]
pub mod compiled {
    include!(concat!(env!("OUT_DIR"), "/iris_window.rs"));
}

/// Iris's application id: its window class, and the name of its data
/// directory.
pub const APP_ID: &str = "dev.byard.iris";

/// Iris as it runs for this user, starting as `start` says, in step with
/// the user's editor through the project's language server when one runs
/// (G16).
#[must_use]
pub fn app(start: Start) -> byard::App {
    let data = byard::data_dir(APP_ID);
    // Without the link's thread Iris still runs, and edits files on disk.
    // The places of Recent Locations are kept between runs.
    let finder = Finder::new(std::sync::Arc::new(finder::locations::Locations::at(
        data.join("locations.json"),
    )));
    let Ok(link) = editor_link::EditorLink::start().map(std::sync::Arc::new) else {
        return with_parts(Iris::new(data, start).guiding(), Designer::new(), finder);
    };
    // The language features of the code come from `byld-lsp`: Iris
    // starts one for its project when no editor runs one (RFC-0079 §6).
    if let Some(program) = programs::find("byld-lsp") {
        link.serve_language_with(program);
    }
    let source = std::sync::Arc::new(running::DiscoverySource::for_user());
    let iris = Iris::with_source_and_link(
        data,
        std::sync::Arc::clone(&source) as std::sync::Arc<dyn running::AppSource>,
        start,
        Some(std::sync::Arc::clone(&link)),
    );
    source.follow_language(iris.language_flag());
    with_parts(iris.guiding(), Designer::linked(link), finder)
}

/// Iris with the controller `iris`, for a test that gives it a data
/// directory and a source of running apps of its own.
#[must_use]
pub fn with(iris: Iris) -> byard::App {
    with_designer(iris, Designer::new())
}

/// Iris with the controllers `iris` and `designer`, for a test that
/// reaches the canvas's previews and selection.
#[must_use]
pub fn with_designer(iris: Iris, designer: Designer) -> byard::App {
    with_parts(iris, designer, Finder::in_memory())
}

/// Iris with its three controllers: `iris`, the canvas's `designer`, and
/// the `finder` of Search Everywhere and Recent Locations, whose places the
/// canvas's edits are noted in.
#[must_use]
pub fn with_parts(iris: Iris, designer: Designer, finder: Finder) -> byard::App {
    let words = iris.words();
    let is_spanish = iris.language_flag();
    designer.note_edits_in(finder.locations());
    designer.edit_buffers_of(iris.buffers());
    designer.follow_language(std::sync::Arc::clone(&is_spanish));
    finder.go_by(iris.settings_held(), iris.plugins_held());
    finder.follow_language(is_spanish);
    let documents = iris.buffers().documents();
    let panels = iris.panels_held();
    let app = byard::App::new(env!("CARGO_MANIFEST_DIR"))
        .title("Iris")
        .size(1440, 810)
        .app_id(APP_ID)
        .words(&words)
        .shader::<aurora::AuroraShader>()
        .native_view::<aurora::Aurora>()
        .native_view::<canvas::view::PreviewCanvas>()
        .native_view::<plugins::view::PluginPanel>()
        .share(documents)
        .provide(iris)
        .provide(finder);
    // The canvas's native views draw the frames of the controller's preview
    // thread. Without one, the canvas says the previews cannot run.
    panels.lives_in(app.project_dir());
    let app = app.share(panels).share(designer.selection());
    match designer.host() {
        Some(host) => app.share(host).provide(designer),
        None => app.provide(designer),
    }
}
