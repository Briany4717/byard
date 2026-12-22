//! `textDocument/signatureHelp`: the parameters of the call the cursor is in,
//! with the one being written marked.
//!
//! The call is found in the tokens, not the syntax tree, because the tree of
//! a call being typed (`Tile("a", `) is one the parser could not build. Its
//! callee is then resolved like any other name: a view or a function of the
//! project or of a package, a function of the enclosing view's body, or an
//! intrinsic, whose entry in the catalogue (RFC-0005) is what is shown.
//!
//! Inside an attribute list, `#[tone: `, the parameter named by the label
//! being written is the active one: a user view's attributes are its
//! parameters, and an intrinsic's are its properties.

use byard_compiler::diagnostics::Span;
use byard_compiler::interp::intrinsics::{self, PropType};
use byard_compiler::parser::ast::{Member, Param, ViewDecl};
use byard_compiler::resolve::ViewDeclaration;
use byard_compiler::{Symbol, Token};
use lsp_types::{
    Documentation, MarkupContent, MarkupKind, ParameterInformation, ParameterLabel, Position,
    SignatureHelp, SignatureInformation,
};

use super::hover::intrinsic_hover_docs;
use crate::semantic::index::Name;
use crate::semantic::workspace::{GlobalKind, Workspace};

/// The signature of the call around `pos` in the workspace's first file.
#[must_use]
pub fn handle_signature_help(
    workspace: &Workspace,
    pos: Position,
    declarations: &[ViewDeclaration],
) -> Option<SignatureHelp> {
    let file = workspace.view(0)?;
    let offset = file.line_index.position_to_offset(file.text, pos)?;
    let offset = u32::try_from(offset).ok()?;
    let tokens = file.tokens.all();
    let call = find_call(tokens, offset)?;
    let (signature, params) = match call.kind {
        CallKind::Arguments => {
            super::controllers::signature(file, call.callee.span.start, &call.callee.name)
                .or_else(|| callee_signature(declarations, workspace, &call, offset))?
        }
        CallKind::Attributes => {
            let label = call.label.as_ref()?;
            match user_signature(workspace, &call, offset) {
                Some(found) => found,
                None => attribute_signature(declarations, &call.callee.name, label)?,
            }
        }
    };
    let active = match call.kind {
        CallKind::Attributes => call
            .label
            .as_ref()
            .and_then(|label| params.iter().position(|name| name == label)),
        CallKind::Arguments => call.active_param(&params),
    };
    let active = active.and_then(|n| u32::try_from(n).ok());
    Some(SignatureHelp {
        signatures: vec![SignatureInformation {
            active_parameter: active,
            ..signature
        }],
        active_signature: Some(0),
        active_parameter: active,
    })
}

/// Whether the cursor is in a call's arguments or an element's attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallKind {
    /// `Name(…`
    Arguments,
    /// `Name #[…` or `Name(…) #[…`
    Attributes,
}

/// The callee as written: `Tile`, or `m.Card`.
#[derive(Debug)]
struct Callee {
    qualifier: Option<Symbol>,
    name: Symbol,
    /// Where its name is written.
    span: Span,
}

/// The call the cursor is in, read off the tokens.
#[derive(Debug)]
struct Call {
    kind: CallKind,
    callee: Callee,
    /// The labels of the arguments before the one being written.
    labels_before: Vec<Symbol>,
    /// How many of the arguments before the one being written have no label.
    positional_before: usize,
    /// The label of the argument being written, when the cursor is past its
    /// `:`.
    label: Option<Symbol>,
}

impl Call {
    /// The parameter, of those named `params` in order, that the argument
    /// being written gives a value to: the one its label names, or else the
    /// next one no label before it has named, counting the arguments without
    /// a label.
    fn active_param(&self, params: &[Symbol]) -> Option<usize> {
        if let Some(label) = &self.label {
            return params.iter().position(|name| name == label);
        }
        params
            .iter()
            .enumerate()
            .filter(|(_, name)| !self.labels_before.contains(name))
            .nth(self.positional_before)
            .map(|(n, _)| n)
    }
}

/// The innermost call or attribute list the cursor at `offset` is in. A
/// block, `{`, ends the search: a call outside a lambda's or a children
/// block's braces is not the one being written.
fn find_call(tokens: &[(Token, Span)], offset: u32) -> Option<Call> {
    // The tokens before the cursor: one the cursor is inside counts, so that
    // `Tile(lab|` is still the argument `lab`.
    let before = tokens.partition_point(|(_, span)| span.start < offset);
    let mut closers = 0usize;
    for at in (0..before).rev() {
        match &tokens[at].0 {
            Token::RParen | Token::RBracket | Token::RBrace => closers += 1,
            Token::LBrace if closers == 0 => return None,
            Token::LParen | Token::LBrack | Token::HashBracket | Token::LBrace if closers > 0 => {
                closers -= 1;
            }
            Token::LParen => {
                if let Some(callee) = callee_before(tokens, at) {
                    return Some(read_arguments(
                        tokens,
                        at,
                        before,
                        CallKind::Arguments,
                        callee,
                    ));
                }
                // A tuple or a grouping: the call, if any, is further out.
            }
            Token::HashBracket => {
                let callee = element_before(tokens, at)?;
                return Some(read_arguments(
                    tokens,
                    at,
                    before,
                    CallKind::Attributes,
                    callee,
                ));
            }
            _ => {}
        }
    }
    None
}

/// The name a call's `(` at `open` follows: `Tile`, `m.Card`. `None` for a
/// `(` that follows no name, and for a method of a value, `items.map(`,
/// whose receiver is not a package.
fn callee_before(tokens: &[(Token, Span)], open: usize) -> Option<Callee> {
    let name_at = open.checked_sub(1)?;
    let (Token::Ident(name), span) = &tokens[name_at] else {
        return None;
    };
    let mut callee = Callee {
        qualifier: None,
        name: name.clone(),
        span: *span,
    };
    if let Some(dot) = name_at.checked_sub(1)
        && matches!(tokens[dot].0, Token::Dot)
    {
        let (Some(Token::Ident(qualifier)), Some(before_qualifier)) =
            (dot.checked_sub(1).map(|n| &tokens[n].0), dot.checked_sub(1))
        else {
            return None;
        };
        // `a.b.c(`: a member of a member, never a package's view or function.
        if before_qualifier
            .checked_sub(1)
            .is_some_and(|n| matches!(tokens[n].0, Token::Dot | Token::QuestionDot))
        {
            return None;
        }
        callee.qualifier = Some(qualifier.clone());
    }
    Some(callee)
}

/// The element an attribute list at `open` belongs to: the name right before
/// it, `Spacer #[`, or the name before the content arguments, `Text("a") #[`.
fn element_before(tokens: &[(Token, Span)], open: usize) -> Option<Callee> {
    let last = open.checked_sub(1)?;
    match tokens[last].0 {
        Token::RParen => {
            let mut depth = 0usize;
            for at in (0..=last).rev() {
                match tokens[at].0 {
                    Token::RParen => depth += 1,
                    Token::LParen => {
                        depth -= 1;
                        if depth == 0 {
                            return callee_before(tokens, at);
                        }
                    }
                    _ => {}
                }
            }
            None
        }
        Token::Ident(_) => callee_before(tokens, open),
        _ => None,
    }
}

/// What has been written of the arguments of the call opened at `open`, up
/// to the token before `end`.
fn read_arguments(
    tokens: &[(Token, Span)],
    open: usize,
    end: usize,
    kind: CallKind,
    callee: Callee,
) -> Call {
    let mut call = Call {
        kind,
        callee,
        labels_before: Vec::new(),
        positional_before: 0,
        label: None,
    };
    let mut depth = 0usize;
    // Where the argument being read starts.
    let mut start = open + 1;
    for at in open + 1..end {
        match tokens[at].0 {
            Token::LParen | Token::LBrack | Token::HashBracket | Token::LBrace => depth += 1,
            Token::RParen | Token::RBracket | Token::RBrace => depth = depth.saturating_sub(1),
            Token::Comma if depth == 0 => {
                match label_of(tokens, start, at) {
                    Some(label) => call.labels_before.push(label),
                    None => call.positional_before += 1,
                }
                start = at + 1;
            }
            _ => {}
        }
    }
    call.label = label_of(tokens, start, end);
    call
}

/// The label of the argument whose tokens are `start..end`: the name of
/// `name:` when it starts with one and its `:` is among them.
fn label_of(tokens: &[(Token, Span)], start: usize, end: usize) -> Option<Symbol> {
    if start + 1 >= end {
        return None;
    }
    match (&tokens[start].0, &tokens[start + 1].0) {
        (Token::Ident(name), Token::Colon) => Some(name.clone()),
        _ => None,
    }
}

/// The signature of what the call's name stands for: a function of the
/// enclosing view, a view or a function of the program, or an intrinsic.
fn callee_signature(
    declarations: &[ViewDeclaration],
    workspace: &Workspace,
    call: &Call,
    offset: u32,
) -> Option<(SignatureInformation, Vec<Symbol>)> {
    user_signature(workspace, call, offset)
        .or_else(|| intrinsic_signature(declarations, &call.callee))
}

/// The signature of a view or function the program declares, by the name the
/// call is written with.
fn user_signature(
    workspace: &Workspace,
    call: &Call,
    offset: u32,
) -> Option<(SignatureInformation, Vec<Symbol>)> {
    let file = workspace.view(0)?;
    let callee = &call.callee;
    if callee.qualifier.is_none()
        && call.kind == CallKind::Arguments
        && let Some(found) = local_function(file.text, &file.parsed.views, &callee.name, offset)
    {
        return Some(found);
    }
    // The name as the file's own index read it, when the file parsed: that
    // knows a slot or a local function shadowing a view.
    let written = file
        .index
        .at(callee.span.start as usize)
        .filter(|o| o.span == callee.span);
    if let Some(occurrence) = written
        && !matches!(occurrence.target, crate::semantic::index::Target::Name(_))
    {
        return None;
    }
    let names = [
        Name::View {
            qualifier: callee.qualifier.clone(),
            name: callee.name.clone(),
        },
        match &callee.qualifier {
            Some(qualifier) => Name::Path {
                path: vec![qualifier.clone()],
                name: callee.name.clone(),
            },
            None => Name::Value {
                name: callee.name.clone(),
            },
        },
    ];
    for name in &names {
        let Some(key) = workspace.resolve(0, name) else {
            continue;
        };
        match key.kind {
            GlobalKind::View => {
                let (decl_file, decl) = workspace.view_decl(&key)?;
                return Some(signature(
                    decl_file.text,
                    decl.span.start,
                    &decl.name,
                    &decl.params,
                ));
            }
            GlobalKind::Function => {
                let (decl_file, decl) = workspace.fn_decl(&key)?;
                return Some(signature(
                    decl_file.text,
                    decl.span.start,
                    &decl.name,
                    &decl.params,
                ));
            }
            _ => {}
        }
    }
    None
}

/// A `fn` of the body of the view the cursor is in, named `name`.
fn local_function(
    source: &str,
    views: &[ViewDecl],
    name: &Symbol,
    offset: u32,
) -> Option<(SignatureInformation, Vec<Symbol>)> {
    let view = views
        .iter()
        .find(|v| v.span.start <= offset && offset <= v.span.end)?;
    view.body.iter().find_map(|member| match member {
        Member::Fn {
            name: declared,
            params,
            span,
            ..
        } if declared == name => Some(signature(source, span.start, name, params)),
        _ => None,
    })
}

/// A user view's or function's signature: `Tile(label: Str, tone: Int = 0)`,
/// each parameter as written, and the declaration's doc comment.
fn signature(
    source: &str,
    decl_start: u32,
    name: &Symbol,
    params: &[Param],
) -> (SignatureInformation, Vec<Symbol>) {
    let mut label = format!("{name}(");
    let mut parameters = Vec::with_capacity(params.len());
    for (n, param) in params.iter().enumerate() {
        if n > 0 {
            label.push_str(", ");
        }
        let written = source
            .get(param.span.start as usize..param.span.end as usize)
            .map_or_else(
                || param.name.to_string(),
                |text| text.split_whitespace().collect::<Vec<_>>().join(" "),
            );
        let start = utf16_len(&label);
        label.push_str(&written);
        parameters.push(ParameterInformation {
            label: ParameterLabel::LabelOffsets([start, utf16_len(&label)]),
            documentation: byard_compiler::doc::comment_above(source, param.span.start as usize)
                .map(markdown),
        });
    }
    label.push(')');
    let information = SignatureInformation {
        label,
        documentation: byard_compiler::doc::comment_above(source, decl_start as usize)
            .map(markdown),
        parameters: Some(parameters),
        active_parameter: None,
    };
    (information, params.iter().map(|p| p.name.clone()).collect())
}

/// An intrinsic's content arguments, `Text(Str)`, with its catalogue entry.
fn intrinsic_signature(
    declarations: &[ViewDeclaration],
    callee: &Callee,
) -> Option<(SignatureInformation, Vec<Symbol>)> {
    let info = intrinsics::lookup_in(declarations, callee.name.as_str())?;
    let docs = intrinsic_hover_docs(declarations, callee.name.as_str()).map(markdown);
    let mut label = format!("{}(", callee.name);
    let mut parameters = Vec::new();
    let mut names = Vec::new();
    if info.arity > 0 {
        for n in 0..info.arity {
            if n > 0 {
                label.push_str(", ");
            }
            let start = utf16_len(&label);
            label.push_str(&info.content.map_or_else(|| "_".to_string(), type_name));
            parameters.push(ParameterInformation {
                label: ParameterLabel::LabelOffsets([start, utf16_len(&label)]),
                documentation: None,
            });
            // Content is positional: it has no name a label could give.
            names.push(Symbol::intern(""));
        }
    }
    label.push(')');
    Some((
        SignatureInformation {
            label,
            documentation: docs,
            parameters: Some(parameters),
            active_parameter: None,
        },
        names,
    ))
}

/// The one property `label` of the intrinsic `element`, `color: Color`.
fn attribute_signature(
    declarations: &[ViewDeclaration],
    element: &Symbol,
    label: &Symbol,
) -> Option<(SignatureInformation, Vec<Symbol>)> {
    let info = intrinsics::lookup_in(declarations, element.as_str())?;
    let ty = info.property_type(label.as_str())?;
    let text = format!("{label}: {}", type_name(ty));
    let end = utf16_len(&text);
    Some((
        SignatureInformation {
            label: text,
            documentation: Some(markdown(format!("Property of `{element}`."))),
            parameters: Some(vec![ParameterInformation {
                label: ParameterLabel::LabelOffsets([0, end]),
                documentation: None,
            }]),
            active_parameter: None,
        },
        vec![label.clone()],
    ))
}

/// A property type as the language writes it.
fn type_name(ty: PropType) -> String {
    match ty {
        PropType::Int => "Int".to_string(),
        PropType::Float => "Float".to_string(),
        PropType::Bool => "Bool".to_string(),
        PropType::Str => "Str".to_string(),
        PropType::Color => "Color".to_string(),
        PropType::Len => "Len".to_string(),
        PropType::Typo => "Typo".to_string(),
        PropType::Enum(cases) => cases.join(" | "),
        PropType::WeightAxis => "Weight".to_string(),
        PropType::FontFamily => "Font".to_string(),
        PropType::Variations => "Variations".to_string(),
        PropType::Palette(names) => format!("({}: Color)", names.join(" | ")),
        PropType::Class => "Class".to_string(),
        PropType::Vec2 => "Vec2".to_string(),
        PropType::Angle => "Angle".to_string(),
        PropType::Fn => "Fn".to_string(),
        PropType::Spring => "Spring".to_string(),
        PropType::Screen => "Screen".to_string(),
        PropType::Exclusive => "Exclusive".to_string(),
        PropType::List => "List".to_string(),
    }
}

fn markdown(value: String) -> Documentation {
    Documentation::MarkupContent(MarkupContent {
        kind: MarkupKind::Markdown,
        value,
    })
}

/// The length of `text` in UTF-16 code units, which is how the protocol
/// measures a parameter's place in its signature's label.
fn utf16_len(text: &str) -> u32 {
    u32::try_from(text.encode_utf16().count()).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::semantic::workspace::{FileSource, PackageId, PackageSpec, WorkspaceFile};
    use crate::state::document::Document;

    const PARTS: &str = "/// A figure with its label.\nView Tile(label: Str, value: Str, tone: Int = 0, grow: Int = 1) {\n    Text(value)\n}\n";

    fn doc(name: &str, text: &str) -> Arc<Document> {
        let path = std::env::temp_dir().join("sig").join(name);
        let uri = crate::semantic::workspace::uri_of(&path).unwrap();
        Arc::new(Document::new(uri, Some(1), text.to_string()))
    }

    /// Signature help at the `|` of `text`, with `PARTS` as a second file.
    fn at_cursor(text: &str) -> Option<SignatureHelp> {
        let offset = text.find('|').unwrap();
        let text = text.replacen('|', "", 1);
        let line = text[..offset].matches('\n').count();
        let column = offset - text[..offset].rfind('\n').map_or(0, |n| n + 1);
        let main = doc("main.byd", &text);
        let parts = doc("parts.byd", PARTS);
        let ws = Workspace::new(
            vec![PackageSpec::default()],
            [main, parts]
                .into_iter()
                .map(|d| WorkspaceFile {
                    package: PackageId::ROOT,
                    source: FileSource::Open(d),
                })
                .collect(),
        );
        handle_signature_help(&ws, Position::new(line as u32, column as u32), &[])
    }

    fn active_label(help: &SignatureHelp) -> &str {
        let signature = &help.signatures[0];
        let n = help.active_parameter.unwrap() as usize;
        let ParameterLabel::LabelOffsets([start, end]) =
            signature.parameters.as_ref().unwrap()[n].label
        else {
            panic!("labels are offsets");
        };
        &signature.label[start as usize..end as usize]
    }

    #[test]
    fn a_view_call_shows_every_parameter_with_its_default() {
        let help = at_cursor("View Main() {\n    Tile(|\n}\n").unwrap();
        assert_eq!(
            help.signatures[0].label,
            "Tile(label: Str, value: Str, tone: Int = 0, grow: Int = 1)"
        );
        assert_eq!(active_label(&help), "label: Str");
        let Some(Documentation::MarkupContent(doc)) = &help.signatures[0].documentation else {
            panic!("the doc comment is shown");
        };
        assert_eq!(doc.value, "A figure with its label.");
    }

    #[test]
    fn the_argument_after_the_first_comma_is_the_second_parameter() {
        let help = at_cursor("View Main() {\n    Tile(\"Stock\", |\n}\n").unwrap();
        assert_eq!(active_label(&help), "value: Str");
    }

    #[test]
    fn a_label_names_the_active_parameter() {
        let help = at_cursor("View Main() {\n    Tile(\"a\", grow: |)\n}\n").unwrap();
        assert_eq!(active_label(&help), "grow: Int = 1");
        // A positional argument after labels fills the first one not named.
        let help = at_cursor("View Main() {\n    Tile(value: \"a\", |)\n}\n").unwrap();
        assert_eq!(active_label(&help), "label: Str");
    }

    #[test]
    fn a_nested_call_is_the_one_shown() {
        let help = at_cursor(
            "View Main() {\n    Tile(\"a\", f(1, |))\n}\nfn f(x: Int, y: Int) -> Int => x\n",
        )
        .unwrap();
        assert_eq!(help.signatures[0].label, "f(x: Int, y: Int)");
        assert_eq!(active_label(&help), "y: Int");
        // A tuple inside the arguments does not move the active parameter.
        let help = at_cursor("View Main() {\n    Tile((1, 2), |)\n}\n").unwrap();
        assert_eq!(active_label(&help), "value: Str");
    }

    #[test]
    fn an_intrinsic_shows_its_catalogue_entry() {
        let help = at_cursor("View Main() {\n    Text(|\n}\n").unwrap();
        assert_eq!(help.signatures[0].label, "Text(Str)");
        let Some(Documentation::MarkupContent(doc)) = &help.signatures[0].documentation else {
            panic!("the catalogue entry is shown");
        };
        assert!(doc.value.contains("### Intrinsic `Text`"), "{}", doc.value);
        assert!(doc.value.contains("`color`"), "{}", doc.value);
    }

    #[test]
    fn an_attribute_shows_its_property_or_parameter() {
        let help = at_cursor("View Main() {\n    Text(\"a\") #[color: |]\n}\n").unwrap();
        assert_eq!(help.signatures[0].label, "color: Color");
        let help = at_cursor("View Main() {\n    Tile(\"a\", \"b\") #[tone: |]\n}\n").unwrap();
        assert_eq!(active_label(&help), "tone: Int = 0");
    }

    #[test]
    fn nothing_is_shown_outside_a_call_or_inside_a_block() {
        assert!(at_cursor("View Main() {\n    |\n}\n").is_none());
        assert!(
            at_cursor("View Main() {\n    Button(\"a\") => {\n        |\n    }\n}\n").is_none()
        );
        assert!(at_cursor("View Main() {\n    Tile(\"a\", \"b\")|\n}\n").is_none());
    }

    #[test]
    fn a_function_of_the_view_body_is_found() {
        let help = at_cursor(
            "View Main() {\n    fn add(a: Int, b: Int) => a + b\n    Text(\"{add(1, |)}\")\n}\n",
        );
        // A call inside an interpolation is found like any other.
        assert_eq!(active_label(&help.unwrap()), "b: Int");
        let help = at_cursor(
            "View Main() {\n    fn add(a: Int, b: Int) => a + b\n    let n = add(1, |)\n}\n",
        )
        .unwrap();
        assert_eq!(active_label(&help), "b: Int");
    }
}
