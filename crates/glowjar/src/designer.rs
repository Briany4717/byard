//! The controller the design canvas calls, `inject Designer as designer`
//! (RFC-0077 §7, RFC-0078): what to show, the canvas's state as it changes,
//! and the edits it writes.
//!
//! It holds the preview thread, which the canvas's native views share
//! (`App::share`), so both reach the same previews.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::canvas::edits::{Editor, Refused};
use crate::canvas::inspector::{Input, Inspector, InspectorState};
use crate::canvas::selection::Selection;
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
    /// The selection, shared with the canvas's native views.
    selection: Arc<Selection>,
    /// The selected element and its edits, while the previews run.
    inspector: Option<Arc<Inspector>>,
    /// The edits of the project open on the canvas, with their undo.
    editor: Mutex<Option<Arc<Editor>>>,
}

impl Designer {
    /// The controller, with a preview thread of its own.
    #[must_use]
    pub fn new() -> Self {
        let host = PreviewHost::start()
            .map(Arc::new)
            .map_err(|e| format!("the previews cannot run: {e}"));
        let selection = Arc::new(Selection::new());
        let inspector = host
            .as_ref()
            .ok()
            .map(|h| Arc::new(Inspector::new(Arc::clone(h), Arc::clone(&selection))));
        Self {
            inner: Arc::new(Inner {
                host,
                selection,
                inspector,
                editor: Mutex::new(None),
            }),
        }
    }

    /// The canvas's selection, for its native views.
    #[must_use]
    pub fn selection(&self) -> Arc<Selection> {
        Arc::clone(&self.inner.selection)
    }

    fn inspecting(&self) -> Result<&Arc<Inspector>, Failure> {
        self.inner
            .inspector
            .as_ref()
            .ok_or_else(|| Failure::new("canvas", "the previews are not running".to_string()))
    }

    /// The editor of the project open now, if one was asked for.
    fn current_editor(&self) -> Option<Arc<Editor>> {
        self.inner
            .editor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(Arc::clone)
    }

    /// Writes `input` for the selected element's `name`.
    fn write(&self, root: &str, name: &str, input: Input) -> Result<(), Failure> {
        let editor = self.editor(root);
        self.inspecting()?
            .set(&editor, name, input)
            .map_err(Failure::from)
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

/// A refused edit, as the canvas tells it.
impl From<Refused> for Failure {
    fn from(e: Refused) -> Self {
        Self::new("edit", e.to_string())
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

    /// The selected element, now and each time it changes: where it is
    /// drawn, its handles, and its attributes for the panel.
    fn inspector(&self) -> impl byard::Stream<Item = InspectorState> {
        let host = self.host();
        let inspector = self.inner.inspector.as_ref().map(Arc::clone);
        let designer = self.clone();
        byard::feed(move |tx| async move {
            let (Some(host), Some(inspector)) = (host, inspector) else {
                return;
            };
            let mut selection = inspector.selection().changes();
            let mut frames = host.frames();
            let mut canvas = host.changes();
            // What the last state was read from: the selection, the frame
            // of its cell, the canvas.
            let mut read_from = None;
            loop {
                let now = inspector.selection().get();
                let from = (now.version, host.version_of(&now.cell), *canvas.borrow());
                if read_from != Some(from) {
                    read_from = Some(from);
                    let editor = designer.current_editor();
                    if tx.send(inspector.state(editor.as_deref())).await.is_err() {
                        return;
                    }
                }
                let changed = tokio::select! {
                    r = selection.changed() => r,
                    r = frames.changed() => r,
                    r = canvas.changed() => r,
                };
                if changed.is_err() {
                    return;
                }
            }
        })
    }

    /// Sets the selected element's `name` to what was typed for it: a
    /// number, a text, a colour (`#1E8E3E`, `0x1E8E3E`) or a theme token,
    /// as its kind reads it.
    #[allow(clippy::needless_pass_by_value)]
    fn set_value(&self, root: String, name: String, typed: String) -> Result<(), Failure> {
        self.write(&root, &name, Input::Typed(typed))
    }

    /// Sets the selected element's `name` to `true` or `false`.
    #[allow(clippy::needless_pass_by_value)]
    fn set_bool(&self, root: String, name: String, value: bool) -> Result<(), Failure> {
        self.write(&root, &name, Input::Bool(value))
    }

    /// Sets the selected element's `name` to the case `value`.
    #[allow(clippy::needless_pass_by_value)]
    fn set_case(&self, root: String, name: String, value: String) -> Result<(), Failure> {
        self.write(&root, &name, Input::Case(value))
    }

    /// Sets the selected element's `name` to the theme's token `value`.
    #[allow(clippy::needless_pass_by_value)]
    fn set_token(&self, root: String, name: String, value: String) -> Result<(), Failure> {
        self.write(&root, &name, Input::Token(value))
    }

    /// Sets the part `part` of the selected element's tuple `name`.
    #[allow(clippy::needless_pass_by_value)]
    fn set_part(
        &self,
        root: String,
        name: String,
        part: String,
        value: f64,
    ) -> Result<(), Failure> {
        let editor = self.editor(&root);
        self.inspecting()?
            .set_part(&editor, &name, &part, value)
            .map_err(Failure::from)
    }

    /// Writes the selected element's `name` as a tuple of its sides.
    #[allow(clippy::needless_pass_by_value)]
    fn split(&self, root: String, name: String) -> Result<(), Failure> {
        let editor = self.editor(&root);
        self.inspecting()?
            .split(&editor, &name)
            .map_err(Failure::from)
    }

    /// Moves the handle `name` to `delta` preview pixels from where the
    /// drag `gesture` began; answers the value it snapped to. Each drag
    /// names its gesture (a number that counts up), since its calls may
    /// arrive out of order.
    #[allow(clippy::needless_pass_by_value)]
    fn drag_handle(
        &self,
        root: String,
        name: String,
        delta: f64,
        gesture: i64,
    ) -> Result<i64, Failure> {
        let editor = self.editor(&root);
        self.inspecting()?
            .drag(&editor, &name, delta, u64::try_from(gesture).unwrap_or(0))
            .map_err(Failure::from)
    }

    /// Lets the handle `name` go at `delta` from where the drag `gesture`
    /// began, writing its value.
    #[allow(clippy::needless_pass_by_value)]
    fn release_handle(
        &self,
        root: String,
        name: String,
        delta: f64,
        gesture: i64,
    ) -> Result<(), Failure> {
        let editor = self.editor(&root);
        self.inspecting()?
            .release(&editor, &name, delta, u64::try_from(gesture).unwrap_or(0))
            .map_err(Failure::from)
    }

    /// Drops the dragged handle without writing.
    fn cancel_handle(&self) -> Result<(), Failure> {
        self.inspecting()?.cancel();
        Ok(())
    }

    /// Turns the handles' snapping on or off.
    fn set_snap(&self, on: bool) -> Result<(), Failure> {
        self.inspecting()?.set_snap(on);
        Ok(())
    }

    /// Selects the element that encloses the selected one.
    fn select_parent(&self) -> Result<(), Failure> {
        self.inspecting()?.select_parent();
        Ok(())
    }

    /// Selects nothing.
    fn clear_selection(&self) -> Result<(), Failure> {
        self.inspecting()?.selection().clear();
        Ok(())
    }

    /// Undoes the canvas's last edit, byte for byte.
    #[allow(clippy::needless_pass_by_value)]
    fn undo(&self, root: String) -> Result<(), Failure> {
        self.editor(&root).undo().map_err(Failure::from)?;
        self.redraw();
        Ok(())
    }

    /// Makes the last undone edit again.
    #[allow(clippy::needless_pass_by_value)]
    fn redo(&self, root: String) -> Result<(), Failure> {
        self.editor(&root).redo().map_err(Failure::from)?;
        self.redraw();
        Ok(())
    }
}
