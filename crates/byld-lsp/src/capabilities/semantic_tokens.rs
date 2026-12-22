//! Semantic tokens capability for rich AST-based syntax highlighting.

use byard_compiler::highlight;
use lsp_types::{
    SemanticToken, SemanticTokenModifier, SemanticTokenType, SemanticTokens, SemanticTokensLegend,
    SemanticTokensResult,
};

use crate::state::document::Document;

/// Returns the semantic tokens legend describing available token types and modifiers.
#[must_use]
pub fn get_legend() -> SemanticTokensLegend {
    SemanticTokensLegend {
        token_types: vec![
            SemanticTokenType::KEYWORD,  // 0
            SemanticTokenType::TYPE,     // 1
            SemanticTokenType::FUNCTION, // 2
            SemanticTokenType::VARIABLE, // 3
            SemanticTokenType::PROPERTY, // 4
            SemanticTokenType::STRING,   // 5
            SemanticTokenType::NUMBER,   // 6
            SemanticTokenType::OPERATOR, // 7
            SemanticTokenType::COMMENT,  // 8
            SemanticTokenType::CLASS,    // 9
            SemanticTokenType::EVENT,    // 10
        ],
        token_modifiers: vec![
            SemanticTokenModifier::DECLARATION,
            SemanticTokenModifier::READONLY,
        ],
    }
}

/// Handles `textDocument/semanticTokens/full` request.
#[must_use]
pub fn handle_semantic_tokens(doc: &Document) -> Option<SemanticTokensResult> {
    // The walk is the compiler's, shared with Glowjar's code view, so an
    // editor and Glowjar colour a file the same way. It comes sorted.
    let raw_tokens = highlight::semantic(&doc.parsed, &doc.content);

    // Convert raw tokens into relative LSP SemanticTokens
    let mut lsp_tokens = Vec::with_capacity(raw_tokens.len());
    let mut prev_line = 0;
    let mut prev_char = 0;

    for token in raw_tokens {
        let pos = doc
            .line_index
            .offset_to_position(&doc.content, token.span.start as usize);
        let len = token.span.end.saturating_sub(token.span.start);

        let delta_line = pos.line - prev_line;
        let delta_start = if delta_line == 0 {
            pos.character.saturating_sub(prev_char)
        } else {
            pos.character
        };

        lsp_tokens.push(SemanticToken {
            delta_line,
            delta_start,
            length: len,
            token_type: token.kind.index(),
            token_modifiers_bitset: token.modifiers.bits(),
        });

        prev_line = pos.line;
        prev_char = pos.character;
    }

    Some(SemanticTokensResult::Tokens(SemanticTokens {
        result_id: None,
        data: lsp_tokens,
    }))
}
