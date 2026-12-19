//! Code lenses: "Open in Glowjar" above each `View` and each `preview`
//! (RFC-0077 §8). Each runs `byld.glowjar.show`, which the server serves
//! itself, so an editor with no Byard plugin runs it too.

use byld_channel::methods::{SHOW_COMMAND, Show};
use lsp_types::{CodeLens, Command, Range};

use crate::state::document::Document;

/// The lens's title.
pub const TITLE: &str = "Open in Glowjar";

fn lens(range: Range, show: &Show) -> Option<CodeLens> {
    let argument = serde_json::to_value(show).ok()?;
    Some(CodeLens {
        range,
        command: Some(Command {
            title: TITLE.to_string(),
            command: SHOW_COMMAND.to_string(),
            arguments: Some(vec![argument]),
        }),
        data: None,
    })
}

/// The lenses of `doc`: one on the first line of each view and each
/// preview, in the order they are written.
#[must_use]
pub fn handle_code_lens(doc: &Document) -> Vec<CodeLens> {
    let mut lenses: Vec<(u32, CodeLens)> = Vec::new();
    for view in &doc.parsed.views {
        let range = doc.line_index.span_to_range(&doc.content, view.span);
        let start = Range::new(range.start, range.start);
        let show = Show {
            uri: doc.uri.clone(),
            view: Some(view.name.to_string()),
            preview: None,
            line: range.start.line,
        };
        if let Some(lens) = lens(start, &show) {
            lenses.push((view.span.start, lens));
        }
    }
    for preview in &doc.parsed.previews {
        let range = doc.line_index.span_to_range(&doc.content, preview.span);
        let start = Range::new(range.start, range.start);
        let show = Show {
            uri: doc.uri.clone(),
            view: Some(preview.call.name.to_string()),
            preview: Some(format!("{}/{}", preview.call.name, preview.name)),
            line: range.start.line,
        };
        if let Some(lens) = lens(start, &show) {
            lenses.push((preview.span.start, lens));
        }
    }
    lenses.sort_by_key(|(at, _)| *at);
    lenses.into_iter().map(|(_, lens)| lens).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_view_and_preview_has_a_lens_on_its_first_line() {
        let text = "View Tile(n: Int) {\n    Text(\"{n}\")\n}\n\npreview \"one\" { Tile(n: 1) }\n\nView Empty() {}\n";
        let doc = Document::new("file:///p/a.byd".parse().unwrap(), Some(1), text.into());
        let lenses = handle_code_lens(&doc);
        let lines: Vec<u32> = lenses.iter().map(|l| l.range.start.line).collect();
        assert_eq!(lines, vec![0, 4, 6]);
        let show = |at: usize| -> Show {
            serde_json::from_value(
                lenses[at]
                    .command
                    .as_ref()
                    .unwrap()
                    .arguments
                    .as_ref()
                    .unwrap()[0]
                    .clone(),
            )
            .unwrap()
        };
        assert_eq!(show(0).view.as_deref(), Some("Tile"));
        assert_eq!(show(1).preview.as_deref(), Some("Tile/one"));
        assert_eq!(show(2).line, 6);
        assert!(lenses.iter().all(|l| {
            let c = l.command.as_ref().unwrap();
            c.title == TITLE && c.command == SHOW_COMMAND
        }));
    }
}
