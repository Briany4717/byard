//! The selected element, as the canvas shows it and changes it (RFC-0078
//! §2): its outline and handles on its preview, its attributes in the
//! property panel, and the edits a control or a handle writes.
//!
//! What it reads is the cell's frame record (where the element was drawn,
//! and where it is written) and the file it is written in (its attributes).
//! What it writes goes through the [`Editor`], one edit per gesture, checked
//! before it is written. While a handle is dragged, the in-between values
//! are drawn from a text the preview thread holds in place of the file, and
//! nothing is written until the handle is let go (Q9).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use byard_compiler::diagnostics::Span;
use byard_compiler::edit::{Change, Document};
use byard_core::inspect::{FrameRecord, RecordedElement};

use super::edits::{Editor, Refused};
use super::host::PreviewHost;
use super::pick;
use super::project::Resolved;
use super::props::{self, Element, Kind, Prop, Value};
use super::selection::{Selected, Selection};
use super::snap::Snapper;
use crate::words::{self, Arg, Language};

/// The attributes a handle changes, in the order they are drawn.
const HANDLES: [&str; 6] = ["width", "height", "p", "m", "gap", "radius"];

/// The selected element, as the panel and the canvas's overlay read it.
// A record byld reads: each flag is a field the views test on its own.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Default, PartialEq, byard::IntoHostValue)]
pub struct InspectorState {
    /// The selection's version, counted up on each change.
    pub version: i64,
    /// Whether an element is selected.
    pub selected: bool,
    /// Whether the editor's cursor made the selection (G16): the code view's
    /// caret then stays where the editor put it.
    #[host(rename = "byEditor")]
    pub by_editor: bool,
    /// The cell it is in.
    pub cell: String,
    /// How many elements are selected.
    pub count: i64,
    /// `Column`, `Text`, `Tile`.
    pub kind: String,
    /// The view it is written in.
    pub view: String,
    /// The file it is written in, by id.
    pub file: String,
    /// Its line in that file, from 1.
    pub line: i64,
    /// Its column, from 1.
    pub column: i64,
    /// Why it cannot be edited (in a package, a file that does not parse),
    /// or the empty text.
    pub locked: String,
    /// Where it is drawn in its preview, logical pixels of the preview.
    pub x: f64,
    /// Where it is drawn.
    pub y: f64,
    /// Its size.
    pub w: f64,
    /// Its size.
    pub h: f64,
    /// The other selected elements, where they are drawn.
    pub others: Vec<Area>,
    /// The element the pointer is over in the same cell, if any.
    pub hover: Vec<Area>,
    /// Whether it is inside another element, which can be selected.
    pub parent: bool,
    /// Its handles, those its attributes allow.
    pub handles: Vec<Handle>,
    /// Its attributes, grouped.
    pub groups: Vec<PropGroup>,
    /// The handle being dragged, or the empty text.
    pub dragging: String,
    /// The value the dragged handle is at.
    #[host(rename = "dragValue")]
    pub drag_value: i64,
    /// Whether handles snap.
    pub snap: bool,
    /// Whether there is an edit to undo.
    #[host(rename = "canUndo")]
    pub can_undo: bool,
    /// Whether there is an edit to redo.
    #[host(rename = "canRedo")]
    pub can_redo: bool,
    /// The palette's entry the next click on a preview writes, by name, or
    /// the empty text.
    pub placing: String,
    /// The cell a drop is aimed at, or the empty text.
    #[host(rename = "aimCell")]
    pub aim_cell: String,
    /// Where the drop would land: the insertion line, none or one.
    pub insertion: Vec<Area>,
    /// The container it would land in: none or one.
    pub into: Vec<Area>,
    /// Why the last gesture wrote nothing, or the empty text.
    pub refused: String,
    /// The selected element's key, as text, to select it again later.
    pub key: String,
    /// The selected element is an item of a `for` after the first: the
    /// first can be selected in its place.
    pub first: bool,
    /// The view a double click on the selection enters, or the empty text.
    pub enter: String,
    /// The file that view is written in.
    #[host(rename = "enterFile")]
    pub enter_file: String,
    /// Counts up with each double click that asks to enter it.
    pub entered: i64,
    /// The cell whose `when`s are listed: the one last pressed.
    #[host(rename = "branchCell")]
    pub branch_cell: String,
    /// The `when`s of that cell's views, each with the branch it draws.
    pub whens: Vec<super::flow::Branches>,
}

/// A rectangle of a preview.
#[derive(Debug, Clone, Default, PartialEq, byard::IntoHostValue)]
pub struct Area {
    /// Its left edge.
    pub x: f64,
    /// Its top edge.
    pub y: f64,
    /// Its width.
    pub w: f64,
    /// Its height.
    pub h: f64,
}

/// A handle on the selected element.
#[derive(Debug, Clone, Default, PartialEq, byard::IntoHostValue)]
pub struct Handle {
    /// The attribute it changes.
    pub name: String,
    /// The value it starts from.
    pub value: i64,
    /// Where it is drawn, its middle, logical pixels of the preview.
    pub x: f64,
    /// Where it is drawn.
    pub y: f64,
    /// `x` when a drag across changes it, `y` when a drag down does.
    pub axis: String,
    /// 1 when dragging right (or down) adds to the value, -1 when it takes
    /// away.
    pub sign: f64,
}

/// A group of the panel.
#[derive(Debug, Clone, Default, PartialEq, byard::IntoHostValue)]
pub struct PropGroup {
    /// Its title.
    pub title: String,
    /// Its attributes.
    pub props: Vec<PropRow>,
}

/// One attribute in the panel.
#[derive(Debug, Clone, Default, PartialEq, byard::IntoHostValue)]
pub struct PropRow {
    /// Its name.
    pub name: String,
    /// What control it gets: `number`, `text`, `bool`, `choice`, `color`,
    /// `typo`, `length`, or `other`.
    pub kind: String,
    /// How its value is written: `unset`, `literal`, `token`, `tuple` or
    /// `locked`.
    pub form: String,
    /// The value as written, or the empty text when unset.
    pub text: String,
    /// The value for its control: the number, the text, the case, the
    /// token.
    pub value: String,
    /// The number, for a number.
    pub number: f64,
    /// The switch, for a bool.
    pub on: bool,
    /// The cases of a choice, or the theme's tokens of its kind.
    pub options: Vec<String>,
    /// Whether dragging its name changes it, a pixel at a time.
    pub scrub: bool,
    /// The parts of a tuple.
    pub parts: Vec<Part>,
    /// The colour it shows (`0xRRGGBB`), or -1.
    pub swatch: i64,
    /// Where its value is written, line from 1 (0 when unset).
    pub line: i64,
    /// Where its value is written, column from 1.
    pub column: i64,
}

/// One part of a tuple value.
#[derive(Debug, Clone, Default, PartialEq, byard::IntoHostValue)]
pub struct Part {
    /// Its name, or its index for a positional one.
    pub name: String,
    /// Its value.
    pub value: f64,
}

/// A handle being dragged, in the gesture `gesture`.
#[derive(Debug, Clone)]
struct Drag {
    gesture: u64,
    file: String,
    element: Element,
    name: String,
    start: f64,
    value: i64,
}

/// The canvas's selected element and what changes it.
pub struct Inspector {
    pub(super) host: Arc<PreviewHost>,
    pub(super) selection: Arc<Selection>,
    /// The snapping of the last program read, by the program it is of.
    snapper: Mutex<Option<(Arc<Resolved>, Arc<Snapper>)>>,
    drag: Mutex<Drags>,
    snap: AtomicBool,
    is_spanish: OnceLock<Arc<AtomicBool>>,
}

/// The handle being dragged, and the last gesture that ended. A drag's
/// calls can arrive out of order (each is a controller call of its own), so
/// each names its gesture, and a call of a gesture that ended is dropped.
#[derive(Debug, Default)]
struct Drags {
    now: Option<Drag>,
    ended: u64,
}

impl std::fmt::Debug for Inspector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Inspector").finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // Each lock holds one whole value, assigned at once.
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the selection names in its cell's last frame: the element, its
/// file and whether that file is the project's.
struct Found {
    element: RecordedElement,
    /// The program the frame was drawn from, whose sources its spans are
    /// in.
    program: Arc<Resolved>,
    file: String,
    project: bool,
    parent: bool,
    kind: String,
    children: Vec<[f32; 4]>,
    others: Vec<Area>,
    hover: Vec<Area>,
    /// Why it cannot be edited (RFC-0078 §3), if it cannot.
    lock: Option<String>,
    /// The first item it copies, when it is an item of a `for` after it.
    first: Option<byard_core::inspect::ElementKey>,
    /// The view a double click enters, and its file.
    enter: Option<(String, String)>,
}

pub(super) fn area(rect: [f32; 4]) -> Area {
    Area {
        x: f64::from(rect[0]),
        y: f64::from(rect[1]),
        w: f64::from(rect[2]),
        h: f64::from(rect[3]),
    }
}

impl Inspector {
    /// The inspector of the previews of `host`, selected through
    /// `selection`.
    #[must_use]
    pub fn new(host: Arc<PreviewHost>, selection: Arc<Selection>) -> Self {
        Self {
            host,
            selection,
            snapper: Mutex::new(None),
            drag: Mutex::new(Drags::default()),
            snap: AtomicBool::new(true),
            is_spanish: OnceLock::new(),
        }
    }

    /// Reads the UI language from `is_spanish`.
    pub fn follow_language(&self, is_spanish: Arc<AtomicBool>) {
        let _ = self.is_spanish.set(is_spanish);
    }

    pub(crate) fn language(&self) -> Language {
        if self
            .is_spanish
            .get()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            Language::Es
        } else {
            Language::En
        }
    }

    /// The selection it reads.
    #[must_use]
    pub fn selection(&self) -> &Arc<Selection> {
        &self.selection
    }

    /// Turns snapping on or off.
    pub fn set_snap(&self, on: bool) {
        self.snap.store(on, Ordering::Relaxed);
    }

    /// Finds what `selected` names in its cell's last frame.
    fn find(&self, selected: &Selected) -> Option<Found> {
        let key = selected.primary()?;
        self.host
            .read_drawn(&selected.cell, |record: &FrameRecord, program| {
                let element = *pick::by_key(record, key)?;
                let (file, project) = pick::file_of(record, &element)?;
                let others = selected.keys[..selected.keys.len().saturating_sub(1)]
                    .iter()
                    .filter_map(|k| pick::by_key(record, *k))
                    .map(|e| area(e.rect))
                    .collect();
                let hover = selected
                    .hover
                    .as_ref()
                    .filter(|(cell, k)| *cell == selected.cell && *k != key)
                    .and_then(|(_, k)| pick::by_key(record, *k))
                    .map(|e| area(e.rect))
                    .into_iter()
                    .collect();
                let kind = pick::kind_of(record, &element);
                let enter = super::flow::entered_view(record, &element).and_then(|name| {
                    let decl = program.views.iter().find(|v| v.name.as_str() == name)?;
                    let (path, _) = program.path_of(decl.span)?;
                    Some((name.to_string(), path))
                });
                Some(Found {
                    lock: super::flow::lock_reason_in(
                        self.language(),
                        record,
                        &element,
                        kind,
                        &program.program.declarations,
                    ),
                    first: super::flow::first_copy(record, &element).map(|e| e.key),
                    enter,
                    element,
                    program: Arc::clone(program),
                    file: file.to_string(),
                    project,
                    parent: pick::parent_of(record, &element).is_some(),
                    kind: kind.to_string(),
                    children: pick::children_of(record, &element)
                        .map(|c| c.rect)
                        .collect(),
                    others,
                    hover,
                })
            })?
    }

    /// The snapping of `program`, worked out once for each program.
    fn snapper(&self, program: &Arc<Resolved>) -> Arc<Snapper> {
        let mut cached = lock(&self.snapper);
        if let Some((of, snapper)) = cached.as_ref() {
            if Arc::ptr_eq(of, program) {
                return Arc::clone(snapper);
            }
        }
        let texts = program
            .program
            .source_map
            .entries()
            .iter()
            .filter(|e| e.is_project())
            .map(|e| e.source.as_str());
        let made = Arc::new(Snapper::new(texts, &program.theme));
        *cached = Some((Arc::clone(program), Arc::clone(&made)));
        made
    }

    /// The selected element as it is now, as the panel shows it, with
    /// whether there is an edit to undo and one to redo.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn state(&self, (can_undo, can_redo): (bool, bool)) -> InspectorState {
        let selected = self.selection.get();
        let drag = lock(&self.drag)
            .now
            .as_ref()
            .map(|d| (d.name.clone(), d.value));
        let mut state = InspectorState {
            version: i64::try_from(selected.version).unwrap_or(i64::MAX),
            cell: selected.cell.clone(),
            count: i64::try_from(selected.keys.len()).unwrap_or(i64::MAX),
            snap: self.snap.load(Ordering::Relaxed),
            can_undo,
            can_redo,
            drag_value: drag.as_ref().map_or(0, |d| d.1),
            dragging: drag.map(|d| d.0).unwrap_or_default(),
            placing: selected
                .placing
                .as_ref()
                .map(|p| p.name.clone())
                .unwrap_or_default(),
            refused: selected.refused.clone(),
            by_editor: selected.by_editor,
            ..InspectorState::default()
        };
        if let Some(aim) = &selected.aim {
            if let Some(target) = self.target_at(&aim.cell, aim.at, aim.moving) {
                state.aim_cell.clone_from(&aim.cell);
                state.insertion.push(target.line);
                state.into.push(target.around);
            }
        }
        state.entered = i64::try_from(selected.entered).unwrap_or(i64::MAX);
        self.branches(&selected, &mut state);
        let Some(mut found) = self.find(&selected) else {
            return state;
        };
        state.selected = true;
        state.key = found.element.key.0.to_string();
        state.first = found.first.is_some();
        if let Some((view, file)) = found.enter.take() {
            state.enter = view;
            state.enter_file = file;
        }
        state.kind.clone_from(&found.kind);
        state.file.clone_from(&found.file);
        let rect = area(found.element.rect);
        state.x = rect.x;
        state.y = rect.y;
        state.w = rect.w;
        state.h = rect.h;
        state.others = std::mem::take(&mut found.others);
        state.hover = std::mem::take(&mut found.hover);
        state.parent = found.parent;
        if !found.project {
            state.locked = found.lock.take().unwrap_or_default();
            return state;
        }
        // The panel reads the file as the frame was drawn from it, so the
        // record's spans name its elements even while a save is on its way.
        let lang = self.language();
        let Some(text) = found.program.text_of(&found.file) else {
            state.locked = words::say(
                lang,
                "{file} is not a file of the program",
                &[("file", Arg::from(found.file.as_str()))],
            );
            return state;
        };
        let (line, column) =
            byard_compiler::resolve::line_col(text, found.element.span.start as usize);
        state.line = i64::try_from(line).unwrap_or(0);
        state.column = i64::try_from(column).unwrap_or(0);
        // Drawn by Rust, a `Canvas`, an item after the first: where it is
        // written is known, and nothing of it is edited here.
        if let Some(reason) = found.lock.take() {
            state.locked = reason;
            return state;
        }
        let doc = match Document::new(text.to_owned()) {
            Ok(doc) => doc,
            Err(e) => {
                let err = e.to_string();
                state.locked = words::say(
                    lang,
                    "the file does not parse: {error}",
                    &[("error", Arg::from(err.as_str()))],
                );
                return state;
            }
        };
        let span = Span::new(found.element.span.start, found.element.span.end);
        let element = match props::describe(
            &doc,
            span,
            &found.program.views,
            &found.program.program.declarations,
        ) {
            Ok(element) => element,
            Err(e) => {
                state.locked = e.message(lang);
                return state;
            }
        };
        state.view.clone_from(&element.view);
        let dark = self.dark(&selected.cell);
        state.groups = groups(lang, &element, &doc, Some(&found.program), dark);
        // The handles stay while one is dragged: the dragged one is the
        // element the drag's moves go to.
        state.handles = handles(&element, &found);
        state
    }

    /// Lists in `state` the `when`s of the cell last pressed, or of the
    /// selection's.
    fn branches(&self, selected: &Selected, state: &mut InspectorState) {
        let cell = if selected.pressed.is_empty() {
            &selected.cell
        } else {
            &selected.pressed
        };
        if cell.is_empty() {
            return;
        }
        let forced = self.host.forced(cell);
        state.whens = self
            .host
            .read_drawn(cell, |record, program| {
                super::flow::whens(record, program, &forced)
            })
            .unwrap_or_default();
        state.branch_cell.clone_from(cell);
    }

    /// Whether `cell` is drawn dark.
    fn dark(&self, cell: &str) -> bool {
        self.host
            .state()
            .cells
            .iter()
            .find(|c| c.id == cell)
            .is_some_and(|c| c.dark)
    }

    /// The selected element and the file it is written in, read now.
    pub(super) fn element(
        &self,
        editor: &Editor,
    ) -> Result<(String, Element, Arc<Resolved>), Refused> {
        let lang = editor.language();
        let selected = self.selection.get();
        let found = self
            .find(&selected)
            .ok_or_else(|| Refused::Nothing(words::tr(lang, "nothing is selected").to_owned()))?;
        if !found.project {
            return Err(Refused::Nothing(words::say(
                lang,
                "{kind} is written in a package",
                &[("kind", Arg::from(found.kind.as_str()))],
            )));
        }
        // The element as the frame drew it, found in the file it was drawn
        // from, then in the file as it is now: by its path, and only when it
        // is still the same text there (RFC-0078 Q3).
        let seen_text = found.program.text_of(&found.file).ok_or_else(|| {
            Refused::Nothing(words::say(
                lang,
                "{file} is not a file of the program",
                &[("file", Arg::from(found.file.as_str()))],
            ))
        })?;
        let seen = Document::new(seen_text.to_owned()).map_err(|e| Refused::Edit(e.to_string()))?;
        let span = Span::new(found.element.span.start, found.element.span.end);
        let node = props::node_at(&seen, span).ok_or_else(|| {
            Refused::Nothing(words::tr(lang, "no element of the file is written there").to_owned())
        })?;
        let doc =
            Document::new(editor.read(&found.file)?).map_err(|e| Refused::Edit(e.to_string()))?;
        let now = doc
            .node(&node.path)
            .filter(|now| {
                now.name == node.name
                    && slice(doc.source(), now.span) == slice(seen_text, node.span)
            })
            .ok_or_else(|| {
                Refused::Nothing(words::say(
                    lang,
                    "{file} changed since the preview drew it; try again once it redraws",
                    &[("file", Arg::from(found.file.as_str()))],
                ))
            })?;
        let element = props::describe(
            &doc,
            now.span,
            &found.program.views,
            &found.program.program.declarations,
        )
        .map_err(|e| Refused::Nothing(e.message(lang)))?;
        Ok((found.file, element, found.program))
    }

    /// Writes `input` for the selected element's attribute `name`, as the
    /// file writes values of its kind: one edit.
    ///
    /// # Errors
    ///
    /// Why nothing was written: nothing selected, an attribute that is
    /// locked or of another kind, an edit that would add an error.
    pub fn set(&self, editor: &Editor, name: &str, input: Input) -> Result<(), Refused> {
        let lang = editor.language();
        let (file, element, program) = self.element(editor)?;
        let prop = editable(lang, &element, name)?;
        let input = match input {
            Input::Typed(typed) => {
                let tokens = props::tokens(&program.theme, &prop.kind, &prop.name);
                read_typed(lang, prop, &tokens, &typed)?
            }
            input => input,
        };
        let text = value_text(lang, &element, prop, input)?;
        editor.apply(&file, &props::set(&element, prop, text))?;
        self.host.refresh();
        Ok(())
    }

    /// Writes one part of the selected element's tuple attribute `name`.
    ///
    /// # Errors
    ///
    /// As [`set`](Self::set), and when the attribute is not a tuple.
    pub fn set_part(
        &self,
        editor: &Editor,
        name: &str,
        part: &str,
        value: f64,
    ) -> Result<(), Refused> {
        let lang = editor.language();
        let (file, element, _) = self.element(editor)?;
        let prop = editable(lang, &element, name)?;
        let Value::Tuple(parts) = &prop.value else {
            return Err(Refused::Nothing(words::say(
                lang,
                "`{name}` is not written as a tuple",
                &[("name", Arg::from(name))],
            )));
        };
        let text = tuple_text(
            parts
                .iter()
                .map(|(n, v)| (n.as_str(), if n == part { value } else { *v })),
        );
        editor.apply(&file, &props::set(&element, prop, text))?;
        self.host.refresh();
        Ok(())
    }

    /// Writes the selected element's `name`, a single number, as the tuple
    /// `(vertical: n, horizontal: n)`, so each side can be set: an edit of
    /// its own (RFC-0078 §2).
    ///
    /// # Errors
    ///
    /// As [`set`](Self::set), and when the value is not one number.
    pub fn split(&self, editor: &Editor, name: &str) -> Result<(), Refused> {
        let lang = editor.language();
        let (file, element, _) = self.element(editor)?;
        let prop = editable(lang, &element, name)?;
        let n = match prop.value {
            Value::Number(n) => n,
            Value::Unset => 0.0,
            _ => {
                return Err(Refused::Nothing(words::say(
                    lang,
                    "`{name}` is not one number",
                    &[("name", Arg::from(name))],
                )));
            }
        };
        let text = tuple_text([("vertical", n), ("horizontal", n)].into_iter());
        editor.apply(&file, &props::set(&element, prop, text))?;
        self.host.refresh();
        Ok(())
    }

    /// Moves the handle `name` of the selected element to `delta` logical
    /// pixels of the preview from where the drag `gesture` began, snapped.
    /// The preview draws the value; nothing is written. Answers the value.
    ///
    /// # Errors
    ///
    /// Why the handle cannot move.
    pub fn drag(
        &self,
        editor: &Editor,
        name: &str,
        delta: f64,
        gesture: u64,
    ) -> Result<i64, Refused> {
        let mut drags = lock(&self.drag);
        if gesture <= drags.ended {
            // A late call of a drag that was let go.
            return Ok(drags.now.as_ref().map_or(0, |d| d.value));
        }
        if drags
            .now
            .as_ref()
            .is_none_or(|d| d.gesture != gesture || d.name != name)
        {
            if let Some(dropped) = drags.now.take() {
                self.host.draw_text(&dropped.file, None);
            }
            drags.now = Some(self.begin(editor, name, gesture)?);
        }
        let lang = editor.language();
        let Some(now) = drags.now.as_mut() else {
            return Err(Refused::Nothing(
                words::tr(lang, "no handle is dragged").to_owned(),
            ));
        };
        let value = self.snapped(lang, name, now.start + delta)?;
        if value != now.value {
            now.value = value;
            let change = handle_change(lang, &now.element, name, value)?;
            let text = editor.try_change(&now.file, &change)?;
            self.host.draw_text(&now.file, Some(text));
            self.selection_touched();
        }
        Ok(value)
    }

    /// Lets the handle `name` go at `delta` from where the drag `gesture`
    /// began: writes its value, one edit, unless it is where it began.
    ///
    /// # Errors
    ///
    /// Why it was not written; the preview then draws the file again.
    pub fn release(
        &self,
        editor: &Editor,
        name: &str,
        delta: f64,
        gesture: u64,
    ) -> Result<(), Refused> {
        let mut drags = lock(&self.drag);
        if gesture <= drags.ended {
            return Ok(());
        }
        drags.ended = gesture;
        let done = match drags.now.take() {
            Some(done) if done.gesture == gesture && done.name == name => done,
            other => {
                // Its moves have not arrived, or another drag's are here:
                // the release alone says where the handle went.
                if let Some(dropped) = other {
                    self.host.draw_text(&dropped.file, None);
                }
                self.begin(editor, name, gesture)?
            }
        };
        let lang = editor.language();
        let value = self.snapped(lang, name, done.start + delta);
        let written = value.and_then(|value| {
            if f64_eq(done.start, value) {
                return Ok(());
            }
            let change = handle_change(lang, &done.element, &done.name, value)?;
            editor.apply(&done.file, &change)
        });
        // The file now holds what was drawn, or the drag is dropped: the
        // preview draws the file.
        self.host.draw_text(&done.file, None);
        drop(drags);
        self.selection_touched();
        written
    }

    /// Drops the dragged handle without writing.
    pub fn cancel(&self) {
        let mut drags = lock(&self.drag);
        if let Some(done) = drags.now.take() {
            drags.ended = drags.ended.max(done.gesture);
            self.host.draw_text(&done.file, None);
            drop(drags);
            self.selection_touched();
        }
    }

    /// A drag of the handle `name` of the selected element, as gesture
    /// `gesture`, from its value now.
    fn begin(&self, editor: &Editor, name: &str, gesture: u64) -> Result<Drag, Refused> {
        let lang = editor.language();
        let (file, element, _) = self.element(editor)?;
        let start = self.handle_start(lang, &element, name)?;
        Ok(Drag {
            gesture,
            file,
            element,
            name: name.to_owned(),
            start,
            value: i64::MIN,
        })
    }

    /// `value` for attribute `name`, snapped as the handles snap now.
    fn snapped(&self, lang: Language, name: &str, value: f64) -> Result<i64, Refused> {
        let program = self.host.program().ok_or_else(|| {
            Refused::Nothing(words::tr(lang, "the previews have not run yet").to_owned())
        })?;
        Ok(self
            .snapper(&program)
            .snap(name, value, self.snap.load(Ordering::Relaxed)))
    }

    /// Selects the element that encloses the selected one, if any.
    pub fn select_parent(&self) {
        let selected = self.selection.get();
        let Some(key) = selected.primary() else {
            return;
        };
        let parent = self
            .host
            .read_record(&selected.cell, |record| {
                let element = pick::by_key(record, key)?;
                pick::parent_of(record, element).map(|p| p.key)
            })
            .flatten();
        if let Some(parent) = parent {
            self.selection.replace_primary(parent);
        }
    }

    /// Says the panel should be read again, though the selection is the
    /// same.
    fn selection_touched(&self) {
        self.selection.touch();
    }

    /// Where the handle `name` of `element` starts: the number written, or
    /// what an unset attribute is (0, or the size drawn for a width or a
    /// height).
    fn handle_start(&self, lang: Language, element: &Element, name: &str) -> Result<f64, Refused> {
        let prop = editable(lang, element, name)?;
        match &prop.value {
            Value::Number(n) => Ok(*n),
            Value::Unset if name == "width" || name == "height" => {
                let selected = self.selection.get();
                let found = self.find(&selected).ok_or_else(|| {
                    Refused::Nothing(words::tr(lang, "nothing is selected").to_owned())
                })?;
                let at = usize::from(name == "height") + 2;
                Ok(f64::from(found.element.rect[at]))
            }
            Value::Unset => Ok(0.0),
            _ => Err(Refused::Nothing(words::say(
                lang,
                "`{name}` is not written as one number",
                &[("name", Arg::from(name))],
            ))),
        }
    }
}

/// A value the panel writes.
#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    /// A number.
    Number(f64),
    /// A text, written as a string literal.
    Text(String),
    /// `true` or `false`.
    Bool(bool),
    /// A case of the attribute's choice.
    Case(String),
    /// One of the theme's tokens, written through the view's name for the
    /// theme.
    Token(String),
    /// A colour literal, `0xRRGGBB` (or with alpha), written in the form the
    /// file used.
    Color(i64),
    /// What was typed in the attribute's field, read as its kind reads it:
    /// a number, a text, a colour (`#1E8E3E`, `0x1E8E3E`) or one of the
    /// theme's tokens of its kind.
    Typed(String),
}

/// What `typed` is for `prop`: a token the theme has for its kind, or a
/// value of its kind.
fn read_typed(
    lang: Language,
    prop: &Prop,
    tokens: &[String],
    typed: &str,
) -> Result<Input, Refused> {
    let typed = typed.trim();
    if prop.kind == Kind::Text {
        return Ok(Input::Text(typed.to_owned()));
    }
    let bare = typed.rsplit('.').next().unwrap_or(typed);
    if tokens.iter().any(|t| t == bare) {
        return Ok(Input::Token(bare.to_owned()));
    }
    match prop.kind {
        Kind::Color => parse_color(typed).map(Input::Color).ok_or_else(|| {
            Refused::Nothing(words::say(
                lang,
                "`{typed}` is not a colour (#1E8E3E) or a colour token",
                &[("typed", Arg::from(typed))],
            ))
        }),
        Kind::Number | Kind::Length => typed
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .map(Input::Number)
            .ok_or_else(|| {
                Refused::Nothing(words::say(
                    lang,
                    "`{name}` takes a number, not `{typed}`",
                    &[
                        ("name", Arg::from(prop.name.as_str())),
                        ("typed", Arg::from(typed)),
                    ],
                ))
            }),
        Kind::Choice(_) => Ok(Input::Case(typed.to_owned())),
        Kind::Typo => Ok(Input::Token(bare.to_owned())),
        Kind::Bool => match typed {
            "true" => Ok(Input::Bool(true)),
            "false" => Ok(Input::Bool(false)),
            _ => Err(Refused::Nothing(words::say(
                lang,
                "`{name}` is true or false",
                &[("name", Arg::from(prop.name.as_str()))],
            ))),
        },
        Kind::Event => Err(Refused::Nothing(words::say(
            lang,
            "`{name}` is a handler, written in the editor: add it with Add handler",
            &[("name", Arg::from(prop.name.as_str()))],
        ))),
        Kind::Text | Kind::Other => Err(Refused::Nothing(words::say(
            lang,
            "`{name}` is not edited on the canvas",
            &[("name", Arg::from(prop.name.as_str()))],
        ))),
    }
}

/// A colour typed as `#RRGGBB`, `0xRRGGBB` or `RRGGBB`, with or without
/// two digits of alpha first.
fn parse_color(typed: &str) -> Option<i64> {
    let digits = typed
        .strip_prefix('#')
        .or_else(|| typed.strip_prefix("0x"))
        .or_else(|| typed.strip_prefix("0X"))
        .unwrap_or(typed);
    if !matches!(digits.len(), 6 | 8) {
        return None;
    }
    i64::from_str_radix(digits, 16).ok()
}

/// `input` as byld, for `prop` of `element`.
fn value_text(
    lang: Language,
    element: &Element,
    prop: &Prop,
    input: Input,
) -> Result<String, Refused> {
    let wrong = |what: &str| {
        Err(Refused::Nothing(words::say(
            lang,
            "`{name}` does not take {what}",
            &[
                ("name", Arg::from(prop.name.as_str())),
                ("what", Arg::from(what)),
            ],
        )))
    };
    match (input, &prop.kind) {
        (Input::Number(n), Kind::Number | Kind::Length) if n.is_finite() => {
            Ok(props::number_text(n))
        }
        (Input::Number(_), _) => wrong(words::tr(lang, "a number")),
        (Input::Text(text), Kind::Text) => Ok(props::quote(&text)),
        (Input::Text(_), _) => wrong(words::tr(lang, "a text")),
        (Input::Bool(on), Kind::Bool) => Ok(on.to_string()),
        (Input::Bool(_), _) => wrong(words::tr(lang, "true or false")),
        (Input::Case(case), Kind::Choice(cases)) if cases.contains(&case) => Ok(case),
        (Input::Case(case), _) => wrong(&format!("`{case}`")),
        (Input::Token(token), Kind::Color | Kind::Typo | Kind::Length) => {
            let Some(theme) = &element.theme else {
                return Err(Refused::Nothing(words::say(
                    lang,
                    "`{view}` does not inject the theme, so a token cannot be written; \
                     add `inject Theme as t` in the editor",
                    &[("view", Arg::from(element.view.as_str()))],
                )));
            };
            let name_ok =
                !token.is_empty() && token.chars().all(|c| c.is_alphanumeric() || c == '_');
            if name_ok {
                Ok(format!("{theme}.{token}"))
            } else {
                wrong(&words::say(
                    lang,
                    "the token `{token}`",
                    &[("token", Arg::from(token.as_str()))],
                ))
            }
        }
        (Input::Token(_), _) => wrong(words::tr(lang, "a theme token")),
        (Input::Color(rgb), Kind::Color) => {
            let like = prop.written.as_ref().map(|(t, _)| t.as_str());
            Ok(props::color_text(rgb, like))
        }
        (Input::Color(_), _) => wrong(words::tr(lang, "a colour")),
        // Read before this is called.
        (Input::Typed(_), _) => wrong(words::tr(lang, "text to be read")),
    }
}

/// The text at `span` of `text`.
pub(super) fn slice(text: &str, span: Span) -> &str {
    text.get(span.start as usize..span.end as usize)
        .unwrap_or("")
}

/// Whether `a` and `b` are the same number.
fn f64_eq(a: f64, b: i64) -> bool {
    // A layout value is far below 2^53.
    #[allow(clippy::cast_precision_loss)]
    let b = b as f64;
    (a - b).abs() < f64::EPSILON
}

/// The attribute `name` of `element`, if the panel can write it.
fn editable<'e>(lang: Language, element: &'e Element, name: &str) -> Result<&'e Prop, Refused> {
    let prop = element
        .props
        .iter()
        .find(|p| p.name == name)
        .ok_or_else(|| {
            Refused::Nothing(words::say(
                lang,
                "{element} has no `{name}`",
                &[
                    ("element", Arg::from(element.name.as_str())),
                    ("name", Arg::from(name)),
                ],
            ))
        })?;
    if prop.value == Value::Locked {
        let text = prop.written.as_ref().map_or("", |(t, _)| t.as_str());
        return Err(Refused::Nothing(words::say(
            lang,
            "`{name}` is set by an expression, `{text}`; change it in the editor",
            &[("name", Arg::from(name)), ("text", Arg::from(text))],
        )));
    }
    if prop.kind == Kind::Other {
        return Err(Refused::Nothing(words::say(
            lang,
            "`{name}` is not edited on the canvas",
            &[("name", Arg::from(name))],
        )));
    }
    Ok(prop)
}

/// The change that writes `value` for the handle `name`.
fn handle_change(
    lang: Language,
    element: &Element,
    name: &str,
    value: i64,
) -> Result<Change, Refused> {
    let prop = editable(lang, element, name)?;
    Ok(props::set(element, prop, value.to_string()))
}

/// `(name: value, …)`, with positional parts (named by their index) left
/// unnamed.
fn tuple_text<'a>(parts: impl Iterator<Item = (&'a str, f64)>) -> String {
    let inner: Vec<String> = parts
        .map(|(name, value)| {
            if name.parse::<usize>().is_ok() {
                props::number_text(value)
            } else {
                format!("{name}: {}", props::number_text(value))
            }
        })
        .collect();
    format!("({})", inner.join(", "))
}

/// The handles `element` has: one for each of [`HANDLES`] whose value is a
/// number or unset, placed on the element as `found` draws it.
fn handles(element: &Element, found: &Found) -> Vec<Handle> {
    let [left, top, width, height] = found.element.rect.map(f64::from);
    let number = |name: &str| -> Option<f64> {
        let prop = element.props.iter().find(|p| p.name == name)?;
        match prop.value {
            Value::Number(n) => Some(n),
            Value::Unset if matches!(prop.kind, Kind::Number | Kind::Length) => Some(0.0),
            _ => None,
        }
    };
    let mut out = Vec::new();
    let mut add = |name: &str, value: f64, at: (f64, f64), axis: &str, sign: f64| {
        out.push(Handle {
            name: name.to_string(),
            value: whole(value),
            x: at.0,
            y: at.1,
            axis: axis.to_string(),
            sign,
        });
    };
    for name in HANDLES {
        let Some(value) = number(name) else {
            continue;
        };
        match name {
            "width" => add(name, width, (left + width, top + height / 2.0), "x", 1.0),
            "height" => add(name, height, (left + width / 2.0, top + height), "y", 1.0),
            "p" => add(name, value, (left + value, top + height / 2.0), "x", 1.0),
            "m" => add(name, value, (left - value, top + height / 2.0), "x", -1.0),
            "radius" => add(
                name,
                value,
                (left + value.min(width / 2.0), top + value.min(height / 2.0)),
                "x",
                1.0,
            ),
            "gap" => {
                let [first, second, ..] = found.children.as_slice() else {
                    continue;
                };
                match found.kind.as_str() {
                    "Row" => {
                        let end = f64::from(first[0] + first[2]);
                        let mid = f64::midpoint(end, f64::from(second[0]));
                        add(name, value, (mid, top + height / 2.0), "x", 1.0);
                    }
                    "Column" => {
                        let end = f64::from(first[1] + first[3]);
                        let mid = f64::midpoint(end, f64::from(second[1]));
                        add(name, value, (left + width / 2.0, mid), "y", 1.0);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    out
}

/// `value` rounded to a whole pixel.
fn whole(value: f64) -> i64 {
    if !value.is_finite() {
        return 0;
    }
    // A layout value is far smaller than an i64.
    #[allow(clippy::cast_possible_truncation)]
    let rounded = value.round().clamp(-1e12, 1e12) as i64;
    rounded
}

/// The panel's groups of `element`'s attributes.
fn groups(
    lang: Language,
    element: &Element,
    doc: &Document,
    program: Option<&Resolved>,
    dark: bool,
) -> Vec<PropGroup> {
    let mut out: Vec<PropGroup> = Vec::new();
    for prop in &element.props {
        let title = prop.group.title_in(lang);
        let row = row(prop, doc.source(), program, dark);
        match out.last_mut() {
            Some(group) if group.title == title => group.props.push(row),
            _ => out.push(PropGroup {
                title: title.to_owned(),
                props: vec![row],
            }),
        }
    }
    out
}

/// One attribute as the panel shows it.
fn row(prop: &Prop, source: &str, program: Option<&Resolved>, dark: bool) -> PropRow {
    let theme = program.map(|p| &p.theme);
    let kind = match &prop.kind {
        Kind::Number => "number",
        Kind::Text => "text",
        Kind::Bool => "bool",
        Kind::Choice(_) => "choice",
        Kind::Color => "color",
        Kind::Typo => "typo",
        Kind::Length => "length",
        Kind::Event => "event",
        Kind::Other => "other",
    };
    let mut row = PropRow {
        name: prop.name.clone(),
        kind: kind.to_string(),
        swatch: -1,
        scrub: prop.whole && matches!(prop.value, Value::Number(_) | Value::Unset),
        ..PropRow::default()
    };
    if let Some((text, span)) = &prop.written {
        row.text.clone_from(text);
        let (line, column) = byard_compiler::resolve::line_col(source, span.start as usize);
        row.line = i64::try_from(line).unwrap_or(0);
        row.column = i64::try_from(column).unwrap_or(0);
    }
    row.options = match &prop.kind {
        Kind::Choice(cases) => cases.clone(),
        kind => theme
            .map(|t| props::tokens(t, kind, &prop.name))
            .unwrap_or_default(),
    };
    let (form, value) = match &prop.value {
        Value::Unset => ("unset", String::new()),
        Value::Number(n) => {
            row.number = *n;
            ("literal", props::number_text(*n))
        }
        Value::Text(text) => ("literal", text.clone()),
        Value::Bool(on) => {
            row.on = *on;
            ("literal", on.to_string())
        }
        Value::Case(case) => ("literal", case.clone()),
        Value::Color(rgb) => {
            row.swatch = rgb & 0x00FF_FFFF;
            ("literal", row.text.clone())
        }
        Value::Token(token) => {
            if prop.kind == Kind::Color {
                row.swatch = theme.and_then(|t| t.color(token, dark)).unwrap_or(-1);
            }
            ("token", token.clone())
        }
        Value::Tuple(parts) => {
            row.parts = parts
                .iter()
                .map(|(name, value)| Part {
                    name: name.clone(),
                    value: *value,
                })
                .collect();
            ("tuple", row.text.clone())
        }
        Value::Locked => ("locked", row.text.clone()),
    };
    row.form = form.to_string();
    row.value = value;
    row
}
