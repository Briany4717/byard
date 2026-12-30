//! Document-backed editors in compiled windows.
use byard_core::{
    Clipboard, EventKind, InputEvent, InputPayload, PointerButton,
    bridge::HostValue,
    code::{
        Document, Documents,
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
    /// Line height in logical pixels, or the default for this font.
    pub line_height: Option<f32>,
    /// Default text, selection and surface colours.
    pub theme: Theme,
    /// Editor-specific named values in source order.
    pub props: Vec<(String, HostValue)>,
}

#[derive(Default)]
pub(super) struct Editors {
    docs: Option<Arc<Documents>>,
    revision: u64,
    pending: Option<u64>,
    live: HashMap<usize, Editor>,
}

impl Editors {
    pub fn begin(&mut self) {
        self.pending = None;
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
    pub fn dirty(&self) -> bool {
        self.docs
            .as_ref()
            .is_some_and(|docs| docs.frame_revision() != self.revision)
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
        config: CodeEditor,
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
        let state = self.live.entry(key).or_default();
        if !matches!((&state.doc, &doc), (Some(old), Some(new)) if Arc::ptr_eq(old, new)) {
            state.geom = None;
            state.preedit.clear();
            state.glide = Glide::default();
        }
        state.doc = doc;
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
}

impl Editor {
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
        self.geom = Some(result.geom);
    }

    pub fn keyboard(&mut self, ev: &InputEvent, clipboard: &mut dyn Clipboard) -> bool {
        let (Some(doc), Some(g)) = (&self.doc, &self.geom) else {
            return false;
        };
        let feel = g.feel;
        match (&ev.kind, &ev.payload) {
            (EventKind::KeyDown, Some(InputPayload::Key(key))) if feel.claims(key, ev.mods) => {
                if self.preedit.is_empty() {
                    feel.key_down(doc, key, ev.mods, clipboard, ev.time_ms, g.page_lines());
                }
                true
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
                    return feel.text_input(doc, text, ev.mods, ev.time_ms).is_some();
                }
                true
            }
            _ => false,
        }
    }

    pub fn pointer(
        &mut self,
        ev: &InputEvent,
        held: bool,
        measurer: &mut Option<TextMeasurer>,
    ) -> bool {
        let (Some(doc), Some(g)) = (&self.doc, &self.geom) else {
            return false;
        };
        match ev.kind {
            EventKind::Wheel | EventKind::Scroll => return g.scroll_by(doc, ev.delta, ev.mods.alt),
            EventKind::PointerUp if held => {
                doc.update_in_view(byard_core::code::Buffer::release);
                return true;
            }
            EventKind::PointerDown if ev.button == Some(PointerButton::Left) => (),
            EventKind::PointerMove if held => (),
            _ => return false,
        }
        let [x, y] = g.frame.unwrap_or_default().undo_point([ev.pos.0, ev.pos.1]);
        let metrics = RefCell::new(measurer.take());
        doc.update_in_view(|buffer| {
            let pos = self
                .renderer
                .place_at(g, &metrics, buffer, buffer.scroll(), (x, y));
            if held {
                buffer.drag_to(pos);
            } else {
                buffer.press(pos, ev.mods.shift, ev.clicks.max(1));
            }
        });
        *measurer = metrics.into_inner();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Column, Details, Runtime, Style, View};
    use super::*;
    use byard_core::{LogicRuntime, code::Buffer};

    struct Page;
    impl View for Page {
        fn draw(&self, column: &mut Column<'_>) {
            column.code_editor(
                7,
                CodeEditor {
                    document: "main".into(),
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
        let mut runtime = Runtime::new_with_shared(Page, (300., 120.), shared);
        let initial = tick(&mut runtime, &[]);
        assert!(initial.texts().iter().any(|run| run.text == "alpha"));
        assert!(initial.text_input().is_none());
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
        assert_eq!(first.read(Buffer::to_text), "alphaX");
        tick(&mut runtime, &[text(EventKind::CompositionCommit, "か")]);
        assert_eq!(first.read(Buffer::to_text), "alphaXか");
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
}
