//! Checking the pieces of source an edit is handed: each must be exactly one
//! of what the edit puts in, read the way the parser reads it there.
//!
//! A piece is parsed inside a small view that puts it where it will go (a
//! value after an attribute's `:`, an attribute in a `#[ ]`, a member in a
//! body), so text that would close a bracket early, add a second attribute or
//! comment out what follows is refused before the file is touched.

use super::error::{EditError, SourceKind, SourceProblem};
use crate::lexer::{Piece, Token, Trivia, lex_with_trivia};
use crate::parser::ast::{Attr, AttrKind, ElementNode, Expr, Member};
use crate::parser::{ParsedFile, parse};
use crate::symbol::Symbol;

/// The view a piece is parsed in.
const VIEW: &str = "__Edit";

fn refuse(kind: SourceKind, problem: SourceProblem) -> EditError {
    EditError::Source { kind, problem }
}

/// Whether `text` has tokens, and whether it ends with a comment.
fn shape(text: &str, kind: SourceKind) -> Result<bool, EditError> {
    let lexed = lex_with_trivia(text);
    if let Some(error) = lexed.errors.first() {
        return Err(refuse(kind, SourceProblem::DoesNotParse(error.headline())));
    }
    let mut last = None;
    for (piece, _) in &lexed.pieces {
        match piece {
            Piece::Trivia(Trivia::Newlines(_)) => {}
            Piece::Trivia(Trivia::LineComment(_)) => last = Some(true),
            Piece::Token(_) => last = Some(false),
        }
    }
    let has_tokens = lexed
        .pieces
        .iter()
        .any(|(p, _)| matches!(p, Piece::Token(_)));
    if !has_tokens {
        return Err(refuse(kind, SourceProblem::Empty));
    }
    Ok(last == Some(true))
}

/// Parses `wrapped`, the piece inside its view, down to that view's one
/// member.
fn the_member(wrapped: &str, kind: SourceKind) -> Result<Member, EditError> {
    let ParsedFile { views, errors, .. } = parse(wrapped);
    if let Some(error) = errors.first() {
        return Err(refuse(kind, SourceProblem::DoesNotParse(error.headline())));
    }
    let mut views = views.into_iter();
    let (Some(view), None) = (views.next(), views.next()) else {
        return Err(refuse(kind, SourceProblem::NotOne));
    };
    let mut body = view.body.into_iter();
    match (body.next(), body.next()) {
        (Some(member), None) => Ok(member),
        _ => Err(refuse(kind, SourceProblem::NotOne)),
    }
}

/// The one attribute of an element `__Edit #[…]` holding the piece.
fn the_attr(wrapped: &str, kind: SourceKind) -> Result<Attr, EditError> {
    let Member::Element(element) = the_member(wrapped, kind)? else {
        return Err(refuse(kind, SourceProblem::NotOne));
    };
    let ElementNode {
        content,
        attrs,
        action,
        children,
        anchor_name,
        ..
    } = element;
    let mut attrs = attrs.into_iter();
    match (attrs.next(), attrs.next()) {
        (Some(attr), None)
            if content.is_empty()
                && action.is_none()
                && children.is_empty()
                && anchor_name.is_none() =>
        {
            Ok(attr)
        }
        _ => Err(refuse(kind, SourceProblem::NotOne)),
    }
}

/// A value, as it would be read after an attribute's `:`.
pub(super) fn value(text: &str) -> Result<Expr, EditError> {
    let kind = SourceKind::Value;
    if shape(text, kind)? {
        return Err(refuse(kind, SourceProblem::EndsInComment));
    }
    let attr = the_attr(
        &format!("View {VIEW}() {{\n{VIEW} #[__value: {text}\n]\n}}\n"),
        kind,
    )?;
    match attr.kind {
        AttrKind::Prop { value } if attr.axis.is_none() => Ok(value),
        _ => Err(refuse(kind, SourceProblem::NotOne)),
    }
}

/// One attribute, and whether it ends with a comment.
pub(super) fn attr(text: &str) -> Result<(Attr, bool), EditError> {
    let kind = SourceKind::Attr;
    let ends_in_comment = shape(text, kind)?;
    // A comma after it would be a second one once it is put in a list.
    let last_token = lex_with_trivia(text)
        .pieces
        .into_iter()
        .rev()
        .find_map(|(piece, _)| match piece {
            Piece::Token(token) => Some(token),
            Piece::Trivia(_) => None,
        });
    if matches!(last_token, Some(Token::Comma)) {
        return Err(refuse(kind, SourceProblem::NotOne));
    }
    let attr = the_attr(&format!("View {VIEW}() {{\n{VIEW} #[{text}\n]\n}}\n"), kind)?;
    Ok((attr, ends_in_comment))
}

/// One member, and whether it ends with a comment.
pub(super) fn member(text: &str) -> Result<(Member, bool), EditError> {
    let kind = SourceKind::Member;
    let ends_in_comment = shape(text, kind)?;
    let member = the_member(&format!("View {VIEW}() {{\n{text}\n}}\n"), kind)?;
    Ok((member, ends_in_comment))
}

/// An element written with no children and no action, to wrap members in.
pub(super) fn wrapper(text: &str) -> Result<ElementNode, EditError> {
    let kind = SourceKind::Wrapper;
    if shape(text, kind)? {
        return Err(refuse(kind, SourceProblem::EndsInComment));
    }
    let member = the_member(&format!("View {VIEW}() {{\n{text} {{\n}}\n}}\n"), kind)?;
    match member {
        Member::Element(element)
            if element.children.is_empty()
                && element.action.is_none()
                && !super::blocks::has_state_blocks(&element) =>
        {
            Ok(element)
        }
        _ => Err(refuse(kind, SourceProblem::NotOne)),
    }
}

/// An attribute's name, `p` or `translate.y`: the name and the axis.
pub(super) fn attr_name(text: &str) -> Result<(Symbol, Option<Symbol>), EditError> {
    let kind = SourceKind::AttrName;
    let attr = the_attr(
        &format!("View {VIEW}() {{\n{VIEW} #[{text}: 0]\n}}\n"),
        kind,
    )?;
    let written = match &attr.axis {
        Some(axis) => format!("{}.{}", attr.name.as_str(), axis.as_str()),
        None => attr.name.as_str().to_string(),
    };
    if written != text || !matches!(attr.kind, AttrKind::Prop { .. }) {
        return Err(refuse(kind, SourceProblem::NotOne));
    }
    Ok((attr.name, attr.axis))
}

/// A style to spread, by its name (`card`, `kit.card`): the expression
/// `..name` spreads.
pub(super) fn style(text: &str) -> Result<Expr, EditError> {
    let kind = SourceKind::Style;
    if shape(text, kind)? {
        return Err(refuse(kind, SourceProblem::EndsInComment));
    }
    let attr = the_attr(
        &format!("View {VIEW}() {{\n{VIEW} #[..{text}\n]\n}}\n"),
        kind,
    )?;
    match attr.kind {
        AttrKind::Spread { value } if is_name(&value) => Ok(value),
        _ => Err(refuse(kind, SourceProblem::NotOne)),
    }
}

/// Whether `expr` is a name, or a name of a name (`kit.card`).
fn is_name(expr: &Expr) -> bool {
    match expr {
        Expr::Ident(..) => true,
        Expr::Member { base, .. } => is_name(base),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problem(result: Result<impl std::fmt::Debug, EditError>) -> SourceProblem {
        match result {
            Err(EditError::Source { problem, .. }) => problem,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn a_value_is_one_expression_and_nothing_after_it() {
        assert!(value("12").is_ok());
        assert!(value("(vertical: 24, horizontal: 28)").is_ok());
        assert!(value("x => {\n    // a comment inside is fine\n    go()\n}").is_ok());
        assert_eq!(problem(value("1, q: 2")), SourceProblem::NotOne);
        assert_eq!(problem(value("1 // gone")), SourceProblem::EndsInComment);
        assert_eq!(problem(value("  ")), SourceProblem::Empty);
        assert!(matches!(
            problem(value("1 +")),
            SourceProblem::DoesNotParse(_)
        ));
        assert!(matches!(
            problem(value("1] Text(\"x\") #[a: 2")),
            SourceProblem::DoesNotParse(_) | SourceProblem::NotOne
        ));
    }

    #[test]
    fn an_attribute_a_member_and_a_wrapper_are_one_each() {
        assert!(attr("tap => go()").is_ok());
        assert!(attr("// why\np: 8 // t").unwrap().1);
        assert_eq!(problem(attr("p: 8,")), SourceProblem::NotOne);
        assert_eq!(problem(attr("a: 1, b: 2")), SourceProblem::NotOne);
        assert!(member("// lead\nText(\"x\") #[p: 1] // t").unwrap().1);
        assert_eq!(
            problem(member("Text(\"a\") Text(\"b\")")),
            SourceProblem::NotOne
        );
        assert!(wrapper("Row #[gap: 8]").is_ok());
        assert!(matches!(
            problem(wrapper("Row { Text(\"a\") }")),
            SourceProblem::NotOne | SourceProblem::DoesNotParse(_)
        ));
        assert!(matches!(
            problem(wrapper("Button(\"x\") => go()")),
            SourceProblem::NotOne | SourceProblem::DoesNotParse(_)
        ));
    }

    #[test]
    fn names_are_names() {
        assert_eq!(
            attr_name("translate.y").unwrap(),
            (Symbol::intern("translate"), Some(Symbol::intern("y")))
        );
        assert_eq!(problem(attr_name("p: 1, q")), SourceProblem::NotOne);
        assert!(style("kit.card").is_ok());
        assert_eq!(problem(style("card()")), SourceProblem::NotOne);
    }
}
