//! A program on the other end of a real socket: what it is told, and what the app
//! is told of it.

use std::io::{Seek as _, Write as _};
use std::os::fd::AsFd as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use byard::render::PointerButton;
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry,
    wl_seat, wl_shm, wl_shm_pool, wl_surface, wl_touch,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1, ext_session_lock_surface_v1, ext_session_lock_v1,
};
use wayland_protocols::wp::pointer_constraints::zv1::client::{
    zwp_locked_pointer_v1, zwp_pointer_constraints_v1,
};
use wayland_protocols::wp::relative_pointer::zv1::client::{
    zwp_relative_pointer_manager_v1, zwp_relative_pointer_v1,
};
use wayland_protocols::xdg::shell::client::{
    xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base,
};

use super::{Started, start};
use crate::arrange::{Fill, Part, Sharing};
use crate::nested::Names;
use crate::scene::{Act, Gesture, Grip, Motion, Picture, Pointer, Request, SurfaceId, Tree};
use crate::windows::Desktop;

/// How long something that is to happen is waited for.
const SOON: Duration = Duration::from_secs(5);

/// What a program was told, in the order it was.
#[derive(Debug, Clone, PartialEq)]
enum Told {
    Size(i32, i32),
    Close,
    Popup(i32, i32),
    PopupDone,
    Enter(f64, f64),
    Motion(f64, f64),
    Leave,
    Button(u32, bool),
    Keys(bool),
    Key(u32, bool),
    Frame,
    Free,
    Hand(f64, f64),
    Still(bool),
    Touch(i32, f64, f64),
    Lifted(i32),
    Locked,
    Refused,
    Cover(u32, u32),
}

/// Hears for a program, and keeps the number that the pointer came over it with.
#[derive(Default)]
struct Ears(Vec<Told>, u32);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Ears {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// What is heard of one kind of object.
macro_rules! hears {
    ($object:ty, |$ears:ident, $from:ident, $event:ident| $does:expr) => {
        impl Dispatch<$object, ()> for Ears {
            fn event(
                $ears: &mut Self,
                $from: &$object,
                $event: <$object as wayland_client::Proxy>::Event,
                (): &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                $does
            }
        }
    };
}

delegate_noop!(Ears: wl_compositor::WlCompositor);
delegate_noop!(Ears: wl_shm_pool::WlShmPool);
delegate_noop!(Ears: xdg_positioner::XdgPositioner);
delegate_noop!(Ears: ignore wl_shm::WlShm);
delegate_noop!(Ears: ignore wl_seat::WlSeat);
delegate_noop!(Ears: ignore wl_surface::WlSurface);
delegate_noop!(Ears: ignore wl_output::WlOutput);
delegate_noop!(Ears: ext_session_lock_manager_v1::ExtSessionLockManagerV1);
delegate_noop!(Ears: zwp_pointer_constraints_v1::ZwpPointerConstraintsV1);
delegate_noop!(Ears: zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1);

hears!(
    zwp_relative_pointer_v1::ZwpRelativePointerV1,
    |ears, _from, event| {
        if let zwp_relative_pointer_v1::Event::RelativeMotion { dx, dy, .. } = event {
            ears.0.push(Told::Hand(dx, dy));
        }
    }
);
hears!(
    zwp_locked_pointer_v1::ZwpLockedPointerV1,
    |ears, _from, event| {
        let still = matches!(event, zwp_locked_pointer_v1::Event::Locked);
        ears.0.push(Told::Still(still));
    }
);
hears!(wl_touch::WlTouch, |ears, _from, event| {
    match event {
        wl_touch::Event::Down { id, x, y, .. } | wl_touch::Event::Motion { id, x, y, .. } => {
            ears.0.push(Told::Touch(id, x, y));
        }
        wl_touch::Event::Up { id, .. } => ears.0.push(Told::Lifted(id)),
        _ => {}
    }
});
hears!(
    ext_session_lock_v1::ExtSessionLockV1,
    |ears, _from, event| {
        let locked = matches!(event, ext_session_lock_v1::Event::Locked);
        ears.0
            .push(if locked { Told::Locked } else { Told::Refused });
    }
);
hears!(
    ext_session_lock_surface_v1::ExtSessionLockSurfaceV1,
    |ears, cover, event| {
        if let ext_session_lock_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        {
            cover.ack_configure(serial);
            ears.0.push(Told::Cover(width, height));
        }
    }
);

hears!(wl_callback::WlCallback, |ears, _from, _event| ears
    .0
    .push(Told::Frame));
hears!(xdg_wm_base::XdgWmBase, |_ears, base, event| {
    if let xdg_wm_base::Event::Ping { serial } = event {
        base.pong(serial);
    }
});
hears!(xdg_surface::XdgSurface, |_ears, surface, event| {
    if let xdg_surface::Event::Configure { serial } = event {
        surface.ack_configure(serial);
    }
});
hears!(wl_buffer::WlBuffer, |ears, _from, event| {
    if matches!(event, wl_buffer::Event::Release) {
        ears.0.push(Told::Free);
    }
});
hears!(xdg_toplevel::XdgToplevel, |ears, _from, event| {
    match event {
        xdg_toplevel::Event::Configure { width, height, .. } => {
            ears.0.push(Told::Size(width, height));
        }
        xdg_toplevel::Event::Close => ears.0.push(Told::Close),
        _ => {}
    }
});
hears!(xdg_popup::XdgPopup, |ears, _from, event| {
    match event {
        xdg_popup::Event::Configure { x, y, .. } => ears.0.push(Told::Popup(x, y)),
        xdg_popup::Event::PopupDone => ears.0.push(Told::PopupDone),
        _ => {}
    }
});
hears!(wl_pointer::WlPointer, |ears, _from, event| {
    let told = match event {
        wl_pointer::Event::Enter {
            surface_x,
            surface_y,
            serial,
            ..
        } => {
            ears.1 = serial;
            Told::Enter(surface_x, surface_y)
        }
        wl_pointer::Event::Motion {
            surface_x,
            surface_y,
            ..
        } => Told::Motion(surface_x, surface_y),
        wl_pointer::Event::Leave { .. } => Told::Leave,
        wl_pointer::Event::Button { button, state, .. } => Told::Button(
            button,
            state == WEnum::Value(wl_pointer::ButtonState::Pressed),
        ),
        _ => return,
    };
    ears.0.push(told);
});
hears!(wl_keyboard::WlKeyboard, |ears, _from, event| {
    let told = match event {
        wl_keyboard::Event::Enter { .. } => Told::Keys(true),
        wl_keyboard::Event::Leave { .. } => Told::Keys(false),
        wl_keyboard::Event::Key { key, state, .. } => {
            Told::Key(key, state == WEnum::Value(wl_keyboard::KeyState::Pressed))
        }
        _ => return,
    };
    ears.0.push(told);
});

/// A program that is connected.
struct Program {
    globals: GlobalList,
    queue: EventQueue<Ears>,
    ears: Ears,
    compositor: wl_compositor::WlCompositor,
    shm: wl_shm::WlShm,
    base: xdg_wm_base::XdgWmBase,
    seat: wl_seat::WlSeat,
    pointer: wl_pointer::WlPointer,
    _keyboard: wl_keyboard::WlKeyboard,
}

/// A window of it, or a menu.
struct Shown<R> {
    surface: wl_surface::WlSurface,
    xdg: xdg_surface::XdgSurface,
    role: R,
}

impl Program {
    fn connect(server: &Started) -> Self {
        let path = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").expect("checked"))
            .join(&server.socket);
        let stream = std::os::unix::net::UnixStream::connect(path).expect("the socket");
        let connection = Connection::from_socket(stream).expect("a connection");
        let (globals, queue) = registry_queue_init::<Ears>(&connection).expect("the globals");
        let qh = queue.handle();
        let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=7, ()).expect("a seat");
        let mut program = Self {
            compositor: globals.bind(&qh, 4..=6, ()).expect("a compositor"),
            shm: globals.bind(&qh, 1..=1, ()).expect("memory"),
            base: globals.bind(&qh, 1..=3, ()).expect("a shell"),
            pointer: seat.get_pointer(&qh, ()),
            _keyboard: seat.get_keyboard(&qh, ()),
            seat,
            queue,
            globals,
            ears: Ears::default(),
        };
        program.round();
        program
    }

    /// One more thing of the server.
    fn bind<G>(&self) -> G
    where
        G: wayland_client::Proxy + 'static,
        Ears: Dispatch<G, ()>,
    {
        let most = G::interface().version;
        self.globals
            .bind(&self.queue.handle(), 1..=most, ())
            .expect("the server has it")
    }

    /// Sends what it has, and hears what there is.
    fn round(&mut self) -> Vec<Told> {
        self.queue.roundtrip(&mut self.ears).expect("an answer");
        std::mem::take(&mut self.ears.0)
    }

    /// What it was told until `last` was.
    fn until(&mut self, last: &Told) -> Vec<Told> {
        let begun = Instant::now();
        let mut told = Vec::new();
        while !told.contains(last) {
            assert!(begun.elapsed() < SOON, "no {last:?}, only {told:?}");
            told.extend(self.round());
        }
        told
    }

    /// A buffer of one colour, with the pixel at `dot` of another.
    fn buffer(&self, (w, h): (i32, i32), colour: u32, dot: Option<(i32, i32, u32)>) -> Painted {
        let pixels = usize::try_from(w * h).expect("a size");
        let mut bytes: Vec<u8> = std::iter::repeat_n(colour.to_ne_bytes(), pixels)
            .flatten()
            .collect();
        if let Some((x, y, other)) = dot {
            let at = usize::try_from((y * w + x) * 4).expect("a place");
            bytes[at..at + 4].copy_from_slice(&other.to_ne_bytes());
        }
        let mut file = tempfile::tempfile().expect("a file");
        file.write_all(&bytes).expect("room");
        file.rewind().expect("a start");
        let qh = self.queue.handle();
        let size = i32::try_from(bytes.len()).expect("a length");
        let pool = self.shm.create_pool(file.as_fd(), size, &qh, ());
        pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &qh, ())
    }

    fn surface(&self) -> (wl_surface::WlSurface, xdg_surface::XdgSurface) {
        let qh = self.queue.handle();
        let surface = self.compositor.create_surface(&qh, ());
        let xdg = self.base.get_xdg_surface(&surface, &qh, ());
        (surface, xdg)
    }

    /// Opens a window of a size, and waits until it is there.
    fn window(
        &mut self,
        server: &Started,
        title: &str,
        size: (i32, i32),
    ) -> Shown<xdg_toplevel::XdgToplevel> {
        let (surface, xdg) = self.surface();
        let role = xdg.get_toplevel(&self.queue.handle(), ());
        role.set_title(title.to_string());
        role.set_app_id("dev.byard.Test".to_string());
        surface.commit();
        self.until(&Told::Size(0, 0));
        let window = Shown { surface, xdg, role };
        self.paint(
            &window,
            &self.buffer(size, 0xFF20_3040, None),
            (0, 0, size.0, size.1),
        );
        self.round();
        wait(server, |desktop| {
            desktop.windows.iter().any(|window| window.title == title)
        });
        window
    }

    fn paint<R>(&self, on: &Shown<R>, buffer: &Painted, (x, y, w, h): (i32, i32, i32, i32)) {
        on.surface.attach(Some(buffer), 0, 0);
        on.surface.damage_buffer(x, y, w, h);
        on.surface.frame(&self.queue.handle(), ());
        on.surface.commit();
    }
}

type Painted = wl_buffer::WlBuffer;

/// A server with a screen of 1000 by 700, or nothing where there is no directory
/// to open a socket in.
fn server() -> Option<Started> {
    if std::env::var_os("XDG_RUNTIME_DIR").is_none() {
        eprintln!("no XDG_RUNTIME_DIR, skipping a test of the compositor");
        return None;
    }
    let server = start(Names::default(), Vec::new()).expect("a server");
    screen(&server, "one", (0, 0));
    Some(server)
}

/// Puts in a screen of 1000 by 700.
fn screen(server: &Started, name: &str, at: (i32, i32)) {
    server.scene.send(Request::Screen {
        name: name.to_string(),
        at,
        size: (1000.0, 700.0),
        scale: 1.0,
    });
}

fn stop(server: Started) {
    server.scene.send(Request::Stop);
    server.thread.join().expect("it ends well");
}

/// What the app is told, once it is so.
fn wait(server: &Started, so: impl Fn(&Desktop) -> bool) -> Desktop {
    let begun = Instant::now();
    loop {
        let now = server.desktop.borrow().clone();
        if so(&now) {
            return now;
        }
        assert!(begun.elapsed() < SOON, "it never was so: {now:?}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// What a surface shows, once it is so.
fn shows(server: &Started, id: i64, so: impl Fn(&Tree) -> bool) -> Arc<Tree> {
    let begun = Instant::now();
    loop {
        if let Some(tree) = server.scene.tree(surface(id))
            && so(&tree)
        {
            return tree;
        }
        assert!(begun.elapsed() < SOON, "it never showed that");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn surface(id: i64) -> SurfaceId {
    u64::try_from(id).expect("an id")
}

/// The pixel of a picture at a place, as `0xAARRGGBB`.
fn pixel(tree: &Tree, x: usize, y: usize) -> Option<u32> {
    let Picture::Memory { buffer, size, .. } = &tree.layers.first()?.picture else {
        return None;
    };
    let width = usize::try_from(size.0).ok()?;
    smithay::wayland::shm::with_buffer_contents(buffer, |memory, len, data| {
        let stride = usize::try_from(data.stride).ok()?;
        let at = y * stride + x * 4;
        assert!(x < width && at + 4 <= len, "it is out of the picture");
        let mut bytes = [0; 4];
        // SAFETY: the four bytes are inside the memory, as was just seen, and the
        // test wrote them before it gave the buffer.
        #[allow(unsafe_code)]
        unsafe {
            std::ptr::copy_nonoverlapping(memory.add(at), bytes.as_mut_ptr(), 4);
        }
        Some(u32::from_ne_bytes(bytes))
    })
    .ok()
    .flatten()
}

fn point(on: Option<i64>, local: (f32, f32), at: (f32, f32), gesture: Gesture) -> Request {
    Request::Pointer {
        on: on.map(surface),
        local,
        at,
        gesture,
        finger: None,
        time: 1,
    }
}

#[test]
fn a_window_opens_where_there_is_room_and_shows_what_its_program_draws() {
    let Some(server) = server() else { return };
    let mut program = Program::connect(&server);
    let window = program.window(&server, "one", (300, 200));
    let desktop = wait(&server, |desktop| desktop.windows.len() == 1);
    let info = &desktop.windows[0];
    assert_eq!(
        (info.title.as_str(), info.app.as_str()),
        ("one", "dev.byard.Test")
    );
    assert_eq!((info.width, info.height), (300, 200));
    assert!(info.active && info.floating && !info.dialog);

    let tree = shows(&server, info.id, |tree| !tree.layers.is_empty());
    assert_eq!(pixel(&tree, 7, 5), Some(0xFF20_3040));
    // The buffer it gave next is the one that is shown, and it is asked for
    // another once that is drawn.
    let next = program.buffer((300, 200), 0xFF20_3040, Some((7, 5, 0xFFFF_0000)));
    program.paint(&window, &next, (7, 5, 1, 1));
    program.round();
    shows(&server, info.id, |tree| {
        pixel(tree, 7, 5) == Some(0xFFFF_0000)
    });
    server.scene.send(Request::Drawn(surface(info.id)));
    program.until(&Told::Frame);

    // Its end is the end of its windows.
    drop((window, program));
    wait(&server, |desktop| desktop.windows.is_empty());
    stop(server);
}

#[test]
fn a_program_that_never_stops_draws_once_for_each_turn_of_the_screen() {
    let Some(server) = server() else { return };
    let mut program = Program::connect(&server);
    let window = program.window(&server, "one", (30, 20));
    let id = wait(&server, |desktop| desktop.windows.len() == 1).windows[0].id;
    // Twenty times a second.
    server.scene.send(Request::Refresh(20_000));
    let begun = Instant::now();
    for _ in 0..6 {
        // The app draws it as soon as it comes.
        server.scene.send(Request::Drawn(surface(id)));
        program.until(&Told::Frame);
        let next = program.buffer((30, 20), 0xFF00_00FF, None);
        program.paint(&window, &next, (0, 0, 30, 20));
        program.round();
    }
    let took = begun.elapsed();
    assert!(took >= Duration::from_millis(245), "it took {took:?}");
    stop(server);
}

#[test]
fn a_window_is_told_its_size_and_to_close() {
    let Some(server) = server() else { return };
    let mut program = Program::connect(&server);
    let window = program.window(&server, "one", (300, 200));
    let id = wait(&server, |desktop| desktop.windows.len() == 1).windows[0].id;
    server.scene.send(Request::Reserve([56, 10, 10, 10]));
    server
        .scene
        .send(Request::Act(surface(id), Act::Fill(Fill::Screen)));
    program.until(&Told::Size(1000, 700));
    let full = program.buffer((1000, 700), 0xFF00_0000, None);
    program.paint(&window, &full, (0, 0, 1000, 700));
    program.round();
    let desktop = wait(&server, |desktop| desktop.windows[0].width == 1000);
    assert_eq!((desktop.windows[0].x, desktop.windows[0].y), (0, 0));
    assert_eq!(desktop.windows[0].filling, "screen");

    server.scene.send(Request::Act(surface(id), Act::Close));
    program.until(&Told::Close);
    window.role.destroy();
    window.xdg.destroy();
    window.surface.destroy();
    program.round();
    wait(&server, |desktop| desktop.windows.is_empty());
    stop(server);
}

#[test]
fn the_keys_are_of_the_window_in_front_and_the_pointer_of_the_one_under_it() {
    let Some(server) = server() else { return };
    let mut back = Program::connect(&server);
    let _one = back.window(&server, "one", (300, 200));
    let mut front = Program::connect(&server);
    let _two = front.window(&server, "two", (300, 200));
    let desktop = wait(&server, |desktop| desktop.windows.len() == 2);
    let of = |title: &str| {
        desktop
            .windows
            .iter()
            .find(|window| window.title == title)
            .map(|window| window.id)
    };

    server.scene.send(Request::Key {
        code: 30,
        pressed: true,
        mods: byard::render::KeyModifiers::default(),
        time: 1,
    });
    front.until(&Told::Key(30, true));
    server.scene.send(point(
        of("one"),
        (10.0, 20.0),
        (400.0, 300.0),
        Gesture::Move,
    ));
    back.until(&Told::Enter(10.0, 20.0));
    // A press brings it to the front, and the keys go with it.
    server.scene.send(point(
        of("one"),
        (10.0, 20.0),
        (400.0, 300.0),
        Gesture::Press(PointerButton::Left),
    ));
    let told = back.until(&Told::Keys(true));
    assert!(
        told.contains(&Told::Button(0x110, true)),
        "it is told of the press too: {told:?}"
    );
    let told = front.until(&Told::Keys(false));
    assert!(!told.iter().any(|told| matches!(told, Told::Enter(..))));
    wait(&server, |desktop| {
        desktop.windows.last().map(|window| window.id) == of("one")
    });
    stop(server);
}

#[test]
fn a_menu_opens_beside_its_window_and_closes_with_a_press_elsewhere() {
    let Some(server) = server() else { return };
    let mut program = Program::connect(&server);
    let window = program.window(&server, "one", (300, 200));
    let info = wait(&server, |desktop| desktop.windows.len() == 1).windows[0].clone();

    let (surface, xdg) = program.surface();
    let qh = program.queue.handle();
    let place = program.base.create_positioner(&qh, ());
    place.set_size(80, 120);
    place.set_anchor_rect(40, 30, 1, 1);
    place.set_anchor(xdg_positioner::Anchor::BottomRight);
    place.set_gravity(xdg_positioner::Gravity::BottomRight);
    let role = xdg.get_popup(Some(&window.xdg), &place, &qh, ());
    role.grab(&program.seat, 1);
    surface.commit();
    program.until(&Told::Popup(41, 31));
    let menu = Shown { surface, xdg, role };
    program.paint(
        &menu,
        &program.buffer((80, 120), 0xFFFF_FFFF, None),
        (0, 0, 80, 120),
    );
    program.round();
    let desktop = wait(&server, |desktop| !desktop.menus.is_empty());
    let shown = &desktop.menus[0];
    assert_eq!((shown.x, shown.y), (info.x + 41, info.y + 31));
    assert_eq!((shown.width, shown.height), (80, 120));

    server.scene.send(point(
        None,
        (5.0, 5.0),
        (5.0, 5.0),
        Gesture::Press(PointerButton::Left),
    ));
    program.until(&Told::PopupDone);
    menu.role.destroy();
    menu.xdg.destroy();
    menu.surface.destroy();
    program.round();
    wait(&server, |desktop| desktop.menus.is_empty());
    stop(server);
}

#[test]
fn a_buffer_goes_back_to_its_program_when_nobody_shows_it() {
    let Some(server) = server() else { return };
    let mut program = Program::connect(&server);
    let window = program.window(&server, "one", (300, 200));
    let id = wait(&server, |desktop| desktop.windows.len() == 1).windows[0].id;
    let held = shows(&server, id, |tree| !tree.layers.is_empty());
    let next = program.buffer((300, 200), 0xFF00_00FF, None);
    program.paint(&window, &next, (0, 0, 300, 200));
    program.round();
    shows(&server, id, |tree| pixel(tree, 0, 0) == Some(0xFF00_00FF));
    assert!(
        !program.round().contains(&Told::Free),
        "a view has the first one yet"
    );
    drop(held);
    server.scene.send(Request::Flush);
    program.until(&Told::Free);
    stop(server);
}

#[test]
fn a_window_goes_with_its_desktop_and_its_screen() {
    let Some(server) = server() else { return };
    let mut program = Program::connect(&server);
    let _window = program.window(&server, "a", (400, 300));
    let first = server.desktop.borrow().windows[0].clone();
    assert_eq!((first.screen.as_str(), first.look.as_str()), ("one", "own"));

    // One more screen at its right, and a desktop more on it.
    screen(&server, "two", (1000, 0));
    let desktop = wait(&server, |desktop| desktop.spaces.len() == 2);
    let other = desktop.spaces.iter().find(|s| s.screen == "two");
    let other = other.expect("each screen has a desktop").id;
    server
        .scene
        .send(Request::Act(surface(first.id), Act::Send(surface(other))));
    let desktop = wait(&server, |desktop| desktop.windows[0].screen == "two");
    assert!(desktop.windows[0].x >= 1000, "{desktop:?}");

    server
        .scene
        .send(Request::AddSpace(Some("two".to_string())));
    let desktop = wait(&server, |desktop| desktop.spaces.len() == 3);
    let new = desktop.spaces.last().expect("it is the last").clone();
    assert_eq!((new.place, new.screen.as_str()), (2, "two"));
    server.scene.send(Request::Go(surface(new.id)));
    let desktop = wait(&server, |desktop| desktop.windows[0].look == "away");
    assert!(desktop.windows[0].slide <= -1000, "it is at the left now");

    // The screen goes, and what was on it comes to the one that is left.
    server.scene.send(Request::ScreenGone("two".to_string()));
    let desktop = wait(&server, |desktop| desktop.screens.len() == 1);
    assert_eq!(desktop.windows[0].screen, "one");
    assert!(desktop.windows[0].x < 1000, "{desktop:?}");

    // With none there is nowhere else to go, and the next one is the same.
    server.scene.send(Request::ScreenGone("one".to_string()));
    screen(&server, "three", (0, 0));
    wait(&server, |desktop| {
        desktop.screens.len() == 1 && desktop.windows[0].screen == "three"
    });
    stop(server);
}

#[test]
fn windows_that_split_the_screen_are_told_their_part_and_one_can_leave() {
    let Some(server) = server() else { return };
    let mut program = Program::connect(&server);
    server.scene.send(Request::Share(Sharing::Tile));
    let _one = program.window(&server, "one", (400, 300));
    let _two = program.window(&server, "two", (400, 300));
    let desktop = wait(&server, |desktop| {
        desktop.windows.iter().all(|window| window.width < 500)
    });
    assert_eq!(desktop.sharing, "tile");
    let two = desktop.windows.iter().find(|w| w.title == "two");
    let two = two.expect("it is there").clone();
    let act = |act: Act| server.scene.send(Request::Act(surface(two.id), act));
    act(Act::Turn);
    let desktop = wait(&server, |desktop| {
        desktop.windows.iter().all(|window| window.width > 900)
    });
    let two = desktop.windows.iter().find(|w| w.title == "two");
    let asked = |size: i64| i32::try_from(size).expect("a size");
    let size = two.map(|two| (asked(two.width), asked(two.height)));
    let (w, h) = size.expect("it is there");
    program.until(&Told::Size(w, h));

    act(Act::Hide);
    let hidden = wait(&server, |desktop| {
        desktop.windows.iter().any(|window| window.hidden)
    });
    let one = hidden.windows.iter().find(|w| w.title == "one");
    assert!(one.is_some_and(|one| one.active && one.width > 900));

    act(Act::Focus);
    let right = Part::named("right").expect("a part");
    act(Act::Fill(Fill::Part(right)));
    let desktop = wait(&server, |desktop| {
        desktop
            .windows
            .iter()
            .any(|window| window.filling == "right")
    });
    let two = desktop.windows.iter().find(|w| w.title == "two");
    assert!(two.is_some_and(|two| two.loose && !two.hidden && two.x > 490));

    server
        .scene
        .send(Request::Preview(Some((surface(1), Fill::Room))));
    server.scene.send(Request::Spread(true));
    let desktop = wait(&server, |desktop| desktop.spread);
    assert!(desktop.windows.iter().all(|window| window.look == "spread"));
    stop(server);
}

#[test]
fn a_pointer_that_was_drawn_before_it_was_said_is_shown() {
    let Some(server) = server() else { return };
    let mut program = Program::connect(&server);
    let _window = program.window(&server, "one", (400, 300));
    let info = server.desktop.borrow().windows[0].clone();
    #[allow(clippy::cast_precision_loss)]
    let at = (info.x as f32 + 30.0, info.y as f32 + 40.0);
    server
        .scene
        .send(point(Some(info.id), (30.0, 40.0), at, Gesture::Move));
    program.until(&Told::Enter(30.0, 40.0));

    let picture = program
        .compositor
        .create_surface(&program.queue.handle(), ());
    let hand = program.buffer((16, 16), 0xFF11_2233, None);
    picture.attach(Some(&hand), 0, 0);
    picture.damage_buffer(0, 0, 16, 16);
    picture.commit();
    let serial = program.ears.1;
    program.pointer.set_cursor(serial, Some(&picture), 5, 2);
    program.round();
    let Pointer::Drawn(id, hot) = server.scene.pointer() else {
        panic!("the program draws it");
    };
    assert_eq!(hot, (5.0, 2.0));
    let tree = server.scene.tree(id).expect("what it drew");
    assert_eq!(pixel(&tree, 3, 3), Some(0xFF11_2233));
    stop(server);
}

#[test]
fn a_game_holds_the_pointer_still_and_hears_how_far_the_hand_goes() {
    let Some(server) = server() else { return };
    let mut program = Program::connect(&server);
    let game = program.window(&server, "game", (400, 300));
    let info = server.desktop.borrow().windows[0].clone();
    let qh = program.queue.handle();
    let motions: zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1 = program.bind();
    motions.get_relative_pointer(&program.pointer, &qh, ());
    let constraints: zwp_pointer_constraints_v1::ZwpPointerConstraintsV1 = program.bind();
    let still = constraints.lock_pointer(
        &game.surface,
        &program.pointer,
        None,
        zwp_pointer_constraints_v1::Lifetime::Persistent,
        &qh,
        (),
    );
    program.round();
    assert_eq!(server.scene.grip(), Grip::Free, "the pointer is not on it");

    #[allow(clippy::cast_precision_loss)]
    let at = (info.x as f32 + 30.0, info.y as f32 + 40.0);
    server
        .scene
        .send(point(Some(info.id), (30.0, 40.0), at, Gesture::Move));
    program.until(&Told::Still(true));
    assert_eq!(server.scene.grip(), Grip::Still);
    server.scene.send(Request::Moved(Motion {
        by: (4.0, -2.0),
        raw: (8.0, -4.0),
        micros: 9,
    }));
    let told = program.until(&Told::Hand(4.0, -2.0));
    assert!(!told.iter().any(|told| matches!(told, Told::Motion(..))));

    still.destroy();
    program.round();
    // It is let go with the next thing that happens to the pointer.
    server
        .scene
        .send(point(Some(info.id), (31.0, 40.0), at, Gesture::Move));
    program.until(&Told::Motion(31.0, 40.0));
    program.round();
    assert_eq!(server.scene.grip(), Grip::Free);
    stop(server);
}

#[test]
fn two_fingers_are_two_and_none_is_the_pointer() {
    let Some(server) = server() else { return };
    let mut program = Program::connect(&server);
    let _window = program.window(&server, "one", (400, 300));
    let info = server.desktop.borrow().windows[0].clone();
    let qh = program.queue.handle();
    program.seat.get_touch(&qh, ());
    program.round();
    let touch = |finger: u32, local: (f32, f32), gesture: Gesture| {
        #[allow(clippy::cast_precision_loss)]
        let at = (info.x as f32 + local.0, info.y as f32 + local.1);
        server.scene.send(Request::Pointer {
            on: Some(surface(info.id)),
            local,
            at,
            gesture,
            finger: Some(finger),
            time: 1,
        });
    };
    touch(7, (10.0, 20.0), Gesture::Press(PointerButton::Left));
    touch(9, (50.0, 60.0), Gesture::Press(PointerButton::Left));
    touch(7, (12.0, 20.0), Gesture::Move);
    touch(9, (50.0, 60.0), Gesture::Release(PointerButton::Left));
    let mut told = Vec::new();
    let begun = Instant::now();
    while !told.iter().any(|told| matches!(told, Told::Lifted(_))) {
        assert!(begun.elapsed() < SOON, "only {told:?}");
        told.extend(program.round());
    }
    let first = told.iter().find_map(|told| match told {
        Told::Touch(id, x, _) if (x - 10.0).abs() < 0.1 => Some(*id),
        _ => None,
    });
    let first = first.expect("the first finger went down");
    assert!(told.contains(&Told::Touch(first, 12.0, 20.0)), "{told:?}");
    assert!(!told.contains(&Told::Lifted(first)), "it is still down");
    assert!(!told.iter().any(|told| matches!(told, Told::Enter(..))));
    stop(server);
}

#[test]
fn a_session_that_is_locked_shows_and_hears_nothing_but_who_locked_it() {
    let Some(server) = server() else { return };
    let mut program = Program::connect(&server);
    let _window = program.window(&server, "secret", (400, 300));
    program.round();
    let info = server.desktop.borrow().windows[0].clone();
    let output: wl_output::WlOutput = program.bind();

    let mut locker = Program::connect(&server);
    let qh = locker.queue.handle();
    let manager: ext_session_lock_manager_v1::ExtSessionLockManagerV1 = locker.bind();
    let own_output: wl_output::WlOutput = locker.bind();
    let lock = manager.lock(&qh, ());
    let cover = locker.compositor.create_surface(&qh, ());
    let _role = lock.get_lock_surface(&cover, &own_output, &qh, ());
    locker.until(&Told::Cover(1000, 700));
    let desktop = wait(&server, |desktop| desktop.locked);
    assert!(desktop.layers.is_empty(), "it drew nothing yet");
    cover.attach(Some(&locker.buffer((1000, 700), 0xFF11_2233, None)), 0, 0);
    cover.damage_buffer(0, 0, 1000, 700);
    cover.commit();
    locker.round();
    let desktop = wait(&server, |desktop| !desktop.layers.is_empty());
    let shown = &desktop.layers[0];
    assert_eq!((shown.layer.as_str(), shown.width), ("lock", 1000));
    // It hears that it is locked once what it drew is seen.
    server.scene.send(Request::Drawn(surface(shown.id)));
    locker.until(&Told::Locked);

    // The keys are of who locked it, and the window has not even the pointer.
    program.round();
    server.scene.send(point(
        Some(info.id),
        (5.0, 5.0),
        (200.0, 200.0),
        Gesture::Move,
    ));
    server.scene.send(Request::Key {
        code: 30,
        pressed: true,
        mods: byard::render::KeyModifiers::default(),
        time: 1,
    });
    locker.until(&Told::Key(30, true));
    let told = program.round();
    assert!(
        !told
            .iter()
            .any(|told| matches!(told, Told::Enter(..) | Told::Key(..))),
        "{told:?}"
    );

    // Another one is refused while the first is there.
    let other: ext_session_lock_manager_v1::ExtSessionLockManagerV1 = program.bind();
    other.lock(&program.queue.handle(), ());
    program.until(&Told::Refused);

    lock.unlock_and_destroy();
    locker.round();
    let desktop = wait(&server, |desktop| !desktop.locked);
    assert_eq!(desktop.layers, []);
    program.until(&Told::Keys(true));

    // One that ends without opening it leaves it locked, and another can open it.
    let second = manager.lock(&qh, ());
    locker.until(&Told::Locked);
    drop((second, locker));
    std::thread::sleep(Duration::from_millis(50));
    assert!(server.desktop.borrow().locked);
    let qh = program.queue.handle();
    let third = other.lock(&qh, ());
    let cover = program.compositor.create_surface(&qh, ());
    let _role = third.get_lock_surface(&cover, &output, &qh, ());
    program.until(&Told::Locked);
    third.unlock_and_destroy();
    program.round();
    wait(&server, |desktop| !desktop.locked);
    stop(server);
}

#[test]
fn super_by_itself_is_told_and_as_a_part_of_something_is_not() {
    let Some(server) = server() else { return };
    let (meta, letter) = (125, 30);
    let board = |code, pressed| server.scene.send(Request::Board { code, pressed });
    board(meta, true);
    board(meta, false);
    let desktop = wait(&server, |desktop| desktop.supers == 1);
    assert!(!desktop.super_held);

    board(meta, true);
    board(letter, true);
    board(letter, false);
    board(meta, false);
    // Held for long, and then what is pressed is for what it shows.
    board(meta, true);
    let desktop = wait(&server, |desktop| desktop.super_held);
    assert_eq!(desktop.supers, 1, "the chord was none");
    board(letter, true);
    board(meta, false);
    let desktop = wait(&server, |desktop| desktop.supers == 2);
    assert!(!desktop.super_held);

    // The keyboard goes away while it is held.
    board(meta, true);
    wait(&server, |desktop| desktop.super_held);
    server.scene.send(Request::KeysLost);
    let desktop = wait(&server, |desktop| !desktop.super_held);
    assert_eq!(desktop.supers, 2);
    stop(server);
}
