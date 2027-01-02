//! Estela, Byard's studio for icons and drawings (RFC-0092).
//!
//! What a drawing is, and all that can be done to one, is in `estela-core`, which knows
//! of no window. Here is the app over it: [`studio`] holds what is open, [`sheet`] draws
//! it and takes the hand, [`controller`] says to the views in `src/*.byd` what there is
//! to show, and [`commands`] is the one list of what the menus, the keys and the quick
//! actions do.

pub mod code;
pub mod commands;
pub mod controller;
pub mod files;
pub mod icons;
pub mod layers;
pub mod panel;
pub mod samples;
pub mod sheet;
pub mod studio;
pub mod trace;
pub mod watch;

use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

use byard_core::clipboard::{Clipboard, MemoryClipboard};
use byard_platform::SystemClipboard;
use estela_core::letters::Letters;

pub use byard_tools::aurora;
pub use controller::Estela;
use files::Shelf;
use icons::Workshop;
use studio::Studio;

/// Estela's application id: its window class, and the name of its data directory.
pub const APP_ID: &str = "dev.byard.estela";

/// The faces a text is set in, which are the window's.
static LETTERS: LazyLock<Arc<Letters>> = LazyLock::new(|| {
    Arc::new(Letters {
        sans: Some(Arc::from(
            include_bytes!("../assets/fonts/MonaSans-Variable.ttf").as_slice(),
        )),
        mono: Some(Arc::from(
            include_bytes!("../assets/fonts/GeistMono-Variable.ttf").as_slice(),
        )),
    })
});

/// The faces a text is set in.
#[must_use]
pub fn letters() -> Arc<Letters> {
    Arc::clone(&LETTERS)
}

/// The name the engine knows the window's sans by, for words a view draws itself.
pub(crate) fn face() -> Option<&'static Arc<str>> {
    static FACE: LazyLock<Option<Arc<str>>> = LazyLock::new(|| {
        let mut known = byard_core::text::TextMeasurer::new();
        let name = known.register_family(LETTERS.sans.as_ref()?)?;
        Some(Arc::from(name))
    });
    FACE.as_ref()
}

/// What the window is over: the state, what is made off the hand's thread and what is
/// kept between runs.
pub struct Parts {
    /// The state.
    pub studio: Arc<Studio>,
    /// What makes the small pictures.
    pub workshop: Arc<Workshop>,
    /// What is kept between runs.
    pub shelf: Arc<Shelf>,
}

impl Parts {
    /// New ones that keep their things in `data`.
    #[must_use]
    pub fn new(data: PathBuf) -> Self {
        Self {
            studio: Arc::new(Studio::new(letters())),
            workshop: Arc::new(Workshop::start(letters())),
            shelf: Arc::new(Shelf::at(data)),
        }
    }
}

/// Estela as it runs for this user, with the file `open` when there is one.
///
/// # Errors
/// When that file can't be read, or is no drawing.
pub fn app(open: Option<PathBuf>) -> Result<byard::App, String> {
    let parts = Parts::new(byard::data_dir(APP_ID));
    let estela = controller(&parts, Box::new(SystemClipboard::new()));
    if let Some(path) = open {
        estela.open_path(&path)?;
    }
    keep_drafts(&parts);
    Ok(window(&parts, estela))
}

/// Estela over `parts`, with a clipboard of its own, for a test or a picture.
#[must_use]
pub fn with(parts: &Parts) -> byard::App {
    window(parts, controller(parts, Box::new(MemoryClipboard::new())))
}

fn controller(parts: &Parts, clipboard: Box<dyn Clipboard>) -> Estela {
    Estela::new(
        Arc::clone(&parts.studio),
        Arc::clone(&parts.workshop),
        Arc::clone(&parts.shelf),
        clipboard,
    )
}

fn window(parts: &Parts, estela: Estela) -> byard::App {
    byard::App::new(env!("CARGO_MANIFEST_DIR"))
        .title("Estela")
        .size(1440, 860)
        .app_id(APP_ID)
        .shader::<aurora::AuroraShader>()
        .native_view::<aurora::Aurora>()
        .native_view::<sheet::Easel>()
        .native_view::<sheet::Thumb>()
        .native_view::<layers::LayerPress>()
        .share(Arc::clone(&parts.studio))
        .share(Arc::clone(&parts.workshop))
        .provide(estela)
}

/// Keeps what is not saved every few seconds, so that a program that ends before its
/// time takes no more than that.
fn keep_drafts(parts: &Parts) {
    let (studio, shelf) = (Arc::downgrade(&parts.studio), Arc::downgrade(&parts.shelf));
    // Without a thread there are no drafts, and everything else is as it was.
    let _ = std::thread::Builder::new()
        .name("estela-drafts".into())
        .spawn(move || {
            let mut kept = None;
            loop {
                std::thread::sleep(std::time::Duration::from_secs(4));
                let (Some(studio), Some(shelf)) = (studio.upgrade(), shelf.upgrade()) else {
                    return;
                };
                let i = studio.lock();
                let document = i.session.document();
                let same = kept
                    .as_ref()
                    .is_some_and(|last| Arc::ptr_eq(last, document));
                if !i.open || same || i.session.is_held() || !i.session.is_changed() {
                    continue;
                }
                // Keep the snapshot and its write together with respect to saving
                // or closing, so an old snapshot cannot recreate a cleared draft.
                if shelf.draft(document, i.file.as_deref()).is_ok() {
                    kept = Some(Arc::clone(document));
                }
            }
        });
}
