//! What the `byard` command has of the library and an app has not: it is the
//! program of every project with no Rust of its own (RFC-0083 §2).

use byard_project::live::Check;

/// What `byard run` says of the project it is the program of.
pub(crate) struct RunsAs {
    /// The project's name. The executable runs any app, so the windows of this
    /// one go by it where another app's go by the executable's.
    pub name: String,
    /// What finds the errors `byard check` would. Nobody built such a project,
    /// so one with an error is not run.
    pub check: Check,
}

#[cfg(feature = "cli")]
impl crate::App {
    /// Runs as the program of the project `name`, which has no Rust: with the
    /// native half of `System` whatever the features are, under the project's
    /// name, and only while `byard check` finds no error.
    // Inline, so that it is compiled into the command that calls it. An app has
    // the `cli` feature on by default, and would link the checker with this.
    #[doc(hidden)]
    #[inline]
    #[must_use]
    pub fn of_project(mut self, name: String) -> Self {
        self = self.app_id(name.as_str()).title(name.as_str());
        self.system = Some(crate::system::Parts::ALL);
        self.runs_as = Some(RunsAs {
            name,
            check: byard_project::live::errors,
        });
        self
    }
}
