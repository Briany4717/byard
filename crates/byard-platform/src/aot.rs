//! Window host for the row and column layout of compiled Byld views.
//! Only the generated model crosses into the logic thread. All drawing goes
//! through the regular engine and its frame relay.

use crate::WinitHost;
use byard_core::access::{
    AccessAction, AccessActions, AccessFlags, AccessId, AccessLive, AccessNode, AccessRequest,
    AccessRole,
};
use byard_core::frame::{BoxInstance, Rect, RenderFrame, TargetId, TextAlign, TextLine, Transform};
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
const BUTTON_ID_BASE: u32 = 1 << 31;

fn button_access_id(action: usize) -> Option<AccessId> {
    let action = u32::try_from(action).ok()?;
    (action < BUTTON_ID_BASE).then_some(AccessId(BUTTON_ID_BASE | action))
}

#[derive(Clone, Copy)]
struct Button {
    top: f32,
    left: f32,
    width: f32,
    height: f32,
    row: u32,
    action: usize,
}

#[derive(Clone, Copy)]
struct Row {
    top: f32,
    height: f32,
}

#[derive(Default)]
struct Style {
    width: Option<f32>,
    height: Option<f32>,
    size: Option<f32>,
    color: Option<[f32; 4]>,
}

/// Row builder shared by the hit tester and the GPU frame.
pub struct Column<'a> {
    frame: &'a mut RenderFrame,
    buttons: &'a mut Vec<Button>,
    rows: &'a mut Vec<Row>,
    size: (f32, f32),
    y: f32,
    focus: Option<usize>,
    pressed: Option<usize>,
    padding: f32,
    gap: f32,
    scroll: f32,
    row: u32,
    style: Style,
    measure_only: bool,
    cell: (u16, u16, f32),
    line_height: f32,
}

impl Column<'_> {
    /// Set the column's padding and spacing between rows.
    pub fn layout(&mut self, padding: f32, gap: f32) {
        self.padding = padding.max(0.0);
        self.gap = gap.max(0.0);
        self.y = self.padding;
    }

    /// Place the next item in an equal-width horizontal row, in index order.
    pub fn cell(&mut self, index: u16, count: u16, gap: f32) {
        if index < count {
            self.cell = (index, count, gap.max(0.0));
        }
    }

    /// Set dimensions and text styling for the next row.
    pub fn style(
        &mut self,
        width: Option<f32>,
        height: Option<f32>,
        size: Option<f32>,
        color: Option<[f32; 4]>,
    ) {
        self.style = Style {
            width,
            height,
            size,
            color,
        };
    }

    /// Add one noninteractive row.
    pub fn text(&mut self, label: Arguments<'_>) {
        self.row(label, None);
    }

    /// Add a focusable button.
    pub fn button(&mut self, label: Arguments<'_>, action: usize) {
        self.row(label, Some(action));
    }

    fn access_node(&mut self, label: Arguments<'_>, action: Option<usize>, row: u32, bounds: Rect) {
        if self.frame.access_wanted()
            && let Some(tree) = self.frame.access_mut()
            && let Some(id) = action.map_or(Some(AccessId(row)), button_access_id)
        {
            tree.nodes.push(AccessNode {
                id,
                parent: None,
                role: if action.is_some() {
                    AccessRole::Button
                } else {
                    AccessRole::Label
                },
                name: Some(label.to_string()),
                description: None,
                value: None,
                text: None,
                bounds,
                flags: if action.is_some() {
                    AccessFlags::FOCUSABLE
                } else {
                    AccessFlags::empty()
                },
                actions: if action.is_some() {
                    let mut actions = AccessActions::PRESS;
                    actions.insert(AccessActions::FOCUS);
                    actions.insert(AccessActions::SCROLL_INTO_VIEW);
                    actions
                } else {
                    AccessActions::SCROLL_INTO_VIEW
                },
                live: AccessLive::Off,
                described_by: None,
                foreign: None,
            });
            if self.focus.is_some() && self.focus == action {
                tree.focus = Some(id);
                if let Some(node) = tree.nodes.last_mut() {
                    node.flags.insert(AccessFlags::FOCUSED);
                }
            }
        }
    }
    fn row(&mut self, label: Arguments<'_>, action: Option<usize>) {
        let style = std::mem::take(&mut self.style);
        let row = self.row;
        self.row = self.row.saturating_add(1);
        let height = style.height.unwrap_or(HEIGHT).max(0.0);
        let top = self.y;
        self.rows.push(Row { top, height });
        let y = top - self.scroll;
        let (index, count, gap) = std::mem::replace(&mut self.cell, (0, 1, 0.0));
        self.line_height = self.line_height.max(height);
        if index + 1 == count {
            self.y += self.line_height + self.gap;
            self.line_height = 0.0;
        }
        let available = (self.size.0 - 2.0 * self.padding - f32::from(count - 1) * gap).max(0.0)
            / f32::from(count);
        let width = style.width.unwrap_or(available).clamp(0.0, available);
        let x = self.padding + f32::from(index) * (available + gap);
        if let Some(id) = action {
            self.buttons.push(Button {
                top,
                left: x,
                width,
                height,
                row,
                action: id,
            });
        }
        self.access_node(label, action, row, Rect::new(x, y, width, height));
        if self.measure_only || y >= self.size.1 || y + height <= 0.0 || width <= 0.0 {
            return;
        }
        if let Some(id) = action {
            let color = if self.pressed == Some(id) {
                [0.02, 0.05, 0.23, 1.0]
            } else if self.focus == Some(id) {
                [0.15, 0.07, 0.52, 1.0]
            } else {
                [0.03, 0.12, 0.46, 1.0]
            };
            self.frame.push_instance(BoxInstance {
                rect: [x, y, width, height],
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
                x: x + inset,
                y: y + ((height - style.size.unwrap_or(17.0)) / 2.0).max(0.0),
                text,
                font_size: style.size.unwrap_or(17.0),
                weight: if action.is_some() { 600 } else { 400 },
                family: None,
                variations: None,
                color: if let Some(color) = style.color {
                    color
                } else if action.is_some() {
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
    rows: Vec<Row>,
    scroll: f32,
    content_height: f32,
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
            rows: Vec::new(),
            scroll: 0.0,
            content_height: 0.0,
            pressed: None,
            focus: None,
        }
    }

    fn hit(&self, (x, y): (f32, f32)) -> Option<usize> {
        if x < 0.0 || y < 0.0 || y >= self.size.1 {
            return None;
        }
        self.buttons
            .iter()
            .find(|b| {
                x >= b.left
                    && x < b.left + b.width
                    && y + self.scroll >= b.top
                    && y + self.scroll < b.top + b.height
            })
            .map(|b| b.action)
    }

    fn reveal(&mut self, row: u32) {
        let Some(bounds) = self.rows.get(row as usize) else {
            return;
        };
        if bounds.top < self.scroll {
            self.scroll = bounds.top;
        } else if bounds.top + bounds.height > self.scroll + self.size.1 {
            self.scroll = bounds.top + bounds.height - self.size.1;
        }
        self.scroll = self
            .scroll
            .clamp(0.0, (self.content_height - self.size.1).max(0.0));
    }

    fn focus_button(&mut self, index: usize) {
        if let Some(button) = self.buttons.get(index).copied() {
            self.focus = Some(button.action);
            self.reveal(button.row);
        }
    }

    fn activate(&mut self, id: usize) {
        if !self.buttons.iter().any(|b| b.action == id) {
            return;
        }
        if let Some(span) = self.view.activate(id) {
            eprintln!(
                "Byld integer overflow at bytes {}..{}",
                span.start, span.end
            );
        }
        self.refresh_rows();
    }

    fn refresh_rows(&mut self) {
        let mut frame = RenderFrame::new();
        self.buttons.clear();
        self.rows.clear();
        let mut column = Column {
            frame: &mut frame,
            buttons: &mut self.buttons,
            rows: &mut self.rows,
            size: self.size,
            y: PAD,
            focus: self.focus,
            pressed: self.pressed.map(|(_, id)| id),
            padding: PAD,
            gap: STEP - HEIGHT,
            scroll: self.scroll,
            row: 0,
            style: Style::default(),
            cell: (0, 1, 0.0),
            line_height: 0.,
            measure_only: true,
        };
        self.view.draw(&mut column);
        self.content_height = column.y - column.gap + column.padding;
        self.scroll = self
            .scroll
            .clamp(0.0, (self.content_height - self.size.1).max(0.0));
        if !self.buttons.iter().any(|b| Some(b.action) == self.focus) {
            self.focus = None;
        }
        if self
            .pressed
            .is_some_and(|(_, id)| !self.buttons.iter().any(|b| b.action == id))
        {
            self.pressed = None;
        }
    }

    fn access_action(&mut self, event: &InputEvent) {
        if let Some(InputPayload::Access { element, action }) = &event.payload {
            let button = self
                .buttons
                .iter()
                .find(|b| button_access_id(b.action) == Some(AccessId(*element)))
                .copied();
            match action {
                AccessAction::Press => {
                    if let Some(button) = button {
                        self.focus = Some(button.action);
                        self.reveal(button.row);
                        self.activate(button.action);
                    }
                }
                AccessAction::Focus => {
                    if let Some(index) = self
                        .buttons
                        .iter()
                        .position(|b| button_access_id(b.action) == Some(AccessId(*element)))
                    {
                        self.focus_button(index);
                    }
                }
                AccessAction::ScrollIntoView => {
                    if let Some(button) = button {
                        self.reveal(button.row);
                    } else if *element < BUTTON_ID_BASE {
                        self.reveal(*element);
                    }
                }
                _ => {}
            }
        }
    }

    fn input(&mut self, event: &InputEvent) {
        match event.kind {
            EventKind::SurfaceResized => {
                self.size = event.pos;
                self.refresh_rows();
                self.scroll = self
                    .scroll
                    .clamp(0.0, (self.content_height - self.size.1).max(0.0));
                self.pressed = None;
                if let Some(row) = self
                    .buttons
                    .iter()
                    .find(|b| Some(b.action) == self.focus)
                    .map(|b| b.row)
                {
                    self.reveal(row);
                }
            }
            EventKind::Scroll | EventKind::Wheel => {
                let scale = if event.kind == EventKind::Wheel
                    && !matches!(
                        event.payload,
                        Some(InputPayload::Wheel { precise: true, .. })
                    ) {
                    40.0
                } else {
                    1.0
                };
                self.scroll = (self.scroll - event.delta.1 * scale)
                    .clamp(0.0, (self.content_height - self.size.1).max(0.0));
            }
            EventKind::AccessAction => self.access_action(event),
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
                        self.focus_button(i);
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
        self.rows.clear();
        frame.request_full_redraw();
        if frame.access_wanted() {
            frame.begin_access();
        }
        frame.push_instance(BoxInstance {
            rect: [0.0, 0.0, self.size.0, self.size.1],
            color: [0.95, 0.96, 0.99, 1.0],
            radii: [0.0; 4],
            transform: Transform::IDENTITY,
            smooth: 0.0,
        });
        let mut column = Column {
            frame,
            buttons: &mut self.buttons,
            rows: &mut self.rows,
            size: self.size,
            y: PAD,
            focus: self.focus,
            pressed: self.pressed.map(|(_, id)| id),
            padding: PAD,
            gap: STEP - HEIGHT,
            scroll: self.scroll,
            row: 0,
            style: Style::default(),
            cell: (0, 1, 0.0),
            line_height: 0.,
            measure_only: false,
        };
        self.view.draw(&mut column);
        self.content_height = column.y - column.gap + column.padding;
        self.scroll = self
            .scroll
            .clamp(0.0, (self.content_height - self.size.1).max(0.0));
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
    fn on_access_active(&mut self, active: bool) {
        if let Some(engine) = &self.engine {
            engine.set_access_active(active);
        }
    }

    fn access_frame(&self, surface: SurfaceId) -> Option<std::sync::Arc<RenderFrame>> {
        self.engine.as_ref()?.latest_frame_for(surface)
    }

    fn on_access_request(&mut self, surface: SurfaceId, request: AccessRequest) {
        let Some(engine) = &self.engine else { return };
        let Some(frame) = engine.latest_frame_for(surface) else {
            return;
        };
        let Some(tree) = frame.access() else { return };
        if request.to_events_on(surface, tree, 0).is_empty() {
            return;
        }
        // Keep the target identity when the requested row is outside the viewport.
        engine.push_input(InputEvent {
            surface,
            kind: EventKind::AccessAction,
            payload: Some(InputPayload::Access {
                element: request.target.0,
                action: request.action,
            }),
            ..Default::default()
        });
    }

    fn on_scroll(&mut self, surface: SurfaceId, dx: f32, dy: f32, x: f32, y: f32) {
        self.send(InputEvent {
            surface,
            kind: EventKind::Scroll,
            pos: (x, y),
            delta: (dx, dy),
            ..Default::default()
        });
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the platform callback supplies each wheel component"
    )]
    fn on_wheel(
        &mut self,
        surface: SurfaceId,
        dx: f32,
        dy: f32,
        x: f32,
        y: f32,
        phase: byard_core::GesturePhase,
        precise: bool,
    ) {
        self.send(InputEvent {
            surface,
            kind: EventKind::Wheel,
            pos: (x, y),
            delta: (dx, dy),
            payload: Some(InputPayload::Wheel { phase, precise }),
            ..Default::default()
        });
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    struct TestView {
        activated: Vec<usize>,
    }

    impl View for TestView {
        fn draw(&self, column: &mut Column<'_>) {
            column.layout(10.0, 5.0);
            column.text(format_args!("Counter"));
            column.style(Some(100.0), Some(30.0), None, None);
            column.button(format_args!("First"), 0);
            if self.activated.is_empty() {
                column.button(format_args!("Conditional"), 1);
            }
            column.button(format_args!("Last"), 2);
        }

        fn activate(&mut self, action: usize) -> Option<std::ops::Range<u32>> {
            self.activated.push(action);
            None
        }
    }

    fn runtime() -> Runtime<TestView> {
        Runtime::new(
            TestView {
                activated: Vec::new(),
            },
            (200.0, 75.0),
        )
    }

    #[test]
    fn keyboard_focus_reveals_rows_below_viewport() {
        let mut runtime = runtime();
        runtime.refresh_rows();
        runtime.focus_button(2);
        assert_eq!(runtime.focus, Some(2));
        assert!(runtime.scroll > 0.0);
        let last = runtime.buttons[2];
        assert_eq!(
            runtime.hit((last.left + 1.0, last.top - runtime.scroll + 1.0)),
            Some(2)
        );
    }

    #[test]
    fn removed_buttons_cannot_be_activated_by_stale_actions() {
        let mut runtime = runtime();
        runtime.refresh_rows();
        runtime.activate(0);
        runtime.input(&InputEvent {
            kind: EventKind::AccessAction,
            payload: Some(InputPayload::Access {
                element: BUTTON_ID_BASE | 1,
                action: AccessAction::Press,
            }),
            ..Default::default()
        });
        assert_eq!(runtime.view.activated, vec![0]);
    }

    #[test]
    fn accessibility_tree_names_rows_and_preserves_button_identity() {
        let mut runtime = runtime();
        let mut frame = RenderFrame::new();
        frame.set_access_wanted(true);
        runtime.evaluate_tick(&mut frame, &[], &[]);
        let tree = frame.access().expect("accessibility tree");
        assert_eq!(tree.nodes.len(), 4);
        assert_eq!(
            tree.node(AccessId(BUTTON_ID_BASE | 2))
                .and_then(|n| n.name.as_deref()),
            Some("Last")
        );
    }
}
