//! Where "Open in editor" goes: the boundary between Iris and the user's
//! editor (RFC-0077 §4, "Open in editor").
//!
//! [`Editor`] is all the rest of Iris knows of it. Today the one editor is
//! [`CommandEditor`], which runs the `editor_command` setting (a template
//! such as `code --goto {file}:{line}:{column}`); the language server's
//! `window/showDocument` (issue G16) is another [`Editor`] behind the same
//! trait.

use std::path::Path;
use std::sync::Arc;

use crate::settings::Settings;

/// Something that shows a place in a file to the user.
pub trait Editor: Send + Sync {
    /// Shows `file` at `line` and `column` (from 1). Says what it did, in a
    /// line a person can read.
    ///
    /// # Errors
    ///
    /// A line saying why the file could not be shown.
    fn reveal(&self, file: &Path, line: u32, column: u32) -> Result<String, String>;
}

/// The user's editor, run as the `editor_command` setting says, or the
/// system's opener when the setting is empty.
#[derive(Debug, Clone)]
pub struct CommandEditor {
    settings: Arc<Settings>,
}

impl CommandEditor {
    /// The editor `settings` name, read each time it is used, so a change to
    /// the setting takes effect at once.
    #[must_use]
    pub const fn new(settings: Arc<Settings>) -> Self {
        Self { settings }
    }
}

impl Editor for CommandEditor {
    fn reveal(&self, file: &Path, line: u32, column: u32) -> Result<String, String> {
        let prefs = self.settings.prefs();
        let argv = crate::controller::editor_argv(
            &prefs.editor_command,
            file,
            i64::from(line.max(1)),
            i64::from(column.max(1)),
        );
        if argv.is_empty() {
            return Err("the editor command is empty".to_owned());
        }
        crate::controller::spawn(&argv)?;
        Ok(argv.join(" "))
    }
}
