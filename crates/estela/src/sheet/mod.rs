//! `Easel`, where one draws: the board, what is on it and what a hand can take, drawn by
//! the engine as one frame of its own, and every press on it.

pub mod draw;
pub mod mesh;
pub mod tools;

use std::sync::Arc;

use byard::render::{
    AttachCtx, BoxInstance, ClipShape, CursorIcon, Event, EventCtx, FrameSize, Handled, ImageFit,
    Layout, NativeView, RenderCtx, SolidBoxPipeline, TextureDesc, TextureFormat, TextureKey,
};
use byard_core::platform::{EventKind, InputPayload, PointerButton};
use estela_core::doc::Id;
use estela_core::paint::Rgba;
use kurbo::{Point, Rect, Size, Vec2};

use crate::icons::Workshop;
use crate::studio::{Inner, Studio};
use crate::trace::{self, Pixels};
use draw::Tones;
use mesh::Meshes;
use tools::{Drag, Grip, Mods, Tool};

/// The one texture the sheet draws into.
const TEXTURE: TextureKey = TextureKey::new(1);

/// The picture that is traced. It is read and put here once, however it is seen.
const TRACE: TextureKey = TextureKey::new(2);

/// The picture under the board, as far as it has come.
#[derive(Default)]
struct Under {
    /// The file that was asked for.
    path: Option<String>,
    /// How many pixels its texture has, once there is one.
    size: Option<(u32, u32)>,
}

/// What the body of the icon that is shown was asked for with.
#[derive(Default)]
struct Asked {
    board: Id,
    version: u64,
    weight: f64,
    pose: Id,
}

/// The sheet one draws on.
#[byard::native_view(name = "Easel")]
#[derive(Default)]
pub struct Easel {
    /// What is chosen.
    #[prop]
    accent: u32,
    /// What things settle on.
    #[prop]
    guide: u32,
    /// Words over the board, and its edge.
    #[prop]
    ink: u32,
    /// Whether it takes the keyboard.
    #[prop]
    focusable: bool,
    studio: Option<Arc<Studio>>,
    workshop: Option<Arc<Workshop>>,
    wake: Option<byard::Wake>,
    meshes: Meshes,
    asked: Asked,
    under: Under,
}

fn tone(color: u32) -> Rgba {
    let [a, r, g, b] = color.to_be_bytes();
    // A colour with no alpha is a whole one.
    let a = if a == 0 { 255 } else { a };
    Rgba { r, g, b, a }
}

const fn at((x, y): (f32, f32)) -> Point {
    Point::new(x as f64, y as f64)
}

fn mods(event: &Event) -> Mods {
    Mods {
        shift: event.modifiers.shift,
        alt: event.modifiers.alt,
        command: event.modifiers.mod_held(),
        clicks: event.clicks,
    }
}

/// The cursor of a handle that is `(x, y)` from the middle, on a box turned by `turn`.
fn size_cursor(x: i8, y: i8, turn: f64) -> CursorIcon {
    let way = f64::from(y).atan2(f64::from(x)) + turn;
    #[allow(clippy::cast_possible_truncation, reason = "one of eight")]
    let eighth = ((way / std::f64::consts::FRAC_PI_4).round() as i64).rem_euclid(4);
    match eighth {
        0 => CursorIcon::ResizeEw,
        1 => CursorIcon::ResizeNwse,
        2 => CursorIcon::ResizeNs,
        _ => CursorIcon::ResizeNesw,
    }
}

fn cursor(inner: &mut Inner, p: Point) -> CursorIcon {
    match (&inner.drag, inner.tool) {
        (Drag::Pan { .. }, _) => return CursorIcon::Grabbing,
        (Drag::Move { moving: true, .. } | Drag::Trace { .. }, _) => return CursorIcon::Move,
        (_, Tool::Hand) => return CursorIcon::Grab,
        (_, Tool::Text) => return CursorIcon::Text,
        (_, Tool::Select | Tool::Bend) => {}
        _ => return CursorIcon::Crosshair,
    }
    let at = inner.camera.board(p);
    match inner.grip(p) {
        Some(Grip::Size(x, y)) => {
            let turn = inner.session.frame().map_or(0.0, |(_, way)| {
                let [xx, yx, ..] = way.as_coeffs();
                yx.atan2(xx)
            });
            size_cursor(x, y, turn)
        }
        Some(Grip::Turn(..)) => CursorIcon::Alias,
        Some(Grip::Round | Grip::Ramp(_)) => CursorIcon::Pointer,
        None if inner.tool == Tool::Select && inner.hover == 0 && inner.on_trace(at) => {
            CursorIcon::Move
        }
        None => CursorIcon::Default,
    }
}

impl Easel {
    /// Asks for the body of the icon on the sheet when it is another now.
    fn ask(&mut self, inner: &Inner, workshop: &Workshop) {
        let Some(board) = inner.session.board().filter(|b| b.icon) else {
            return;
        };
        let now = Asked {
            board: board.id,
            version: inner.session.version(),
            weight: inner.looks.weight,
            pose: inner.session.view.pose,
        };
        let same = self.asked.board == now.board
            && self.asked.version == now.version
            && (self.asked.weight - now.weight).abs() < 1e-9
            && self.asked.pose == now.pose
            && inner.now().is_none()
            && !inner.session.is_held();
        if same {
            return;
        }
        if let Some(shown) = inner.seen() {
            workshop.body(inner.session.document(), shown, now.weight);
        }
        self.asked = now;
    }

    /// Lets go of the picture to trace, and of its texture.
    fn untrace(&mut self, cx: &mut RenderCtx<'_>) {
        if self.under.size.is_some() {
            cx.drop_texture(TRACE);
        }
        self.under = Under::default();
    }

    /// Draws the picture to trace under what the sheet draws, and says on which part of
    /// the board it is. It is asked for when it is another one, and read somewhere else.
    fn trace(
        &mut self,
        inner: &mut Inner,
        workshop: &Workshop,
        layout: Layout,
        cx: &mut RenderCtx<'_>,
    ) -> Option<Rect> {
        let board = inner.session.board().map(Arc::clone);
        let board = board.filter(|_| inner.open);
        let wanted = board.as_ref().and_then(|board| {
            let place = trace::place(board)?;
            Some((board, board.trace.as_ref()?, place))
        });
        let Some((board, trace, place)) = wanted else {
            self.untrace(cx);
            return None;
        };
        if self.under.path.as_ref() != Some(&trace.path) {
            self.untrace(cx);
            workshop.trace(&trace.path);
            self.under.path = Some(crate::studio::text(&trace.path));
        }
        match workshop.traced(&trace.path) {
            Some(Ok(Pixels { size, bytes })) => {
                cx.texture(TRACE, TextureDesc::new(size, TextureFormat::Rgba8Srgb));
                cx.write_texture(TRACE, (0, 0, size.0, size.1), bytes);
                self.under.size = Some(size);
                inner.untraced = None;
            }
            Some(Err(why)) => inner.not_traced(&trace.path, why),
            None => {}
        }
        let size = self.under.size?;
        let picture = cx.texture(TRACE, TextureDesc::new(size, TextureFormat::Rgba8Srgb));
        let [left, top, width, height] = layout.rect;
        let corner = Vec2::new(f64::from(left), f64::from(top));
        let window = |r: Rect| inner.camera.way().transform_rect_bbox(r) + corner;
        let sheet =
            Rect::from_origin_size(corner.to_point(), (f64::from(width), f64::from(height)));
        let shown = window(place).intersect(sheet);
        if shown.area() <= 0.0 {
            return Some(place);
        }
        cx.clip(ClipShape::Rect(mesh::area(shown)), |cx| {
            // Behind where the picture has nothing.
            let paper = BoxInstance {
                rect: mesh::area(shown),
                color: mesh::linear(draw::paper(inner, board)),
                ..BoxInstance::default()
            };
            let plain = cx.pipeline::<SolidBoxPipeline>();
            cx.emit(plain, &[paper]);
            let whole = Layout::new(mesh::area(window(trace.rect())));
            cx.draw_texture(picture, whole, ImageFit::Fill);
        });
        Some(place)
    }

    fn wheel(inner: &mut Inner, event: &Event) {
        let p = at(event.local);
        let by = Vec2::new(f64::from(event.delta.0), f64::from(event.delta.1));
        if event.modifiers.mod_held() || event.modifiers.ctrl {
            inner.camera.zoom_at(p, (-by.y / 240.0).exp());
        } else {
            // A wheel that only goes up and down goes sideways with Shift.
            let by = if event.modifiers.shift && by.x == 0.0 {
                Vec2::new(by.y, 0.0)
            } else {
                by
            };
            inner.camera.corner -= by;
            inner.camera.fitted = false;
        }
    }
}

impl NativeView for Easel {
    fn attach(&mut self, cx: &AttachCtx<'_>) {
        self.studio = cx.shared::<Studio>();
        self.workshop = cx.shared::<Workshop>();
        if let Some(studio) = &self.studio {
            studio.wakes(cx.wake());
        }
        if let Some(workshop) = &self.workshop {
            workshop.wakes(cx.wake());
        }
        self.wake = Some(cx.wake());
    }

    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        let (Some(studio), Some(workshop)) = (
            self.studio.as_ref().map(Arc::clone),
            self.workshop.as_ref().map(Arc::clone),
        ) else {
            return;
        };
        let (w, h) = (layout.width(), layout.height());
        if w < 1.0 || h < 1.0 {
            return;
        }
        let mut inner = studio.lock();
        let size = Size::new(f64::from(w), f64::from(h));
        let fits = inner.view != size && inner.camera.fitted;
        inner.view = size;
        if fits {
            inner.fit();
        }
        let playing = inner.playing.is_some();
        self.ask(&inner, &workshop);
        let icon = workshop.shown(inner.session.view.board);
        let tones = Tones {
            accent: tone(self.accent),
            guide: tone(self.guide),
            ink: tone(self.ink),
        };
        let said = inner.notice.id;
        let under = self.trace(&mut inner, &workshop, layout, cx);
        let said = inner.notice.id != said;
        let frame = draw::frame(
            &mut inner,
            &mut self.meshes,
            &tones,
            icon.as_deref(),
            crate::face(),
            under,
        );
        drop(inner);
        if fits || said {
            // How near it is is said beside it, and what went wrong in a notice.
            studio.touch();
        }
        cx.draw_frame(
            TEXTURE,
            Some(&Arc::new(frame)),
            FrameSize::new((w, h), 1.0),
            layout,
        );
        if playing {
            cx.request_repaint();
        }
    }

    fn on_event(&mut self, event: &Event, _layout: Layout, cx: &mut EventCtx) -> Handled {
        let Some(studio) = self.studio.as_ref() else {
            return Handled::No;
        };
        let p = at(event.local);
        let mut inner = studio.lock();
        let handled = match event.kind {
            EventKind::PointerDown => {
                // What is dragged may go over the panels and come back.
                cx.capture_pointer();
                match event.button {
                    Some(PointerButton::Middle) => {
                        inner.drag = Drag::Pan {
                            from: p,
                            corner: inner.camera.corner,
                        };
                    }
                    Some(PointerButton::Right) => inner.open_menu(p),
                    None | Some(PointerButton::Left) => {
                        inner.menu = None;
                        inner.press(p, mods(event));
                    }
                    _ => return Handled::No,
                }
                Handled::Yes
            }
            EventKind::PointerMove | EventKind::Hover => {
                inner.moved(p, mods(event));
                Handled::Yes
            }
            EventKind::PointerUp => {
                inner.release(p, mods(event));
                Handled::Yes
            }
            EventKind::PointerExit => {
                inner.hover = 0;
                inner.pointer = None;
                Handled::Yes
            }
            EventKind::Wheel => {
                Self::wheel(&mut inner, event);
                Handled::Yes
            }
            EventKind::Pinch => {
                if let Some(InputPayload::Pinch { scale, .. }) = &event.payload {
                    #[allow(clippy::useless_conversion, reason = "whichever float it is")]
                    inner.camera.zoom_at(p, f64::from(*scale).clamp(0.2, 5.0));
                }
                Handled::Yes
            }
            EventKind::KeyDown | EventKind::KeyUp => {
                let Some(InputPayload::Key(key)) = &event.payload else {
                    return Handled::No;
                };
                if !inner.key(key, event.kind == EventKind::KeyDown, mods(event)) {
                    return Handled::No;
                }
                Handled::Yes
            }
            _ => return Handled::No,
        };
        cx.set_cursor(cursor(&mut inner, p));
        drop(inner);
        studio.touch();
        handled
    }

    fn on_texture_lost(&mut self, key: TextureKey) {
        if key == TRACE {
            // It is read again: its pixels were not kept.
            self.under = Under::default();
        }
        if let Some(wake) = &self.wake {
            wake.view();
        }
    }
}

impl Inner {
    /// A press of the other button at `p`: a menu there, about what is under it.
    fn open_menu(&mut self, p: Point) {
        let on_board = self.camera.board(p);
        let slack = self.slack();
        if let Some(id) = self.session.pick(on_board, slack * 0.5, false) {
            if !self.session.view.chosen.contains(&id) {
                self.session.look(|v, _| v.choose(vec![id]));
            }
        }
        self.menu = Some(p);
    }

    /// A key that only the sheet takes. Says whether it was one.
    fn key(&mut self, key: &str, down: bool, mods: Mods) -> bool {
        match key {
            // Held, the space bar moves the sheet, and let go it gives the tool back.
            " " | "Space" => {
                if down && self.held.is_none() {
                    self.held = Some(self.tool);
                    self.tool = Tool::Hand;
                } else if !down {
                    if let Some(tool) = self.held.take() {
                        self.tool = tool;
                    }
                }
                true
            }
            "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" | "Left" | "Right" | "Up"
            | "Down"
                if down && !mods.command && !mods.alt =>
            {
                let far = if mods.shift { 10.0 } else { 1.0 } * self.nudge();
                let by = match key {
                    "ArrowLeft" | "Left" => Vec2::new(-far, 0.0),
                    "ArrowRight" | "Right" => Vec2::new(far, 0.0),
                    "ArrowUp" | "Up" => Vec2::new(0.0, -far),
                    _ => Vec2::new(0.0, far),
                };
                self.nudge_by(by)
            }
            _ => false,
        }
    }

    /// How far a key of an arrow moves: a whole unit, and in an icon a quarter.
    fn nudge(&self) -> f64 {
        let icon = self.session.board().is_some_and(|b| b.icon);
        if icon { 0.25 } else { 1.0 }
    }

    fn nudge_by(&mut self, by: Vec2) -> bool {
        use estela_core::{bend, ops};
        let view = &self.session.view;
        if view.bent != 0 && !view.knots.is_empty() {
            self.edit_knots("Move the knots", |subs, knots| bend::shift(subs, knots, by));
            return true;
        }
        if view.chosen.is_empty() {
            return false;
        }
        // Several in a row are one step.
        self.edit("Move", "nudge", |board, chosen, e| {
            ops::shift(board, chosen, by, e);
        })
    }
}

/// `Thumb`, a small picture of a board, a node, a pose or an icon at a weight, made on a
/// thread of its own.
#[byard::native_view(name = "Thumb")]
#[derive(Default)]
pub struct Thumb {
    /// What it is of: `board`, `node`, `pose` or `icon`.
    #[prop]
    what: String,
    /// The board.
    #[prop]
    board: f32,
    /// The node or the pose, or the weight of the icon.
    #[prop]
    part: f32,
    /// Whether an icon's drop is lit.
    #[prop]
    lit: bool,
    /// Whether it is on a dark ground.
    #[prop]
    dark: bool,
    studio: Option<Arc<Studio>>,
    workshop: Option<Arc<Workshop>>,
    /// The picture the texture holds.
    held: Option<Arc<byard_core::frame::RenderFrame>>,
}

impl Thumb {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "an id or a weight that the views were given"
    )]
    fn of(&self) -> crate::icons::What {
        use crate::icons::What;
        let (board, part) = (self.board as Id, self.part as Id);
        match self.what.as_str() {
            "node" => What::Node(board, part),
            "pose" => What::Pose(board, part),
            "icon" => What::Icon(board, part as u16, self.lit),
            _ => What::Board(board),
        }
    }
}

impl NativeView for Thumb {
    fn attach(&mut self, cx: &AttachCtx<'_>) {
        self.studio = cx.shared::<Studio>();
        self.workshop = cx.shared::<Workshop>();
        if let Some(studio) = &self.studio {
            studio.wakes(cx.wake());
        }
        if let Some(workshop) = &self.workshop {
            workshop.wakes(cx.wake());
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "the size of a small picture"
    )]
    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        let (Some(studio), Some(workshop)) = (&self.studio, &self.workshop) else {
            return;
        };
        let size = (
            layout.width().round() as u32,
            layout.height().round() as u32,
        );
        if size.0 == 0 || size.1 == 0 {
            return;
        }
        let document = Arc::clone(studio.lock().session.document());
        let order = crate::icons::Order {
            what: self.of(),
            size,
            dark: self.dark,
        };
        // The one it had is shown until the new one is made.
        let made = workshop.picture(&document, order);
        let fresh = made.filter(|a| !self.held.as_ref().is_some_and(|b| Arc::ptr_eq(a, b)));
        let logical = (size.0 as f32, size.1 as f32);
        if fresh.is_some() || self.held.is_some() {
            cx.draw_frame(
                TEXTURE,
                fresh.as_ref(),
                FrameSize::new(logical, 1.0),
                Layout::new([layout.rect[0], layout.rect[1], logical.0, logical.1]),
            );
        }
        if fresh.is_some() {
            self.held = fresh;
        }
    }

    fn on_event(&mut self, _event: &Event, _layout: Layout, _cx: &mut EventCtx) -> Handled {
        Handled::No
    }

    fn on_texture_lost(&mut self, _key: TextureKey) {
        self.held = None;
    }
}
