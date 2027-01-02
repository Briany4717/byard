//! The controller the design canvas calls, `inject Designer as designer`
//! (RFC-0077 §7, RFC-0078): what to show, the canvas's state as it changes,
//! and the edits it writes.
//!
//! It holds the preview thread, which the canvas's native views share
//! (`App::share`), so both reach the same previews, and a thread of its own
//! that writes the gestures those views end (a move, a drop of the
//! palette's entry).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::JoinHandle;

use byard_compiler::code::Document;
use byard_compiler::code::history::StepKind;
use byard_compiler::edit::Wrapper;
use byard_core::clipboard::Clipboard;
use crossbeam_channel::Receiver;

use crate::buffers::sink::BufferSink;
use crate::buffers::{Buffers, Listening};
use crate::canvas::code::{CodeLine, code_lines};
use crate::canvas::edits::{DiskSink, Editor, Refused, Sink};
use crate::canvas::inspector::{Input, Inspector, InspectorState};
use crate::canvas::selection::{Placing, Request, Selection};
use crate::canvas::structure::{self, PaletteItem};
use crate::canvas::{CanvasState, PreviewHost, Show, VariantSet};
use crate::controller::Failure;
use crate::editor_link::canvas::{Shown, follow_editor, select_at, show_selections};
use crate::editor_link::{EditorLink, LinkedSink, Subscription};
use crate::finder::locations::{Locations, NotingSink};
use crate::words::{self, Arg, Language};

/// The design canvas's controller. Cloned for every call, so what it holds
/// is shared.
#[byard::byard_controller]
#[derive(Clone)]
pub struct Designer {
    inner: Arc<Inner>,
}

/// Where an edit is kept to be undone or made again.
enum Kept {
    /// In the canvas's own history.
    Canvas,
    /// In the document of a file open in Code mode.
    Document(Arc<Document>),
}

/// The edits undo and redo would take.
struct LastEdits {
    undo: Option<Kept>,
    redo: Option<Kept>,
}

struct Inner {
    host: Result<Arc<PreviewHost>, String>,
    /// The selection, shared with the canvas's native views.
    selection: Arc<Selection>,
    /// The selected element and its edits, while the previews run.
    inspector: Option<Arc<Inspector>>,
    /// The edits of the project open on the canvas, with their undo.
    editor: Arc<Mutex<Option<Arc<Editor>>>>,
    /// Where Copy puts an element's byld and Paste reads it from.
    clipboard: Mutex<Box<dyn Clipboard>>,
    /// The thread that writes the gestures the native views end.
    gestures: Option<JoinHandle<()>>,
    /// The user's editor, through the project's language server (G16).
    link: Option<Arc<EditorLink>>,
    /// The project on the canvas, which the editor's buffers and cursor are
    /// read against.
    shown: Shown,
    /// The canvas following the editor, for as long as the controller lives.
    _following: Option<Subscription>,
    /// Where the edits are noted for Recent Locations, once the app gives
    /// a place.
    noting: OnceLock<Arc<Locations>>,
    /// The files open in Code mode, which the canvas edits in place and
    /// draws as they are typed (RFC-0079 §7), once the app gives them.
    buffers: OnceLock<(Arc<Buffers>, Listening)>,
    /// The file on the canvas, by id.
    file: Mutex<String>,
    /// Shared flag indicating whether Iris speaks Spanish.
    is_spanish: OnceLock<Arc<AtomicBool>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.selection.request(Request::Quit);
        if let Some(thread) = self.gestures.take() {
            let _ = thread.join();
        }
    }
}

/// Where something is written: what the editor opens.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct Place {
    /// The file, by id.
    pub file: String,
    /// Its line, from 1.
    pub line: i64,
    /// Its column, from 1.
    pub column: i64,
}

fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // Each holds one whole value, replaced at once.
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Writes the gestures `requests` brings, with the editor open in
/// `editor`, until it is told to stop.
fn write_gestures(
    requests: &Receiver<Request>,
    inspector: &Inspector,
    editor: &Mutex<Option<Arc<Editor>>>,
) {
    while let Ok(request) = requests.recv() {
        let lang = inspector.language();
        // The editor is opened with the project (`show`); a gesture before
        // that has no file to write.
        let open = || lock(editor).as_ref().map(Arc::clone);
        let no_project = || Refused::Nothing(words::tr(lang, "no project is open").to_owned());
        let done = match request {
            Request::Quit => return,
            Request::Place { cell, at, source } => open()
                .ok_or_else(no_project)
                .and_then(|editor| inspector.place(&editor, &cell, at, &source)),
            Request::Move { at } => open()
                .ok_or_else(no_project)
                .and_then(|editor| inspector.move_to(&editor, at)),
        };
        inspector
            .selection()
            .refuse(done.err().map(|e| e.message(lang)).unwrap_or_default());
    }
}

impl Designer {
    /// The controller, with a preview thread of its own.
    #[must_use]
    pub fn new() -> Self {
        Self::with_clipboard(Box::new(byard_platform::SystemClipboard::new()))
    }

    /// The controller, in step with the user's editor through `link`: its
    /// edits go to the editor's buffers, its previews draw them, and its
    /// selection and the editor's cursor follow each other.
    #[must_use]
    pub fn linked(link: Arc<EditorLink>) -> Self {
        Self::build(Box::new(byard_platform::SystemClipboard::new()), Some(link))
    }

    /// [`linked`](Self::linked), with `clipboard` in place of the system's:
    /// a test's.
    #[must_use]
    pub fn linked_with_clipboard(link: Arc<EditorLink>, clipboard: Box<dyn Clipboard>) -> Self {
        Self::build(clipboard, Some(link))
    }

    /// The controller with `clipboard` in place of the system's: a test's.
    #[must_use]
    pub fn with_clipboard(clipboard: Box<dyn Clipboard>) -> Self {
        Self::build(clipboard, None)
    }

    fn build(clipboard: Box<dyn Clipboard>, link: Option<Arc<EditorLink>>) -> Self {
        let host = PreviewHost::start()
            .map(Arc::new)
            .map_err(|e| format!("the previews cannot run: {e}"));
        let selection = Arc::new(Selection::new());
        let inspector = host
            .as_ref()
            .ok()
            .map(|h| Arc::new(Inspector::new(Arc::clone(h), Arc::clone(&selection))));
        let editor = Arc::new(Mutex::new(None));
        let gestures = inspector.as_ref().and_then(|inspector| {
            let (to, requests) = crossbeam_channel::unbounded();
            let inspector = Arc::clone(inspector);
            let editor = Arc::clone(&editor);
            let thread = std::thread::Builder::new()
                .name("iris gestures".to_string())
                .spawn(move || write_gestures(&requests, &inspector, &editor))
                .ok()?;
            selection.send_requests_to(to);
            Some(thread)
        });
        let shown: Shown = Arc::new(Mutex::new(None));
        let following = match (&link, &host) {
            (Some(link), Ok(host)) => {
                link.spawn(show_selections(
                    Arc::downgrade(link),
                    Arc::downgrade(host),
                    Arc::clone(&selection),
                    Arc::clone(&shown),
                ));
                Some(follow_editor(link, host, &selection, Arc::clone(&shown)))
            }
            _ => None,
        };
        Self {
            inner: Arc::new(Inner {
                host,
                selection,
                inspector,
                editor,
                clipboard: Mutex::new(clipboard),
                gestures,
                link,
                shown,
                _following: following,
                noting: OnceLock::new(),
                buffers: OnceLock::new(),
                file: Mutex::new(String::new()),
                is_spanish: OnceLock::new(),
            }),
        }
    }

    /// Reads the UI language from `is_spanish`.
    pub fn follow_language(&self, is_spanish: Arc<AtomicBool>) {
        if self.inner.is_spanish.set(Arc::clone(&is_spanish)).is_ok() {
            if let Ok(host) = &self.inner.host {
                host.follow_language(Arc::clone(&is_spanish));
            }
            if let Some(inspector) = &self.inner.inspector {
                inspector.follow_language(Arc::clone(&is_spanish));
            }
            if let Some(editor) = lock(&self.inner.editor).as_ref() {
                editor.follow_language(is_spanish);
            }
        }
    }

    fn language(&self) -> Language {
        if self
            .inner
            .is_spanish
            .get()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            Language::Es
        } else {
            Language::En
        }
    }

    /// Notes each edit the canvas writes in `locations`, from now on.
    /// Only the first place given is kept.
    pub fn note_edits_in(&self, locations: Arc<Locations>) {
        let _ = self.inner.noting.set(locations);
    }

    /// Edits the files open in Code mode through `buffers`, and draws them
    /// in the previews as they are typed, from now on. Only the first given
    /// is kept.
    pub fn edit_buffers_of(&self, buffers: Arc<Buffers>) {
        let host = self.inner.host.as_ref().ok().map(Arc::downgrade);
        let shown = Arc::clone(&self.inner.shown);
        let listening = buffers.listen(Arc::new(move |path, text| {
            let Some(host) = host.as_ref().and_then(std::sync::Weak::upgrade) else {
                return;
            };
            let root = lock(&shown);
            let Some(id) = root
                .as_ref()
                .and_then(|r| crate::editor_link::canvas::id_in(r, path))
            else {
                return;
            };
            host.draw_buffer(&id, text);
        }));
        if self.inner.buffers.set((buffers, listening)).is_ok() {
            // A project already open edits through them from now on.
            *lock(&self.inner.editor) = None;
        }
    }

    /// The canvas's selection, for its native views.
    #[must_use]
    pub fn selection(&self) -> Arc<Selection> {
        Arc::clone(&self.inner.selection)
    }

    fn inspecting(&self) -> Result<&Arc<Inspector>, Failure> {
        self.inner.inspector.as_ref().ok_or_else(|| {
            Failure::canvas(words::tr(self.language(), "the previews are not running").to_owned())
        })
    }

    /// The editor of the project open now, if one was asked for.
    fn current_editor(&self) -> Option<Arc<Editor>> {
        lock(&self.inner.editor).as_ref().map(Arc::clone)
    }

    /// Runs `edit`, a structural edit of the selection, with the editor of
    /// the project at `root`.
    fn structure(
        &self,
        root: &str,
        edit: impl FnOnce(&Inspector, &Editor) -> Result<(), Refused>,
    ) -> Result<(), Failure> {
        let editor = self.editor(root);
        edit(self.inspecting()?, &editor).map_err(|e| Failure::edit(e.message(self.language())))
    }

    /// Writes `input` for the selected element's `name`.
    fn write(&self, root: &str, name: &str, input: Input) -> Result<(), Failure> {
        let editor = self.editor(root);
        self.inspecting()?
            .set(&editor, name, input)
            .map_err(|e| Failure::edit(e.message(self.language())))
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
            .map_err(|e| Failure::canvas(e.clone()))
    }

    /// The editor of the project at `root`, made the first time it is
    /// asked for, and again when another project is open.
    fn editor(&self, root: &str) -> Arc<Editor> {
        let mut editor = lock(&self.inner.editor);
        match editor.as_ref() {
            Some(e) if e.root() == Path::new(root) => Arc::clone(e),
            _ => {
                // With an editor link, a file the editor has open is edited
                // in its buffer; any other on disk, as without one.
                let sink: Box<dyn Sink> = match &self.inner.link {
                    Some(link) => Box::new(LinkedSink::new(root, Arc::clone(link))),
                    None => Box::new(DiskSink::new(root)),
                };
                // A file open in Code mode is edited in its document.
                let sink: Box<dyn Sink> = match self.inner.buffers.get() {
                    Some((buffers, _)) => {
                        Box::new(BufferSink::new(root, Arc::clone(buffers), sink))
                    }
                    None => sink,
                };
                let sink: Box<dyn Sink> = match self.inner.noting.get() {
                    Some(locations) => Box::new(NotingSink::new(
                        sink,
                        Path::new(root),
                        Arc::clone(locations),
                    )),
                    None => sink,
                };
                let made = Arc::new(Editor::with_sink(root, sink));
                if let Some(flag) = self.inner.is_spanish.get() {
                    made.follow_language(Arc::clone(flag));
                }
                *editor = Some(Arc::clone(&made));
                made
            }
        }
    }

    /// Reads the editor's buffers of the project at `root` against it, from
    /// now on, and draws those it has open already.
    fn follow(&self, host: &PreviewHost, mut show: Show) {
        if let Ok(root) = show.root.canonicalize() {
            show.root = root;
        }
        let root = show.root.as_path();
        let mut shown = lock(&self.inner.shown);
        if shown.as_deref() == Some(root) {
            host.show(show);
            return;
        }
        if shown.is_some() {
            self.inner.selection.reset_project();
        }
        let mut open = crate::canvas::project::Overlay::new();
        if let Some(link) = &self.inner.link {
            for path in link.open_under(root) {
                let id = crate::editor_link::canvas::id_in(root, &path);
                if let (Some(id), Some((_, text))) = (id, link.buffer(&path)) {
                    open.insert(id, text);
                }
            }
        }
        // What was typed in Code mode before the canvas showed the project.
        if let Some((buffers, _)) = self.inner.buffers.get() {
            for (path, text) in buffers.modified() {
                if let Some(id) = crate::editor_link::canvas::id_in(root, &path) {
                    open.insert(id, text);
                }
            }
        }
        *shown = Some(Arc::from(root));
        host.show_with_buffers(show, open);
    }

    /// The document of the file on the canvas, when it is open in Code mode
    /// and Iris owns it.
    fn open_document(&self, root: &str) -> Option<Arc<Document>> {
        let (buffers, _) = self.inner.buffers.get()?;
        let file = lock(&self.inner.file).clone();
        let path = crate::controller::inside(Path::new(root), &file).ok()?;
        let path = path.canonicalize().unwrap_or(path);
        let key = Buffers::key_of(&path);
        if !buffers.owns(&key) {
            return None;
        }
        buffers.documents().get(&key)
    }

    /// [`open_document`](Self::open_document) of the project on the canvas.
    fn shown_document(&self) -> Option<Arc<Document>> {
        let root = lock(&self.inner.shown).as_ref().map(Arc::clone)?;
        self.open_document(&root.to_string_lossy())
    }

    /// The edits undo and redo would take: of all that `editor` keeps, of
    /// the canvas's in the open documents and of all in the document shown,
    /// the last one made, and the first one undone unless something was done
    /// after it.
    fn last_edits(&self, editor: &Editor) -> LastEdits {
        let shown = self.shown_document();
        let (undo, redo) = editor.undo_redo_steps();
        let mut undo = undo.map(|step| (step, Kept::Canvas));
        let mut redo = redo.map(|step| (step, Kept::Canvas));
        if let Some((buffers, _)) = self.inner.buffers.get() {
            for doc in buffers.own_documents() {
                // What was typed in a file is undone where it can be seen.
                let here = shown.as_ref().is_some_and(|s| Arc::ptr_eq(s, &doc));
                let taken = |step: Option<(u64, StepKind)>| {
                    step.filter(|(_, kind)| here || *kind == StepKind::Other)
                        .map(|(step, _)| step)
                };
                let (last, undone) = doc.read(|b| (taken(b.undo_step()), taken(b.redo_step())));
                if let Some(step) = last.filter(|s| undo.as_ref().is_none_or(|(u, _)| s > u)) {
                    undo = Some((step, Kept::Document(Arc::clone(&doc))));
                }
                if let Some(step) = undone.filter(|s| redo.as_ref().is_none_or(|(r, _)| s < r)) {
                    redo = Some((step, Kept::Document(doc)));
                }
            }
        }
        let redo = redo.filter(|(r, _)| undo.as_ref().is_none_or(|(u, _)| r > u));
        LastEdits {
            undo: undo.map(|(_, place)| place),
            redo: redo.map(|(_, place)| place),
        }
    }

    /// Asks the canvas to look at the files again, after an edit.
    fn redraw(&self) {
        if let Ok(host) = &self.inner.host {
            host.refresh();
        }
    }
}

/// Where the first thing written on `line` (from 1) of `text` starts.
fn first_written(text: &str, line: i64) -> Option<usize> {
    let at = usize::try_from(line).ok()?.checked_sub(1)?;
    let mut lines = text.split_inclusive('\n');
    let above: usize = lines.by_ref().take(at).map(str::len).sum();
    let written = lines.next()?;
    Some(above + (written.len() - written.trim_start().len()))
}

/// A refused edit, as the canvas tells it.
impl From<Refused> for Failure {
    fn from(e: Refused) -> Self {
        Self::edit(e.to_string())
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
            .map_err(|e| Failure::canvas(e.message(self.language())))?;
        // The gestures the canvas's views end write with this project's
        // editor, so it is open before the first one.
        self.editor(&root);
        lock(&self.inner.file).clone_from(&file);
        self.follow(
            self.running()?,
            Show {
                root: PathBuf::from(root),
                file,
                variants,
                matrix: (!matrix.is_empty()).then_some(matrix),
                pinned,
            },
        );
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
    #[byard(complete)]
    fn write_preview(&self, root: String, file: String, view: String) -> Result<(), Failure> {
        let editor = self.editor(&root);
        crate::canvas::edits::write_made_up_preview(&editor, &file, &view)
            .map_err(|e| Failure::edit(e.message(self.language())))?;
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
                    let last = editor.as_deref().map(|e| designer.last_edits(e));
                    let state = inspector.state(
                        last.map_or((false, false), |l| (l.undo.is_some(), l.redo.is_some())),
                    );
                    if tx.send(state).await.is_err() {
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
    #[byard(complete)]
    fn set_value(&self, root: String, name: String, typed: String) -> Result<(), Failure> {
        self.write(&root, &name, Input::Typed(typed))
    }

    /// Sets the selected element's `name` to `true` or `false`.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn set_bool(&self, root: String, name: String, value: bool) -> Result<(), Failure> {
        self.write(&root, &name, Input::Bool(value))
    }

    /// Sets the selected element's `name` to the case `value`.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn set_case(&self, root: String, name: String, value: String) -> Result<(), Failure> {
        self.write(&root, &name, Input::Case(value))
    }

    /// Sets the selected element's `name` to the theme's token `value`.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn set_token(&self, root: String, name: String, value: String) -> Result<(), Failure> {
        self.write(&root, &name, Input::Token(value))
    }

    /// Sets the part `part` of the selected element's tuple `name`.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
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
            .map_err(|e| Failure::edit(e.message(self.language())))
    }

    /// Writes the selected element's `name` as a tuple of its sides.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn split(&self, root: String, name: String) -> Result<(), Failure> {
        let editor = self.editor(&root);
        self.inspecting()?
            .split(&editor, &name)
            .map_err(|e| Failure::edit(e.message(self.language())))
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
            .map_err(|e| Failure::edit(e.message(self.language())))
    }

    /// Lets the handle `name` go at `delta` from where the drag `gesture`
    /// began, writing its value.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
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
            .map_err(|e| Failure::edit(e.message(self.language())))
    }

    /// Drops the dragged handle without writing.
    #[byard(complete)]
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

    /// Undoes the last edit: the canvas's, in whatever file it was made, or
    /// what was typed in the file shown. With none, nothing happens.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn undo(&self, root: String) -> Result<(), Failure> {
        let editor = self.editor(&root);
        match self.last_edits(&editor).undo {
            Some(Kept::Document(doc)) => {
                doc.update(byard_compiler::code::Buffer::undo);
                Ok(())
            }
            Some(Kept::Canvas) => {
                editor
                    .undo()
                    .map_err(|e| Failure::edit(e.message(self.language())))?;
                self.redraw();
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Makes the last undone edit again. With none, nothing happens.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn redo(&self, root: String) -> Result<(), Failure> {
        let editor = self.editor(&root);
        match self.last_edits(&editor).redo {
            Some(Kept::Document(doc)) => {
                doc.update(byard_compiler::code::Buffer::redo);
                Ok(())
            }
            Some(Kept::Canvas) => {
                editor
                    .redo()
                    .map_err(|e| Failure::edit(e.message(self.language())))?;
                self.redraw();
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// What the palette lists: the intrinsics, the project's views and its
    /// packages', each with what a drop writes or why it cannot be dropped.
    fn palette(&self) -> Result<Vec<PaletteItem>, Failure> {
        let lang = self.language();
        let program = self.running()?.program().ok_or_else(|| {
            Failure::canvas(words::tr(lang, "the previews have not run yet").to_owned())
        })?;
        Ok(structure::palette_in(lang, &program))
    }

    /// Picks the palette's entry `name`, which writes `source`: the next
    /// click on a preview writes it there. The empty name puts it down.
    #[allow(clippy::needless_pass_by_value)]
    fn pick(&self, name: String, source: String) -> Result<(), Failure> {
        let placing = (!name.is_empty()).then_some(Placing { name, source });
        self.inspecting()?.selection().set_placing(placing);
        Ok(())
    }

    /// Wraps the selected siblings in a `Row`, a `Column` or a `Box`.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn wrap(&self, root: String, wrapper: String) -> Result<(), Failure> {
        let wrapper = match wrapper.as_str() {
            "Row" => Wrapper::Row,
            "Column" => Wrapper::Column,
            "Box" => Wrapper::Box,
            other => {
                return Err(Failure::edit(words::say(
                    self.language(),
                    "cannot wrap in `{wrapper}`",
                    &[("wrapper", Arg::from(other))],
                )));
            }
        };
        self.structure(&root, |inspector, editor| inspector.wrap(editor, wrapper))
    }

    /// Replaces the selected container with its children.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn unwrap(&self, root: String) -> Result<(), Failure> {
        self.structure(&root, Inspector::unwrap)
    }

    /// Deletes the selected elements.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn delete(&self, root: String) -> Result<(), Failure> {
        self.structure(&root, Inspector::delete)
    }

    /// Writes a copy of the selected element after it.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn duplicate(&self, root: String) -> Result<(), Failure> {
        self.structure(&root, Inspector::duplicate)
    }

    /// Puts the selected elements on the clipboard as byld, formatted, and
    /// answers the text.
    fn copy(&self) -> Result<String, Failure> {
        let text = self
            .inspecting()?
            .copy()
            .map_err(|e| Failure::edit(e.message(self.language())))?;
        lock(&self.inner.clipboard).write_text(&text);
        Ok(text)
    }

    /// Writes the byld on the clipboard after the selected element.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn paste(&self, root: String) -> Result<(), Failure> {
        let text = lock(&self.inner.clipboard).read_text().ok_or_else(|| {
            Failure::edit(words::tr(self.language(), "the clipboard holds no text").to_owned())
        })?;
        self.structure(&root, |inspector, editor| inspector.paste(editor, &text))
    }

    /// Makes a view `name` of the selected elements, called where they
    /// were.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn extract(&self, root: String, name: String) -> Result<(), Failure> {
        self.structure(&root, |inspector, editor| inspector.extract(editor, &name))
    }

    /// Selects, in place of the selected item of a `for`, the same element
    /// in its first item.
    fn select_first(&self) -> Result<(), Failure> {
        self.inspecting()?
            .select_first()
            .map_err(|e| Failure::edit(e.message(self.language())))
    }

    /// Enters the view the selection is drawn in, as a double click on it
    /// does.
    fn enter_selection(&self) -> Result<(), Failure> {
        self.inspecting()?.selection().enter();
        Ok(())
    }

    /// Selects the element `key` (as the panel gave it) in `cell`: the
    /// selection a breadcrumb goes back to.
    #[allow(clippy::needless_pass_by_value)]
    fn select_element(&self, cell: String, key: String) -> Result<(), Failure> {
        let key = key.parse::<u64>().map_err(|_| {
            Failure::canvas(words::say(
                self.language(),
                "`{key}` names no element",
                &[("key", Arg::from(key.as_str()))],
            ))
        })?;
        self.inspecting()?.selection().select(
            &cell,
            Some(byard_core::inspect::ElementKey(key)),
            false,
        );
        Ok(())
    }

    /// Selects the element written first on `line` of `file`, in the preview
    /// selected now if it draws it, else in the first that does: what a row
    /// of the tree does. The caret stays where the row put it.
    #[allow(clippy::needless_pass_by_value)]
    fn select_written(&self, root: String, file: String, line: i64) -> Result<(), Failure> {
        let root = Path::new(&root);
        let path = crate::controller::inside(root, &file)?;
        let text = match self.open_document(&root.to_string_lossy()) {
            Some(doc) => doc.snapshot().text,
            None => std::fs::read_to_string(&path).map_err(|e| {
                let err = e.to_string();
                Failure::canvas(words::say(
                    self.language(),
                    "cannot read {path}: {error}",
                    &[
                        ("path", Arg::from(file.as_str())),
                        ("error", Arg::from(err.as_str())),
                    ],
                ))
            })?,
        };
        let Some(offset) = first_written(&text, line) else {
            return Ok(());
        };
        let host = self.running()?;
        let selection = &self.inner.selection;
        select_at(host, selection, root, &root.join(&file), offset);
        Ok(())
    }

    /// Draws the `when` `id` (as the panel lists it) of `cell` with its
    /// `then` or `else` branch, or as its condition reads for the empty
    /// text. The file does not change.
    #[allow(clippy::needless_pass_by_value)]
    fn force_branch(&self, cell: String, id: String, take: String) -> Result<(), Failure> {
        let (file, at) = id
            .rsplit_once(':')
            .and_then(|(file, at)| Some((file, at.parse::<u32>().ok()?)))
            .ok_or_else(|| {
                Failure::canvas(words::say(
                    self.language(),
                    "`{id}` names no `when`",
                    &[("id", Arg::from(id.as_str()))],
                ))
            })?;
        let take = match take.as_str() {
            "then" => Some(true),
            "else" => Some(false),
            "" => None,
            other => {
                return Err(Failure::canvas(words::say(
                    self.language(),
                    "a `when` has no `{branch}` branch",
                    &[("branch", Arg::from(other))],
                )));
            }
        };
        self.inspecting()?.force_branch(&cell, file, at, take);
        Ok(())
    }

    /// Writes an empty handler for the event `name` of the selected
    /// element, and answers where, for the editor to open there.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn add_handler(&self, root: String, name: String) -> Result<Place, Failure> {
        let editor = self.editor(&root);
        let (file, line, column) = self
            .inspecting()?
            .add_handler(&editor, &name)
            .map_err(|e| Failure::edit(e.message(self.language())))?;
        Ok(Place { file, line, column })
    }

    /// The members of `file` with no visual form, for the code strip.
    #[allow(clippy::needless_pass_by_value)]
    fn code(&self, root: String, file: String) -> Result<Vec<CodeLine>, Failure> {
        let text = self
            .editor(&root)
            .read(&file)
            .map_err(|e| Failure::edit(e.message(self.language())))?;
        code_lines(&text).map_err(Failure::canvas)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use byard_core::clipboard::MemoryClipboard;

    use super::*;
    use crate::canvas::pick;

    const MAIN: &str = "\
View Main() {
    Column #[p: 8, gap: 8, width: 200, height: 100] {
        Text(\"A\")
    }
}

preview \"main\" #[size: (200, 100)] { Main() }
";

    fn project(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("iris-designer-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("byard.toml"),
            "[project]\nname = \"designer-test\"\nentry = \"src/main.byd\"\n",
        )
        .unwrap();
        std::fs::write(root.join("src/main.byd"), MAIN).unwrap();
        root
    }

    fn until(what: &str, done: impl Fn() -> bool) {
        let started = Instant::now();
        while !done() {
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "{what} did not happen"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn selection_and_pending_placement_belong_to_one_project() {
        let designer = Designer::with_clipboard(Box::new(MemoryClipboard::new()));
        let show = |root: &std::path::Path| {
            designer
                .show(
                    root.to_string_lossy().into_owned(),
                    "src/main.byd".into(),
                    "own".into(),
                    "light".into(),
                    String::new(),
                    Vec::new(),
                )
                .unwrap();
        };
        let first = project("first");
        show(&first);
        let selection = designer.selection();
        selection.press("cell");
        designer
            .pick("Text".into(), "Text(\"placed\")".into())
            .unwrap();
        show(&first);
        assert_eq!(selection.get().pressed, "cell");
        assert!(selection.get().placing.is_some());
        show(&project("second"));
        assert_eq!(selection.get().pressed, "");
        assert!(selection.get().placing.is_none());
    }

    #[test]
    fn copy_and_paste_go_through_the_clipboard_and_a_click_places_the_picked_entry() {
        let root = project("clipboard");
        let file = root.join("src/main.byd");
        let read = || std::fs::read_to_string(&file).unwrap();
        let designer = Designer::with_clipboard(Box::new(MemoryClipboard::new()));
        let root_text = root.to_string_lossy().into_owned();
        designer
            .show(
                root_text.clone(),
                "src/main.byd".to_string(),
                "own".to_string(),
                "light".to_string(),
                String::new(),
                Vec::new(),
            )
            .unwrap();
        let host = designer.host().unwrap();
        until("the preview drew", || {
            host.state().cells.iter().any(|c| c.frames > 0)
        });
        let cell = host.state().cells[0].id.clone();
        let key_of = |kind: &str| {
            host.read_record(&cell, |record| {
                record
                    .elements
                    .iter()
                    .find(|e| pick::kind_of(record, e) == kind)
                    .map(|e| e.key)
            })
            .flatten()
            .unwrap()
        };
        designer
            .selection()
            .select(&cell, Some(key_of("Text")), false);

        // Copy answers the text it put on the clipboard; Paste reads it back.
        assert_eq!(designer.copy().unwrap(), "Text(\"A\")");
        let version = host.version_of(&cell);
        designer.paste(root_text.clone()).unwrap();
        assert_eq!(read().matches("Text(\"A\")").count(), 2);
        until("the paste redrew", || host.version_of(&cell) > version);

        // A click on a preview, with an entry picked, goes to the gesture
        // thread, which writes the entry there and puts it down.
        designer
            .pick("Spacer".to_string(), "Spacer".to_string())
            .unwrap();
        assert_eq!(
            designer.selection().get().placing.map(|p| p.name),
            Some("Spacer".to_string())
        );
        designer.selection().request(Request::Place {
            cell: cell.clone(),
            at: (100.0, 90.0),
            source: "Spacer".to_string(),
        });
        until("the entry was written", || read().contains("Spacer"));
        assert_eq!(designer.selection().get().refused, "");

        // A gesture that writes nothing says why.
        designer.selection().request(Request::Place {
            cell: cell.clone(),
            at: (500.0, 500.0),
            source: "Spacer".to_string(),
        });
        until("the refusal was told", || {
            !designer.selection().get().refused.is_empty()
        });
        let _ = std::fs::remove_dir_all(&root);
        // Dropping the controller stops the gesture thread: no hang here.
        drop(designer);
    }

    #[test]
    fn an_edit_outlives_the_field_that_made_it() {
        use byard::bridge::Controller as _;
        let designer = Designer::new();
        for method in ["setValue", "setPart", "releaseHandle", "wrap", "extract"] {
            assert!(designer.completes_on_unmount(method), "{method}");
        }
        assert!(!designer.completes_on_unmount("palette"));
    }
}
