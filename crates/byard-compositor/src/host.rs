//! What the session this one runs in says of its keyboard and its screen.
//!
//! Programs here are typed in with the same keyboard as those outside, whatever
//! its layout is and when it changes, and draw as often as the screen does.

use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt as _;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use byard::wayland::wayland_client::Proxy as _;
use byard::wayland::wayland_client::protocol::wl_compositor::WlCompositor;
use byard::wayland::wayland_client::protocol::wl_keyboard::{self, WlKeyboard};
use byard::wayland::wayland_client::protocol::wl_output::{self, WlOutput};
use byard::wayland::wayland_client::protocol::wl_pointer::{self, WlPointer};
use byard::wayland::wayland_client::protocol::wl_region::WlRegion;
use byard::wayland::wayland_client::protocol::wl_seat::{self, WlSeat};
use byard::wayland::wayland_client::protocol::wl_surface::WlSurface;
use byard::wayland::wayland_client::{Connection, Dispatch, QueueHandle, WEnum, delegate_noop};
use byard::wayland::{SurfaceHandle, WaylandContext, WaylandExtension};
use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_confined_pointer_v1::ZwpConfinedPointerV1;
use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_locked_pointer_v1::ZwpLockedPointerV1;
use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_pointer_constraints_v1::{
    Lifetime, ZwpPointerConstraintsV1,
};
use wayland_protocols::wp::relative_pointer::zv1::client::zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1;
use wayland_protocols::wp::relative_pointer::zv1::client::zwp_relative_pointer_v1::{
    self, ZwpRelativePointerV1,
};

use crate::scene::{Grip, Motion, Request, Scene};

/// The keys that Super is on, as Linux numbers them.
pub(crate) const SUPER: [u32; 2] = [125, 126];

/// Hears the session through the connection the app has with it.
pub(crate) struct Host {
    scene: Arc<Scene>,
    hold: Arc<Mutex<Hold>>,
}

impl Host {
    pub(crate) fn new(scene: Arc<Scene>) -> Self {
        let hold = Arc::default();
        Self { scene, hold }
    }
}

impl WaylandExtension for Host {
    fn connected(&mut self, cx: &mut WaylandContext<'_>) {
        let (globals, queue) = cx.own_queue::<Heard>();
        let handle = queue.handle();
        // A session without one of them has nothing to say of it.
        let seat = globals.bind::<WlSeat, _, _>(&handle, 1..=5, ()).ok();
        let output = globals.bind::<WlOutput, _, _>(&handle, 1..=2, ()).ok();
        let heard = Heard {
            scene: Arc::clone(&self.scene),
            hold: Arc::clone(&self.hold),
            layout: 0,
            super_held: false,
            stirred: None,
            _seat: seat,
            _output: output,
            keyboard: None,
            pointer: None,
            motions: globals.bind(&handle, 1..=1, ()).ok(),
            motion: None,
            constraints: globals.bind(&handle, 1..=1, ()).ok(),
            compositor: globals.bind(&handle, 1..=4, ()).ok(),
        };
        cx.insert_queue(queue, heard);
    }

    fn surface_created(&mut self, _: &mut WaylandContext<'_>, surface: &SurfaceHandle<'_>) {
        let surface = WlSurface::clone(surface.wl_surface());
        hold(&self.scene, &self.hold, |hold| hold.surface = Some(surface));
    }
}

/// What the pointer is held with, and where. Each comes when it does.
#[derive(Default)]
struct Hold {
    surface: Option<WlSurface>,
    fist: Option<Fist>,
}

/// Takes in one more of what the pointer is held with, and has the scene hold it
/// once there is all of it.
fn hold(scene: &Scene, hold: &Mutex<Hold>, take: impl FnOnce(&mut Hold)) {
    let mut hold = hold.lock().unwrap_or_else(PoisonError::into_inner);
    take(&mut hold);
    if let (Some(surface), Some(fist)) = (&hold.surface, &hold.fist) {
        let (surface, fist) = (WlSurface::clone(surface), Fist::clone(fist));
        let mut now = Held::No;
        scene.hold_with(Box::new(move |grip| {
            now.let_go();
            now = fist.hold(&surface, grip);
            if let Err(why) = fist.connection.flush() {
                eprintln!("byard: the pointer could not be held: {why}");
            }
        }));
    }
}

/// What the session this one is in holds the pointer with.
#[derive(Clone)]
struct Fist {
    constraints: ZwpPointerConstraintsV1,
    compositor: WlCompositor,
    pointer: WlPointer,
    queue: QueueHandle<Heard>,
    connection: Connection,
}

/// How it holds it now.
enum Held {
    No,
    Still(ZwpLockedPointerV1),
    Within(ZwpConfinedPointerV1),
}

impl Fist {
    fn hold(&self, surface: &WlSurface, grip: Grip) -> Held {
        let for_ever = Lifetime::Persistent;
        match grip {
            Grip::Free => Held::No,
            Grip::Still => {
                let (pointer, queue) = (&self.pointer, &self.queue);
                let held =
                    self.constraints
                        .lock_pointer(surface, pointer, None, for_ever, queue, ());
                Held::Still(held)
            }
            Grip::Within(part) => {
                let region = self.compositor.create_region(&self.queue, ());
                region.add(part.loc.x, part.loc.y, part.size.w, part.size.h);
                let held = self.constraints.confine_pointer(
                    surface,
                    &self.pointer,
                    Some(&region),
                    for_ever,
                    &self.queue,
                    (),
                );
                region.destroy();
                Held::Within(held)
            }
        }
    }
}

impl Held {
    fn let_go(&self) {
        match self {
            Self::No => {}
            Self::Still(held) => held.destroy(),
            Self::Within(held) => held.destroy(),
        }
    }
}

/// How often it is worth saying that somebody is there.
const OFTEN: Duration = Duration::from_millis(500);

struct Heard {
    scene: Arc<Scene>,
    hold: Arc<Mutex<Hold>>,
    /// Which of the layouts of the keyboard is in use.
    layout: u32,
    super_held: bool,
    /// When it was last told that somebody is there.
    stirred: Option<Instant>,
    _seat: Option<WlSeat>,
    _output: Option<WlOutput>,
    keyboard: Option<WlKeyboard>,
    pointer: Option<WlPointer>,
    motions: Option<ZwpRelativePointerManagerV1>,
    /// How far the hand goes, told for the pointer there is.
    motion: Option<ZwpRelativePointerV1>,
    constraints: Option<ZwpPointerConstraintsV1>,
    compositor: Option<WlCompositor>,
}

impl Heard {
    /// Tells that somebody is there, whatever they did it on: what is the app's own is
    /// not heard by any view of a program. It is said now and then, and not for each
    /// move of the hand.
    fn stir(&mut self) {
        let now = Instant::now();
        let lately = |last: Instant| now.duration_since(last) < OFTEN;
        if !self.stirred.is_some_and(lately) {
            self.stirred = Some(now);
            self.scene.send(Request::Stirred);
        }
    }

    /// The seat has a pointer, which may be held from now on.
    fn has_pointer(
        &mut self,
        pointer: WlPointer,
        connection: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        self.motion = self
            .motions
            .as_ref()
            .map(|motions| motions.get_relative_pointer(&pointer, queue, ()));
        if let (Some(constraints), Some(compositor)) = (&self.constraints, &self.compositor) {
            let fist = Fist {
                constraints: ZwpPointerConstraintsV1::clone(constraints),
                compositor: WlCompositor::clone(compositor),
                pointer: WlPointer::clone(&pointer),
                queue: QueueHandle::clone(queue),
                connection: Connection::clone(connection),
            };
            hold(&self.scene, &self.hold, |hold| hold.fist = Some(fist));
        }
        self.pointer = Some(pointer);
    }
}

delegate_noop!(Heard: WlCompositor);
delegate_noop!(Heard: WlRegion);
delegate_noop!(Heard: ZwpPointerConstraintsV1);
delegate_noop!(Heard: ZwpRelativePointerManagerV1);
// What it does is heard through the app, which has a pointer of its own, and that it
// was held is not news.
delegate_noop!(Heard: ignore ZwpLockedPointerV1);
delegate_noop!(Heard: ignore ZwpConfinedPointerV1);

impl Dispatch<ZwpRelativePointerV1, ()> for Heard {
    fn event(
        state: &mut Self,
        _: &ZwpRelativePointerV1,
        event: zwp_relative_pointer_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion {
            utime_hi,
            utime_lo,
            dx,
            dy,
            dx_unaccel,
            dy_unaccel,
        } = event
            // Nobody asks for it while the pointer goes where the hand does.
            && state.scene.grip() != Grip::Free
        {
            state.scene.send(Request::Moved(Motion {
                by: (dx, dy),
                raw: (dx_unaccel, dy_unaccel),
                micros: (u64::from(utime_hi) << 32) | u64::from(utime_lo),
            }));
        }
    }
}

impl Dispatch<WlSeat, ()> for Heard {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        (): &(),
        connection: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(has),
        } = event
        else {
            return;
        };
        if !has.contains(wl_seat::Capability::Keyboard) {
            state.keyboard = None;
        } else if state.keyboard.is_none() {
            state.keyboard = Some(seat.get_keyboard(queue, ()));
        }
        if !has.contains(wl_seat::Capability::Pointer) {
            // The last mouse was taken away. The next one comes with a pointer of its own.
            if let Some(pointer) = state.pointer.take() {
                hold(&state.scene, &state.hold, |hold| hold.fist = None);
                if let Some(motion) = state.motion.take() {
                    motion.destroy();
                }
                if pointer.version() >= 3 {
                    pointer.release();
                }
            }
        } else if state.pointer.is_none() {
            state.has_pointer(seat.get_pointer(queue, ()), connection, queue);
        }
    }
}

impl Dispatch<WlKeyboard, ()> for Heard {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap {
                format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
                fd,
                size,
            } => {
                if let Some(keymap) = read(fd, size) {
                    state.scene.send(Request::Keymap(keymap));
                }
            }
            wl_keyboard::Event::Modifiers { group, .. } if group != state.layout => {
                state.layout = group;
                state.scene.send(Request::Layout(group));
            }
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(pressed),
                ..
            } => {
                state.stir();
                let pressed = pressed == wl_keyboard::KeyState::Pressed;
                let is_super = SUPER.contains(&key);
                if is_super {
                    state.super_held = pressed;
                }
                if is_super || state.super_held {
                    state.scene.send(Request::Board { code: key, pressed });
                }
            }
            // It is let go where nobody here hears it.
            wl_keyboard::Event::Leave { .. } => state.super_held = false,
            _ => {}
        }
    }
}

impl Dispatch<WlPointer, ()> for Heard {
    fn event(
        state: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            // With a window on each screen it is held on the one it is on.
            wl_pointer::Event::Enter { surface, .. } => {
                hold(&state.scene, &state.hold, |hold| {
                    hold.surface = Some(surface);
                });
            }
            wl_pointer::Event::Motion { .. }
            | wl_pointer::Event::Button { .. }
            | wl_pointer::Event::Axis { .. } => state.stir(),
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, ()> for Heard {
    fn event(
        state: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Mode {
            flags: WEnum::Value(flags),
            refresh,
            ..
        } = event
            && flags.contains(wl_output::Mode::Current)
            && refresh > 0
        {
            state.scene.send(Request::Refresh(refresh));
        }
    }
}

/// A keymap from the file it came in. It is shared with every other program, so it
/// is read from its start without moving where they are in it.
fn read(fd: OwnedFd, size: u32) -> Option<String> {
    let mut text = vec![0; usize::try_from(size).ok()?];
    std::fs::File::from(fd).read_exact_at(&mut text, 0).ok()?;
    // It ends in a zero, as text does in C.
    while text.last() == Some(&0) {
        text.pop();
    }
    String::from_utf8(text).ok()
}

#[cfg(test)]
mod tests {
    use super::read;
    use std::io::{Seek as _, Write as _};

    #[test]
    fn a_keymap_is_read_from_its_start_without_its_zero() {
        let mut file = tempfile::tempfile().expect("a file");
        file.write_all(b"xkb_keymap {};\0").expect("it is written");
        let shared = file.try_clone().expect("the same file");
        assert_eq!(read(shared.into(), 15).as_deref(), Some("xkb_keymap {};"));
        assert_eq!(file.stream_position().ok(), Some(15), "it was not moved");
        assert_eq!(read(file.into(), 400), None, "it is shorter than it said");
    }
}
