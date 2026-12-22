//! What the editor's `initialize` says about Glowjar: what the editor can
//! do, the folders of its workspace, and the plugin's options.
//!
//! The plugins pass their options as `initializationOptions`:
//!
//! ```json
//! { "glowjar": { "path": "/usr/local/bin/glowjar", "cursor": true, "reveal": true } }
//! ```
//!
//! `path` is the `byld.glowjar.path` setting (empty for a search), and
//! `cursor` and `reveal` say the plugin sends `byld/cursor` and handles
//! `byld/reveal`. `"channel": false` keeps the endpoint closed. An editor
//! with no plugin sends none of it, and gets the channel with what its
//! standard capabilities allow.

use std::path::PathBuf;

use byld_channel::methods::EditorInfo;
use lsp_types::InitializeParams;
use serde_json::Value;

/// What the server needs to know to serve Glowjar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Setup {
    /// The editor and what it can do.
    pub editor: EditorInfo,
    /// The folders of its workspace, canonical where they exist.
    pub roots: Vec<PathBuf>,
    /// Where the plugin says Glowjar is, when its setting names a path.
    pub glowjar_path: Option<PathBuf>,
    /// Whether to open the endpoint at all.
    pub channel: bool,
}

impl Setup {
    /// What `params` says.
    #[must_use]
    pub fn from_params(params: &InitializeParams) -> Self {
        let capabilities = &params.capabilities;
        let options = params
            .initialization_options
            .as_ref()
            .and_then(|o| o.get("glowjar"));
        let flag = |name: &str| options.and_then(|o| o.get(name)).and_then(Value::as_bool);
        let editor = EditorInfo {
            name: params
                .client_info
                .as_ref()
                .map(|c| c.name.clone())
                .unwrap_or_default(),
            version: params
                .client_info
                .as_ref()
                .and_then(|c| c.version.clone())
                .unwrap_or_default(),
            apply_edit: capabilities
                .workspace
                .as_ref()
                .and_then(|w| w.apply_edit)
                .unwrap_or(false),
            show_document: capabilities
                .window
                .as_ref()
                .and_then(|w| w.show_document.as_ref())
                .is_some_and(|s| s.support),
            cursor: flag("cursor").unwrap_or(false),
            reveal: flag("reveal").unwrap_or(false),
        };
        Self {
            editor,
            roots: roots(params),
            glowjar_path: options.and_then(path_option),
            channel: flag("channel").unwrap_or(true),
        }
    }

    /// Takes the path the editor's settings give Glowjar now, from a
    /// `workspace/didChangeConfiguration`: `{ "byld": { "glowjar": { "path": … } } }`.
    pub fn configure(&mut self, settings: &Value) {
        let glowjar = settings
            .get("byld")
            .and_then(|b| b.get("glowjar"))
            .or_else(|| settings.get("glowjar"));
        if let Some(glowjar) = glowjar {
            self.glowjar_path = path_option(glowjar);
        }
    }
}

/// The `path` option, when it names one.
fn path_option(options: &Value) -> Option<PathBuf> {
    options
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
}

/// The workspace's folders: its `workspaceFolders`, else its `rootUri`, as
/// paths, canonical where they exist.
#[allow(deprecated)]
fn roots(params: &InitializeParams) -> Vec<PathBuf> {
    let uris: Vec<&lsp_types::Uri> = match &params.workspace_folders {
        Some(folders) if !folders.is_empty() => folders.iter().map(|f| &f.uri).collect(),
        _ => params.root_uri.iter().collect(),
    };
    uris.into_iter()
        .filter_map(byld_channel::text::path_of)
        .map(|p| p.canonicalize().unwrap_or(p))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(json: Value) -> InitializeParams {
        serde_json::from_value(json).unwrap()
    }

    /// An absolute path on this system that does not exist, with its URI.
    fn nowhere(name: &str) -> (PathBuf, lsp_types::Uri) {
        let path = std::env::temp_dir().join("byld-nowhere").join(name);
        let uri = byld_channel::text::uri_of(&path).unwrap();
        (path, uri)
    }

    #[test]
    fn a_plain_editor_gets_what_its_capabilities_allow() {
        let (shop, uri) = nowhere("shop");
        let setup = Setup::from_params(&params(serde_json::json!({
            "capabilities": {
                "workspace": { "applyEdit": true },
                "window": { "showDocument": { "support": true } }
            },
            "clientInfo": { "name": "Neovim", "version": "0.11" },
            "rootUri": uri
        })));
        assert!(setup.channel);
        assert!(setup.editor.apply_edit && setup.editor.show_document);
        assert!(!setup.editor.cursor && !setup.editor.reveal);
        assert_eq!(setup.editor.name, "Neovim");
        assert_eq!(setup.roots, vec![shop]);
        assert_eq!(setup.glowjar_path, None);
    }

    #[test]
    fn the_plugins_options_are_read_and_a_setting_changes_the_path() {
        let ((a, a_uri), (b, b_uri)) = (nowhere("a"), nowhere("b"));
        let mut setup = Setup::from_params(&params(serde_json::json!({
            "capabilities": {},
            "initializationOptions": {
                "glowjar": { "path": "/opt/glowjar", "cursor": true, "reveal": true }
            },
            "workspaceFolders": [
                { "uri": a_uri, "name": "a" },
                { "uri": b_uri, "name": "b" }
            ]
        })));
        assert!(setup.editor.cursor && setup.editor.reveal);
        assert!(!setup.editor.apply_edit);
        assert_eq!(setup.glowjar_path, Some(PathBuf::from("/opt/glowjar")));
        assert_eq!(setup.roots, vec![a, b]);
        setup.configure(&serde_json::json!({ "byld": { "glowjar": { "path": "  " } } }));
        assert_eq!(setup.glowjar_path, None);
        setup.configure(&serde_json::json!({ "byld": { "lsp": {} } }));
        assert_eq!(setup.glowjar_path, None);
        let closed = Setup::from_params(&params(serde_json::json!({
            "capabilities": {},
            "initializationOptions": { "glowjar": { "channel": false } }
        })));
        assert!(!closed.channel);
    }
}
