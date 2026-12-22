//! The files of one frame's program, parsed once each, for the questions a
//! frame record raises about its elements' source.

use std::collections::HashMap;

use byard_compiler::edit::Document;

use super::project::Resolved;

/// The documents of the files of one frame's program, parsed once each, as
/// the frame was drawn from them.
pub(super) struct Seen<'p> {
    program: &'p Resolved,
    docs: HashMap<String, Option<Document>>,
}

impl<'p> Seen<'p> {
    pub(super) fn new(program: &'p Resolved) -> Self {
        Self {
            program,
            docs: HashMap::new(),
        }
    }

    /// The file `file` as the frame was drawn from it; `None` when it is not
    /// a file of the project or does not parse.
    pub(super) fn doc(&mut self, file: &str) -> Option<&Document> {
        if !self.docs.contains_key(file) {
            let doc = self
                .program
                .text_of(file)
                .and_then(|text| Document::new(text.to_string()).ok());
            self.docs.insert(file.to_string(), doc);
        }
        self.docs.get(file).and_then(Option::as_ref)
    }
}
