//! The service against a bus of the test's own, called by a program at the
//! other end of it as any program is called: the specification, method by
//! method, and each row of RFC-0083 §12 that applies.

use std::time::Duration;

use byard_core::bridge::HostValue;
use byard_dbus::testing::PrivateBus;
use byard_dbus::{Connection, Error, Event, Message, OwnedName, Rule, Served, Subscription, Value};

use super::*;
use crate::paths::tests::Scratch;
use crate::testing::{Items, call, field, kind, open, soon, text};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const BUS: &str = "org.freedesktop.DBus";

fn config() -> NotificationsConfig {
    NotificationsConfig::default()
}

fn no_press() -> Option<String> {
    None
}

/// What a program sends.
struct Note<'a> {
    app: &'a str,
    replaces: u32,
    summary: &'a str,
    body: &'a str,
    actions: &'a [&'a str],
    hints: Vec<(&'a str, Value)>,
    time: i32,
}

impl Default for Note<'_> {
    fn default() -> Self {
        Self {
            app: "Mail",
            replaces: 0,
            summary: "Ana",
            body: "Lunch?",
            actions: &[],
            hints: Vec::new(),
            time: -1,
        }
    }
}

/// A program of the session.
struct Program {
    bus: Arc<Connection>,
    closed: Subscription,
    invoked: Subscription,
    token: Subscription,
    replied: Subscription,
}

impl Program {
    async fn start(private: &PrivateBus) -> Self {
        let bus = Connection::open(&private.address()).await.unwrap();
        let hear = |signal| bus.subscribe(Rule::new(NAME, signal).sender(NAME)).unwrap();
        Self {
            closed: hear("NotificationClosed"),
            invoked: hear("ActionInvoked"),
            token: hear("ActivationToken"),
            replied: hear("NotificationReplied"),
            bus,
        }
    }

    async fn ask(&self, method: &str, arguments: Vec<Value>) -> Result<Vec<Value>, Error> {
        let mut ask = Message::call(NAME, PATH, NAME, method);
        ask.body = arguments;
        let answer = soon(method, self.bus.call(ask)).await?;
        Ok(answer.body)
    }

    async fn notify(&self, note: Note<'_>) -> u32 {
        let arguments = vec![
            note.app.into(),
            note.replaces.into(),
            "mail".into(),
            note.summary.into(),
            note.body.into(),
            Value::texts(note.actions.iter().map(|text| &**text)),
            Value::record(note.hints),
            note.time.into(),
        ];
        let answer = self.ask("Notify", arguments).await.unwrap();
        u32::try_from(answer[0].as_int().unwrap()).unwrap()
    }
}

/// The next signal, with who it is for.
async fn heard(signals: &mut Subscription) -> Arc<Message> {
    loop {
        if let Event::Signal(signal) = soon("a signal", signals.next()).await.unwrap() {
            return signal;
        }
    }
}

/// The number and the reason of the next that is over.
async fn over(program: &mut Program) -> (i64, i64) {
    let signal = heard(&mut program.closed).await;
    let number = |at: usize| signal.body[at].as_int().unwrap();
    (number(0), number(1))
}

/// Another program that shows notifications, and says it is `name`.
async fn another(private: &PrivateBus, name: &'static str) -> (Arc<Connection>, Served) {
    let bus = Connection::open(&private.address()).await.unwrap();
    let served = bus.serve(PATH, NAME, "", move |request| match request.ask {
        byard_dbus::Ask::Method("GetServerInformation", _) => Ok(vec![
            name.into(),
            "somebody".into(),
            "1.0".into(),
            "1.2".into(),
        ]),
        byard_dbus::Ask::Method("Notify", _) => Ok(vec![1_u32.into()]),
        _ => Err(byard_dbus::Fault::unknown()),
    });
    (bus, served.unwrap())
}

/// Has the name, before anybody else.
async fn first(mut name: OwnedName) -> OwnedName {
    let now = soon("the name", name.next()).await.unwrap();
    assert_eq!(now, byard_dbus::Ownership::Owned);
    name
}

struct Desk {
    private: PrivateBus,
    service: Notifications,
    status: Items,
    list: Items,
    /// The list that was read last. What changes and is again as it was may
    /// never be told.
    last: Vec<HostValue>,
    program: Program,
}

impl Desk {
    async fn start(config: NotificationsConfig) -> Option<Self> {
        Self::pressed(config, no_press).await
    }

    /// One that is ready, with its list read once and empty.
    async fn pressed(config: NotificationsConfig, token: fn() -> Option<String>) -> Option<Self> {
        let private = PrivateBus::start()?;
        let program = Program::start(&private).await;
        let service = Notifications::private(config, private.address(), token);
        let mut status = open(&service, "status", Vec::new());
        let list = open(&service, "list", Vec::new());
        status.until(|now| is(now, "state", "ready")).await;
        Some(Self {
            private,
            service,
            status,
            list,
            last: Vec::new(),
            program,
        })
    }

    async fn call(&self, method: &str, args: &[&str]) -> Result<HostValue, HostValue> {
        let args = args.iter().map(|arg| text(arg)).collect();
        call(&self.service, method, args).await
    }

    /// The list, once it is one that `wanted` accepts.
    async fn until(&mut self, wanted: impl Fn(&[HostValue]) -> bool) -> &[HostValue] {
        if !wanted(&self.last) {
            let list = self.list.until(|list| wanted(notes(list))).await;
            if let HostValue::List(notes) = list {
                self.last = notes;
            }
        }
        &self.last
    }

    /// The list once it has these summaries, the newest first.
    async fn shows(&mut self, summaries: &[&str]) -> &[HostValue] {
        self.until(|notes| {
            let now = notes.iter().map(|note| said(note, "summary"));
            now.eq(summaries.iter().copied())
        })
        .await
    }
}

fn notes(list: &HostValue) -> &[HostValue] {
    match list {
        HostValue::List(notes) => notes,
        other => panic!("no list: {other:?}"),
    }
}

fn said<'a>(value: &'a HostValue, name: &str) -> &'a str {
    match field(value, name) {
        HostValue::Str(text) => text,
        _ => "",
    }
}

fn is(value: &HostValue, name: &str, wanted: &str) -> bool {
    said(value, name) == wanted
}

fn is_fresh(note: &HostValue) -> bool {
    *field(note, "fresh") == HostValue::Bool(true)
}

#[tokio::test]
async fn another_server_that_started_first_is_named_and_gives_way() {
    let Some(private) = PrivateBus::start() else {
        return;
    };
    let (dunst, _served) = another(&private, "dunst").await;
    let name = first(dunst.own(NAME).unwrap()).await;

    let service = Notifications::private(config(), private.address(), no_press);
    let mut status = open(&service, "status", Vec::new());
    let mut list = open(&service, "list", Vec::new());
    let taken = status.until(|now| is(now, "owner", "dunst")).await;
    assert_eq!(said(&taken, "state"), "taken");
    assert_eq!(said(&taken, "message"), "dunst shows the notifications");
    let program = Program::start(&private).await;
    assert_eq!(program.notify(Note::default()).await, 1, "it has them");
    let empty = list.next().await.unwrap().unwrap();
    assert_eq!(notes(&empty), []);

    // It ends, and the bus gives the name to who waits for it.
    drop(name);
    let ready = status.until(|now| is(now, "state", "ready")).await;
    assert_eq!(*field(&ready, "owner"), HostValue::Unit);
    program.notify(Note::default()).await;
    list.until(|list| notes(list).len() == 1).await;
}

#[tokio::test]
async fn one_that_does_not_say_its_name_is_called_as_its_process() {
    let Some(private) = PrivateBus::start() else {
        return;
    };
    let silent = Connection::open(&private.address()).await.unwrap();
    let _name = first(silent.own(NAME).unwrap()).await;
    let service = Notifications::private(config(), private.address(), no_press);
    let mut status = open(&service, "status", Vec::new());
    let process = std::fs::read_to_string("/proc/self/comm").unwrap();
    let is_named = |now: &HostValue| is(now, "owner", process.trim_end());
    let taken = status.until(is_named).await;
    assert_eq!(said(&taken, "state"), "taken");
}

#[tokio::test]
async fn with_replace_it_takes_the_name_from_one_that_allows_it() {
    let Some(private) = PrivateBus::start() else {
        return;
    };
    let replacing = || NotificationsConfig {
        replace: true,
        ..config()
    };
    let (other, _served) = another(&private, "other").await;
    let name = first(other.own(NAME).unwrap()).await;
    let service = Notifications::private(replacing(), private.address(), no_press);
    let mut status = open(&service, "status", Vec::new());
    let taken = status.until(|now| is(now, "owner", "other")).await;
    let message = said(&taken, "message");
    assert!(message.ends_with("does not let another take its place"));
    drop(name);
    status.until(|now| is(now, "state", "ready")).await;

    let Some(private) = PrivateBus::start() else {
        return;
    };
    let (other, _served) = another(&private, "other").await;
    let _name = first(other.own_replaceable(NAME).unwrap()).await;
    let service = Notifications::private(replacing(), private.address(), no_press);
    let mut status = open(&service, "status", Vec::new());
    status.until(|now| is(now, "state", "ready")).await;
}

#[tokio::test]
async fn a_server_that_is_asked_says_what_it_is_and_what_it_does() {
    let Some(desk) = Desk::start(config()).await else {
        return;
    };
    let program = &desk.program;
    let is = program.ask("GetServerInformation", Vec::new()).await;
    let is = is.unwrap();
    let is: Vec<_> = is.iter().map(|text| text.as_str().unwrap()).collect();
    assert_eq!(is, ["desk", "Byard", env!("CARGO_PKG_VERSION"), "1.3"]);
    let does = program.ask("GetCapabilities", Vec::new()).await.unwrap();
    let does: Vec<_> = does[0].items().unwrap().iter().collect();
    let does: Vec<_> = does.iter().filter_map(|text| text.as_str()).collect();
    assert_eq!(
        does,
        [
            "actions",
            "body",
            "icon-static",
            "inline-reply",
            "persistence"
        ]
    );
    for (method, arguments) in [
        ("Notify", vec!["x".into()]),
        ("CloseNotification", vec!["1".into()]),
        ("CloseNotification", Vec::new()),
        ("Inhibit", Vec::new()),
    ] {
        let refused = program.ask(method, arguments).await.unwrap_err();
        assert!(matches!(refused, Error::Refused { .. }), "{refused:?}");
    }
}

#[tokio::test]
async fn a_notification_arrives_as_its_sender_wrote_it_and_is_replaced_in_its_place() {
    let Some(mut desk) = Desk::start(config()).await else {
        return;
    };
    let note = Note {
        body: "<b>Lunch</b> &amp; coffee?",
        actions: &[
            "default",
            "Open",
            "later",
            "Later",
            "inline-reply",
            "Reply…",
        ],
        hints: vec![
            ("desktop-entry", "org.example.Mail".into()),
            ("category", "im.received".into()),
            ("value", 25i32.into()),
        ],
        ..Note::default()
    };
    let id = desk.program.notify(note).await;
    let shown = desk.shows(&["Ana"]).await;
    let ana = &shown[0];
    for (name, wanted) in [
        ("id", id.to_string().as_str()),
        ("app", "Mail"),
        ("app_id", "org.example.Mail"),
        ("icon", "icon:mail"),
        ("body", "Lunch & coffee?"),
        ("urgency", "normal"),
        ("category", "im.received"),
        ("reply", "Reply…"),
    ] {
        assert_eq!(said(ana, name), wanted, "{name}");
    }
    assert_eq!(*field(ana, "progress"), HostValue::Float(0.25));
    assert_eq!(*field(ana, "image"), HostValue::Unit);
    assert!(is_fresh(ana));
    let at = said(ana, "at");
    assert_eq!((at.len(), at.as_bytes()[10]), (19, b'T'), "{at}");
    let actions = notes(field(ana, "actions"));
    assert_eq!(actions.len(), 1);
    assert_eq!(said(&actions[0], "label"), "Later");

    desk.program
        .notify(Note {
            summary: "Luis",
            ..Note::default()
        })
        .await;
    let again = Note {
        summary: "Ana (2)",
        replaces: id,
        ..Note::default()
    };
    assert_eq!(desk.program.notify(again).await, id);
    let shown = desk.shows(&["Luis", "Ana (2)"]).await;
    assert_eq!(said(&shown[1], "id"), id.to_string());

    // And by the name a volume key uses.
    let level = |value: i32| Note {
        app: "volume",
        summary: "Volume",
        hints: vec![
            ("x-canonical-private-synchronous", "volume".into()),
            ("value", value.into()),
        ],
        ..Note::default()
    };
    let first = desk.program.notify(level(40)).await;
    assert_eq!(desk.program.notify(level(45)).await, first);
    let shown = desk
        .until(|notes| {
            let level = notes.first().map(|note| field(note, "progress"));
            level == Some(&HostValue::Float(0.45))
        })
        .await;
    assert_eq!(shown.len(), 3);
}

#[tokio::test]
async fn one_stops_being_fresh_and_a_transient_one_goes() {
    let config = NotificationsConfig {
        timeout: Duration::from_millis(60),
        ..config()
    };
    let Some(mut desk) = Desk::start(config).await else {
        return;
    };
    let id = desk.program.notify(Note::default()).await;
    let kept = desk
        .until(|notes| notes.len() == 1 && !is_fresh(&notes[0]))
        .await;
    assert_eq!(said(&kept[0], "id"), id.to_string());

    let transient = desk
        .program
        .notify(Note {
            summary: "Copied",
            hints: vec![("transient", true.into())],
            ..Note::default()
        })
        .await;
    // For its sender the first is still open, and only this one is over.
    assert_eq!(over(&mut desk.program).await, (transient.into(), 1));
    desk.shows(&["Ana"]).await;

    // Under the pointer it stays for longer than one that comes after it.
    let held = Note {
        summary: "Held",
        time: 0,
        ..Note::default()
    };
    let held = desk.program.notify(held).await;
    let pointer = |on| vec![text(&held.to_string()), HostValue::Bool(on)];
    call(&desk.service, "hold", pointer(true)).await.unwrap();
    let brief = |replaces, time| Note {
        replaces,
        time,
        hints: vec![("transient", true.into())],
        ..Note::default()
    };
    assert_eq!(desk.program.notify(brief(held, 1)).await, held);
    let later = desk.program.notify(brief(0, 20)).await;
    assert_eq!(over(&mut desk.program).await, (later.into(), 1));
    call(&desk.service, "hold", pointer(false)).await.unwrap();
    assert_eq!(over(&mut desk.program).await, (held.into(), 1));
}

#[tokio::test]
async fn an_action_reaches_who_sent_it_with_a_token_and_nobody_else() {
    let press = || Some(String::from("token-7"));
    let Some(mut desk) = Desk::pressed(config(), press).await else {
        return;
    };
    let mut other = Program::start(&desk.private).await;
    let note = Note {
        actions: &["default", "Open", "later", "Later"],
        ..Note::default()
    };
    let id = desk.program.notify(note).await;
    desk.shows(&["Ana"]).await;
    let name = id.to_string();
    desk.call("invoke", &[&name, "later"]).await.unwrap();

    let token = heard(&mut desk.program.token).await;
    let action = heard(&mut desk.program.invoked).await;
    assert_eq!(token.body, [id.into(), "token-7".into()]);
    assert_eq!(action.body, [id.into(), "later".into()]);
    assert!(token.serial < action.serial, "the token is there before");
    assert_eq!(over(&mut desk.program).await, (id.into(), 2));
    desk.shows(&[]).await;

    // Everybody is told that a number is over, and what was pressed is between
    // the person and the program.
    assert_eq!(over(&mut other).await, (id.into(), 2));
    other.ask("GetCapabilities", Vec::new()).await.unwrap();
    let quiet = tokio::time::timeout(Duration::ZERO, other.invoked.next()).await;
    assert!(!matches!(quiet, Ok(Ok(Event::Signal(_)))), "{quiet:?}");

    let gone = desk.call("invoke", &[&name, "later"]).await.unwrap_err();
    assert_eq!(kind(&gone), "gone");
}

#[tokio::test]
async fn a_click_on_the_card_is_the_default_action_and_a_resident_one_stays() {
    let Some(mut desk) = Desk::start(config()).await else {
        return;
    };
    let resident = Note {
        actions: &["default", "Open"],
        hints: vec![("resident", true.into())],
        ..Note::default()
    };
    let id = desk.program.notify(resident).await;
    let plain = Note {
        summary: "Plain",
        ..Note::default()
    };
    let plain = desk.program.notify(plain).await.to_string();
    desk.shows(&["Plain", "Ana"]).await;

    // One without it has nothing to do, which is no error.
    desk.call("invoke", &[&plain, "default"]).await.unwrap();
    let unknown = desk.call("invoke", &[&plain, "other"]).await.unwrap_err();
    assert_eq!(kind(&unknown), "gone");

    desk.call("invoke", &[&id.to_string(), "default"])
        .await
        .unwrap();
    let action = heard(&mut desk.program.invoked).await;
    assert_eq!(action.body, [id.into(), "default".into()]);
    // Neither is over: the next that is, is the one put away now.
    desk.call("dismiss", &[&plain]).await.unwrap();
    assert_eq!(over(&mut desk.program).await.0.to_string(), plain);
    desk.shows(&["Ana"]).await;
}

#[tokio::test]
async fn an_answer_is_sent_where_there_is_a_field_for_it() {
    let Some(mut desk) = Desk::start(config()).await else {
        return;
    };
    let id = desk
        .program
        .notify(Note {
            actions: &["inline-reply", "Reply"],
            ..Note::default()
        })
        .await;
    let plain = Note {
        summary: "Plain",
        ..Note::default()
    };
    let plain = desk.program.notify(plain).await.to_string();
    desk.shows(&["Plain", "Ana"]).await;
    let refused = desk.call("reply", &[&plain, "yes"]).await.unwrap_err();
    assert_eq!(kind(&refused), "refused");
    let refused = desk
        .call("reply", &[&id.to_string(), "a\0b"])
        .await
        .unwrap_err();
    assert_eq!(kind(&refused), "refused", "no text of D-Bus has it");

    desk.call("reply", &[&id.to_string(), "Yes, at two"])
        .await
        .unwrap();
    let reply = heard(&mut desk.program.replied).await;
    assert_eq!(reply.body, [id.into(), "Yes, at two".into()]);
    assert_eq!(over(&mut desk.program).await, (id.into(), 2));
    desk.shows(&["Plain"]).await;
}

#[tokio::test]
async fn an_action_of_a_program_that_has_gone_is_gone() {
    let Some(mut desk) = Desk::start(config()).await else {
        return;
    };
    let brief = Program::start(&desk.private).await;
    let note = Note {
        actions: &["default", "Open", "inline-reply", "Reply"],
        ..Note::default()
    };
    let id = brief.notify(note).await.to_string();
    desk.shows(&["Ana"]).await;
    let mut there = desk.program.bus.watch(brief.bus.name()).unwrap();
    drop(brief);
    while soon("its end", there.next()).await.unwrap() != Event::Owner(None) {}

    for (method, what) in [("invoke", "default"), ("reply", "yes")] {
        let gone = desk.call(method, &[&id, what]).await.unwrap_err();
        assert_eq!(kind(&gone), "gone");
    }
    desk.call("dismiss", &[&id]).await.unwrap();
    desk.shows(&[]).await;
}

#[tokio::test]
async fn each_way_to_be_over_has_its_reason() {
    let Some(mut desk) = Desk::start(config()).await else {
        return;
    };
    let mut ids = Vec::new();
    for summary in ["one", "two", "three", "four"] {
        let note = Note {
            summary,
            ..Note::default()
        };
        ids.push(desk.program.notify(note).await);
    }
    desk.shows(&["four", "three", "two", "one"]).await;
    let ids: Vec<i64> = ids.into_iter().map(i64::from).collect();

    desk.call("dismiss", &[&ids[0].to_string()]).await.unwrap();
    assert_eq!(over(&mut desk.program).await, (ids[0], 2));
    let gone = desk.call("dismiss", &[&ids[0].to_string()]).await;
    assert_eq!(kind(&gone.unwrap_err()), "gone");
    for id in ["0", "", "-1", "99999999999", "x"] {
        let gone = desk.call("dismiss", &[id]).await.unwrap_err();
        assert_eq!(kind(&gone), "gone", "{id}");
    }

    let close = |id: i64| vec![Value::from(u32::try_from(id).unwrap())];
    let withdrawn = desk.program.ask("CloseNotification", close(ids[1])).await;
    assert_eq!(withdrawn.unwrap(), []);
    assert_eq!(over(&mut desk.program).await, (ids[1], 3));
    let none = desk.program.ask("CloseNotification", close(ids[1])).await;
    let Err(Error::Refused { message, .. }) = none else {
        panic!("{none:?}");
    };
    assert_eq!(message, "", "as the specification has it");

    desk.call("dismissAll", &[]).await.unwrap();
    assert_eq!(over(&mut desk.program).await, (ids[3], 2));
    assert_eq!(over(&mut desk.program).await, (ids[2], 2));
    desk.shows(&[]).await;

    // One program in a loop pushes out its own.
    let mut first = 0;
    for nth in 0..21 {
        let id = desk.program.notify(Note::default()).await;
        if nth == 0 {
            first = id.into();
        }
    }
    assert_eq!(over(&mut desk.program).await, (first, 1));

    // And when nobody shows them any more, that is said of each.
    let Desk {
        mut program,
        status,
        list,
        service,
        private: _private,
        ..
    } = desk;
    drop((status, list));
    let (_, why) = over(&mut program).await;
    assert_eq!(why, 4);
    assert_eq!(service.server.running(), 0, "and the source has ended");
    let mut name = program.bus.watch(NAME).unwrap();
    while soon("the end of the name", name.next()).await.unwrap() != Event::Owner(None) {}
}

#[tokio::test]
async fn a_picture_comes_by_path_and_by_data() {
    let Some(mut desk) = Desk::start(config()).await else {
        return;
    };
    let scratch = Scratch::new("notification-pictures");
    let file = scratch.0.join("face.png");
    image::RgbaImage::from_pixel(4, 2, image::Rgba([1, 2, 3, 255]))
        .save(&file)
        .unwrap();
    let data = Value::Struct(vec![
        2i32.into(),
        1i32.into(),
        8i32.into(),
        true.into(),
        8i32.into(),
        4i32.into(),
        Value::Bytes(vec![1, 2, 3, 255, 4, 5, 6, 255]),
    ]);
    let path = format!("file://{}", file.display());
    for (hint, value, source) in [
        ("image-data", data, "picture:"),
        ("image-path", path.as_str().into(), "icon:file:"),
    ] {
        let note = Note {
            summary: hint,
            hints: vec![(hint, value)],
            ..Note::default()
        };
        desk.program.notify(note).await;
        let shown = desk
            .until(|notes| notes.first().is_some_and(|note| is(note, "summary", hint)))
            .await;
        // It comes once, with its picture, and not first without.
        assert!(said(&shown[0], "image").starts_with(source), "{hint}");
        assert_eq!(said(&shown[0], "icon"), "icon:mail");
    }
}

#[tokio::test]
async fn a_bus_that_ends_and_comes_back_has_the_server_again() {
    let Some(mut desk) = Desk::start(config()).await else {
        return;
    };
    desk.program.notify(Note::default()).await;
    desk.shows(&["Ana"]).await;

    desk.private.restart();
    let missing = desk.status.until(|now| is(now, "state", "missing")).await;
    assert!(said(&missing, "message").contains("the session bus"));
    desk.shows(&[]).await;
    desk.status.until(|now| is(now, "state", "ready")).await;
    let program = Program::start(&desk.private).await;
    program.notify(Note::default()).await;
    desk.shows(&["Ana"]).await;
}

/// The bus is not there for longer than the service looks for it by itself.
/// What it does then is wait at the directory.
#[tokio::test]
async fn a_bus_that_starts_late_is_seen_when_it_makes_its_file() {
    let Some(mut private) = PrivateBus::start() else {
        return;
    };
    private.stop();
    let service = Notifications::private(config(), private.address(), no_press);
    let mut status = open(&service, "status", Vec::new());
    status.until(|now| is(now, "state", "missing")).await;
    soon("the service to wait", async {
        while !service.server.waits() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    private.restart();
    status.until(|now| is(now, "state", "ready")).await;
}

#[tokio::test]
async fn ten_readers_are_one_connection_and_one_name() {
    let Some(mut desk) = Desk::start(config()).await else {
        return;
    };
    let names = || Message::call(BUS, "/org/freedesktop/DBus", BUS, "ListNames");
    let ask = || async {
        let answer = desk.program.bus.call(names()).await.unwrap();
        answer.body[0].items().unwrap().len()
    };
    let before = ask().await;
    let mut readers = Vec::new();
    for _ in 0..10 {
        let mut list = open(&desk.service, "list", Vec::new());
        list.next().await.unwrap().unwrap();
        readers.push(list);
    }
    assert_eq!(ask().await, before);
    assert_eq!(desk.service.server.running(), 1);
    desk.program.notify(Note::default()).await;
    for list in &mut readers {
        list.until(|list| notes(list).len() == 1).await;
    }
    desk.shows(&["Ana"]).await;
}

#[tokio::test]
async fn a_hundred_at_once_are_one_list_for_a_reader_that_is_busy() {
    let Some(mut desk) = Desk::start(config()).await else {
        return;
    };
    let empty = desk.list.next().await.unwrap().unwrap();
    assert_eq!(notes(&empty), []);
    let apps = ["a", "b", "c", "d", "e"];
    for nth in 0..100 {
        let app = apps[nth % apps.len()];
        let note = Note {
            app,
            ..Note::default()
        };
        desk.program.notify(note).await;
    }
    let mut lists = 0;
    loop {
        let list = desk.list.next().await.unwrap().unwrap();
        lists += 1;
        if notes(&list).len() == 100 {
            break;
        }
    }
    // One was on its way before the rest came, and the last has them all.
    assert!(lists <= 3, "{lists} lists");
}
