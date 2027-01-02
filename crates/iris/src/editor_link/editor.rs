//! "Open in editor" through the editor that is connected (RFC-0077 §4): the
//! [`Editor`] the controller uses when Iris has an editor link.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use super::EditorLink;
use crate::editor::{CommandEditor, Editor};
use crate::words::{self, Arg, Language};

/// Shows a place in the connected editor, which takes the focus; with no
/// editor connected, or one that cannot show it, runs the `editor_command`
/// setting as [`CommandEditor`] does.
#[derive(Debug)]
pub struct LinkedEditor {
    link: Arc<EditorLink>,
    command: Arc<CommandEditor>,
    language: OnceLock<Arc<AtomicBool>>,
}

impl LinkedEditor {
    /// The connected editor through `link`, and `command` without one.
    #[must_use]
    pub fn new(link: Arc<EditorLink>, command: CommandEditor) -> Self {
        Self {
            link,
            command: Arc::new(command),
            language: OnceLock::new(),
        }
    }

    /// Follows the shared language flag for user-facing messages.
    pub fn follow_language(&self, is_spanish: Arc<AtomicBool>) {
        self.command.follow_language(Arc::clone(&is_spanish));
        let _ = self.language.set(is_spanish);
    }

    fn lang(&self) -> Language {
        match self.language.get() {
            Some(flag) if flag.load(Ordering::Relaxed) => Language::Es,
            _ => Language::En,
        }
    }
}

/// The byte offset of `line` and `column` (from 1, the column in
/// characters) in `text`: the end of the line for a column past it, the end
/// of the text for a line past it.
#[must_use]
pub fn offset_of(text: &str, line: u32, column: u32) -> usize {
    let mut start = 0;
    for _ in 1..line.max(1) {
        match text[start..].find('\n') {
            Some(n) => start += n + 1,
            None => return text.len(),
        }
    }
    let end = text[start..].find('\n').map_or(text.len(), |n| start + n);
    let skip = usize::try_from(column.max(1) - 1).unwrap_or(usize::MAX);
    text[start..end]
        .char_indices()
        .nth(skip)
        .map_or(end, |(at, _)| start + at)
}

impl Editor for LinkedEditor {
    fn reveal(&self, file: &Path, line: u32, column: u32) -> Result<String, String> {
        let status = self.link.status();
        if !status.connected {
            return self.command.reveal(file, line, column);
        }
        let lang = self.lang();
        let text = match self.link.buffer(file) {
            Some((_, text)) => text,
            None => Arc::new(std::fs::read_to_string(file).map_err(|e| {
                let path = file.display().to_string();
                let error = e.to_string();
                words::say(
                    lang,
                    "cannot read {file}: {error}",
                    &[
                        ("file", Arg::from(path.as_str())),
                        ("error", Arg::from(error.as_str())),
                    ],
                )
            })?),
        };
        let at = offset_of(&text, line, column);
        let command = Arc::clone(&self.command);
        let owned = file.to_path_buf();
        let fallback: Box<dyn FnOnce() + Send> = Box::new(move || {
            // The editor cannot show it: the command it would have run.
            let _ = command.reveal(&owned, line, column);
        });
        match self.link.reveal(file, at, at, true, Some(fallback)) {
            Ok(()) => {
                let name = file.file_name().map_or_else(
                    || file.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                );
                Ok(words::say(
                    lang,
                    "Showed {file}:{line} in {editor}",
                    &[
                        ("file", Arg::from(name.as_str())),
                        ("line", Arg::from(line)),
                        ("editor", Arg::from(status.editor.as_str())),
                    ],
                ))
            }
            // The link closed between the two: the command does it.
            Err(_) => self.command.reveal(file, line, column),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_and_a_column_are_a_byte_of_the_text() {
        let text = "ab\n\u{e9}cd\nlast";
        assert_eq!(offset_of(text, 1, 1), 0);
        assert_eq!(offset_of(text, 2, 1), 3);
        // `é` is one character and two bytes.
        assert_eq!(offset_of(text, 2, 2), 5);
        assert_eq!(offset_of(text, 2, 99), 7);
        assert_eq!(offset_of(text, 9, 1), text.len());
        assert_eq!(offset_of(text, 0, 0), 0);
    }
}
