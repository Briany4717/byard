//! What the plugins and the user's own snippets do to an open document: the
//! snippets that are in its list, and the actions that read and write it.

use std::path::Path;

use byard_compiler::code::{Buffer, Pos, Snippet};

use super::Buffers;
use super::language::{Completion, word_before};
use crate::controller::Failure;
use crate::plugins::manifest::Reads;
use crate::plugins::{Came, Place};
use crate::words;

impl Buffers {
    /// Adds to `kept` the snippets for document `key` that begin as the word
    /// before its caret does, one typed whole before all else.
    pub(super) fn add_snippets(&self, key: &str, kept: &mut Vec<Completion>) {
        let Some(doc) = self.shared.docs.get(key) else {
            return;
        };
        let word = doc.read(|b| {
            let head = b.selection().head;
            word_before(b.text().line(head.line), head.col).to_owned()
        });
        let plugins = &self.shared.plugins;
        let language = plugins.languages().of(Path::new(key));
        let mut first = 0;
        plugins.snippets(&language.name, &word, |snippet| {
            let made = Completion {
                id: -1,
                label: snippet.prefix.as_str().to_owned(),
                detail: snippet.about.as_str().to_owned(),
                kind: "snippet".to_owned(),
                insert: snippet.body.as_str().to_owned(),
                snippet: true,
            };
            if snippet.prefix == word {
                kept.insert(first, made);
                first += 1;
            } else {
                kept.push(made);
            }
        });
    }

    /// Runs the action `id` of a plugin on document `key` (empty for none) of
    /// the project at `root`, and gives what there is to say of it.
    ///
    /// # Errors
    ///
    /// [`Failure`] with why it was not run, or what went wrong.
    pub fn run_action(&self, id: &str, key: &str, root: &str) -> Result<String, Failure> {
        let plugins = &self.shared.plugins;
        let doc = self.shared.docs.get(key);
        let language = plugins.languages().of(Path::new(key));
        let reads = plugins.reads(id, doc.as_ref().map(|_| language.name.as_str()));
        let reads = reads.map_err(Failure::io)?;
        let mut place = Place {
            root: root.to_owned(),
            ..Place::default()
        };
        let Some(doc) = doc else {
            return match plugins.run(id, &place, "") {
                Ok(Came::Notice(said)) => Ok(said),
                Ok(_) => Ok(String::new()),
                Err(why) => Err(Failure::io(why)),
            };
        };
        // With nothing selected, all of it.
        let (version, input, range) = doc.read(|b| {
            let (lo, hi) = b.selection().range();
            place.line = b.selection().head.line + 1;
            place.column = b.selection().head.col + 1;
            let some = reads == Reads::Selection && lo != hi;
            let input = match reads {
                Reads::Nothing => String::new(),
                _ if some => b.text().slice(lo, hi),
                _ => b.to_text(),
            };
            (b.version(), input, some.then_some((lo, hi)))
        });
        key.clone_into(&mut place.file);
        language.name.as_str().clone_into(&mut place.language);
        let text = match plugins.run(id, &place, &input).map_err(Failure::io)? {
            Came::Nothing => return Ok(String::new()),
            Came::Notice(said) => return Ok(said),
            Came::Text(text) => text,
        };
        doc.update(|b| {
            if b.version() != version {
                return Err(Failure::changed(words::tr(
                    self.shared.lang(),
                    "What was typed while it ran is kept, and what it wrote is not.",
                )));
            }
            match (reads, range) {
                (Reads::Nothing, _) => {
                    let (lo, hi) = b.selection().range();
                    b.edit(&[(lo, hi, &text)], None);
                }
                // Programs end what they write with a line break.
                (_, Some((lo, hi))) => {
                    let ends = input.ends_with('\n');
                    let text = text.strip_suffix('\n').filter(|_| !ends).unwrap_or(&text);
                    b.edit(&[(lo, hi, text)], None);
                }
                (_, None) => {
                    b.replace_all(&text);
                }
            }
            Ok(String::new())
        })
    }
}

/// `source` as it goes in document `key`, `b`, in place of `from..to`.
pub(super) fn snippet(source: &str, key: &str, b: &Buffer, from: Pos, to: Pos) -> Snippet {
    let path = Path::new(key);
    let name = |part: Option<&std::ffi::OsStr>| part.map(|p| p.to_string_lossy().into_owned());
    Snippet::read_with(source, |variable| match variable {
        "TM_SELECTED_TEXT" | "SELECTION" => {
            let (lo, hi) = b.selection().range();
            Some(b.text().slice(lo, hi)).filter(|s| !s.is_empty())
        }
        "TM_CURRENT_LINE" => Some(b.text().line(from.line).to_owned()),
        "TM_CURRENT_WORD" => Some(b.text().slice(from, to)),
        "TM_LINE_INDEX" => Some(from.line.to_string()),
        "TM_LINE_NUMBER" => Some((from.line + 1).to_string()),
        "TM_FILENAME" => name(path.file_name()),
        "TM_FILENAME_BASE" => name(path.file_stem()),
        "TM_DIRECTORY" => name(path.parent().map(Path::as_os_str)),
        "TM_FILEPATH" => Some(key.to_owned()),
        _ => None,
    })
}
