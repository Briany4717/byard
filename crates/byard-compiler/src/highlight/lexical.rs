//! The highlights the lexer alone can give: keywords, literals, comments and
//! operators, for a file that parses or not.

use crate::Token;
use crate::lexer::{Piece, Trivia, lex_with_trivia};

use super::{Highlight, Kind, Modifiers};

/// The words that are keywords only where the grammar expects them. The lexer
/// reads them as names, so a program may still call a field `on`; here they
/// are coloured as the keywords they nearly always are. The semantic layer
/// paints a name that is really a variable or a field over this.
const CONTEXTUAL: [&str; 22] = [
    "true", "false", "none", "if", "return", "on", "every", "after", "type", "enum", "context",
    "provide", "private", "bind", "match", "ok", "err", "each", "done", "preview", "answer",
    "route",
];

/// The lexical highlights of `source`, in source order, one per token or
/// comment that has a colour of its own. A name that is not a keyword has
/// none; a piece the lexer could not read is skipped, as the parser skips it.
#[must_use]
pub fn lexical(source: &str) -> Vec<Highlight> {
    let file = lex_with_trivia(source);
    let mut out = Vec::with_capacity(file.pieces.len());
    for (piece, span) in &file.pieces {
        let kind = match piece {
            Piece::Trivia(Trivia::LineComment(_)) => Some(Kind::Comment),
            Piece::Trivia(Trivia::Newlines(_)) => None,
            Piece::Token(token) => token_kind(token),
        };
        if let Some(kind) = kind {
            out.push(Highlight {
                span: *span,
                kind,
                modifiers: Modifiers::NONE,
            });
        }
    }
    out
}

/// What a token is, or `None` for a name that is no keyword.
///
/// Every token is named, with no catch-all, so a new one has to say here what
/// it is.
pub(crate) fn token_kind(token: &Token) -> Option<Kind> {
    match token {
        Token::View
        | Token::Var
        | Token::Let
        | Token::Fn
        | Token::Inject
        | Token::As
        | Token::For
        | Token::In
        | Token::When
        | Token::Else
        | Token::Style
        | Token::Untrack
        | Token::With
        | Token::Merge
        | Token::Use => Some(Kind::Keyword),
        Token::Ident(name) => CONTEXTUAL.contains(&name.as_str()).then_some(Kind::Keyword),
        Token::AngleLit(_)
        | Token::DurationLit(_)
        | Token::PercentLit(_)
        | Token::FloatLit(_)
        | Token::IntLit(_) => Some(Kind::Number),
        Token::StrLit => Some(Kind::String),
        Token::LParen
        | Token::RParen
        | Token::LBrace
        | Token::RBrace
        | Token::LBrack
        | Token::RBracket
        | Token::HashBracket
        | Token::Comma
        | Token::Colon
        | Token::Dot
        | Token::DotDot
        | Token::Arrow
        | Token::ThinArrow
        | Token::Eq
        | Token::PlusEq
        | Token::MinusEq
        | Token::PlusPlus
        | Token::MinusMinus
        | Token::Lt
        | Token::Gt
        | Token::Pipe
        | Token::Question
        | Token::QuestionQuestion
        | Token::Minus
        | Token::Plus
        | Token::QuestionDot
        | Token::Star
        | Token::Slash
        | Token::Percent
        | Token::EqEq
        | Token::BangEq
        | Token::Bang
        | Token::LtEq
        | Token::GtEq
        | Token::AmpAmp
        | Token::PipePipe => Some(Kind::Operator),
    }
}
