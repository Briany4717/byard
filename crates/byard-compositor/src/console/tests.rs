//! The console with a program in the place of the app, on a real screen: it gives
//! pictures of the graphics card, which are shown as they are.
//!
//! It takes the screens of the computer, so it is not run with the others. From a
//! console that no session has:
//!
//! ```text
//! cargo test -p byard-compositor --features console --lib console -- --ignored
//! ```

use std::io::Write as _;
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use smithay::backend::allocator::dmabuf::AsDmabuf as _;
use smithay::backend::allocator::dumb::{DumbAllocator, DumbBuffer};
use smithay::backend::allocator::{Allocator as _, Fourcc, Modifier};
use smithay::backend::drm::DrmDeviceFd;
use smithay::reexports::drm::control::Device as _;
use smithay::utils::DeviceFd;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool,
    wl_surface,
};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1, zwp_linux_dmabuf_v1,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

/// How long it gives pictures, which is time to look at them.
const SHOWN: Duration = Duration::from_secs(8);

/// What the program was told.
#[derive(Default)]
struct App {
    size: (i32, i32),
    ready: bool,
    frames: u32,
    /// The buffers that came back, by their number.
    free: Vec<usize>,
    entered: Option<u32>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for App {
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

macro_rules! hears {
    ($object:ty, $data:ty, |$app:ident, $from:ident, $event:ident, $of:ident| $does:expr) => {
        impl Dispatch<$object, $data> for App {
            fn event(
                $app: &mut Self,
                $from: &$object,
                $event: <$object as Proxy>::Event,
                $of: &$data,
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                $does
            }
        }
    };
}

delegate_noop!(App: wl_compositor::WlCompositor);
delegate_noop!(App: wl_shm_pool::WlShmPool);
delegate_noop!(App: ignore wl_shm::WlShm);
delegate_noop!(App: ignore wl_seat::WlSeat);
delegate_noop!(App: ignore wl_surface::WlSurface);
delegate_noop!(App: ignore zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1);
delegate_noop!(App: ignore zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1);

hears!(xdg_wm_base::XdgWmBase, (), |_app, from, event, _of| {
    if let xdg_wm_base::Event::Ping { serial } = event {
        from.pong(serial);
    }
});
hears!(xdg_surface::XdgSurface, (), |app, from, event, _of| {
    if let xdg_surface::Event::Configure { serial } = event {
        from.ack_configure(serial);
        app.ready = true;
    }
});
hears!(xdg_toplevel::XdgToplevel, (), |app, _from, event, _of| {
    if let xdg_toplevel::Event::Configure { width, height, .. } = event {
        app.size = (width, height);
    }
});
hears!(wl_callback::WlCallback, (), |app, _from, _event, _of| {
    app.frames += 1;
});
hears!(wl_buffer::WlBuffer, usize, |app, _from, _event, of| {
    app.free.push(*of);
});
hears!(wl_pointer::WlPointer, (), |app, _from, event, _of| {
    if let wl_pointer::Event::Enter { serial, .. } = event {
        app.entered = Some(serial);
    }
});

/// A picture of one colour, in the memory of the card.
fn picture(card: &DrmDeviceFd, (w, h): (u32, u32), colour: [u8; 4]) -> DumbBuffer {
    let buffer = DumbAllocator::new(card.clone())
        .create_buffer(w, h, Fourcc::Argb8888, &[Modifier::Linear])
        .expect("memory of the card");
    let mut handle = *buffer.handle();
    let mut map = card.map_dumb_buffer(&mut handle).expect("its memory");
    for pixel in map.chunks_exact_mut(4) {
        pixel.copy_from_slice(&colour);
    }
    drop(map);
    buffer
}

#[test]
#[ignore = "takes the screens of the computer: run it from a console"]
fn what_the_app_draws_on_the_card_is_what_the_screen_shows() {
    let (app, console) = UnixStream::pair().expect("two ends");
    let running = super::start(console.into()).expect("a console");
    let screen = running.outputs.first().expect("a screen");
    println!("the screens: {:?}", running.outputs);

    let path = std::env::var_os("BYARD_CARD").unwrap_or_else(|| "/dev/dri/card0".into());
    let card = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .expect("the card");
    let card = DrmDeviceFd::new(DeviceFd::from(OwnedFd::from(card)));

    let connection = Connection::from_socket(app).expect("a connection");
    let (globals, mut queue) = registry_queue_init::<App>(&connection).expect("globals");
    let qh = queue.handle();
    let compositor: wl_compositor::WlCompositor = globals.bind(&qh, 1..=4, ()).expect("surfaces");
    let shell: xdg_wm_base::XdgWmBase = globals.bind(&qh, 1..=1, ()).expect("windows");
    let dmabuf: zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1 =
        globals.bind(&qh, 3..=3, ()).expect("pictures of the card");
    let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).expect("memory");
    let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=5, ()).expect("a seat");
    let pointer = seat.get_pointer(&qh, ());

    let surface = compositor.create_surface(&qh, ());
    let window = shell.get_xdg_surface(&surface, &qh, ());
    let role = window.get_toplevel(&qh, ());
    role.set_title(screen.name.clone());
    surface.commit();
    let mut heard = App::default();
    while !heard.ready {
        queue.blocking_dispatch(&mut heard).expect("a size");
    }
    let (w, h) = (
        u32::try_from(heard.size.0).expect("a width"),
        u32::try_from(heard.size.1).expect("a height"),
    );

    // Three, as an app has: one seen, one that goes to be, and one to draw in.
    let colours = [[200, 80, 20, 255], [200, 90, 20, 255], [200, 100, 20, 255]];
    let pictures = colours.map(|colour| picture(&card, (w, h), colour));
    let buffers: Vec<wl_buffer::WlBuffer> = pictures
        .iter()
        .enumerate()
        .map(|(number, picture)| {
            let given = picture.export().expect("a way to it");
            let params = dmabuf.create_params(&qh, ());
            let stride = given.strides().next().expect("a stride");
            let fd = given.handles().next().expect("a descriptor");
            params.add(fd, 0, 0, stride, 0, 0);
            let (w, h) = (heard.size.0, heard.size.1);
            let format = Fourcc::Argb8888 as u32;
            let flags = zwp_linux_buffer_params_v1::Flags::empty();
            params.create_immed(w, h, format, flags, &qh, number)
        })
        .collect();

    // The pointer is a white square.
    let mut shape = tempfile_of(&[255; 24 * 24 * 4]);
    shape.flush().expect("its pixels");
    let pool = shm.create_pool(shape.as_fd(), 24 * 24 * 4, &qh, ());
    let arrow = compositor.create_surface(&qh, ());
    let pixels = pool.create_buffer(0, 24, 24, 24 * 4, wl_shm::Format::Argb8888, &qh, 9);

    let until = Instant::now() + SHOWN;
    let (mut asked, mut returned) = (0_u32, 0_usize);
    heard.free = vec![0, 1, 2];
    while Instant::now() < until {
        if let Some(serial) = heard.entered.take() {
            pointer.set_cursor(serial, Some(&arrow), 12, 12);
            arrow.attach(Some(&pixels), 0, 0);
            arrow.commit();
        }
        heard.free.retain(|number| *number < 3);
        if heard.frames == asked && !heard.free.is_empty() {
            let next = heard.free.remove(0);
            returned += 1;
            surface.frame(&qh, ());
            surface.attach(Some(&buffers[next]), 0, 0);
            surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
            surface.commit();
            asked += 1;
        }
        queue.blocking_dispatch(&mut heard).expect("no error");
    }
    println!("{} pictures were shown", heard.frames);
    assert!(heard.frames > 20, "one for each time the screen is drawn");
    assert!(returned > 6, "each comes back when another is seen");
}

/// A file with these bytes that has no name.
fn tempfile_of(bytes: &[u8]) -> std::fs::File {
    let mut file = tempfile::tempfile().expect("a file");
    file.write_all(bytes).expect("its bytes");
    file
}
