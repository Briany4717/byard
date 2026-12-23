//! An interface of this program, as another sees it.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Weak};

use byard_dbus::testing::PrivateBus;
use byard_dbus::{Ask, Connection, Error, Event, Fault, Message, Request, Rule, Served, Value};

use crate::run;

const LAMP: &str = "org.example.Lamp";
const XML: &str = r#"<interface name="org.example.Lamp"><property name="Level" type="u" access="readwrite"/></interface>"#;
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// A lamp with a level, that says when it changes.
fn serve_lamp(bus: &Arc<Connection>) -> Served {
    let level = AtomicU32::new(3);
    let out: Weak<Connection> = Arc::downgrade(bus);
    bus.serve(
        "/rooms/one/lamp",
        LAMP,
        XML,
        move |Request { ask, .. }| {
            let now = || Value::Uint32(level.load(Ordering::Relaxed));
            match ask {
                Ask::Method("Echo", arguments) => Ok(arguments),
                Ask::Method("Wrong", _) => Ok(vec![Value::Path("not a path".into())]),
                Ask::Get("Level") => Ok(vec![now()]),
                Ask::GetAll => Ok(vec![Value::record([("Level", now())])]),
                Ask::Set("Level", Value::Uint32(new)) => {
                    level.store(new, Ordering::Relaxed);
                    if let Some(bus) = out.upgrade() {
                        let changed = Message::signal("/rooms/one/lamp", LAMP, "Changed").arg(new);
                        let _ = bus.send(changed);
                    }
                    Ok(Vec::new())
                }
                Ask::Set("Level", _) => Err(Fault::arguments("a level is a number")),
                _ => Err(Fault::unknown()),
            }
        },
    )
    .unwrap()
}

#[test]
fn another_program_calls_an_interface() {
    run(async {
        let Some(private) = PrivateBus::start() else {
            return;
        };
        let lamp = Connection::open(&private.address()).await.unwrap();
        let bus = Connection::open(&private.address()).await.unwrap();
        let served = serve_lamp(&lamp);
        let again = lamp.serve("/rooms/one/lamp", LAMP, XML, |_| Ok(Vec::new()));
        assert!(matches!(again, Err(Error::Invalid(_))));
        let call = |interface: &str, member: &str| {
            Message::call(lamp.name(), "/rooms/one/lamp", interface, member)
        };

        let echo = call(LAMP, "Echo").arg("a").arg(Value::texts(["b", "c"]));
        let answer = bus.call(echo).await.unwrap();
        assert_eq!(answer.body, ["a".into(), Value::texts(["b", "c"])]);
        assert_eq!(answer.sender.as_deref(), Some(lamp.name()));

        let mut heard = bus
            .subscribe(Rule::new(LAMP, "Changed").sender(lamp.name()))
            .unwrap();
        assert!(matches!(heard.next().await.unwrap(), Event::Owner(Some(_))));
        let set = |value: Value| {
            call(PROPERTIES, "Set")
                .arg(LAMP)
                .arg("Level")
                .arg(value.into_variant())
        };
        bus.call(set(5_u32.into())).await.unwrap();
        let Event::Signal(signal) = heard.next().await.unwrap() else {
            panic!("something else than a signal");
        };
        assert_eq!(signal.body, [5_u32.into()]);
        let get = call(PROPERTIES, "Get").arg(LAMP).arg("Level");
        let answer = bus.call(get).await.unwrap();
        assert_eq!(answer.body, [Value::Uint32(5).into_variant()]);
        let all = bus.call(call(PROPERTIES, "GetAll").arg(LAMP)).await;
        let level = all.unwrap().body[0].get("Level").and_then(Value::as_int);
        assert_eq!(level, Some(5));

        let error = |end: &str| format!("org.freedesktop.DBus.Error.{end}");
        for (call, name) in [
            (set("x".into()), "InvalidArgs"),
            (call(LAMP, "Nothing"), "UnknownMethod"),
            (call("org.example.Other", "Echo"), "UnknownInterface"),
            (call(LAMP, "Wrong"), "Failed"),
            (
                Message::call(lamp.name(), "/rooms", LAMP, "Echo"),
                "UnknownInterface",
            ),
        ] {
            let refused = bus.call(call).await.unwrap_err();
            assert_eq!(refused.name(), Some(&*error(name)), "{refused}");
        }

        drop(served);
        let refused = bus.call(call(LAMP, "Echo")).await.unwrap_err();
        assert_eq!(refused.name(), Some(&*error("UnknownInterface")));
    });
}

#[test]
fn an_object_describes_itself_and_what_is_below() {
    run(async {
        let Some(private) = PrivateBus::start() else {
            return;
        };
        let lamp = Connection::open(&private.address()).await.unwrap();
        let bus = Connection::open(&private.address()).await.unwrap();
        let _served = serve_lamp(&lamp);
        let _other = lamp
            .serve("/rooms/two", "org.example.Room", "", |_| Ok(Vec::new()))
            .unwrap();
        let describe = async |path: &str| {
            let interface = "org.freedesktop.DBus.Introspectable";
            let call = Message::call(lamp.name(), path, interface, "Introspect");
            let answer = bus.call(call).await?;
            Ok::<_, Error>(String::from(answer.body[0].as_str().unwrap()))
        };
        let own = describe("/rooms/one/lamp").await.unwrap();
        assert!(own.contains(XML) && own.contains(PROPERTIES));
        let root = describe("/").await.unwrap();
        assert!(root.contains(r#"<node name="rooms"/>"#), "{root}");
        let rooms = describe("/rooms").await.unwrap();
        assert!(rooms.contains(r#"<node name="one"/><node name="two"/>"#));
        assert!(describe("/room").await.is_err());

        let ping = Message::call(lamp.name(), "/", "org.freedesktop.DBus.Peer", "Ping");
        bus.call(ping).await.unwrap();
    });
}

/// A caller of a program that serves nothing is told so, and does not wait
/// for its deadline.
#[test]
fn a_program_that_serves_nothing_says_so() {
    run(async {
        let Some(private) = PrivateBus::start() else {
            return;
        };
        let other = Connection::open(&private.address()).await.unwrap();
        let bus = Connection::open(&private.address()).await.unwrap();
        let call = Message::call(other.name(), "/", LAMP, "Echo").arg("x");
        let refused = bus.call(call).await.unwrap_err();
        assert!(refused.name().is_some(), "{refused:?}");
    });
}
