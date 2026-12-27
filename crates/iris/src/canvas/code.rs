//! The parts of a file that have no visual form (RFC-0078 §3, "The code
//! strip"), and the handlers the canvas adds for the editor to fill
//! ("Events", **Add handler**).

use byard_compiler::diagnostics::Span;
use byard_compiler::edit::{Change, Document};
use byard_compiler::parser::ast::Member;
use byard_compiler::resolve::line_col;

use super::edits::{Editor, Refused};
use super::inspector::Inspector;
use crate::words::{self, Arg};

/// One member of a file with no visual form, as the code strip lists it.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct CodeLine {
    /// The view it is written in, or the empty text for the file's own
    /// declarations.
    pub view: String,
    /// What it is: `var`, `let`, `fn`, `inject`, `on change`, `type`.
    pub kind: String,
    /// Its first line, as written.
    pub text: String,
    /// Where it starts, from 1.
    pub line: i64,
    /// Where it starts, from 1.
    pub column: i64,
}

/// The members of `source` with no visual form, in written order: the
/// file's declarations, then each view's.
///
/// # Errors
///
/// When the file does not parse: the strip then lists nothing.
pub fn code_lines(source: &str) -> Result<Vec<CodeLine>, String> {
    let doc = Document::new(source.to_string()).map_err(|e| e.to_string())?;
    let parsed = doc.parsed();
    let mut declarations: Vec<(&str, Span)> = Vec::new();
    declarations.extend(parsed.imports.iter().map(|u| ("use", u.span)));
    declarations.extend(parsed.records.iter().map(|r| ("type", r.span)));
    declarations.extend(parsed.enums.iter().map(|e| ("enum", e.span)));
    declarations.extend(parsed.consts.iter().map(|c| ("const", c.span)));
    declarations.extend(parsed.fns.iter().map(|f| ("fn", f.span)));
    declarations.sort_by_key(|(_, span)| span.start);
    let mut out: Vec<CodeLine> = declarations
        .into_iter()
        .map(|(kind, span)| line_at(source, "", kind, span))
        .collect();
    for view in &parsed.views {
        for member in &view.body {
            if let Some(kind) = code_kind(member) {
                out.push(line_at(source, view.name.as_str(), kind, member.span()));
            }
        }
    }
    Ok(out)
}

/// What `member` is, when it has no visual form.
fn code_kind(member: &Member) -> Option<&'static str> {
    Some(match member {
        Member::Var { .. } => "var",
        Member::Let { .. } => "let",
        Member::Fn { .. } => "fn",
        Member::Inject { .. } => "inject",
        Member::Provide { .. } => "provide",
        Member::Lifecycle { .. } => "on",
        Member::Timer { .. } => "every",
        Member::Shortcut { .. } => "shortcut",
        Member::Measure { .. } => "on measure",
        Member::Change { .. } => "on change",
        Member::MemoryPressure { .. } => "on memory",
        Member::Style { .. } => "style",
        _ => return None,
    })
}

/// The code line of what `span` holds in `source`.
fn line_at(source: &str, view: &str, kind: &str, span: Span) -> CodeLine {
    let start = span.start as usize;
    let (line, column) = line_col(source, start);
    let text = source
        .get(start..span.end as usize)
        .and_then(|t| t.lines().next())
        .unwrap_or("")
        .trim_end()
        .to_string();
    CodeLine {
        view: view.to_string(),
        kind: kind.to_string(),
        text,
        line: i64::try_from(line).unwrap_or(0),
        column: i64::try_from(column).unwrap_or(0),
    }
}

impl Inspector {
    /// Writes an empty handler for the event `name` of the selected element,
    /// `name => {}`, last in its `#[ ]`: one edit, checked. Answers where
    /// the handler is written, for the editor to open there.
    ///
    /// # Errors
    ///
    /// When the element has that handler already, has no such event, or the
    /// edit cannot be made.
    pub fn add_handler(&self, editor: &Editor, name: &str) -> Result<(String, i64, i64), Refused> {
        let lang = editor.language();
        let (file, element, _) = self.element(editor)?;
        let event = element
            .props
            .iter()
            .find(|p| p.name == name && p.kind == super::props::Kind::Event)
            .ok_or_else(|| {
                Refused::Nothing(words::say(
                    lang,
                    "a {element} has no `{name}` event",
                    &[
                        ("element", Arg::from(element.name.as_str())),
                        ("name", Arg::from(name)),
                    ],
                ))
            })?;
        if event.written.is_some() {
            return Err(Refused::Nothing(words::say(
                lang,
                "`{name}` has a handler already: open it in the editor",
                &[("name", Arg::from(name))],
            )));
        }
        let path = element.node.path.clone();
        let element_gone = || Refused::Edit(words::tr(lang, "the element is gone").to_owned());
        editor.apply_with(&file, |doc| {
            let index = match doc.member(&path) {
                Some(Member::Element(el)) => el.attrs.len(),
                _ => return Err(element_gone()),
            };
            let node = doc.node(&path).ok_or_else(element_gone)?;
            doc.apply(&Change::InsertAttr {
                element: node,
                index,
                source: format!("{name} => {{}}"),
            })
            .map(|_| ())
            .map_err(|e| Refused::Edit(e.to_string()))
        })?;
        self.host.refresh();
        // Where it was written, in the file as it is now.
        let doc = Document::new(editor.read(&file)?).map_err(|e| Refused::Edit(e.to_string()))?;
        let at = match doc.member(&path) {
            Some(Member::Element(el)) => el
                .attrs
                .iter()
                .find(|a| a.name.as_str() == name)
                .map(|a| a.span.start as usize),
            _ => None,
        }
        .ok_or_else(|| {
            Refused::Edit(words::tr(lang, "the handler is not where it was written").to_owned())
        })?;
        let (line, column) = line_col(doc.source(), at);
        Ok((
            file,
            i64::try_from(line).unwrap_or(0),
            i64::try_from(column).unwrap_or(0),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_strip_lists_what_has_no_visual_form_in_written_order() {
        let source = "\
use kit as k

type Row = { name: Str }

View List(rows: List<Row>) {
    inject Theme as t
    var open = false
    let shown = rows.filter(r => r.name != \"\")
    on change(open) => {}
    Column {
        Text(\"rows\")
    }
}

fn label(r: Row) -> Str => r.name
";
        let lines = code_lines(source).unwrap();
        let kinds: Vec<(&str, &str)> = lines
            .iter()
            .map(|l| (l.view.as_str(), l.kind.as_str()))
            .collect();
        assert_eq!(
            kinds,
            [
                ("", "use"),
                ("", "type"),
                ("", "fn"),
                ("List", "inject"),
                ("List", "var"),
                ("List", "let"),
                ("List", "on change"),
            ]
        );
        let var = &lines[4];
        assert_eq!(
            (var.text.as_str(), var.line, var.column),
            ("var open = false", 7, 5)
        );
    }

    #[test]
    fn a_file_that_does_not_parse_lists_nothing() {
        assert!(code_lines("View A( {").is_err());
    }
}
