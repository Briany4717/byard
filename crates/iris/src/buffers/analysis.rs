//! What the views are told of a document after it is read again.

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
    /// `LF` or `CRLF`.
    #[host(rename = "lineEnding")]
    pub line_ending: String,
    /// `UTF-8`.
    pub encoding: String,
    /// How a level of its indentation is written.
    pub indent: String,
    /// The language it is coloured as.
    pub language: String,
}

impl DocInfo {
    /// What `analysis` of the text of `version` of document `key` (file
    /// `id`) says.
    pub(super) fn of(
        (key, id): (&str, &str),
        (version, modified): (u64, bool),
        lines: usize,
        language: &str,
        analysis: &Analysis,
    ) -> Self {
        Self {
            key: key.to_string(),
            id: id.to_string(),
            modified,
            version: i64::try_from(version).unwrap_or(i64::MAX),
            lines: i64::try_from(lines).unwrap_or(i64::MAX),
            outline: analysis.outline.clone(),
            previews: analysis
                .previews
                .iter()
                .map(|(line, name)| PreviewMark {
                    line: i64::try_from(*line).unwrap_or(i64::MAX),
                    name: name.clone(),
                })
                .collect(),
            line_ending: analysis.line_ending.clone(),
            encoding: "UTF-8".to_string(),
            indent: analysis.indent.clone(),
            language: language.to_string(),
        }
    }
}
