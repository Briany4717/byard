//! How the settings have a document typed in, and what they have done to it
//! when it is saved.

use byard_compiler::code::{Buffer, Indent, LineEnding, NewLine, Pos, Settings};

use crate::settings::Prefs;

/// How a person who chose `prefs` types in the document `b` of `language`.
pub(super) fn typed(prefs: &Prefs, b: &Buffer, language: &str) -> Settings {
    let width = usize::try_from(prefs.tab_size).unwrap_or(4).max(1);
    let written = |line: &str| line.starts_with([' ', '\t']) && !line.trim().is_empty();
    let indent = if prefs.detect_indentation && b.text().lines().any(written) {
        Indent::detect(b.text())
    } else if prefs.hard_tabs {
        Indent::Tab
    } else {
        Indent::Spaces(width)
    };
    Settings {
        tab_width: width,
        indent,
        pairs: prefs.autoclose,
        surround: prefs.surround,
        step_over: prefs.step_over,
        new_line: match &*prefs.auto_indent {
            "none" => NewLine::Flat,
            "preserve_indent" => NewLine::Same,
            _ => NewLine::Code,
        },
        fit_paste: prefs.indent_paste,
        comment: comment_of(language).filter(|_| prefs.extend_comment),
    }
}

/// What begins a comment that ends with its line in `language`.
fn comment_of(language: &str) -> Option<&'static str> {
    match language {
        "byld" | "Rust" => Some("//"),
        "TOML" => Some("#"),
        _ => None,
    }
}

/// Does to `b` what `prefs` have done to a document that is saved, as one step
/// of its undo.
pub(super) fn tidy(prefs: &Prefs, b: &mut Buffer, language: &str) {
    match &*prefs.line_ending {
        "enforce_lf" => b.set_line_ending(LineEnding::Lf),
        "enforce_crlf" => b.set_line_ending(LineEnding::CrLf),
        _ => {}
    }
    let mut edits: Vec<(Pos, Pos, &str)> = Vec::new();
    // Two spaces at the end of a line of Markdown are a line break.
    if prefs.trim_on_save && language != "Markdown" {
        for (i, line) in b.text().lines().enumerate() {
            let kept = line.trim_end_matches([' ', '\t']).len();
            if kept < line.len() {
                edits.push((Pos::new(i, kept), Pos::new(i, line.len()), ""));
            }
        }
    }
    let end = b.text().end();
    let last = b.text().line(end.line).trim_end();
    if prefs.final_newline && !last.is_empty() {
        match edits.last_mut() {
            Some(edit) if edit.1 == end => edit.2 = "\n",
            _ => edits.push((end, end, "\n")),
        }
    }
    if !edits.is_empty() {
        b.edit(&edits, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(text: &str, change: impl FnOnce(&mut Prefs)) -> String {
        let mut prefs = Prefs::default();
        change(&mut prefs);
        let mut b = Buffer::new(text, None);
        tidy(&prefs, &mut b, "byld");
        b.to_text()
    }

    #[test]
    fn a_document_is_tidied_as_the_settings_say() {
        assert_eq!(saved("a  \n\tb\t\n  c ", |_| {}), "a\n\tb\n  c\n");
        assert_eq!(saved("a\n", |_| {}), "a\n");
        assert_eq!(saved("", |_| {}), "");
        let as_it_is = |p: &mut Prefs| (p.trim_on_save, p.final_newline) = (false, false);
        assert_eq!(saved("a  \nb", as_it_is), "a  \nb");
        let windows = |p: &mut Prefs| p.line_ending = "enforce_crlf".to_string();
        assert_eq!(saved("a\nb", windows), "a\r\nb\r\n");
    }

    #[test]
    fn a_file_goes_on_as_it_is_written_unless_told_otherwise() {
        let mut prefs = Prefs {
            tab_size: 8,
            ..Prefs::default()
        };
        let indent = |prefs: &Prefs, text: &str| {
            let b = Buffer::new(text, None);
            typed(prefs, &b, "byld").indent
        };
        assert_eq!(indent(&prefs, "a\n  b\n"), Indent::Spaces(2));
        assert_eq!(indent(&prefs, "a\nb\n"), Indent::Spaces(8));
        prefs.detect_indentation = false;
        assert_eq!(indent(&prefs, "a\n  b\n"), Indent::Spaces(8));
        prefs.hard_tabs = true;
        assert_eq!(indent(&prefs, "a\n  b\n"), Indent::Tab);
    }
}
