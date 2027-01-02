//! A private socket pair. Speak just enough of the wire protocol to drive
//! the normal registry, shell roles and independent queues without a display.
use super::*;
use crate::shell::TestShell;
use byard_core::{ByardError, PlatformHost, WindowSize, relay::FrameWaker, window::WindowViews};
use std::{
    cell::RefCell,
    fs::File,
    io::{Read, Write},
    os::fd::OwnedFd,
    os::unix::net::UnixStream,
    rc::Rc,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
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
fn advertise_globals(socket: &mut File, registry: u32) {
    for (name, interface, version) in [
        (1, "wl_compositor", 5),
        (2, "wl_shm", 1),
        (3, "xdg_wm_base", 3),
        (4, "wl_seat", 6),
        (5, "wp_presentation", 1),
        (6, "xdg_activation_v1", 1),
    ] {
        advertise(socket, registry, name, interface, version);
    }
}

#[derive(Clone, Copy)]
enum Scenario {
    Hotplug,
    Shutdown,
}

fn serve(mut socket: File, events: &mpsc::Sender<Seen>, scenario: Scenario) {
    let (mut registry, mut compositor, mut surface, mut seat, mut manager, mut token) =
        (0, 0, 0, 0, 0, 0);
    let mut touch = 0;
    let mut clock = 10;
    let mut outputs = [0; 2];
    let mut committed = None;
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
                advertise_globals(&mut socket, registry);
            }
            (1, 0) => {
                round += 1;
                // A client can flush requests before its roundtrip finishes.
                // Hold replies until the next explicit sync.
                if let Some(id) = committed.take() {
                    send(&mut socket, id, 0, &string(replies.next().unwrap()));
                }
                match round {
                    4 if matches!(scenario, Scenario::Hotplug) => {
                        for name in [7, 8] {
                            advertise(&mut socket, registry, name, "wl_output", 4);
                        }
                    }
                    5 => {
                        send(&mut socket, outputs[1], 4, &string("DP-2"));
                        for output in outputs {
                            send(&mut socket, output, 1, &[1, 800, 600, 60000]);
                            send(&mut socket, output, 2, &[]);
                            send(&mut socket, surface, 0, &[output]);
                        }
                    }
                    6 => {
                        for name in [8, 5, 6] {
                            send(&mut socket, registry, 1, &[name]);
                        }
                    }
                    7 => send(&mut socket, surface, 1, &[outputs[0]]),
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
                    5 => {
                        clock += 1;
                        send(&mut socket, object, 0, &[clock]);
                    }
                    6 => manager = object,
                    7 | 8 => {
                        outputs[usize::try_from(args[0] - 7).unwrap()] = object;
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
            (i, 3) if i == token => committed = Some(token),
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
    tokens: mpsc::Sender<ActivationToken>,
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
        assert_eq!(s.screen(), None);
        s.wl_surface().set_buffer_scale(1);
        self.events.send(Seen::Created).unwrap();
        self.tokens.send(cx.activation_token(s)).unwrap();
    }
    fn surface_destroyed(&mut self, _: &mut WaylandContext<'_>, s: &SurfaceHandle<'_>) {
        assert_eq!(s.screen(), None);
        self.events.send(Seen::Destroyed).unwrap();
    }
    fn input(&mut self, cx: &mut WaylandContext<'_>, s: &SurfaceHandle<'_>) {
        let expected = match s.surf.press.as_ref().unwrap().1 {
            23 => None,
            24 => Some("DP-2"),
            25 => Some("screen-1"),
            _ => unreachable!(),
        };
        assert_eq!(s.screen(), expected);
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
struct SecondClock(Option<Clock>);
impl WaylandExtension for SecondClock {
    fn connected(&mut self, cx: &mut WaylandContext<'_>) {
        let (globals, q) = cx.own_queue::<Clock>();
        let _: WpPresentation = globals.bind(&q.handle(), 1..=1, ()).unwrap();
        cx.insert_queue(q, self.0.take().unwrap());
    }
}

type Drops = Rc<RefCell<Vec<&'static str>>>;
struct Broken(Drops);
struct BrokenState(Drops);
impl Drop for BrokenState {
    fn drop(&mut self) {
        self.0.borrow_mut().push("queue");
        panic!("queue state teardown");
    }
}
impl Drop for Broken {
    fn drop(&mut self) {
        self.0.borrow_mut().push("extension");
        panic!("extension teardown");
    }
}
impl WaylandExtension for Broken {
    fn connected(&mut self, cx: &mut WaylandContext<'_>) {
        let (_, q) = cx.own_queue::<BrokenState>();
        cx.insert_queue(q, BrokenState(Rc::clone(&self.0)));
        panic!("broken extension");
    }
}

#[derive(Default)]
struct Count(AtomicUsize);
impl Wake for Count {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

fn ready(mut token: ActivationToken) -> Result<String, ActivationError> {
    let Poll::Ready(result) = Pin::new(&mut token).poll(&mut Context::from_waker(Waker::noop()))
    else {
        panic!("activation still pending");
    };
    result
}

#[test]
fn dropped_request_wakes_the_task_and_closes_the_future() {
    fn require_send(_: &impl Send) {}
    let (tx, rx) = oneshot::channel();
    let mut token = ActivationToken { rx };
    require_send(&token);
    let count = Arc::new(Count::default());
    let waker = Waker::from(Arc::clone(&count));
    let mut cx = Context::from_waker(&waker);
    assert!(Pin::new(&mut token).poll(&mut cx).is_pending());
    assert_eq!(count.0.load(Ordering::Relaxed), 0);
    drop(tx);
    assert_eq!(count.0.load(Ordering::Relaxed), 1);
    assert_eq!(ready(token), Err(ActivationError::Closed));
}

fn private_shell(client: UnixStream, extensions: Extensions) -> TestShell {
    // The wire peer never presents a buffer. Keep the host's GPU drivers out.
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu::Backends::empty();
    Shell::test_connection(
        Box::new(Host),
        WindowViews::new(),
        Connection::from_socket(client).unwrap(),
        descriptor,
        extensions,
    )
    .unwrap()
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
    let worker =
        thread::spawn(move || serve(File::from(OwnedFd::from(server)), &peer, Scenario::Hotplug));
    let mut extensions = Extensions::default();
    let drops = Drops::default();
    extensions.push(Broken(Rc::clone(&drops)));
    extensions.push(Probe {
        clock: Some(Clock(clock)),
        handles,
        events: tx,
        tokens,
    });
    let (second_clock, other) = mpsc::channel();
    extensions.push(SecondClock(Some(Clock(second_clock))));
    let mut test = private_shell(client, extensions);
    assert_eq!(drops.borrow().as_slice(), ["extension", "queue"]);
    assert_eq!(
        ready(answers.try_recv().unwrap()),
        Err(ActivationError::NoInput)
    );
    let handle = receiver.try_recv().unwrap();
    let freeze = handle.freeze();
    test.shell.dispatch_extensions();
    assert!(clocks.try_recv().is_err());
    assert_eq!(other.try_iter().collect::<Vec<_>>(), [Seen::Clock(12)]);
    drop(freeze);
    test.shell.dispatch_extensions();
    assert_eq!(events.try_iter().collect::<Vec<_>>(), [Seen::Created]);
    assert_eq!(wire.try_recv().unwrap(), Seen::Scale);
    assert_eq!(wire.try_recv().unwrap(), Seen::Commit);
    assert_eq!(clocks.try_recv().unwrap(), Seen::Clock(11));
    let id = SurfaceId::MAIN;
    let mut first = answers.try_recv().unwrap();
    let count = Arc::new(Count::default());
    let waker = Waker::from(Arc::clone(&count));
    let mut cx = Context::from_waker(&waker);
    assert!(Pin::new(&mut first).poll(&mut cx).is_pending());
    test.shell.dispatch_extensions();
    assert_eq!(count.0.load(Ordering::Relaxed), 0);
    round(&mut test);
    assert_eq!(count.0.load(Ordering::Relaxed), 1);
    assert_eq!(ready(first), Ok("accepted".into()));
    let second = answers.try_recv().unwrap();
    round(&mut test);
    assert_eq!(ready(second), Err(ActivationError::Refused));
    assert_eq!(
        ready(answers.try_recv().unwrap()),
        Err(ActivationError::Missing)
    );
    assert_eq!(test.shell.door.as_ref().unwrap().deadline(), None);
    round(&mut test);
    assert!(other.try_recv().is_err());
    assert!(clocks.try_recv().is_err());
    test.shell.destroy_surface(id);
    round(&mut test);
    assert_eq!(
        events.try_iter().collect::<Vec<_>>(),
        [
            Seen::Screens(2),
            Seen::Removed,
            Seen::Screens(1),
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
            Seen::Commit,
            Seen::Commit
        ]
    );
    drop(handle);
    drop(test);
    worker.join().unwrap();
}

struct Requests(mpsc::Sender<ActivationToken>);

impl WaylandExtension for Requests {
    fn before_commit(&mut self, cx: &mut WaylandContext<'_>, s: &SurfaceHandle<'_>) {
        for _ in 0..3 {
            self.0.send(cx.activation_token(s)).unwrap();
        }
    }
}

#[test]
fn cancellation_timeout_and_shutdown_release_outstanding_requests() {
    let (client, server) = UnixStream::pair().unwrap();
    let (tokens, answers) = mpsc::channel();
    let (peer, _wire) = mpsc::channel();
    let worker =
        thread::spawn(move || serve(File::from(OwnedFd::from(server)), &peer, Scenario::Shutdown));
    let mut extensions = Extensions::default();
    extensions.push(Requests(tokens));
    let mut test = private_shell(client, extensions);
    let door = test.shell.door.as_mut().unwrap();
    let count = Arc::new(Count::default());
    // Observe the cancellation wake without running a timed loop.
    door.shared.waker = Waker::from(Arc::clone(&count));
    let surf = test.shell.surfs.get(SurfaceId::MAIN).unwrap();
    door.surface(SurfaceId::MAIN, surf, Hook::BeforeCommit);
    let mut replies = answers.try_iter();
    let cancelled = replies.next().unwrap();
    let expired = replies.next().unwrap();
    let pending = replies.next().unwrap();
    assert_eq!(count.0.load(Ordering::Relaxed), 0);
    drop(cancelled);
    assert_eq!(count.0.load(Ordering::Relaxed), 1);
    door.shared.activations[1].deadline = Instant::now();
    door.dispatch();
    assert_eq!(door.shared.activations.len(), 1);
    assert_eq!(ready(expired), Err(ActivationError::TimedOut));
    drop(test);
    assert_eq!(ready(pending), Err(ActivationError::Closed));
    worker.join().unwrap();
}

#[test]
fn requested_screen_is_only_used_until_first_enter_or_removal() {
    let (client, _server) = UnixStream::pair().unwrap();
    let conn = Connection::from_socket(client).unwrap();
    let requested = conn.display().id();
    let mut placement = Placement::Requested(conn.display().id());
    assert_eq!(placement.current(), Some(&requested));
    placement.leave(&requested);
    assert_eq!(placement.current(), None);
    let mut placement = Placement::Requested(conn.display().id());
    placement.enter(ObjectId::null());
    assert_eq!(placement.current(), Some(&ObjectId::null()));
    placement.leave(&ObjectId::null());
    assert_eq!(placement.current(), None);
}

/// Tells when something the compositor had is gone.
struct Leaving(mpsc::Sender<Seen>);
impl WaylandExtension for Leaving {
    fn global_removed(&mut self, _: &mut WaylandContext<'_>, _: u32, _: &str) {
        self.0.send(Seen::Removed).unwrap();
    }
}

struct Nothing;

#[test]
fn what_another_queue_takes_out_of_the_connection_is_still_answered() {
    let (client, server) = UnixStream::pair().unwrap();
    let (tx, events) = mpsc::channel();
    let (peer, _wire) = mpsc::channel();
    let worker =
        thread::spawn(move || serve(File::from(OwnedFd::from(server)), &peer, Scenario::Hotplug));
    let mut extensions = Extensions::default();
    extensions.push(Leaving(tx));
    let mut test = private_shell(client, extensions);

    // What an embedded view does to find its globals, on a queue of its own.
    let mut view = test.shell.conn.new_event_queue::<Nothing>();
    for _ in 0..3 {
        view.roundtrip(&mut Nothing).unwrap();
        // The socket is empty, so the loop may sleep: it must not be yet.
        assert!(test.queue.prepare_read().is_some());
        crate::shell::settle(&mut test.queue, &mut test.shell).unwrap();
    }
    assert!(
        events
            .try_iter()
            .eq([Seen::Removed, Seen::Removed, Seen::Removed])
    );
    drop((view, test));
    worker.join().unwrap();
}
