//! The language features Glowjar asks of the server over the channel since
//! 1.1 (RFC-0079 §6): the protocol's own requests, answered from the same
//! handlers as the editor's, for the editor's documents and for those
//! Glowjar edits itself.

use lsp_server::ErrorCode;
use lsp_types::request::{
    Completion, Formatting, GotoDefinition, HoverRequest, Request as _, SignatureHelpRequest,
};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::capabilities;
use crate::state::document::DocumentStore;
use crate::state::project::ProjectCache;

/// Why a request was not answered: its error code and message.
pub type Refusal = (i32, String);

fn params<P: DeserializeOwned>(method: &str, value: Value) -> Result<P, Refusal> {
    serde_json::from_value(value).map_err(|e| {
        (
            ErrorCode::InvalidParams as i32,
            format!("Invalid params for method {method}: {e}"),
        )
    })
}

fn result(value: impl serde::Serialize) -> Result<Value, Refusal> {
    serde_json::to_value(value).map_err(|e| (ErrorCode::InternalError as i32, e.to_string()))
}

/// The answer to `method` with `value` as its parameters, or `None` when
/// `method` is not one of [`LANGUAGE_REQUESTS`].
///
/// [`LANGUAGE_REQUESTS`]: byld_channel::methods::LANGUAGE_REQUESTS
pub fn answer(
    method: &str,
    value: Value,
    documents: &DocumentStore,
    projects: &ProjectCache,
) -> Option<Result<Value, Refusal>> {
    let answered = match method {
        Completion::METHOD => params::<lsp_types::CompletionParams>(method, value).and_then(|p| {
            let at = p.text_document_position;
            result(documents.get(&at.text_document.uri).and_then(|doc| {
                capabilities::completion::handle_completion(
                    &doc,
                    at.position,
                    &projects.views_of(&doc),
                )
            }))
        }),
        HoverRequest::METHOD => params::<lsp_types::HoverParams>(method, value).and_then(|p| {
            let at = p.text_document_position_params;
            result(documents.get(&at.text_document.uri).and_then(|doc| {
                capabilities::hover::handle_hover(&doc, at.position, &projects.views_of(&doc))
            }))
        }),
        GotoDefinition::METHOD => params::<lsp_types::GotoDefinitionParams>(method, value)
            .and_then(|p| {
                let at = p.text_document_position_params;
                result(documents.get(&at.text_document.uri).and_then(|doc| {
                    capabilities::definition::handle_definition(
                        &doc,
                        at.position,
                        &projects.views_of(&doc),
                    )
                }))
            }),
        SignatureHelpRequest::METHOD => params::<lsp_types::SignatureHelpParams>(method, value)
            .and_then(|p| {
                let at = p.text_document_position_params;
                result(documents.get(&at.text_document.uri).and_then(|doc| {
                    let workspace = projects.workspace(&doc, documents);
                    capabilities::signature_help::handle_signature_help(
                        &workspace,
                        at.position,
                        &projects.views_of(&doc),
                    )
                }))
            }),
        Formatting::METHOD => params::<lsp_types::DocumentFormattingParams>(method, value)
            .and_then(|p| {
                result(
                    documents.get(&p.text_document.uri).and_then(|doc| {
                        capabilities::formatting::handle_formatting(&doc, &p.options)
                    }),
                )
            }),
        _ => return None,
    };
    Some(answered)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const MAIN: &str = "View Main() {\n    Text(\"hi\")\n}\n";

    fn store() -> (DocumentStore, lsp_types::Uri) {
        let documents = DocumentStore::new();
        let uri: lsp_types::Uri = "file:///jar/src/main.byd".parse().unwrap();
        documents.insert(uri.clone(), Some(1), MAIN.to_string());
        (documents, uri)
    }

    #[test]
    fn every_language_request_of_the_channel_is_answered() {
        let (documents, uri) = store();
        let projects = ProjectCache::new();
        let at = json!({ "textDocument": { "uri": uri.as_str() }, "position": { "line": 1, "character": 6 } });
        for method in byld_channel::methods::LANGUAGE_REQUESTS {
            let value = if method == Formatting::METHOD {
                json!({ "textDocument": { "uri": uri.as_str() }, "options": { "tabSize": 4, "insertSpaces": true } })
            } else {
                at.clone()
            };
            let answered = answer(method, value, &documents, &projects);
            assert!(matches!(answered, Some(Ok(_))), "{method}: {answered:?}");
        }
        let hover = answer(HoverRequest::METHOD, at, &documents, &projects)
            .unwrap()
            .unwrap();
        assert!(hover.to_string().contains("Text"), "{hover}");
    }

    #[test]
    fn a_request_that_does_not_read_is_refused_and_another_method_is_not_one() {
        let (documents, _) = store();
        let projects = ProjectCache::new();
        let refused = answer(
            Completion::METHOD,
            json!({ "nothing": 1 }),
            &documents,
            &projects,
        );
        assert!(matches!(refused, Some(Err((code, _))) if code == ErrorCode::InvalidParams as i32));
        assert!(answer("textDocument/rename", json!({}), &documents, &projects).is_none());
    }
}
