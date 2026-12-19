//! [`App::inspect`](crate::App::inspect): a running app that a tool can
//! attach to (RFC-0077 §1). Only with the `inspect` feature; an app built
//! without it has none of this in its binary.

use std::path::PathBuf;
use std::sync::Arc;

use byard_core::engine::Engine;
use byard_core::inspect::InspectChannel;
use byard_inspect::{InspectServer, ServerConfig};

/// Where the program is: what the server says about it, and the directory
/// its interpreter names project files from.
#[derive(Clone, Debug, Default)]
pub(crate) struct Place {
    /// The manifest's project name.
    name: String,
    /// The project's directory.
    root: PathBuf,
    /// The entry, from the project's directory.
    entry: String,
    /// The entry's directory, from the project's (`src`).
    source_dir: String,
}

impl Place {
    /// The place of a project called `name`, in `root`, whose entry and its
    /// directory are named from `root` (`src/main.byd`, `src`).
    pub(crate) const fn new(
        name: String,
        root: PathBuf,
        entry: String,
        source_dir: String,
    ) -> Self {
        Self {
            name,
            root,
            entry,
            source_dir,
        }
    }
}

/// The inspect server of a running app, from the moment its engine exists
/// to the moment it exits.
#[derive(Debug)]
pub(crate) struct Inspect {
    place: Place,
    server: Option<InspectServer>,
}

impl Inspect {
    pub(crate) const fn new(place: Place) -> Self {
        Self {
            place,
            server: None,
        }
    }

    /// Starts the server on `engine`'s channel. Returns that channel and the
    /// directory project files are named from, which the interpreter takes
    /// before it lowers the program; or `None` when the server could not
    /// start, which is said on standard error once, and the app runs on
    /// without it, its interpreter never switched on.
    ///
    /// An app starts its engine once, so this runs once; a second call finds
    /// the place already given to the first.
    pub(crate) fn start(&mut self, engine: &Engine) -> Option<(Arc<InspectChannel>, String)> {
        let Place {
            name,
            root,
            entry,
            source_dir,
        } = std::mem::take(&mut self.place);
        let channel = engine.inspect_channel();
        match InspectServer::start(ServerConfig::new(name, root, entry), Arc::clone(&channel)) {
            Ok(server) => {
                self.server = Some(server);
                Some((channel, source_dir))
            }
            Err(e) => {
                eprintln!("byard: the app cannot be inspected: {e}");
                None
            }
        }
    }
}
