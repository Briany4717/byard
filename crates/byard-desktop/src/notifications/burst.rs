//! A hundred notifications in one go with a hundred on the screen (RFC-0083
//! §4, §17), through the service and a view in front of it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::ast::root_view;
use byard_core::bridge::{ControllerRegistry, Dispatcher};
use byard_core::relay::Relay;
use byard_core::{ScreenInfo, SurfaceChange};
use byard_dbus::testing::PrivateBus;
use byard_dbus::{Connection, Message, Value};
use byard_project::desktop::NotificationsConfig;

use super::Notifications;
use crate::testing::{LIMIT, alone, ceiling};

const CENTRE: &str = r#"View Main() {
    inject Notifications as server
    var notes = []
    var lists = 0
    on mount => server.list() each all => {
        notes = all
        lists += 1
    }
    Panel #[edge: right, width: 400, namespace: "centre"] {
        Column #[gap: 8] {
            Text("lists {lists}")
            for n in notes key n.id {
                Column #[p: 8, gap: 4, a11y_role: button, tap => server.invoke(n.id, "default")] {
                    Text(n.app)
                    Text(n.summary)
                    Text(n.body)
                    Row { for a in n.actions key a.id { Text(a.label) } }
                }
            }
        }
    }
}
"#;

struct Centre {
    relay: Relay,
    interp: Interpreter,
    tree: Vec<RenderNode>,
    started: Instant,
    /// How many lists the view was given.
    lists: u64,
    /// The most of them in one frame.
    most: u64,
    texts: Vec<String>,
}

impl Centre {
    fn open(service: Notifications) -> Self {
        let parsed = byard_compiler::parser::parse(CENTRE);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let relay = Relay::new().unwrap();
        let mut registry = ControllerRegistry::new();
        registry.insert(Arc::new(service));
        let mut interp = Interpreter::new();
        interp.set_dispatcher(Dispatcher::new(
            registry,
            relay.io_handle(),
            relay.io_result_sender(),
        ));
        interp.load_views(&parsed.views);
        interp.enable_surfaces();
        interp.set_screens(vec![ScreenInfo::new("screen-1", 1280.0, 720.0)]);
        let tree = interp.lower_view(root_view(&parsed.views).unwrap(), &["Main"]);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        Self {
            relay,
            interp,
            tree,
            started: Instant::now(),
            lists: 0,
            most: 0,
            texts: Vec::new(),
        }
    }

    /// What the logic thread does for each frame. `false` when nothing came.
    fn frame(&mut self) -> bool {
        let came: Vec<_> = std::iter::from_fn(|| self.relay.try_recv_io_result()).collect();
        if came.is_empty() && !self.texts.is_empty() {
            return false;
        }
        let _ = self.interp.apply_io_results(came);
        let now = self.started.elapsed().as_millis();
        self.interp.set_now_ms(u32::try_from(now).unwrap());
        self.interp.tick();
        let mut drawn = Vec::new();
        let relay = &self.relay;
        self.interp
            .render_surfaces(&self.tree, &mut || relay.acquire_recycled(), &mut drawn);
        for change in self.interp.take_surface_changes() {
            if let SurfaceChange::Create { id, .. } = change {
                self.interp.set_surface_size(id, (400.0, 720.0));
            }
        }
        if let Some((_, frame)) = drawn.first() {
            let texts = frame.texts().iter();
            self.texts = texts.map(|text| text.text.as_str().into()).collect();
        }
        let lists = self
            .texts
            .iter()
            .find_map(|text| text.strip_prefix("lists "));
        let lists = lists.map_or(self.lists, |lists| lists.parse().unwrap());
        self.most = self.most.max(lists - self.lists);
        self.lists = lists;
        true
    }

    /// Draws until `text` is on the screen, and says how many frames it took.
    fn until(&mut self, text: &str) -> u64 {
        let limit = Instant::now() + LIMIT;
        let mut frames = 0;
        while !self.texts.iter().any(|shown| shown == text) {
            assert!(Instant::now() < limit, "`{text}` did not come");
            if self.frame() {
                frames += 1;
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        frames
    }
}

/// Sends a hundred, from as many programs as are needed for all to be kept,
/// and then `last` once they have been answered.
async fn hundred(address: String, last: &'static str) {
    const NAME: &str = "org.freedesktop.Notifications";
    let bus = Connection::open(&address).await.unwrap();
    let note = |app: usize, summary: &str| {
        let mut call = Message::call(NAME, "/org/freedesktop/Notifications", NAME, "Notify");
        call.body = vec![
            format!("app {app}").into(),
            0u32.into(),
            "mail".into(),
            summary.into(),
            "<b>Lunch</b> at two, where we were last time?".into(),
            Value::texts(["default", "Open", "later", "Later"]),
            Value::record([]),
            0i32.into(),
        ];
        call
    };
    for nth in 0..99 {
        bus.send(note(nth % 9, "Ana")).unwrap();
    }
    bus.call(note(9, last)).await.unwrap();
}

/// The processor time of this process.
fn worked() -> Duration {
    let time = rustix::time::clock_gettime(rustix::time::ClockId::ProcessCPUTime);
    time.try_into().unwrap()
}

#[test]
fn a_burst_is_one_list_for_a_frame_and_little_work() {
    if !alone("notifications::burst::a_burst_is_one_list_for_a_frame_and_little_work") {
        return;
    }
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let config = NotificationsConfig::default();
    let mut centre = Centre::open(Notifications::private(config, bus.address(), || None));
    centre.until("lists 1");
    let io = centre.relay.io_handle();
    // The bus holds a call for a name nobody has yet for no time at all.
    io.block_on(async {
        let bus = Connection::open(&bus.address()).await.unwrap();
        let mut name = bus.watch("org.freedesktop.Notifications").unwrap();
        while name.next().await.unwrap() == byard_dbus::Event::Owner(None) {}
    });
    io.spawn(hundred(bus.address(), "first"));
    centre.until("first");

    let before = (worked(), centre.lists);
    io.spawn(hundred(bus.address(), "second"));
    let frames = centre.until("second");
    let work = worked().saturating_sub(before.0);
    let lists = centre.lists - before.1;
    println!(
        "100 more on 100: {lists} lists in {frames} frames, at most {} in one, {} ms of CPU",
        centre.most,
        work.as_millis()
    );
    assert!(centre.most <= ceiling("burst_lists_per_frame"));
    assert!(work.as_millis() <= u128::from(ceiling("burst_cpu_ms")));
}
