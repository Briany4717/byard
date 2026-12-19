//! The controller the design canvas calls, `inject Designer as designer`
//! (RFC-0077 §7, RFC-0078): what to show, the canvas's state as it changes,
//! and the edits it writes.
//!
//! It holds the preview thread, which the canvas's native views share
//! (`App::share`), so both reach the same previews.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::canvas::edits::Editor;
use crate::canvas::{CanvasState, PreviewHost, Show, VariantSet};
use crate::controller::Failure;

/// The design canvas's controller. Cloned for every call, so what it holds
/// is shared.
#[byard::byard_controller]
#[derive(Clone)]
pub struct Designer {
    inner: Arc<Inner>,
}

struct Inner {
    host: Result<Arc<PreviewHost>, String>,
    /// The edits of the project open on the canvas, with their undo.
    editor: Mutex<Option<Arc<Editor>>>,
}

impl Designer {
    /// The controller, with a preview thread of its own.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Inner {
                host: PreviewHost::start()
                    .map(Arc::new)
                    .map_err(|e| format!("the previews cannot run: {e}")),
                editor: Mutex::new(None),
            }),
        }
    }

    /// The preview thread, for the canvas's native views, when it started.
    #[must_use]
    pub fn host(&self) -> Option<Arc<PreviewHost>> {
        self.inner.host.as_ref().ok().map(Arc::clone)
    }

    fn running(&self) -> Result<&Arc<PreviewHost>, Failure> {
        self.inner
            .host
            .as_ref()
            .map_err(|e| Failure::new("canvas", e.clone()))
    }

    /// The editor of the project at `root`, made the first time it is
    /// asked for, and again when another project is open.
    fn editor(&self, root: &str) -> Arc<Editor> {
        let mut editor = self
            .inner
            .editor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match editor.as_ref() {
            Some(e) if e.root() == Path::new(root) => Arc::clone(e),
            _ => {
                let made = Arc::new(Editor::on_disk(root));
                *editor = Some(Arc::clone(&made));
                made
            }
        }
    }

    /// Asks the canvas to look at the files again, after an edit.
    fn redraw(&self) {
        if let Ok(host) = &self.inner.host {
            host.refresh();
        }
    }
}

impl Default for Designer {
    fn default() -> Self {
        Self::new()
    }
}

#[byard::byard_controller]
impl Designer {
    /// Shows the previews of `file` of the project at `root`, each in the
    /// sizes `sizes` names (`own,wide`) and the schemes `schemes` names
    /// (`own`, `light`, `dark` or `both`), with the preview `matrix` (an
    /// address, or the empty text) in every variant, and the previews
    /// `pinned` whatever file is in focus.
    // The controller macro converts only owned arguments.
    #[allow(clippy::needless_pass_by_value)]
    fn show(
        &self,
        root: String,
        file: String,
        sizes: String,
        schemes: String,
        matrix: String,
        pinned: Vec<String>,
    ) -> Result<(), Failure> {
        let variants = VariantSet::parse(&sizes, &schemes)
            .map_err(|e| Failure::new("canvas", e.to_string()))?;
        self.running()?.show(Show {
            root: PathBuf::from(root),
            file,
            variants,
            matrix: (!matrix.is_empty()).then_some(matrix),
            pinned,
        });
        Ok(())
    }

    /// The canvas, now and each time it changes.
    fn canvas(&self) -> impl byard::Stream<Item = CanvasState> {
        let host = self.host();
        byard::feed(move |tx| async move {
            let Some(host) = host else {
                return;
            };
            let mut changes = host.changes();
            loop {
                if tx.send(host.state()).await.is_err() {
                    return;
                }
                if changes.changed().await.is_err() {
                    return;
                }
            }
        })
    }

    /// Starts the stopped preview `cell` again.
    #[allow(clippy::needless_pass_by_value)]
    fn restart(&self, cell: String) -> Result<(), Failure> {
        self.running()?.restart(&cell);
        Ok(())
    }

    /// Writes the made-up preview of `view` in `file` of the project at
    /// `root` into the file, after the view, as a `preview` block.
    #[allow(clippy::needless_pass_by_value)]
    fn write_preview(&self, root: String, file: String, view: String) -> Result<(), Failure> {
        let editor = self.editor(&root);
        crate::canvas::edits::write_made_up_preview(&editor, &file, &view)
            .map_err(|e| Failure::new("edit", e.to_string()))?;
        self.redraw();
        Ok(())
    }
}
