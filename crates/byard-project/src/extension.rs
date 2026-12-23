//! What an app may be given besides its own code: `App::with` (RFC-0083 §2).
//!
//! Here, below the `byard` crate, so that what extends an app does not depend
//! on the crate that runs it: the `byard` command is part of that one, and it
//! links the desktop services too.

use std::path::Path;
use std::sync::Arc;

use byard_core::bridge::Controller;

use crate::desktop::DesktopConfig;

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
}

impl<'a> Setup<'a> {
    /// The app `app_id`, whose project is in `project`.
    #[must_use]
    pub const fn new(
        app_id: &'a str,
        project: &'a Path,
        desktop: Option<&'a DesktopConfig>,
    ) -> Self {
        Self {
            app_id,
            project,
            desktop,
            controllers: Vec::new(),
        }
    }

    /// Has the app's views find `controller` when they inject its name.
    pub fn provide(&mut self, controller: Arc<dyn Controller>) {
        self.controllers.push(controller);
    }

    /// The controllers that were added.
    #[must_use]
    pub fn into_controllers(self) -> Vec<Arc<dyn Controller>> {
        self.controllers
    }
}
