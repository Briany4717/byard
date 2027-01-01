//! Both services over a compositor of this test's own, and over the sockets of
//! a Hyprland that is a script.

use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use byard_core::bridge::HostValue;
use tokio::io::unix::AsyncFd;
use wayland_client::Connection;
use wayland_protocols::ext::workspace::v1::server::{
    ext_workspace_group_handle_v1::{self, ExtWorkspaceGroupHandleV1 as Group},
    ext_workspace_handle_v1::{self as space, ExtWorkspaceHandleV1 as Space},
    ext_workspace_manager_v1::{self, ExtWorkspaceManagerV1 as Spaces},
};
use wayland_protocols_wlr::foreign_toplevel::v1::server::{
    zwlr_foreign_toplevel_handle_v1::{self as window, ZwlrForeignToplevelHandleV1 as Window},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1 as Windows},
};
use wayland_server::protocol::wl_output::{self, WlOutput};
use wayland_server::protocol::wl_seat::{self, WlSeat};
use wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, New, Resource,
};

use self::mapping::hyprland_toplevel_mapping_manager_v1::{
    self as maps, HyprlandToplevelMappingManagerV1 as Mapping,
};
use self::mapping::hyprland_toplevel_window_mapping_handle_v1::{
    self as mapped, HyprlandToplevelWindowMappingHandleV1 as Mapped,
};
use super::wire::Session;
use super::{OpenWindows, Workspaces};
use crate::testing::{Items, call, field, kind, open, soon, text};

/// The other end of the protocol that says the address of a window.
mod mapping {
    #![allow(
        dead_code,
        non_camel_case_types,
        unused_imports,
        unused_qualifications,
        clippy::all,
        clippy::pedantic,
        missing_docs,
        reason = "written by wayland-scanner"
    )]

    use wayland_protocols::ext::foreign_toplevel_list::v1::server::*;
    use wayland_protocols_wlr::foreign_toplevel::v1::server::*;
    use wayland_server;
    use wayland_server::protocol::*;

    use crate::windows::hyprland::mapping::__interfaces::*;
    wayland_scanner::generate_server_code!("protocols/hyprland-toplevel-mapping-v1.xml");
}

/// What the compositor is doing.
#[derive(Default)]
struct Desk {
    windows: Option<(Client, Windows)>,
    spaces: Option<(Client, Spaces)>,
    outputs: Vec<WlOutput>,
    /// What it was asked, in words.
    asked: Vec<String>,
}

/// A compositor that a task runs, for as long as a test does.
#[derive(Clone)]
pub(crate) struct Compositor(Arc<Mutex<Running>>);

struct Running {
    display: Display<Desk>,
    desk: Desk,
}

/// Which of its protocols it has.
#[derive(Clone, Copy)]
pub(crate) struct Has {
    windows: bool,
    spaces: bool,
    /// The address of every window.
    address: Option<u64>,
}

pub(crate) const BOTH: Has = Has {
    windows: true,
    spaces: true,
    address: None,
};

impl Compositor {
    pub(crate) fn new(has: Has) -> Self {
        let display = Display::<Desk>::new().unwrap();
        let handle = display.handle();
        handle.create_global::<Desk, WlSeat, ()>(1, ());
        handle.create_global::<Desk, WlOutput, ()>(4, ());
        if has.windows {
            handle.create_global::<Desk, Windows, ()>(3, ());
        }
        if has.spaces {
            handle.create_global::<Desk, Spaces, ()>(1, ());
        }
        if let Some(address) = has.address {
            handle.create_global::<Desk, Mapping, u64>(1, address);
        }
        let heard = AsyncFd::new(display.as_fd().try_clone_to_owned().unwrap()).unwrap();
        let desk = Desk::default();
        let all = Self(Arc::new(Mutex::new(Running { display, desk })));
        let compositor = Self(Arc::clone(&all.0));
        tokio::spawn(async move {
            loop {
                heard.readable().await.unwrap().clear_ready();
                let mut all = compositor.0.lock().unwrap();
                let Running { display, desk } = &mut *all;
                display.dispatch_clients(desk).unwrap();
                display.flush_clients().unwrap();
            }
        });
        all
    }

    /// Has it do `work`, and returns what comes of it.
    fn does<T>(&self, work: impl FnOnce(&mut Desk, &DisplayHandle) -> T) -> T {
        let mut all = self.0.lock().unwrap();
        let Running { display, desk } = &mut *all;
        let done = work(desk, &display.handle());
        display.flush_clients().unwrap();
        done
    }

    /// The services that read it.
    pub(crate) fn services(&self) -> (OpenWindows, Workspaces) {
        (
            OpenWindows::of(self.session()),
            Workspaces::of(self.session()),
        )
    }

    fn session(&self) -> Session {
        let compositor = Self(Arc::clone(&self.0));
        Session {
            connect: Box::new(move || {
                let (ours, theirs) = UnixStream::pair().unwrap();
                compositor.does(|_, handle| {
                    DisplayHandle::clone(handle)
                        .insert_client(theirs, Arc::new(()))
                        .unwrap();
                });
                Connection::from_socket(ours).map_err(|e| e.to_string())
            }),
            hyprland: None,
        }
    }

    /// Opens a window, once something listens for them.
    async fn opens(&self, title: &str, app: &str) -> Window {
        self.when("a reader of the windows", |desk| desk.windows.is_some())
            .await;
        self.does(|desk, handle| {
            let (client, windows) = desk.windows.as_ref().unwrap();
            let window = client
                .create_resource::<Window, (), Desk>(handle, windows.version(), ())
                .unwrap();
            windows.toplevel(&window);
            window.title(title.into());
            window.app_id(app.into());
            window.state(Vec::new());
            window.done();
            window
        })
    }

    /// Waits until `is` of it.
    async fn when(&self, what: &str, is: fn(&Desk) -> bool) {
        soon(what, async {
            while !self.does(|desk, _| is(desk)) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
    }

    /// What it was asked since the last time, once it was asked anything.
    async fn asked(&self) -> Vec<String> {
        self.when("a request", |desk| !desk.asked.is_empty()).await;
        self.does(|desk, _| std::mem::take(&mut desk.asked))
    }
}

fn states(all: &[window::State]) -> Vec<u8> {
    all.iter().flat_map(|s| (*s as u32).to_ne_bytes()).collect()
}

/// The `what` of each item of a list.
fn each(list: &HostValue, what: &str) -> Vec<String> {
    let HostValue::List(items) = list else {
        panic!("no list: {list:?}");
    };
    items.iter().map(|item| said(field(item, what))).collect()
}

fn said(value: &HostValue) -> String {
    match value {
        HostValue::Str(text) => String::from(text),
        HostValue::Unit => "nothing".into(),
        HostValue::Bool(is) => is.to_string(),
        HostValue::Int(n) => n.to_string(),
        other => format!("{other:?}"),
    }
}

async fn ready(items: &mut Items) {
    items
        .until(|status| said(field(status, "state")) == "ready")
        .await;
}

#[tokio::test]
async fn the_windows_are_told_as_they_open_change_and_close() {
    let compositor = Compositor::new(BOTH);
    let service = OpenWindows::of(compositor.session());
    let mut status = open(&service, "status", vec![]);
    let mut list = open(&service, "list", vec![]);
    let mut active = open(&service, "active", vec![]);
    ready(&mut status).await;
    assert_eq!(list.next().await, Some(Ok(HostValue::List(vec![]))));
    assert_eq!(active.next().await, Some(Ok(HostValue::Unit)));

    let foot = compositor.opens("~", "foot").await;
    let now = list.next().await.unwrap().unwrap();
    assert_eq!(each(&now, "title"), ["~"]);
    assert_eq!(each(&now, "app_id"), ["foot"]);
    assert_eq!(each(&now, "workspace"), ["nothing"]);
    let files = compositor.opens("Downloads", "files").await;
    let now = list.next().await.unwrap().unwrap();
    assert_eq!(each(&now, "title"), ["~", "Downloads"]);

    compositor.does(|desk, _| {
        files.title("Music".into());
        files.output_enter(&desk.outputs[0]);
        files.state(states(&[
            window::State::Activated,
            window::State::Maximized,
        ]));
        files.done();
    });
    let now = list.next().await.unwrap().unwrap();
    assert_eq!(each(&now, "title"), ["~", "Music"]);
    assert_eq!(each(&now, "active"), ["false", "true"]);
    assert_eq!(each(&now, "maximized"), ["false", "true"]);
    assert_eq!(each(&now, "screens")[1], r#"List([Str("DP-1")])"#);
    let now = active.next().await.unwrap().unwrap();
    assert_eq!(said(field(&now, "title")), "Music");

    compositor.does(|_, _| foot.closed());
    let now = list.next().await.unwrap().unwrap();
    assert_eq!(each(&now, "title"), ["Music"]);
}

#[tokio::test]
async fn half_of_a_change_is_not_told() {
    let compositor = Compositor::new(BOTH);
    let service = OpenWindows::of(compositor.session());
    let mut list = open(&service, "list", vec![]);
    assert!(list.next().await.is_some());
    let window = compositor.opens("one", "foot").await;
    list.until(|now| each(now, "title") == ["one"]).await;
    compositor.does(|_, _| window.title("two".into()));
    // Another thing it says, so the first half has been read by then.
    compositor.opens("other", "foot").await;
    compositor.does(|_, _| {
        window.app_id("vim".into());
        window.done();
    });
    let now = list.next().await.unwrap().unwrap();
    assert_eq!(each(&now, "title"), ["two", "other"]);
    assert_eq!(each(&now, "app_id"), ["vim", "foot"]);
}

#[tokio::test]
async fn a_window_is_asked_by_its_id_and_one_that_is_gone_says_so() {
    let compositor = Compositor::new(BOTH);
    let service = OpenWindows::of(compositor.session());
    let mut list = open(&service, "list", vec![]);
    assert!(list.next().await.is_some());
    let window = compositor.opens("~", "foot").await;
    let now = list.until(|now| !each(now, "id").is_empty()).await;
    let id = || text(&each(&now, "id")[0]);

    call(&service, "activate", vec![id()]).await.unwrap();
    assert_eq!(compositor.asked().await, ["activate"]);
    for (method, on, off) in [
        ("minimize", "set_minimized", "unset_minimized"),
        ("maximize", "set_maximized", "unset_maximized"),
        ("fullscreen", "set_fullscreen", "unset_fullscreen"),
    ] {
        for (to, asked) in [(true, on), (false, off)] {
            let args = vec![id(), HostValue::Bool(to)];
            call(&service, method, args).await.unwrap();
            assert_eq!(compositor.asked().await, [asked]);
        }
    }
    call(&service, "close", vec![id()]).await.unwrap();
    assert_eq!(compositor.asked().await, ["close"]);

    compositor.does(|_, _| window.closed());
    list.until(|now| each(now, "id").is_empty()).await;
    for gone in [id(), text("nobody"), text("0x12")] {
        let error = call(&service, "close", vec![gone]).await.unwrap_err();
        assert_eq!(kind(&error), "gone");
    }
}

/// Tells of `names`, in the order they are in, on the one screen there is.
fn makes(desk: &mut Desk, handle: &DisplayHandle, names: &[(&str, u32, space::State)]) {
    let (client, spaces) = desk.spaces.as_ref().unwrap();
    let group = client
        .create_resource::<Group, (), Desk>(handle, 1, ())
        .unwrap();
    spaces.workspace_group(&group);
    group.output_enter(&desk.outputs[0]);
    for (name, at, state) in names {
        let space = client
            .create_resource::<Space, String, Desk>(handle, 1, String::from(*name))
            .unwrap();
        spaces.workspace(&space);
        space.name(String::from(*name));
        space.coordinates(at.to_ne_bytes().into());
        space.state(*state);
        group.workspace_enter(&space);
    }
    spaces.done();
}

#[tokio::test]
async fn the_workspaces_are_in_the_compositors_order() {
    let compositor = Compositor::new(BOTH);
    let service = Workspaces::of(compositor.session());
    let mut list = open(&service, "list", vec![]);
    let mut status = open(&service, "status", vec![]);
    ready(&mut status).await;
    let none = space::State::empty();
    compositor.does(|desk, handle| {
        let urgent = space::State::Urgent | space::State::Hidden;
        makes(
            desk,
            handle,
            &[
                ("mail", 2, urgent),
                ("web", 0, space::State::Active),
                ("code", 1, none),
            ],
        );
    });
    let now = list.until(|now| !each(now, "id").is_empty()).await;
    assert_eq!(each(&now, "name"), ["web", "code", "mail"]);
    assert_eq!(each(&now, "active"), ["true", "false", "false"]);
    assert_eq!(each(&now, "urgent"), ["false", "false", "true"]);
    assert_eq!(each(&now, "hidden"), ["false", "false", "true"]);
    assert_eq!(each(&now, "screen"), ["DP-1"; 3]);
    assert_eq!(each(&now, "focused"), ["nothing"; 3]);

    let code = text(&each(&now, "id")[1]);
    call(&service, "activate", vec![code]).await.unwrap();
    compositor.when("both", |desk| desk.asked.len() == 2).await;
    assert_eq!(compositor.asked().await, ["activate code", "commit"]);
    let args = vec![text("1"), text("2")];
    let error = call(&service, "send", args).await.unwrap_err();
    assert_eq!(kind(&error), "unsupported");
    let error = call(&service, "activate", vec![text("9")]).await;
    assert_eq!(kind(&error.unwrap_err()), "gone");
}

#[tokio::test]
async fn a_compositor_without_them_is_unsupported() {
    let compositor = Compositor::new(Has {
        windows: false,
        spaces: false,
        address: None,
    });
    let windows = OpenWindows::of(compositor.session());
    let spaces = Workspaces::of(compositor.session());
    let nobody = OpenWindows::of(Session {
        connect: Box::new(|| Err("there is no Wayland compositor".into())),
        hyprland: None,
    });
    for (mut status, why) in [
        (open(&windows, "status", vec![]), "which windows are open"),
        (open(&spaces, "status", vec![]), "which workspaces it has"),
        (open(&nobody, "status", vec![]), "no Wayland compositor"),
    ] {
        let now = status.next().await.unwrap().unwrap();
        assert_eq!(said(field(&now, "state")), "unsupported");
        assert!(said(field(&now, "message")).contains(why), "{now:?}");
    }
}

/// The sockets of a Hyprland that answers what it is told to.
struct Hyprland {
    dir: PathBuf,
    answers: Arc<Mutex<Answers>>,
    events: tokio::net::UnixListener,
}

#[derive(Default)]
struct Answers {
    monitors: String,
    workspaces: String,
    clients: String,
    /// The dispatchers it was given and took.
    did: Vec<String>,
    /// Whether its configuration is from before Lua.
    old: bool,
    /// How many times it was asked how everything is.
    looks: usize,
}

impl Hyprland {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("byard-hypr-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let answers = Arc::new(Mutex::new(Answers::default()));
        let asked = tokio::net::UnixListener::bind(dir.join(".socket.sock")).unwrap();
        let events = tokio::net::UnixListener::bind(dir.join(".socket2.sock")).unwrap();
        let all = Arc::clone(&answers);
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
            loop {
                let (mut socket, _) = asked.accept().await.unwrap();
                let mut question = vec![0; 4096];
                let read = socket.read(&mut question).await.unwrap();
                let question = String::from_utf8_lossy(&question[..read]);
                let answer = all.lock().unwrap().answer(&question);
                socket.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        Self {
            dir,
            answers,
            events,
        }
    }

    fn session(&self) -> Session {
        Session {
            connect: Box::new(|| Err("none".into())),
            hyprland: Some(PathBuf::from(&self.dir)),
        }
    }
}

impl Drop for Hyprland {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Answers {
    fn answer(&mut self, question: &str) -> String {
        if let Some(what) = question.strip_prefix("dispatch ") {
            if what.starts_with("hl.dsp.") == self.old {
                return "error: no such thing".into();
            }
            self.did.push(what.into());
            return "ok".into();
        }
        if question == "j/workspaces" {
            return String::from(&self.workspaces);
        }
        assert_eq!(question, "[[BATCH]]j/monitors;j/workspaces;j/clients");
        self.looks += 1;
        format!(
            "{}\n\n\n{}\n\n\n{}",
            self.monitors, self.workspaces, self.clients
        )
    }
}

const MONITORS: &str = r#"[{"id":0,"name":"DP-1","focused":true,
    "activeWorkspace":{"id":2,"name":"2"},"specialWorkspace":{"id":0,"name":""}}]"#;
const WORKSPACES: &str = r#"[
    {"id":-99,"name":"special:notes","monitor":"DP-1","windows":1},
    {"id":2,"name":"2","monitor":"DP-1","windows":1},
    {"id":-1337,"name":"say \"hi\"","monitor":"DP-1","windows":0},
    {"id":1,"name":"web","monitor":"DP-1","windows":1}]"#;
const CLIENTS: &str = r#"[
    {"address":"0xaa1","workspace":{"id":1,"name":"web"}},
    {"address":"0xbb2","workspace":{"id":2,"name":"2"}}]"#;

async fn say(events: &mut tokio::net::UnixStream, lines: &str) {
    use tokio::io::AsyncWriteExt as _;
    events.write_all(lines.as_bytes()).await.unwrap();
}

#[tokio::test]
async fn hyprland_tells_its_workspaces_whole_and_is_asked_once_for_what_came_together() {
    let hypr = Hyprland::new("spaces");
    {
        let mut answers = hypr.answers.lock().unwrap();
        answers.monitors = MONITORS.into();
        answers.workspaces = WORKSPACES.into();
        answers.clients = CLIENTS.into();
    }
    let service = Workspaces::of(hypr.session());
    let mut list = open(&service, "list", vec![]);
    let (now, events) = tokio::join!(list.next(), hypr.events.accept());
    let (now, (mut events, _)) = (now.unwrap().unwrap(), events.unwrap());
    assert_eq!(each(&now, "id"), ["1", "2", "-99", "-1337"]);
    assert_eq!(each(&now, "name")[0], "web");
    assert_eq!(each(&now, "focused"), ["false", "true", "false", "false"]);
    assert_eq!(each(&now, "windows"), ["1", "1", "1", "0"]);
    assert_eq!(each(&now, "hidden"), ["false", "false", "true", "false"]);

    say(&mut events, "windowtitlev2>>aa1,Inbox\nurgent>>aa1\n").await;
    let now = list.next().await.unwrap().unwrap();
    assert_eq!(each(&now, "urgent")[0], "true");
    assert_eq!(hypr.answers.lock().unwrap().looks, 1);
    say(&mut events, "activewindow>>foot,~\nactivewindowv2>>aa1\n").await;
    let now = list.next().await.unwrap().unwrap();
    assert_eq!(each(&now, "urgent")[0], "false");

    hypr.answers.lock().unwrap().monitors =
        MONITORS.replace("\"id\":2,\"name\":\"2\"", "\"id\":1,\"name\":\"web\"");
    say(
        &mut events,
        "workspace>>web\nworkspacev2>>1,web\nfocusedmonv2>>DP-1,1\nclosewindow>>bb2\n",
    )
    .await;
    let now = list.next().await.unwrap().unwrap();
    assert_eq!(each(&now, "focused"), ["true", "false", "false", "false"]);
    assert_eq!(hypr.answers.lock().unwrap().looks, 2);

    drop(events);
    let mut status = open(&service, "status", vec![]);
    status
        .until(|now| said(field(now, "state")) == "unsupported")
        .await;
}

#[tokio::test]
async fn hyprland_says_the_workspace_of_a_window_and_which_ask_to_be_looked_at() {
    let hypr = Hyprland::new("windows");
    {
        let mut answers = hypr.answers.lock().unwrap();
        answers.monitors = MONITORS.into();
        answers.workspaces = WORKSPACES.into();
        answers.clients = CLIENTS.into();
    }
    let compositor = Compositor::new(Has {
        address: Some(0xaa1),
        ..BOTH
    });
    let service = OpenWindows::of(Session {
        hyprland: Some(PathBuf::from(&hypr.dir)),
        ..compositor.session()
    });
    let mut list = open(&service, "list", vec![]);
    let (_, events) = tokio::join!(list.next(), hypr.events.accept());
    let (mut events, _) = events.unwrap();
    compositor.opens("~", "foot").await;
    let now = list.next().await.unwrap().unwrap();
    assert_eq!(each(&now, "id"), ["0xaa1"]);
    assert_eq!(each(&now, "workspace"), ["1"]);
    assert_eq!(each(&now, "urgent"), ["false"]);

    say(&mut events, "urgent>>aa1\n").await;
    let now = list.next().await.unwrap().unwrap();
    assert_eq!(each(&now, "urgent"), ["true"]);
    call(&service, "close", vec![text("0xaa1")]).await.unwrap();
    assert_eq!(compositor.asked().await, ["close"]);

    // Without its sockets there is still what the protocol says.
    drop(events);
    let now = list.next().await.unwrap().unwrap();
    assert_eq!(each(&now, "workspace"), ["nothing"]);
}

#[tokio::test]
async fn hyprland_is_asked_the_way_its_configuration_is_written() {
    let hypr = Hyprland::new("asks");
    hypr.answers.lock().unwrap().workspaces = WORKSPACES.into();
    let service = Workspaces::of(hypr.session());
    let did = || std::mem::take(&mut hypr.answers.lock().unwrap().did);
    let send = |id| vec![text("0xaa1"), text(id)];

    call(&service, "activate", vec![text("3")]).await.unwrap();
    call(&service, "send", send("-1337")).await.unwrap();
    call(&service, "send", send("-99")).await.unwrap();
    assert_eq!(
        did(),
        [
            r#"hl.dsp.focus({ workspace = "3" })"#,
            r#"hl.dsp.window.move({ workspace = "name:say \"hi\"", window = "address:0xaa1", follow = false })"#,
            r#"hl.dsp.window.move({ workspace = "special:notes", window = "address:0xaa1", follow = false })"#,
        ]
    );

    hypr.answers.lock().unwrap().old = true;
    call(&service, "activate", vec![text("3")]).await.unwrap();
    call(&service, "send", send("4")).await.unwrap();
    let old = ["workspace 3", "movetoworkspacesilent 4,address:0xaa1"];
    assert_eq!(did(), old);

    for (window, id) in [("0xaa1", "-5"), ("0xaa1", "x"), ("nobody", "1")] {
        let args = vec![text(window), text(id)];
        let error = call(&service, "send", args).await.unwrap_err();
        assert_eq!(kind(&error), "gone");
    }
}

impl GlobalDispatch<WlSeat, ()> for Desk {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        seat: New<WlSeat>,
        (): &(),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(seat, ());
    }
}

impl Dispatch<WlSeat, ()> for Desk {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WlSeat,
        _: wl_seat::Request,
        (): &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl GlobalDispatch<WlOutput, ()> for Desk {
    fn bind(
        desk: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        output: New<WlOutput>,
        (): &(),
        init: &mut DataInit<'_, Self>,
    ) {
        let output = init.init(output, ());
        output.name("DP-1".into());
        output.done();
        desk.outputs.push(output);
    }
}

impl Dispatch<WlOutput, ()> for Desk {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WlOutput,
        _: wl_output::Request,
        (): &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl GlobalDispatch<Windows, ()> for Desk {
    fn bind(
        desk: &mut Self,
        _: &DisplayHandle,
        client: &Client,
        windows: New<Windows>,
        (): &(),
        init: &mut DataInit<'_, Self>,
    ) {
        assert_eq!(desk.outputs.len(), 1, "the screens come first");
        desk.windows = Some((Client::clone(client), init.init(windows, ())));
    }
}

impl Dispatch<Windows, ()> for Desk {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &Windows,
        _: zwlr_foreign_toplevel_manager_v1::Request,
        (): &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<Window, ()> for Desk {
    fn request(
        desk: &mut Self,
        _: &Client,
        _: &Window,
        request: window::Request,
        (): &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        let asked = match request {
            window::Request::SetMaximized => "set_maximized",
            window::Request::UnsetMaximized => "unset_maximized",
            window::Request::SetMinimized => "set_minimized",
            window::Request::UnsetMinimized => "unset_minimized",
            window::Request::Activate { .. } => "activate",
            window::Request::Close => "close",
            window::Request::SetFullscreen { .. } => "set_fullscreen",
            window::Request::UnsetFullscreen => "unset_fullscreen",
            _ => return,
        };
        desk.asked.push(asked.into());
    }
}

impl GlobalDispatch<Spaces, ()> for Desk {
    fn bind(
        desk: &mut Self,
        _: &DisplayHandle,
        client: &Client,
        spaces: New<Spaces>,
        (): &(),
        init: &mut DataInit<'_, Self>,
    ) {
        desk.spaces = Some((Client::clone(client), init.init(spaces, ())));
    }
}

impl Dispatch<Spaces, ()> for Desk {
    fn request(
        desk: &mut Self,
        _: &Client,
        _: &Spaces,
        request: ext_workspace_manager_v1::Request,
        (): &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if matches!(request, ext_workspace_manager_v1::Request::Commit) {
            desk.asked.push("commit".into());
        }
    }
}

impl Dispatch<Group, ()> for Desk {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &Group,
        _: ext_workspace_group_handle_v1::Request,
        (): &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<Space, String> for Desk {
    fn request(
        desk: &mut Self,
        _: &Client,
        _: &Space,
        request: space::Request,
        name: &String,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if matches!(request, space::Request::Activate) {
            desk.asked.push(format!("activate {name}"));
        }
    }
}

impl GlobalDispatch<Mapping, u64> for Desk {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        mapping: New<Mapping>,
        address: &u64,
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(mapping, *address);
    }
}

impl Dispatch<Mapping, u64> for Desk {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &Mapping,
        request: maps::Request,
        address: &u64,
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let maps::Request::GetWindowForToplevelWlr { handle, .. } = request {
            let handle = init.init(handle, ());
            let [high, low] = [address >> 32, address & u64::from(u32::MAX)]
                .map(|half| u32::try_from(half).unwrap());
            handle.window_address(high, low);
        }
    }
}

impl Dispatch<Mapped, ()> for Desk {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &Mapped,
        _: mapped::Request,
        (): &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}
