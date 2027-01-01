//! What an app may be given besides its own code: `App::with` (RFC-0083 §2).
//!
//! Here, below the `byard` crate, so that what extends an app does not depend
//! on the crate that runs it: the `byard` command is part of that one, and it
//! links the desktop services too.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use byard_compiler::interp::eval::StandIn;
use byard_core::bridge::Controller;
use byard_core::render::Shared;

use crate::desktop::DesktopConfig;

/// The first argument of a program that is started to be shown in a panel of
/// another (RFC-0097). The second, if there is one, is the project to run in
/// place of its own. Its standard input leads to the program around it.
pub const INSIDE: &str = "--byard-inside";

/// Something an app takes with `App::with`.
pub trait Extension {
    /// Answers `args`, what the program was started with, when they ask for
    /// something other than to run the app `app_id`: gives the exit code the
    /// program ends with. Asked before anything is read or opened.
    fn answer(&self, app_id: &str, args: &[String]) -> Option<u8> {
        let _ = (app_id, args);
        None
    }

    /// Adds to the app what this has for it.
    ///
    /// # Errors
    ///
    /// Why the app cannot run with it.
    fn extend(self: Box<Self>, setup: &mut Setup<'_>) -> Result<(), String>;
}

/// An app that is about to run, as an [`Extension`] is given it.
pub struct Setup<'a> {
    /// Its identity: what other programs call it by, and its data is kept
    /// under.
    pub app_id: &'a str,
    /// The directory of its project.
    pub project: &'a Path,
    /// What its manifest says of the desktop's services.
    pub desktop: Option<&'a DesktopConfig>,
    controllers: Vec<Arc<dyn Controller>>,
    stands_in: Option<StandsIn>,
    shared: Shared,
}

/// What [`Setup::into_parts`] gives.
pub struct Parts {
    /// The controllers that were added.
    pub controllers: Vec<Arc<dyn Controller>>,
    /// What answers for controllers in their place, if anything does.
    pub stands_in: Option<StandsIn>,
    /// What was shared with the app's native views.
    pub shared: Shared,
}

/// What answers for controllers in their place while the app runs.
pub struct StandsIn {
    /// The one that answers.
    pub who: Box<dyn StandIn>,
    /// The file that says what it answers, if one does.
    pub file: Option<PathBuf>,
    /// Reads the file again, for an app that follows its files. What is wrong
    /// with it goes to the standard error.
    pub read_again: ReadAgain,
}

/// Reads something again, on the thread that heard it changed.
pub type ReadAgain = Arc<dyn Fn() + Send + Sync>;

impl<'a> Setup<'a> {
    /// The app `app_id`, whose project is in `project`.
    #[must_use]
    pub fn new(app_id: &'a str, project: &'a Path, desktop: Option<&'a DesktopConfig>) -> Self {
        Self {
            app_id,
            project,
            desktop,
            controllers: Vec::new(),
            stands_in: None,
            shared: Shared::new(),
        }
    }

    /// Shares `value` with the app's native views, as `App::share` does.
    pub fn share<T: std::any::Any + Send + Sync>(&mut self, value: Arc<T>) {
        self.shared.insert(value);
    }

    /// Has the app's views find `controller` when they inject its name.
    pub fn provide(&mut self, controller: Arc<dyn Controller>) {
        self.controllers.push(controller);
    }

    /// Has `one` answer for its controllers, and none of them asked.
    pub fn stand_in(&mut self, one: StandsIn) {
        self.stands_in = Some(one);
    }

    /// What the extensions added, for the host that runs the app.
    #[must_use]
    pub fn into_parts(self) -> Parts {
        Parts {
            controllers: self.controllers,
            stands_in: self.stands_in,
            shared: self.shared,
        }
    }
}
