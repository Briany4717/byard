//! The three native views that put other programs in a Byard app.

use std::collections::HashMap;
use std::sync::Arc;

use byard::render::{
    AttachCtx, BoxInstance, CursorIcon as Cursor, Event, EventCtx, EventKind, Handled,
    InputPayload, Layout, NativeView, PersistentTexture, PhysicalKey, PointerId, RenderCtx,
    SolidBoxPipeline, TextureDesc, TextureDraw, TextureFormat, TextureKey, Transform, Wake, rgba,
};
use smithay::backend::renderer::utils::{Buffer, CommitCounter, DamageSnapshot};
use smithay::utils::Buffer as BufferCoords;
use smithay::wayland::shm::with_buffer_contents;

use crate::gpu::Chain;
use crate::memory::{copy_part, parts};
use crate::scene::{Gesture, Layer, Picture, Pointer, Request, Scene, Screen, SurfaceId, Tree};
use crate::{input, scene};

/// What is on the GPU of one surface.
#[derive(Default)]
struct Drawn {
    /// Of a picture that came in memory: its texture, and up to which commit it
    /// was written.
    copied: Option<(TextureDesc, CommitCounter)>,
    /// Of pictures that were on the GPU already.
    chain: Option<Chain>,
    /// The engine does not take its buffers, and it was said.
    refused: bool,
}

/// Draws trees of surfaces, and keeps on the GPU what does not change.
#[derive(Default)]
struct Painter {
    drawn: HashMap<SurfaceId, Drawn>,
}

/// Where a tree goes, and how.
struct Place {
    /// Where its corner is and how many pixels it takes for each of its own.
    at: [f32; 2],
    zoom: [f32; 2],
    opacity: f32,
    cut: Option<([f32; 4], [f32; 4])>,
    /// The pixels of the screen for a logical one.
    scale: f32,
}

impl Place {
    /// The rectangle of `layer` on the screen. At its own size it is put on whole
    /// pixels, so letters are as sharp as their program drew them.
    fn of(&self, layer: &Layer) -> Layout {
        let [x, y, w, h] = layer.rect;
        let rect = [
            self.at[0] + x * self.zoom[0],
            self.at[1] + y * self.zoom[1],
            w * self.zoom[0],
            h * self.zoom[1],
        ];
        if self.is_stretched() {
            return Layout::new(rect);
        }
        let whole = |v: f32| (v * self.scale).round() / self.scale;
        Layout::new([
            whole(rect[0]),
            whole(rect[1]),
            whole(rect[2]),
            whole(rect[3]),
        ])
    }

    fn is_stretched(&self) -> bool {
        self.zoom.iter().any(|z| (z - 1.0).abs() > 0.0005)
    }
}

impl Painter {
    fn draw(&mut self, tree: &Tree, place: &Place, scene: &Arc<Scene>, cx: &mut RenderCtx<'_>) {
        for layer in &tree.layers {
            let dest = place.of(layer);
            let drawn = self.drawn.entry(layer.surface).or_default();
            let (texture, alpha) = match &layer.picture {
                Picture::Colour(colour) => {
                    let mut painted = rgba(*colour);
                    painted[3] *= place.opacity;
                    let boxes = cx.pipeline::<SolidBoxPipeline>();
                    cx.emit(
                        boxes,
                        &[BoxInstance {
                            rect: dest.rect,
                            color: painted,
                            radii: [0.0; 4],
                            transform: Transform::IDENTITY,
                            smooth: 0.0,
                        }],
                    );
                    continue;
                }
                Picture::Memory {
                    buffer,
                    size,
                    alpha,
                    damage,
                } => (
                    Some(drawn.copy(layer.surface, buffer, *size, damage, cx)),
                    *alpha,
                ),
                Picture::Gpu {
                    buffer,
                    dmabuf,
                    alpha,
                } => {
                    let texture = Chain::texture(&mut drawn.chain, buffer, dmabuf, scene, cx)
                        .unwrap_or_else(|why| {
                            if !std::mem::replace(&mut drawn.refused, true) {
                                eprintln!("byard: a window's buffer cannot be drawn: {why}");
                            }
                            None
                        });
                    (texture, *alpha)
                }
            };
            if let Some(texture) = texture {
                cx.draw_texture_part(
                    texture,
                    dest,
                    &TextureDraw {
                        source: layer.source,
                        alpha,
                        opacity: place.opacity,
                        cut: place.cut,
                    },
                );
            }
        }
    }

    /// Takes from the GPU what was drawn of surfaces that are in none of `trees`.
    fn prune(&mut self, trees: &[&Tree], cx: &mut RenderCtx<'_>) {
        let gone: Vec<SurfaceId> = self
            .drawn
            .keys()
            .copied()
            .filter(|id| {
                !trees
                    .iter()
                    .any(|tree| tree.layers.iter().any(|layer| layer.surface == *id))
            })
            .collect();
        for id in gone {
            if let Some(drawn) = self.drawn.remove(&id) {
                drawn.release(id, cx);
            }
        }
    }

    /// Whether the texture was one of these. It is written whole the next time.
    fn lost(&mut self, key: TextureKey) -> bool {
        self.drawn
            .get_mut(&key.raw())
            .is_some_and(|drawn| drawn.copied.take().is_some())
    }
}

impl Drawn {
    fn release(self, id: SurfaceId, cx: &mut RenderCtx<'_>) {
        if self.copied.is_some() {
            cx.drop_texture(TextureKey::new(id));
        }
        if let Some(chain) = self.chain {
            chain.release(cx);
        }
    }

    /// Writes what changed of a picture in memory into its texture.
    fn copy(
        &mut self,
        id: SurfaceId,
        buffer: &Buffer,
        size: (u32, u32),
        damage: &DamageSnapshot<i32, BufferCoords>,
        cx: &mut RenderCtx<'_>,
    ) -> PersistentTexture {
        let key = TextureKey::new(id);
        let desc = TextureDesc::new(size, TextureFormat::Bgra8Srgb);
        let texture = cx.texture(key, desc);
        let now = damage.current_commit();
        let changed = match self.copied {
            Some((was, _)) if was != desc => None,
            Some((_, seen)) if seen == now => return texture,
            Some((_, seen)) => damage.damage_since(Some(seen)),
            None => None,
        };
        let whole = (0, 0, size.0, size.1);
        let parts = match &changed {
            Some(rects) => parts(rects, size),
            None => vec![whole],
        };
        let read = with_buffer_contents(buffer, |start, len, data| {
            for part in parts {
                if let Some(pixels) = copy_part(start, len, &data, part) {
                    cx.write_texture(key, part, pixels);
                }
            }
        });
        if let Err(why) = read {
            // The program went away with its memory. What was drawn stays.
            eprintln!("byard: a window's picture cannot be read: {why}");
        }
        self.copied = Some((desc, now));
        texture
    }
}

/// Passes on a key, unless it is a chord of the app.
fn pass_key(scene: &Scene, event: &Event) -> Handled {
    match event.kind {
        EventKind::KeyDown | EventKind::KeyUp => {
            let PhysicalKey::Code(code) = event.physical else {
                return Handled::No;
            };
            // The host tells it as xkb counts them.
            let code = code.saturating_sub(input::XKB_FIRST);
            let pressed = event.kind == EventKind::KeyDown;
            if pressed && !input::is_modifier(code) && scene.is_own_chord(event.modifiers) {
                return Handled::No;
            }
            // A program repeats a held key by itself.
            if !event.repeat {
                scene.send(Request::Key {
                    code,
                    pressed,
                    mods: event.modifiers,
                    time: now(),
                });
            }
            Handled::Yes
        }
        // What the key writes, which the program works out from the key.
        EventKind::TextInput => Handled::Yes,
        EventKind::WindowFocus => {
            if event.payload == Some(InputPayload::Bool(false)) {
                scene.send(Request::KeysLost);
            }
            Handled::No
        }
        _ => Handled::No,
    }
}

/// The finger an event was done with, or none for the mouse.
fn finger(event: &Event) -> Option<u32> {
    (event.pointer != PointerId::MOUSE)
        // Only to tell one from another while they are down.
        .then(|| u32::try_from(event.pointer.0 & u64::from(u32::MAX)).unwrap_or_default())
}

/// Milliseconds of a clock that only goes on, which is all Wayland asks of one.
pub(crate) fn now() -> u32 {
    use smithay::utils::{Clock, Monotonic};
    Clock::<Monotonic>::new().now().as_millis()
}

/// A window, a menu or a panel of another program.
///
/// It is drawn in the box it is given: at its own size when that is the one the
/// program drew for, and stretched while the two differ, as they do for a moment
/// when a window changes size with a motion.
#[byard::native_view(name = "ClientSurface")]
#[derive(Default)]
pub struct ClientSurface {
    /// Which one, by the `id` that `ClientWindows` gives it.
    #[prop]
    surface: i64,
    /// The radius of its corners, zero for a program that draws its own.
    #[prop]
    radius: f32,
    /// Whether the corners at the top are square, for a bar that is over them.
    #[prop]
    square_top: bool,
    /// How opaque it is, from 0 to 1. Written as what is missing, so a view
    /// that says nothing is whole.
    #[prop]
    faded: f32,
    /// Whether it takes the keyboard when it is pressed.
    #[prop]
    focusable: bool,
    /// The `name` of the `ClientScreen` it is on.
    #[prop]
    screen: String,
    scene: Option<Arc<Scene>>,
    wake: Option<Wake>,
    /// The surface that is watched, and under what number.
    watched: Option<(SurfaceId, u64)>,
    /// What it shows, kept so that one that closed can go with a motion.
    tree: Option<Arc<Tree>>,
    /// Where it was drawn last, with everything that moves it.
    drawn: Layout,
    painter: Painter,
}

impl ClientSurface {
    fn id(&self) -> SurfaceId {
        u64::try_from(self.surface).unwrap_or(0)
    }

    /// Follows the surface the element names now.
    fn follow(&mut self) {
        let (Some(scene), Some(wake)) = (&self.scene, &self.wake) else {
            return;
        };
        let id = self.id();
        if self.watched.map(|(of, _)| of) == Some(id) {
            return;
        }
        if let Some((of, viewer)) = self.watched.take() {
            scene.unwatch(of, viewer);
            self.tree = None;
        }
        self.watched = Some((id, scene.watch(id, Wake::clone(wake))));
    }

    /// How many pixels of the layout one of the tree takes.
    fn zoom(tree: &Tree, layout: Layout) -> [f32; 2] {
        let of = |room: f32, size: f32| if size > 0.0 { room / size } else { 1.0 };
        [
            of(layout.width(), tree.size.0),
            of(layout.height(), tree.size.1),
        ]
    }

    fn pass(&self, event: &Event, layout: Layout, gesture: Gesture) {
        let Some(scene) = &self.scene else { return };
        let zoom = self
            .tree
            .as_ref()
            .map_or([1.0; 2], |tree| Self::zoom(tree, layout));
        // An event is told from the corner of the view, in its own pixels. On the
        // screen it is where the view was drawn.
        let on_screen = |local: f32, side: f32, at: f32, drawn: f32| {
            at + local * if side > 0.0 { drawn / side } else { 1.0 }
        };
        let [x, y, w, h] = self.drawn.rect;
        let (left, top) = scene.screen(&self.screen).at;
        let at = (
            left + on_screen(event.local.0, layout.width(), x, w),
            top + on_screen(event.local.1, layout.height(), y, h),
        );
        scene.move_pointer(self.id(), (gesture != Gesture::Leave).then_some(at));
        scene.send(Request::Pointer {
            on: Some(self.id()),
            local: (event.local.0 / zoom[0], event.local.1 / zoom[1]),
            at,
            gesture,
            finger: finger(event),
            time: now(),
        });
    }
}

impl NativeView for ClientSurface {
    fn attach(&mut self, cx: &AttachCtx<'_>) {
        self.scene = cx.shared::<Scene>();
        self.wake = Some(cx.wake());
    }

    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        self.follow();
        self.drawn = layout;
        let Some(scene) = self.scene.as_ref().map(Arc::clone) else {
            return;
        };
        if let Some(tree) = scene.tree(self.id()) {
            self.tree = Some(tree);
        }
        let Some(tree) = self.tree.as_ref().map(Arc::clone) else {
            return;
        };
        let screen = scene.screen(&self.screen);
        if !screen.shows(layout.rect) {
            // On a desktop that is not shown. Its program is not asked for more, and
            // what it drew last is there to be read again.
            self.painter.prune(&[], cx);
            return;
        }
        let zoom = Self::zoom(&tree, layout);
        // The corners of one that is shown small are small too.
        let radius = self.radius * zoom[0].min(zoom[1]).min(1.0);
        let top = if self.square_top { 0.0 } else { radius };
        let place = Place {
            at: [layout.rect[0], layout.rect[1]],
            zoom,
            opacity: (1.0 - self.faded).clamp(0.0, 1.0),
            cut: (radius > 0.0).then_some((layout.rect, [top, top, radius, radius])),
            scale: screen.scale,
        };
        self.painter.draw(&tree, &place, &scene, cx);
        self.painter.prune(&[&tree], cx);
        if scene.is_over(self.id()) {
            // Its program may change it while the hand is still.
            cx.set_cursor(cursor(&scene));
        }
        scene.send(Request::Drawn(self.id()));
    }

    fn on_event(&mut self, event: &Event, layout: Layout, cx: &mut EventCtx) -> Handled {
        let Some(scene) = self.scene.as_ref().map(Arc::clone) else {
            return Handled::No;
        };
        let gesture = match event.kind {
            EventKind::PointerMove | EventKind::Hover => Gesture::Move,
            EventKind::PointerExit => Gesture::Leave,
            EventKind::PointerDown | EventKind::PointerUp => {
                let Some(button) = event.button else {
                    return Handled::No;
                };
                if event.kind == EventKind::PointerDown {
                    // Until it is let go the pointer is the program's, wherever
                    // it goes: a selection that leaves the window goes on.
                    cx.capture_pointer();
                    Gesture::Press(button)
                } else {
                    Gesture::Release(button)
                }
            }
            EventKind::Wheel => Gesture::Scroll {
                dx: event.delta.0,
                dy: event.delta.1,
                fine: event.precise,
            },
            // The same movement again, told in pixels for a list of ours.
            EventKind::Scroll => return Handled::Yes,
            _ => return pass_key(&scene, event),
        };
        self.pass(event, layout, gesture);
        cx.set_cursor(cursor(&scene));
        Handled::Yes
    }

    fn on_texture_lost(&mut self, key: TextureKey) {
        if self.painter.lost(key)
            && let Some(wake) = &self.wake
        {
            wake.view();
        }
    }

    fn on_unmount(&mut self) {
        if let (Some(scene), Some((of, viewer))) = (&self.scene, self.watched.take()) {
            scene.unwatch(of, viewer);
        }
    }
}

/// What the session outside is to draw for the pointer over a program: nothing where
/// the program draws its own or hid it.
fn cursor(scene: &Scene) -> Cursor {
    match scene.pointer() {
        Pointer::Named(icon) => input::cursor(icon),
        Pointer::Drawn(..) | Pointer::Hidden => Cursor::None,
    }
}

/// A screen that programs see, behind everything that is on it.
///
/// Its box is the size of it, and there is one for each window of the app. It draws nothing, and has the keys no element of
/// the app has the focus for, which go to the window in front.
#[byard::native_view(name = "ClientScreen")]
#[derive(Default)]
pub struct ClientScreen {
    /// What it is called, which `ClientSurface` and `ClientCursor` say they are on.
    #[prop]
    name: String,
    /// Where it is among all the screens.
    #[prop]
    left: f32,
    /// Where its top is.
    #[prop]
    top: f32,
    /// How many pixels of the display a logical one is.
    #[prop]
    scale: f32,
    /// The modifier whose chords are the app's: `"super"`, `"alt"` or `"ctrl"`.
    #[prop]
    own_keys: String,
    /// Whether it has the keys nobody has. Only a shot of the app says no.
    #[prop]
    loose_keys: bool,
    scene: Option<Arc<Scene>>,
    /// What draws it again for who wants a picture of the screen.
    wake: Option<Wake>,
    /// What the server was told, and under what name.
    told: Option<(String, Screen)>,
    told_gpu: bool,
}

impl NativeView for ClientScreen {
    fn attach(&mut self, cx: &AttachCtx<'_>) {
        self.scene = cx.shared::<Scene>();
        self.wake = Some(cx.wake());
    }

    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        let Some(scene) = &self.scene else { return };
        let scale = if self.scale > 0.0 { self.scale } else { 1.0 };
        let now = Screen {
            at: (self.left, self.top),
            size: (layout.width(), layout.height()),
            scale,
        };
        let same = self
            .told
            .as_ref()
            .is_some_and(|(name, was)| *name == self.name && *was == now);
        if now.size.0 >= 1.0 && now.size.1 >= 1.0 && !same {
            if let Some((was, _)) = self.told.take_if(|(name, _)| *name != self.name) {
                scene.drop_screen(&was);
                scene.send(Request::ScreenGone(was));
            }
            self.told = Some((String::from(self.name.as_str()), now));
            scene.set_screen(&self.name, now);
            scene.send(Request::Screen {
                name: String::from(self.name.as_str()),
                at: whole(now.at),
                size: now.size,
                scale: f64::from(scale),
            });
        }
        if let Some(wake) = &self.wake {
            for (when, look) in scene.looks(&self.name, wake) {
                cx.capture(when, look);
            }
        }
        scene.set_own(&self.own_keys);
        if !self.told_gpu
            && let Some(support) = cx.external_support()
        {
            self.told_gpu = true;
            if let Some(buffers) = &support.dma_buf_support {
                scene.send(Request::Gpu(Arc::clone(buffers)));
            }
        }
    }

    fn on_event(&mut self, event: &Event, _layout: Layout, _cx: &mut EventCtx) -> Handled {
        let Some(scene) = &self.scene else {
            return Handled::No;
        };
        if event.kind == EventKind::PointerDown {
            // A press on nothing closes the menus a program has open.
            if let Some(button) = event.button {
                scene.send(Request::Pointer {
                    on: None,
                    local: event.local,
                    at: (self.left + event.local.0, self.top + event.local.1),
                    gesture: Gesture::Press(button),
                    finger: finger(event),
                    time: now(),
                });
            }
            return Handled::No;
        }
        if event.kind.is_positional() {
            return Handled::No;
        }
        pass_key(scene, event)
    }

    fn on_unmount(&mut self) {
        if let (Some(scene), Some((name, _))) = (&self.scene, self.told.take()) {
            scene.drop_screen(&name);
            scene.send(Request::ScreenGone(name));
        }
    }
}

/// A place among the screens, which are at whole pixels.
#[allow(clippy::cast_possible_truncation)]
fn whole((x, y): (f32, f32)) -> (i32, i32) {
    (x.round() as i32, y.round() as i32)
}

/// The pointer as the program under it drew it, and what is being dragged.
///
/// It goes over everything, and takes no presses.
#[byard::native_view(name = "ClientCursor")]
#[derive(Default)]
pub struct ClientCursor {
    /// The `name` of the `ClientScreen` it is on.
    #[prop]
    screen: String,
    scene: Option<Arc<Scene>>,
    wake: Option<Wake>,
    viewer: Option<u64>,
    painter: Painter,
}

impl NativeView for ClientCursor {
    fn attach(&mut self, cx: &AttachCtx<'_>) {
        self.scene = cx.shared::<Scene>();
        self.wake = Some(cx.wake());
        self.viewer = self
            .scene
            .as_ref()
            .map(|scene| scene.watch_pointer(cx.wake()));
    }

    fn render(&mut self, _layout: Layout, cx: &mut RenderCtx<'_>) {
        let Some(scene) = self.scene.as_ref().map(Arc::clone) else {
            return;
        };
        let Some(at) = scene.pointer_at() else {
            self.painter.prune(&[], cx);
            return;
        };
        let screen = scene.screen(&self.screen);
        let pointer = match scene.pointer() {
            Pointer::Drawn(id, hot) => Some((id, hot)),
            _ => None,
        };
        let shown: Vec<(scene::SurfaceId, (f32, f32), Arc<Tree>)> = scene
            .dragged()
            .map(|(id, from)| (id, (-from.0, -from.1)))
            .into_iter()
            .chain(pointer)
            .filter_map(|(id, hot)| Some((id, hot, scene.tree(id)?)))
            .collect();
        for (id, hot, tree) in &shown {
            let place = Place {
                at: [at.0 - screen.at.0 - hot.0, at.1 - screen.at.1 - hot.1],
                zoom: [1.0; 2],
                opacity: 1.0,
                cut: None,
                scale: screen.scale,
            };
            self.painter.draw(tree, &place, &scene, cx);
            scene.send(Request::Drawn(*id));
        }
        let trees: Vec<&Tree> = shown.iter().map(|(.., tree)| &**tree).collect();
        self.painter.prune(&trees, cx);
    }

    fn on_texture_lost(&mut self, key: TextureKey) {
        if self.painter.lost(key)
            && let Some(wake) = &self.wake
        {
            wake.view();
        }
    }

    fn on_unmount(&mut self) {
        if let (Some(scene), Some(viewer)) = (&self.scene, self.viewer.take()) {
            scene.unwatch_pointer(viewer);
        }
    }
}
