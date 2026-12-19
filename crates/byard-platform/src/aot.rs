//! Window host for the fixed, single-column subset of compiled Byld views.
//! Only the generated model crosses into the logic thread. All drawing goes
//! through the regular engine and its frame relay.

use crate::WinitHost;
use byard_core::frame::{BoxInstance, RenderFrame, TargetId, TextAlign, TextLine, Transform};
use byard_core::{
    ByardError, Engine, EventKind, InputEvent, InputPayload, KeyModifiers, LogicRuntime,
    PlatformHost, PointerButton, PointerId, PointerState, SurfaceId, WindowSize,
};
use std::fmt::{Arguments, Write as _};

/// Implemented by the Rust module emitted by `byard build --emit-window`.
pub trait View: Send + 'static {
    /// Append rows in source order. Action IDs stay stable for the view's lifetime.
    fn draw(&self, column: &mut Column<'_>);
    /// Apply a button action, returning the original source span on overflow.
    fn activate(&mut self, action: usize) -> Option<std::ops::Range<u32>>;
}

const PAD: f32 = 20.0;
const HEIGHT: f32 = 44.0;
const STEP: f32 = 52.0;

#[derive(Clone, Copy)]
struct Button {
    top: f32,
    action: usize,
}

/// Row builder shared by the hit tester and the GPU frame.
pub struct Column<'a> {
    frame: &'a mut RenderFrame,
    buttons: &'a mut Vec<Button>,
    size: (f32, f32),
    y: f32,
    focus: Option<usize>,
    pressed: Option<usize>,
}

impl Column<'_> {
    /// Add one noninteractive row.
    pub fn text(&mut self, label: Arguments<'_>) {
        self.row(label, None);
    }

    /// Add a focusable button.
    pub fn button(&mut self, label: Arguments<'_>, action: usize) {
        self.row(label, Some(action));
    }

    fn row(&mut self, label: Arguments<'_>, action: Option<usize>) {
        let y = self.y;
        self.y += STEP;
        let width = self.size.0 - 2.0 * PAD;
        if y >= self.size.1 || width <= 0.0 {
            return;
        }
        if let Some(id) = action {
            self.buttons.push(Button { top: y, action: id });
            let color = if self.pressed == Some(id) {
                [0.02, 0.05, 0.23, 1.0]
            } else if self.focus == Some(id) {
                [0.15, 0.07, 0.52, 1.0]
            } else {
                [0.03, 0.12, 0.46, 1.0]
            };
            self.frame.push_instance(BoxInstance {
                rect: [PAD, y, width, HEIGHT],
                color,
                radii: [10.0; 4],
                transform: Transform::IDENTITY,
                smooth: 0.0,
            });
        }
        let inset = if action.is_some() { 12.0 } else { 0.0 };
        if width <= 2.0 * inset {
            return;
        }
        let mut text = self.frame.text_buffer();
        let _ = text.write_fmt(label);
        self.frame.push_text_wrapped(
            TextLine {
                x: PAD + inset,
                y: y + 10.0,
                text,
                font_size: 17.0,
                weight: if action.is_some() { 600 } else { 400 },
                family: None,
                variations: None,
                color: if action.is_some() {
                    [1.0; 4]
                } else {
                    [0.015, 0.023, 0.05, 1.0]
                },
                align: if action.is_some() {
                    TextAlign::Center
                } else {
                    TextAlign::Start
                },
                max_lines: 1,
                ellipsis: true,
                dirty: true,
            },
            Some(width - 2.0 * inset),
        );
    }
}

/// Logic-thread state for a compiled view. Use [`LogicRuntime::evaluate_tick`]
/// directly to drive the same model and frame builder without a window.
pub struct Runtime<V> {
    view: V,
    size: (f32, f32),
    buttons: Vec<Button>,
    pressed: Option<(PointerId, usize)>,
    focus: Option<usize>,
}

impl<V: View> Runtime<V> {
    /// Set the initial viewport in logical pixels.
    pub fn new(view: V, size: (f32, f32)) -> Self {
        Self {
            view,
            size,
            buttons: Vec::new(),
            pressed: None,
            focus: None,
        }
    }

    fn hit(&self, (x, y): (f32, f32)) -> Option<usize> {
        if x < PAD || x >= self.size.0 - PAD || y >= self.size.1 {
            return None;
        }
        self.buttons
            .iter()
            .find(|b| y >= b.top && y < b.top + HEIGHT)
            .map(|b| b.action)
    }

    fn activate(&mut self, id: usize) {
        if let Some(span) = self.view.activate(id) {
            eprintln!(
                "Byld integer overflow at bytes {}..{}",
                span.start, span.end
            );
        }
    }

    fn input(&mut self, event: &InputEvent) {
        match event.kind {
            EventKind::SurfaceResized => {
                self.size = event.pos;
                self.buttons
                    .retain(|b| b.top < self.size.1 && self.size.0 > 2.0 * PAD);
                self.pressed = None;
                if !self.buttons.iter().any(|b| Some(b.action) == self.focus) {
                    self.focus = None;
                }
            }
            EventKind::WindowFocus if matches!(event.payload, Some(InputPayload::Bool(false))) => {
                self.pressed = None;
                self.focus = None;
            }
            EventKind::PointerDown
                if self.pressed.is_none() && event.button == Some(PointerButton::Left) =>
            {
                self.focus = self.hit(event.pos);
                self.pressed = self.focus.map(|id| (event.pointer, id));
            }
            EventKind::PointerUp if event.button == Some(PointerButton::Left) => {
                if let Some((pointer, id)) = self.pressed
                    && pointer == event.pointer
                {
                    self.pressed = None;
                    if self.hit(event.pos) == Some(id) {
                        self.activate(id);
                    }
                }
            }
            EventKind::KeyDown
                if !event.repeat && !event.mods.ctrl && !event.mods.alt && !event.mods.meta =>
            {
                let Some(InputPayload::Key(key)) = &event.payload else {
                    return;
                };
                match key.as_str() {
                    "Tab" if !self.buttons.is_empty() => {
                        let n = self.buttons.len();
                        let current = self
                            .buttons
                            .iter()
                            .position(|b| Some(b.action) == self.focus);
                        let i = if event.mods.shift {
                            (current.unwrap_or(0) + n - 1) % n
                        } else {
                            current.map_or(0, |i| (i + 1) % n)
                        };
                        self.focus = Some(self.buttons[i].action);
                    }
                    "Enter" | "Space" | " " => {
                        if let Some(id) = self.focus {
                            self.activate(id);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

impl<V: View> LogicRuntime for Runtime<V> {
    fn evaluate_tick(
        &mut self,
        frame: &mut RenderFrame,
        events: &[InputEvent],
        _dirty: &[TargetId],
    ) {
        for event in events {
            self.input(event);
        }
        self.buttons.clear();
        frame.request_full_redraw();
        frame.push_instance(BoxInstance {
            rect: [0.0, 0.0, self.size.0, self.size.1],
            color: [0.95, 0.96, 0.99, 1.0],
            radii: [0.0; 4],
            transform: Transform::IDENTITY,
            smooth: 0.0,
        });
        self.view.draw(&mut Column {
            frame,
            buttons: &mut self.buttons,
            size: self.size,
            y: PAD,
            focus: self.focus,
            pressed: self.pressed.map(|(_, id)| id),
        });
    }
}

/// Run a compiled view on the main thread.
///
/// # Errors
/// Returns platform, GPU initialization or event loop failures.
pub fn run(title: &str, width: u32, height: u32, view: impl View) -> Result<(), ByardError> {
    byard_core::telemetry::limit_heap_arenas();
    WinitHost::new(title, width, height).run(Host {
        engine: None,
        view: Some(view),
        mods: KeyModifiers::default(),
    })
}

struct Host<V> {
    engine: Option<Engine>,
    view: Option<V>,
    mods: KeyModifiers,
}

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn logical(size: WindowSize) -> (f32, f32) {
    (
        size.width as f32 / size.scale_factor as f32,
        size.height as f32 / size.scale_factor as f32,
    )
}

impl<V> Host<V> {
    fn send(&self, event: InputEvent) {
        if let Some(engine) = &self.engine {
            engine.push_input(event);
        }
    }
}

impl<V: View> PlatformHost for Host<V> {
    fn on_resume(
        &mut self,
        instance: &wgpu::Instance,
        surface: wgpu::Surface<'static>,
        size: WindowSize,
        waker: byard_core::relay::FrameWaker,
    ) -> Result<(), ByardError> {
        let Some(view) = self.view.take() else {
            return Ok(());
        };
        let mut engine = pollster::block_on(Engine::init(
            instance,
            surface,
            size.width,
            size.height,
            size.scale_factor,
        ))?;
        engine.set_frame_waker(waker);
        engine.start_logic_from_view(move |_| Box::new(Runtime::new(view, logical(size))))?;
        self.engine = Some(engine);
        Ok(())
    }
    fn on_resize(&mut self, surface: SurfaceId, size: WindowSize) {
        if let Some(engine) = &mut self.engine {
            engine.on_resize(size.width, size.height, size.scale_factor);
            engine.push_input(InputEvent {
                kind: EventKind::SurfaceResized,
                surface,
                pos: logical(size),
                ..Default::default()
            });
        }
    }
    fn on_redraw(&mut self, _: SurfaceId) -> Result<(), ByardError> {
        if let Some(engine) = &mut self.engine {
            engine.render_latest()?;
        }
        Ok(())
    }
    fn on_pointer_input(
        &mut self,
        surface: SurfaceId,
        button: PointerButton,
        state: PointerState,
        x: f32,
        y: f32,
        pointer: PointerId,
    ) {
        let kind = match state {
            PointerState::Pressed => EventKind::PointerDown,
            PointerState::Released => EventKind::PointerUp,
        };
        self.send(InputEvent {
            surface,
            kind,
            button: Some(button),
            pointer,
            pos: (x, y),
            ..Default::default()
        });
    }
    fn on_modifiers(&mut self, mods: KeyModifiers) {
        self.mods = mods;
    }
    fn on_key(
        &mut self,
        surface: SurfaceId,
        key: &str,
        pressed: bool,
        _: byard_core::PhysicalKey,
        repeat: bool,
    ) {
        if pressed && !repeat {
            self.send(InputEvent {
                surface,
                kind: EventKind::KeyDown,
                mods: self.mods,
                payload: Some(InputPayload::Key(key.to_owned())),
                ..Default::default()
            });
        }
    }
    fn on_window_focus(&mut self, surface: SurfaceId, focused: bool) {
        if !focused {
            self.mods = KeyModifiers::default();
            self.send(InputEvent {
                surface,
                kind: EventKind::WindowFocus,
                payload: Some(InputPayload::Bool(false)),
                ..Default::default()
            });
        }
    }
}
