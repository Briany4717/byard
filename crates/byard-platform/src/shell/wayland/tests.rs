//! A private socket pair. Speak just enough of the wire protocol to drive
//! the normal registry, shell roles and independent queues without a display.
use super::*;
use crate::shell::TestShell;
use byard_core::{ByardError, PlatformHost, WindowSize, relay::FrameWaker, window::WindowViews};
use std::{
    fs::File,
    io::{Read, Write},
    os::fd::OwnedFd,
    os::unix::net::UnixStream,
    thread,
};
use wayland_protocols::wp::presentation_time::client::wp_presentation::{self, WpPresentation};

struct Host;
impl PlatformHost for Host {
    fn on_resume(
        &mut self,
        _: &wgpu::Instance,
        _: wgpu::Surface<'static>,
        _: WindowSize,
        _: FrameWaker,
    ) -> Result<(), ByardError> {
        Ok(())
    }
    fn on_resize(&mut self, _: SurfaceId, _: WindowSize) {}
    fn on_redraw(&mut self, _: SurfaceId) -> Result<(), ByardError> {
        Ok(())
    }
}

fn string(s: &str) -> Vec<u32> {
    let mut bytes = Vec::from(s.as_bytes());
    bytes.push(0);
    let mut words = vec![u32::try_from(bytes.len()).unwrap()];
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    words.extend(
        bytes
            .chunks_exact(4)
            .map(|w| u32::from_ne_bytes(w.try_into().unwrap())),
    );
    words
}
fn send(socket: &mut File, id: u32, opcode: u32, args: &[u32]) {
    let size = u32::try_from(8 + args.len() * 4).unwrap();
    let bytes: Vec<_> = [id, (size << 16) | opcode]
        .iter()
        .chain(args)
        .flat_map(|w| w.to_ne_bytes())
        .collect();
    socket.write_all(&bytes).unwrap();
}
fn advertise(socket: &mut File, registry: u32, name: u32, interface: &str, version: u32) {
    let mut args = vec![name];
    args.extend(string(interface));
    args.push(version);
    send(socket, registry, 0, &args);
}

#[derive(Debug, PartialEq)]
enum Seen {
    Created,
    Scale,
    Destroyed,
    Clock(u32),
    Screens(usize),
    Commit,
    Serial(u32),
    Surface,
    Removed,
}
fn serve(mut socket: File, events: &mpsc::Sender<Seen>) {
    let (mut registry, mut compositor, mut surface, mut seat, mut manager, mut token) =
        (0, 0, 0, 0, 0, 0);
    let mut touch = 0;
    let mut replies = ["accepted", ""].into_iter();
    let mut round = 0;
    let mut header = [0; 8];
    while socket.read_exact(&mut header).is_ok() {
        let id = u32::from_ne_bytes(header[..4].try_into().unwrap());
        let opcode = u16::from_ne_bytes(header[4..6].try_into().unwrap());
        let size = u16::from_ne_bytes(header[6..].try_into().unwrap());
        let mut args = vec![0; usize::from(size) / 4 - 2];
        for arg in &mut args {
            let mut bytes = [0; 4];
            socket.read_exact(&mut bytes).unwrap();
            *arg = u32::from_ne_bytes(bytes);
        }
        match (id, opcode) {
            (1, 1) => {
                registry = args[0];
                for (name, interface, version) in [
                    (1, "wl_compositor", 5),
                    (2, "wl_shm", 1),
                    (3, "xdg_wm_base", 3),
                    (4, "wl_seat", 6),
                    (5, "wp_presentation", 1),
                    (6, "xdg_activation_v1", 1),
                ] {
                    advertise(&mut socket, registry, name, interface, version);
                }
            }
            (1, 0) => {
                round += 1;
                match round {
                    4 => advertise(&mut socket, registry, 7, "wl_output", 4),
                    6 => {
                        for name in [7, 5, 6] {
                            send(&mut socket, registry, 1, &[name]);
                        }
                    }
                    _ => {}
                }
                if (4..=6).contains(&round) {
                    // A complete tap on the new toplevel, including the frame.
                    send(&mut socket, touch, 0, &[19 + round, 100, surface, 1, 0, 0]);
                    send(&mut socket, touch, 1, &[99 + round, 101, 1]);
                    send(&mut socket, touch, 3, &[]);
                }
                send(&mut socket, args[0], 0, &[round]);
            }
            (i, 0) if i == registry => {
                let object = *args.last().unwrap();
                match args[0] {
                    1 => compositor = object,
                    4 => {
                        seat = object;
                        send(&mut socket, seat, 0, &[4]);
                    }
                    5 => send(&mut socket, object, 0, &[11]),
                    6 => manager = object,
                    7 => {
                        send(&mut socket, object, 1, &[1, 800, 600, 60000]);
                        send(&mut socket, object, 2, &[]);
                    }
                    _ => {}
                }
            }
            (i, 2) if i == seat => touch = args[0],
            (i, 0) if i == compositor => surface = args[0],
            (i, 8) if i == surface => events.send(Seen::Scale).unwrap(),
            (i, 6) if i == surface => events.send(Seen::Commit).unwrap(),
            (i, 1) if i == manager => token = args[0],
            (i, 0) if i == token => {
                assert_eq!(args[1], seat);
                events.send(Seen::Serial(args[0])).unwrap();
            }
            (i, 2) if i == token => {
                assert_eq!(args[0], surface);
                events.send(Seen::Surface).unwrap();
            }
            (i, 3) if i == token => send(&mut socket, token, 0, &string(replies.next().unwrap())),
            _ => {}
        }
    }
}

struct Clock(mpsc::Sender<Seen>);
impl Dispatch<WpPresentation, ()> for Clock {
    fn event(
        state: &mut Self,
        _: &WpPresentation,
        event: wp_presentation::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_presentation::Event::ClockId { clk_id } = event {
            state.0.send(Seen::Clock(clk_id)).unwrap();
        }
    }
}
struct Probe {
    events: mpsc::Sender<Seen>,
    clock: Option<Clock>,
    handles: mpsc::Sender<QueueHandle<Clock>>,
    tokens: mpsc::Sender<mpsc::Receiver<Result<String, ActivationError>>>,
}
impl WaylandExtension for Probe {
    fn connected(&mut self, cx: &mut WaylandContext<'_>) {
        let (globals, q) = cx.own_queue::<Clock>();
        assert!(globals.contents().with_list(|list| {
            list.iter()
                .any(|g| g.interface == "wp_presentation" && g.version == 1)
        }));
        let _: WpPresentation = globals.bind(&q.handle(), 1..=1, ()).unwrap();
        self.handles.send(q.handle()).unwrap();
        cx.insert_queue(q, self.clock.take().unwrap());
    }
    fn surface_created(&mut self, cx: &mut WaylandContext<'_>, s: &SurfaceHandle<'_>) {
        assert!(matches!(s.kind(), SurfaceKind::Window(_)));
        assert_eq!(s.name(), Some("test"));
        s.wl_surface().set_buffer_scale(1);
        self.events.send(Seen::Created).unwrap();
        self.tokens.send(cx.activation_token(s)).unwrap();
    }
    fn surface_destroyed(&mut self, _: &mut WaylandContext<'_>, _: &SurfaceHandle<'_>) {
        self.events.send(Seen::Destroyed).unwrap();
    }
    fn input(&mut self, cx: &mut WaylandContext<'_>, s: &SurfaceHandle<'_>) {
        self.tokens.send(cx.activation_token(s)).unwrap();
    }
    fn screens_changed(&mut self, cx: &mut WaylandContext<'_>, screens: &[ScreenInfo]) {
        self.events.send(Seen::Screens(screens.len())).unwrap();
        if !screens.is_empty() {
            cx.request_commit(SurfaceId::MAIN);
            cx.request_commit(SurfaceId::MAIN);
        }
    }
    fn global_removed(&mut self, _: &mut WaylandContext<'_>, _: u32, interface: &str) {
        if interface == "wp_presentation" {
            self.events.send(Seen::Removed).unwrap();
        }
    }
}
struct Broken;
impl WaylandExtension for Broken {
    fn connected(&mut self, _: &mut WaylandContext<'_>) {
        panic!("broken extension");
    }
}

fn round(test: &mut TestShell) {
    test.queue.roundtrip(&mut test.shell).unwrap();
    test.shell.after_dispatch();
}
#[test]
fn independent_queue_surface_hotplug_and_activation() {
    let (client, server) = UnixStream::pair().unwrap();
    let (tx, events) = mpsc::channel();
    let (tokens, answers) = mpsc::channel();
    let (peer, wire) = mpsc::channel();
    let (clock, clocks) = mpsc::channel();
    let (handles, receiver) = mpsc::channel();
    let worker = thread::spawn(move || serve(File::from(OwnedFd::from(server)), &peer));
    let mut extensions = Extensions::default();
    extensions.push(Broken);
    extensions.push(Probe {
        clock: Some(Clock(clock)),
        handles,
        events: tx,
        tokens,
    });
    let mut test = Shell::test_connection(
        Box::new(Host),
        WindowViews::new(),
        Connection::from_socket(client).unwrap(),
        extensions,
    )
    .unwrap();
    assert_eq!(
        answers.try_recv().unwrap().try_recv().unwrap(),
        Err(ActivationError::NoInput)
    );
    let handle = receiver.try_recv().unwrap();
    let freeze = handle.freeze();
    test.shell.dispatch_extensions();
    assert!(clocks.try_recv().is_err());
    drop(freeze);
    test.shell.dispatch_extensions();
    assert_eq!(events.try_iter().collect::<Vec<_>>(), [Seen::Created]);
    assert_eq!(wire.try_recv().unwrap(), Seen::Scale);
    assert_eq!(wire.try_recv().unwrap(), Seen::Commit);
    assert_eq!(clocks.try_recv().unwrap(), Seen::Clock(11));
    let id = SurfaceId::MAIN;
    let first = answers.try_recv().unwrap();
    assert!(matches!(first.try_recv(), Err(mpsc::TryRecvError::Empty)));
    round(&mut test);
    assert_eq!(first.try_recv().unwrap(), Ok("accepted".into()));
    let second = answers.try_recv().unwrap();
    round(&mut test);
    assert_eq!(second.try_recv().unwrap(), Err(ActivationError::Refused));
    assert_eq!(
        answers.try_recv().unwrap().try_recv().unwrap(),
        Err(ActivationError::Missing)
    );
    assert_eq!(test.shell.door.as_ref().unwrap().deadline(), None);
    test.shell.destroy_surface(id);
    round(&mut test);
    assert_eq!(
        events.try_iter().collect::<Vec<_>>(),
        [
            Seen::Screens(1),
            Seen::Removed,
            Seen::Screens(0),
            Seen::Destroyed
        ]
    );
    assert_eq!(
        wire.try_iter().collect::<Vec<_>>(),
        [
            Seen::Serial(23),
            Seen::Surface,
            Seen::Serial(24),
            Seen::Surface,
            Seen::Commit
        ]
    );
    drop(handle);
    drop(test);
    worker.join().unwrap();
}
