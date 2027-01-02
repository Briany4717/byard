//! Document-backed editors in compiled windows.
use byard_core::{
    Clipboard, EventKind, InputEvent, InputPayload, PointerButton,
    bridge::HostValue,
    code::{
        Document, Documents, Keymap, Pos,
        events::{CaretInfo, Observed},
        motion,
        render::{
            Draw, Geom, Glide, Renderer,
            properties::{Appearance, Theme},
        },
    },
    controls::Spot,
    edit::FieldFont,
    frame::{Rect, RenderFrame},
    relay::WakeHub,
    render::Shared,
    text::TextMeasurer,
};
use std::{cell::RefCell, collections::HashMap, sync::Arc};

/// Resolved inputs of one compiled editor, keyed independently of its document.
pub struct CodeEditor {
    /// Key in the application’s shared documents.
    pub document: String,
    /// Dynamic font family overriding the theme's lettering.
    pub font: Option<String>,
    /// Line height in logical pixels, or the default for this font.
    pub line_height: Option<f32>,
    /// Default text, selection and surface colours.
    pub theme: Theme,
    /// Editor-specific named values in source order.
    pub props: Vec<(String, HostValue)>,
    /// Typed editor handlers bound to this instance.
    pub events: Vec<(&'static str, usize)>,
}

#[derive(Default)]
pub(super) struct Editors {
    docs: Option<Arc<Documents>>,
    revision: u64,
    pending: Option<u64>,
    live: HashMap<usize, Editor>,
    order: Vec<usize>,
}

impl Editors {
    pub fn begin(&mut self) {
        self.pending = None;
        self.order.clear();
        for editor in self.live.values_mut() {
            editor.seen = false;
        }
    }
    pub fn sweep(&mut self) {
        if let Some(revision) = self.pending.take() {
            self.revision = revision;
        }
        self.live.retain(|_, editor| editor.seen);
        if self.live.is_empty() {
            self.docs = None;
        }
    }
    pub fn deliver(&mut self, mut send: impl FnMut(usize, HostValue)) {
        for key in &self.order {
            if let Some(editor) = self.live.get_mut(key) {
                for (id, value) in editor.pending.drain(..) {
                    send(id, value);
                }
            }
        }
    }
    pub fn dirty(&self) -> bool {
        self.docs
            .as_ref()
            .is_some_and(|docs| docs.frame_revision() != self.revision)
    }
    pub fn is_empty(&self) -> bool {
        self.live.is_empty()
    }
    pub fn contains(&self, key: usize) -> bool {
        self.live.get(&key).is_some_and(|editor| editor.seen)
    }
    pub fn get(&mut self, key: usize) -> Option<&mut Editor> {
        let editor = self.live.get_mut(&key).filter(|editor| editor.seen)?;
        let docs = self.docs.as_ref()?;
        if docs.frame_revision() != self.pending.unwrap_or(self.revision) {
            let doc = editor.doc.as_ref()?;
            if !Arc::ptr_eq(doc, &docs.get(doc.key())?) {
                return None;
            }
        }
        Some(editor)
    }
    pub fn mount(
        &mut self,
        key: usize,
        mut config: CodeEditor,
        shared: &Shared,
        hub: Option<&Arc<WakeHub>>,
    ) {
        if self.docs.is_none() {
            self.docs = shared.get::<Documents>();
            if let (Some(docs), Some(hub)) = (&self.docs, hub) {
                docs.set_wake(hub.frame_wake());
            }
        }
        let Some(docs) = &self.docs else {
            return;
        };
        self.pending.get_or_insert_with(|| docs.frame_revision());
        let doc = docs.get(&config.document);
        self.order.push(key);
        let state = self.live.entry(key).or_default();
        if !matches!((&state.doc, &doc), (Some(old), Some(new)) if Arc::ptr_eq(old, new)) {
            state.geom = None;
            state.last = None;
            state.hover = None;
            state.zoom = 0.;
            state.pending.clear();
            state.preedit.clear();
            state.glide = Glide::default();
        }
        state.doc = doc;
        state.handlers = std::mem::take(&mut config.events);
        state.config = Some(config);
        state.seen = true;
    }
}

#[derive(Default)]
pub(super) struct Editor {
    seen: bool,
    config: Option<CodeEditor>,
    doc: Option<Arc<Document>>,
    geom: Option<Geom>,
    renderer: Renderer,
    glide: Glide,
    preedit: String,
    last: Option<Observed>,
    tops: Vec<f32>,
    hover: Option<Pos>,
    zoom: f32,
    handlers: Vec<(&'static str, usize)>,
    pending: Vec<(usize, HostValue)>,
}

fn int(n: usize) -> HostValue {
    HostValue::Int(i64::try_from(n).unwrap_or(i64::MAX))
}
fn number(n: f32) -> HostValue {
    HostValue::Float(f64::from(n))
}
fn record<const N: usize>(fields: [(&str, HostValue); N]) -> HostValue {
    HostValue::Record(fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

impl Editor {
    fn handler(&self, event: &str) -> Option<usize> {
        self.handlers
            .iter()
            .find(|(name, _)| *name == event)
            .map(|(_, id)| *id)
    }

    fn observe(&mut self, now: Observed, tops: Vec<f32>, geom: &Geom) {
        let events = now.changes_since(self.last.replace(now), self.tops != tops);
        self.tops = tops;
        // The change handler runs first so the caret handler sees whether
        // this motion was an edit or only navigation.
        if events.change
            && let Some(id) = self.handler("change")
        {
            self.pending.push((
                id,
                record([
                    (
                        "version",
                        HostValue::Int(i64::try_from(now.version).unwrap_or(i64::MAX)),
                    ),
                    ("modified", HostValue::Bool(now.modified)),
                ]),
            ));
        }
        if events.caret
            && let Some(id) = self.handler("caret")
            && let Some(doc) = &self.doc
        {
            let payload = doc.read(|buffer| {
                let c = CaretInfo::read(buffer, geom.tab);
                record([
                    ("line", int(c.line)),
                    ("column", int(c.column)),
                    ("offset", int(c.offset)),
                    ("selected", int(c.selected)),
                    ("word", HostValue::Str(c.word.to_owned())),
                    ("before", HostValue::Str(c.before.to_owned())),
                    ("x", number(now.caret_xy.0)),
                    ("y", number(now.caret_xy.1)),
                    ("height", number(geom.line_h)),
                ])
            });
            self.pending.push((id, payload));
        }
        if events.scroll
            && let Some(id) = self.handler("scroll")
        {
            self.pending.push((
                id,
                record([
                    ("x", number(now.scroll.0)),
                    ("y", number(now.scroll.1)),
                    ("line", int(now.first + 1)),
                    ("gutter", number(now.gutter)),
                    (
                        "tops",
                        HostValue::List(self.tops.iter().copied().map(number).collect()),
                    ),
                ]),
            ));
        }
    }

    pub fn paint(
        &mut self,
        frame: &mut RenderFrame,
        spot: &Spot,
        mut font: FieldFont,
        measurer: &mut Option<TextMeasurer>,
        focused: bool,
    ) {
        let (Some(doc), Some(config)) = (&self.doc, self.config.take()) else {
            return;
        };
        if !focused {
            self.preedit.clear();
        }
        let appearance = Appearance::from_props(&config.props, config.theme, spot.opacity);
        let [x, y, w, h] = spot.rect;
        if let Some(family) = config.font.filter(|v| !v.is_empty()) {
            font.family = Some(Arc::from(family));
        }
        font.size = font.size.max(1.);
        let line_height = config
            .line_height
            .unwrap_or_else(|| (font.size * 1.7).round());
        let metrics = RefCell::new(measurer.take());
        let result = self.renderer.draw(
            doc,
            frame,
            &metrics,
            &mut self.glide,
            Draw {
                rect: Rect::new(x, y, w, h),
                transform: spot.transform,
                input_transform: Some(spot.transform),
                scrolled: (0., 0.),
                font,
                line_height,
                look: &appearance.look,
                feel: appearance.feel,
                palette: &appearance.palette,
                asked: &appearance.asked,
                focused,
                shows: focused,
                preedit: (!self.preedit.is_empty()).then_some(self.preedit.as_str()),
                clock: None,
                drop_at: None,
                over: false,
            },
        );
        *measurer = metrics.into_inner();
        self.observe(result.observed, result.tops, &result.geom);
        self.geom = Some(result.geom);
    }

    pub fn keyboard(&mut self, ev: &InputEvent, clipboard: &mut dyn Clipboard) -> bool {
        let (Some(doc), Some(g)) = (&self.doc, &self.geom) else {
            return false;
        };
        let feel = g.feel;
        match (&ev.kind, &ev.payload) {
            (EventKind::KeyDown, Some(InputPayload::Key(key))) => {
                if self.preedit.is_empty() {
                    feel.key_down(doc, key, ev.mods, clipboard, ev.time_ms, g.page_lines());
                }
                if let Some(id) = self.handler("key_down") {
                    self.pending.push((id, HostValue::Str(key.to_owned())));
                }
                feel.claims(key, ev.mods)
            }
            (EventKind::Composition, Some(InputPayload::Preedit { text, .. }))
                if !feel.read_only =>
            {
                self.preedit.clone_from(text);
                true
            }
            (EventKind::CompositionEnd, _) => {
                self.preedit.clear();
                true
            }
            (
                EventKind::CompositionCommit | EventKind::TextInput,
                Some(InputPayload::Key(text)),
            ) => {
                if ev.kind == EventKind::CompositionCommit {
                    self.preedit.clear();
                }
                if self.preedit.is_empty() {
                    let accepted = feel.text_input(doc, text, ev.mods, ev.time_ms).is_some();
                    if accepted && let Some(id) = self.handler("text_input") {
                        self.pending.push((id, HostValue::Str(text.to_owned())));
                    }
                    return accepted;
                }
                true
            }
            _ => false,
        }
    }

    fn zoom_by(&mut self, ev: &InputEvent) -> bool {
        if Keymap::here().is_shortcut(ev.mods)
            && let Some(id) = self.handler("zoom")
        {
            const STEP: f32 = 24.;
            self.zoom += ev.delta.1;
            #[allow(clippy::cast_possible_truncation)]
            let steps = (self.zoom / STEP).trunc() as i64;
            self.zoom %= STEP;
            if steps != 0 {
                self.pending.push((id, HostValue::Int(steps)));
            }
            return true;
        }
        false
    }

    pub fn pointer(
        &mut self,
        ev: &InputEvent,
        held: bool,
        measurer: &mut Option<TextMeasurer>,
    ) -> bool {
        if matches!(ev.kind, EventKind::Wheel | EventKind::Scroll) && self.zoom_by(ev) {
            return true;
        }
        let (Some(doc), Some(g)) = (&self.doc, &self.geom) else {
            return false;
        };
        match ev.kind {
            EventKind::Wheel | EventKind::Scroll => {
                return g.scroll_by(doc, ev.delta, ev.mods.alt);
            }
            EventKind::PointerUp if held => {
                doc.update_in_view(byard_core::code::Buffer::release);
                return true;
            }
            EventKind::PointerDown if ev.button == Some(PointerButton::Left) => (),
            EventKind::PointerMove if held => (),
            EventKind::PointerMove | EventKind::Hover if self.handler("hover_at").is_some() => (),
            _ => return false,
        }
        let [x, y] = g.frame.unwrap_or_default().undo_point([ev.pos.0, ev.pos.1]);
        let metrics = RefCell::new(measurer.take());
        let gutter = x < g.text_x - byard_core::code::render::TEXT_GAP / 2.;
        let gutter_tap = self
            .handler("gutter_tap")
            .filter(|_| gutter && !ev.mods.shift);
        let navigate = self
            .handler("navigate")
            .filter(|_| !gutter && !ev.mods.shift && Keymap::here().is_shortcut(ev.mods));
        let hover = self.handler("hover_at");
        doc.update_in_view(|buffer| {
            let pos = self
                .renderer
                .place_at(g, &metrics, buffer, buffer.scroll(), (x, y));
            if held {
                buffer.drag_to(pos);
            } else if ev.kind == EventKind::PointerDown {
                if let Some(id) = gutter_tap {
                    self.pending
                        .push((id, record([("line", int(pos.line + 1))])));
                } else {
                    buffer.press(
                        pos,
                        ev.mods.shift,
                        if gutter { 3 } else { ev.clicks.max(1) },
                    );
                    if let Some(id) = navigate {
                        let col = motion::visual_col(buffer.text().line(pos.line), pos.col, g.tab);
                        self.pending.push((
                            id,
                            record([
                                ("line", int(pos.line + 1)),
                                ("column", int(col + 1)),
                                ("offset", int(buffer.text().offset(pos))),
                            ]),
                        ));
                    }
                }
            } else if let Some(id) = hover {
                let point = (!gutter && x >= g.text_x && x < g.text_x + g.view_w).then_some(pos);
                if self.hover != point {
                    self.hover = point;
                    let (px, py) =
                        self.renderer
                            .place_of(g, &metrics, buffer, buffer.scroll(), pos);
                    let mark = point.and_then(|p| buffer.mark_at(p));
                    let col = motion::visual_col(buffer.text().line(pos.line), pos.col, g.tab);
                    self.pending.push((
                        id,
                        record([
                            ("line", int(point.map_or(0, |p| p.line + 1))),
                            ("column", int(point.map_or(0, |_| col + 1))),
                            (
                                "offset",
                                point.map_or(HostValue::Int(-1), |p| int(buffer.text().offset(p))),
                            ),
                            ("x", number(px)),
                            ("y", number(py)),
                            (
                                "message",
                                HostValue::Str(
                                    mark.map_or_else(String::new, |m| m.message.clone()),
                                ),
                            ),
                            (
                                "severity",
                                HostValue::Str(
                                    mark.map_or_else(String::new, |m| m.severity.name().to_owned()),
                                ),
                            ),
                        ]),
                    ));
                }
            }
        });
        *measurer = metrics.into_inner();
        held || ev.kind == EventKind::PointerDown
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Column, Details, Runtime, Style, View};
    use super::*;
    use byard_core::{LogicRuntime, code::Buffer};

    #[derive(Default)]
    struct Page {
        events: Vec<(usize, HostValue)>,
        shortcuts: Vec<(byard_core::KeyModifiers, String)>,
    }
    impl View for Page {
        fn native_result(
            &mut self,
            action: usize,
            value: HostValue,
        ) -> Option<super::super::Update> {
            self.events.push((action, value));
            None
        }
        fn shortcut(
            &mut self,
            mods: byard_core::KeyModifiers,
            key: &str,
        ) -> Option<super::super::Update> {
            self.shortcuts.push((mods, key.to_owned()));
            None
        }
        fn draw(&self, column: &mut Column<'_>) {
            column.code_editor(
                7,
                CodeEditor {
                    document: "main".into(),
                    font: None,
                    events: vec![
                        ("change", 1),
                        ("caret", 2),
                        ("scroll", 3),
                        ("key_down", 4),
                        ("text_input", 5),
                    ],
                    line_height: Some(20.),
                    theme: Theme {
                        primary: 0x0000_ff00,
                        on_surface: 0,
                        surface: 0x00ff_ffff,
                    },
                    props: vec![("line_numbers".into(), HostValue::Bool(false))],
                },
                &Style {
                    width: Some(300.),
                    height: Some(120.),
                    ..Style::default()
                },
            );
        }
        fn activate(&mut self, _: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
            None
        }
    }

    fn tick(runtime: &mut Runtime<Page>, input: &[InputEvent]) -> RenderFrame {
        let mut frame = RenderFrame::new();
        runtime.evaluate_tick(&mut frame, input, &[]);
        frame
    }
    fn text(kind: EventKind, text: &str) -> InputEvent {
        InputEvent {
            kind,
            payload: Some(InputPayload::Key(text.into())),
            ..Default::default()
        }
    }
    #[test]
    fn compiled_editor_edits_the_controller_document_and_rebinds_after_reopen() {
        let docs = Arc::new(Documents::new());
        let first = docs.open("main", "alpha", None);
        let mut shared = Shared::new();
        shared.insert(Arc::clone(&docs));
        let mut runtime = Runtime::new_with_shared(Page::default(), (300., 120.), shared);
        let initial = tick(&mut runtime, &[]);
        assert!(initial.texts().iter().any(|run| run.text == "alpha"));
        assert!(initial.text_input().is_none());
        let actions = |runtime: &mut Runtime<Page>| {
            std::mem::take(&mut runtime.view.events)
                .into_iter()
                .map(|(id, _)| id)
                .collect::<Vec<_>>()
        };
        assert_eq!(actions(&mut runtime), [2, 3]);
        let pointer = |kind| InputEvent {
            kind,
            pos: (7., 5.),
            button: Some(PointerButton::Left),
            ..Default::default()
        };
        let focused = tick(
            &mut runtime,
            &[
                pointer(EventKind::PointerDown),
                pointer(EventKind::PointerUp),
                text(EventKind::KeyDown, "End"),
                text(EventKind::TextInput, "X"),
                InputEvent {
                    kind: EventKind::Composition,
                    payload: Some(InputPayload::Preedit {
                        text: "か".into(),
                        cursor: None,
                    }),
                    ..Default::default()
                },
            ],
        );
        assert!(focused.text_input().is_some());
        assert_eq!(actions(&mut runtime), [4, 5, 1, 2]);
        assert_eq!(first.read(Buffer::to_text), "alphaX");
        tick(&mut runtime, &[text(EventKind::CompositionCommit, "か")]);
        assert_eq!(first.read(Buffer::to_text), "alphaXか");
        assert_eq!(actions(&mut runtime), [5, 1, 2]);
        first.update(|buffer| buffer.type_text("!", 3));
        assert!(runtime.wants_another_frame());
        let changed = tick(&mut runtime, &[]);
        assert!(changed.texts().iter().any(|line| line.text.contains('!')));
        docs.close("main");
        let second = docs.open("main", "beta", None);
        let reopened = tick(&mut runtime, &[text(EventKind::TextInput, "stale")]);
        assert!(reopened.texts().iter().any(|run| run.text == "beta"));
        tick(&mut runtime, &[text(EventKind::TextInput, "x")]);
        assert_eq!(first.read(Buffer::to_text), "alphaXか!");
        assert_eq!(second.read(Buffer::to_text), "xbeta");
    }

    #[test]
    fn focused_editor_with_key_down_lets_unclaimed_shortcuts_bubble() {
        let docs = Arc::new(Documents::new());
        let doc = docs.open("main", "alpha", None);
        let mut shared = Shared::new();
        shared.insert(docs);
        let mut runtime = Runtime::new_with_shared(Page::default(), (300., 120.), shared);
        tick(&mut runtime, &[]);
        let pointer = |kind| InputEvent {
            kind,
            pos: (7., 5.),
            button: Some(PointerButton::Left),
            ..Default::default()
        };
        tick(
            &mut runtime,
            &[
                pointer(EventKind::PointerDown),
                pointer(EventKind::PointerUp),
            ],
        );
        runtime.view.events.clear();
        let (save_mods, save_key) = byard_core::KeyModifiers::parse_chord("mod+s").unwrap();
        let save = InputEvent {
            kind: EventKind::KeyDown,
            payload: Some(InputPayload::Key(save_key.as_str().to_owned())),
            mods: save_mods,
            ..Default::default()
        };
        tick(&mut runtime, &[save]);
        assert_eq!(runtime.view.shortcuts, vec![(save_mods, save_key)]);
        assert!(runtime.view.events.iter().any(|(id, _)| *id == 4));
        runtime.view.shortcuts.clear();
        runtime.view.events.clear();
        tick(&mut runtime, &[text(EventKind::KeyDown, "Enter")]);
        assert_eq!(runtime.view.shortcuts, []);
        assert_eq!(doc.read(Buffer::to_text), "\nalpha");
    }
}
