//! Where "Open in editor" goes: the boundary between Glowjar and the user's
//! editor (RFC-0077 §4, "Open in editor").
//!
//! [`Editor`] is all the rest of Glowjar knows of it. Today the one editor is
//! [`CommandEditor`], which runs the `editor_command` setting (a template
//! such as `code --goto {file}:{line}:{column}`); the language server's
//! `window/showDocument` (issue G16) is another [`Editor`] behind the same
//! trait.

use std::path::Path;

use crate::layout::Shelf;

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
    shelf: Shelf,
}

impl CommandEditor {
    /// The editor the settings on `shelf` name, read each time it is used, so
    /// a change to the setting takes effect at once.
    #[must_use]
    pub const fn new(shelf: Shelf) -> Self {
        Self { shelf }
    }
}

impl Editor for CommandEditor {
    fn reveal(&self, file: &Path, line: u32, column: u32) -> Result<String, String> {
        let command = self.shelf.settings().editor_command;
        let argv = crate::controller::editor_argv(
            &command,
            file,
            i64::from(line.max(1)),
            i64::from(column.max(1)),
        );
        if argv.is_empty() {
            return Err("the editor command is empty".to_owned());
        }
        crate::controller::spawn(&argv, None)?;
        Ok(argv.join(" "))
    }
}
