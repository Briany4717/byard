//! Calls and signals between two programs, over a real bus.

use std::sync::{Arc, Mutex, PoisonError};

use byard_dbus::testing::PrivateBus;
use byard_dbus::{Connection, Error, Event, Message, PATIENCE, Rule};

use crate::run;

const BUS: &str = "org.freedesktop.DBus";
const THING: &str = "org.example.Thing";

fn bus_call(member: &str) -> Message {
    Message::call(BUS, "/org/freedesktop/DBus", BUS, member)
}

fn changed(value: u32) -> Message {
    Message::signal("/thing", THING, "Changed").arg(value)
}

#[test]
fn a_call_is_answered() {
    run(async {
        let Some(private) = PrivateBus::start() else {
            return;
        };
        let bus = Connection::open(&private.address()).await.unwrap();
        assert!(bus.name().starts_with(':'));
        let names = bus.call(bus_call("ListNames")).await.unwrap();
        let names = names.body[0].items().unwrap();
        assert!(names.contains(&bus.name().into()), "{names:?}");
    });
}

#[test]
fn a_call_nobody_can_answer_is_refused_by_name() {
    run(async {
        let Some(private) = PrivateBus::start() else {
            return;
        };
        let bus = Connection::open(&private.address()).await.unwrap();
        let call = Message::call("org.example.Nobody", "/", THING, "Ask");
        let refused = bus.call(call).await.unwrap_err();
        assert_eq!(
            refused.name(),
            Some("org.freedesktop.DBus.Error.ServiceUnknown")
        );
        // The words are the bus's own: dbus-daemon has the name in them, and
        // dbus-broker does not.
        assert!(refused.to_string().contains("ServiceUnknown"));
    });
}

/// RFC-0083 §3: this crate never hears what other programs say to each other,
/// so there is no way to ask a bus for it.
#[test]
fn a_program_cannot_listen_to_others() {
    run(async {
        let Some(private) = PrivateBus::start() else {
            return;
        };
        let bus = Connection::open(&private.address()).await.unwrap();
        let monitoring = "org.freedesktop.DBus.Monitoring";
        for call in [
            Message::call(BUS, "/org/freedesktop/DBus", monitoring, "BecomeMonitor")
                .arg(byard_dbus::Value::texts([]))
                .arg(0_u32),
            // Without its interface, and to nobody in particular.
            Message {
                interface: None,
                ..bus_call("BecomeMonitor")
            },
            Message {
                destination: None,
                ..Message::call(BUS, "/", monitoring, "BecomeMonitor")
            },
            bus_call("AddMatch").arg("eavesdrop='true'"),
        ] {
            let mut sent = Message {
                destination: None,
                ..Message::call(BUS, "/", BUS, "x")
            };
            sent.member = call.member.as_deref().map(Into::into);
            assert!(matches!(bus.send(sent), Err(Error::Invalid(_))));
            let refused = bus.call(call).await;
            assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");
        }
        // And the connection is an ordinary one still.
        bus.call(bus_call("GetId")).await.unwrap();
    });
}

#[test]
fn a_hundred_signals_at_once_arrive_in_order() {
    run(async {
        let Some(private) = PrivateBus::start() else {
            return;
        };
        let sender = Connection::open(&private.address()).await.unwrap();
        let bus = Connection::open(&private.address()).await.unwrap();
        let mut one = bus.subscribe(Rule::new(THING, "Changed")).unwrap();
        let mut two = bus.subscribe(Rule::new(THING, "Changed")).unwrap();
        // Answered by the bus, so the rule before it is there.
        bus.call(bus_call("GetId")).await.unwrap();
        for nth in 0..100 {
            sender.send(changed(nth)).unwrap();
        }
        for heard in [&mut one, &mut two] {
            for nth in 0..100_u32 {
                let Event::Signal(signal) = heard.next().await.unwrap() else {
                    panic!("something else than a signal");
                };
                assert_eq!(signal.body, [nth.into()]);
                assert_eq!(signal.sender.as_deref(), Some(sender.name()));
            }
        }
        // One leaves, and the other goes on.
        drop(one);
        bus.call(bus_call("GetId")).await.unwrap();
        sender.send(changed(100)).unwrap();
        let Event::Signal(signal) = two.next().await.unwrap() else {
            panic!("something else than a signal");
        };
        assert_eq!(signal.body, [100_u32.into()]);
    });
}

#[test]
fn a_program_that_starts_ends_and_starts_again_is_seen_in_its_place() {
    run(async {
        let Some(private) = PrivateBus::start() else {
            return;
        };
        let bus = Connection::open(&private.address()).await.unwrap();
        let rule = Rule::new(THING, "Changed").sender("org.example");
        let mut heard = bus.subscribe(rule).unwrap();
        assert_eq!(heard.next().await.unwrap(), Event::Owner(None));

        // Says the same and does not have the name: sent straight to this
        // program, so that the bus does not look at any rule.
        let liar = Connection::open(&private.address()).await.unwrap();
        for value in 1..3 {
            let program = Connection::open(&private.address()).await.unwrap();
            let mut name = program.own("org.example").unwrap();
            name.next().await.unwrap();
            let Event::Owner(Some(owner)) = heard.next().await.unwrap() else {
                panic!("nobody has the name");
            };
            assert_eq!(&*owner, program.name());

            let mut lie = changed(7);
            lie.destination = Some(bus.name().into());
            liar.send(lie).unwrap();
            liar.call(bus_call("GetId")).await.unwrap();
            program.send(changed(value)).unwrap();
            let Event::Signal(signal) = heard.next().await.unwrap() else {
                panic!("something else than a signal");
            };
            assert_eq!(signal.body, [value.into()]);

            drop(name);
            drop(program);
            assert_eq!(heard.next().await.unwrap(), Event::Owner(None));
        }
    });
}

#[test]
fn a_bus_that_dies_during_a_call_ends_it_at_once() {
    run(async {
        let Some(private) = PrivateBus::start() else {
            return;
        };
        let address = private.address();
        let bus = Connection::open(&address).await.unwrap();
        let program = Connection::open(&address).await.unwrap();
        let private = Arc::new(Mutex::new(private));
        let killed = Arc::clone(&private);
        let _served = program
            .serve("/thing", THING, "", move |_| {
                // The call has come, and its answer will find no bus.
                let mut bus = killed.lock().unwrap_or_else(PoisonError::into_inner);
                bus.stop();
                Ok(Vec::new())
            })
            .unwrap();
        let mut heard = bus.watch(program.name()).unwrap();
        assert!(matches!(heard.next().await.unwrap(), Event::Owner(Some(_))));

        let call = Message::call(program.name(), "/thing", THING, "Ask");
        let answer = bus.call_within(call, PATIENCE).await;
        assert!(matches!(answer, Err(Error::Closed(_))), "{answer:?}");
        assert!(matches!(heard.next().await, Err(Error::Closed(_))));
        assert!(!bus.is_open());

        // The bus comes back, and a connection to it is a new one.
        private
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .restart();
        let again = Connection::open(&address).await.unwrap();
        again.call(bus_call("GetId")).await.unwrap();
        assert!(!bus.is_open());
    });
}

/// The connection is a task of the runtime it was opened on, and ends with it
/// instead of leaving whoever waits to wait for ever.
#[test]
fn a_connection_ends_with_its_runtime() {
    let Some(private) = PrivateBus::start() else {
        return;
    };
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let bus = runtime
        .block_on(Connection::open(&private.address()))
        .unwrap();
    let mut heard = bus.watch("org.example").unwrap();
    drop(runtime);
    run(async move {
        assert!(!bus.is_open());
        let answer = bus.call(bus_call("GetId")).await;
        assert!(matches!(answer, Err(Error::Closed(_))), "{answer:?}");
        while heard.next().await.is_ok() {}
    });
}
