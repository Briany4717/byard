//! What the views are told of a document after it is read again.

use byard_compiler::code::Document;

use super::File;
use crate::cargo::tests_of::RunMark;
use crate::source::{Analysis, OutlineRow};

/// A preview a file declares, for the run marker beside its line.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct PreviewMark {
    /// Its line, from 1.
    pub line: i64,
    /// Its name.
    pub name: String,
}

/// A document as the views show it beside its text: its structure, its
/// previews and what the status bar says of it.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct DocInfo {
    /// The document's key, the path of its file.
    pub key: String,
    /// Its file's id in its project.
    pub id: String,
    /// Whether it differs from what was last saved.
    pub modified: bool,
    /// The version of the text this was read from.
    pub version: i64,
    /// How many lines it has.
    pub lines: i64,
    /// The rows of the file's views in the tree.
    pub outline: Vec<OutlineRow>,
    /// The previews it declares.
    pub previews: Vec<PreviewMark>,
    /// What can be run of it: its tests and its program.
    pub runs: Vec<RunMark>,
    /// `LF` or `CRLF`.
    #[host(rename = "lineEnding")]
    pub line_ending: String,
    /// `UTF-8`.
    pub encoding: String,
    /// How a level of its indentation is written.
    pub indent: String,
    /// The language it is coloured as.
    pub language: String,
    /// Whether the settings say it is not to be written.
    #[host(rename = "readOnly")]
    pub read_only: bool,
}

impl DocInfo {
    /// What `analysis` of `doc`, whose key is `key` and whose file is `file`,
    /// says.
    pub(super) fn of(key: &str, file: &File, doc: &Document, analysis: &Analysis) -> Self {
        let (version, modified, lines, indent) = doc.read(|b| {
            let (lines, indent) = (b.text().len_lines(), b.settings().indent.label());
            (b.version(), b.modified(), lines, indent)
        });
        Self {
            key: key.to_string(),
            id: file.id.as_str().to_string(),
            modified,
            version: i64::try_from(version).unwrap_or(i64::MAX),
            lines: i64::try_from(lines).unwrap_or(i64::MAX),
            outline: Vec::clone(&analysis.outline),
            previews: analysis
                .previews
                .iter()
                .map(|(line, name)| PreviewMark {
                    line: i64::try_from(*line).unwrap_or(i64::MAX),
                    name: name.as_str().to_string(),
                })
                .collect(),
            runs: Vec::clone(&analysis.runs),
            line_ending: analysis.line_ending.as_str().to_string(),
            encoding: "UTF-8".to_string(),
            indent,
            language: file.language.name.as_str().to_owned(),
            read_only: file.read_only,
        }
    }
}
