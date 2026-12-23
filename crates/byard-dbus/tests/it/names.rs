//! Names asked for, given, taken and followed.

use byard_dbus::testing::PrivateBus;
use byard_dbus::{Connection, Error, Event, Ownership};

use crate::run;

const NAME: &str = "org.example.Tray";

#[test]
fn a_name_another_has_is_waited_for() {
    run(async {
        let Some(private) = PrivateBus::start() else {
            return;
        };
        let first = Connection::open(&private.address()).await.unwrap();
        let second = Connection::open(&private.address()).await.unwrap();
        let mut has = first.own(NAME).unwrap();
        assert_eq!(has.next().await.unwrap(), Ownership::Owned);
        let mut waits = second.own(NAME).unwrap();
        assert_eq!(waits.next().await.unwrap(), Ownership::Waiting);

        // Who has it is what `watch` says.
        let mut watched = second.watch(NAME).unwrap();
        let owner = |bus: &Connection| Event::Owner(Some(bus.name().into()));
        assert_eq!(watched.next().await.unwrap(), owner(&first));

        drop(has);
        assert_eq!(waits.next().await.unwrap(), Ownership::Owned);
        assert_eq!(watched.next().await.unwrap(), owner(&second));
        drop(waits);
        assert_eq!(watched.next().await.unwrap(), Event::Owner(None));
    });
}

#[test]
fn a_program_that_ends_gives_its_names_up() {
    run(async {
        let Some(private) = PrivateBus::start() else {
            return;
        };
        let first = Connection::open(&private.address()).await.unwrap();
        let second = Connection::open(&private.address()).await.unwrap();
        let mut has = first.own(NAME).unwrap();
        assert_eq!(has.next().await.unwrap(), Ownership::Owned);
        let mut watched = second.watch(first.name()).unwrap();
        assert!(matches!(
            watched.next().await.unwrap(),
            Event::Owner(Some(_))
        ));
        drop(has);
        drop(first);
        assert_eq!(watched.next().await.unwrap(), Event::Owner(None));
    });
}

#[test]
fn a_name_can_be_refused_and_replaced() {
    run(async {
        let Some(private) = PrivateBus::start() else {
            return;
        };
        let first = Connection::open(&private.address()).await.unwrap();
        let second = Connection::open(&private.address()).await.unwrap();
        let mut has = first.own_replaceable(NAME).unwrap();
        assert_eq!(has.next().await.unwrap(), Ownership::Owned);

        let mut refused = second.own_now(NAME).unwrap();
        assert_eq!(refused.next().await.unwrap(), Ownership::Refused);
        drop(refused);

        let mut takes = second.own_replacing(NAME).unwrap();
        assert_eq!(takes.next().await.unwrap(), Ownership::Owned);
        assert_eq!(has.next().await.unwrap(), Ownership::Waiting);
        drop(takes);
        assert_eq!(has.next().await.unwrap(), Ownership::Owned);
    });
}

/// What the bus says about the first request is not taken for the second's.
#[test]
fn a_name_given_up_can_be_asked_for_again_at_once() {
    run(async {
        let Some(private) = PrivateBus::start() else {
            return;
        };
        let bus = Connection::open(&private.address()).await.unwrap();
        for _ in 0..20 {
            drop(bus.own(NAME).unwrap());
        }
        let mut has = bus.own(NAME).unwrap();
        assert_eq!(has.next().await.unwrap(), Ownership::Owned);
        assert!(matches!(bus.own(NAME), Err(Error::Invalid(_))));
        // Something the bus says later, so that nothing about the name is on
        // its way.
        let mut watched = bus.watch(NAME).unwrap();
        assert!(matches!(
            watched.next().await.unwrap(),
            Event::Owner(Some(_))
        ));
        tokio::select! {
            biased;
            more = has.next() => panic!("{more:?}"),
            () = std::future::ready(()) => {}
        }
    });
}

#[test]
fn what_is_not_a_name_is_not_asked_for() {
    run(async {
        let Some(private) = PrivateBus::start() else {
            return;
        };
        let bus = Connection::open(&private.address()).await.unwrap();
        for name in ["", "tray", ":1.1", "org.freedesktop.DBus", "a..b"] {
            assert!(matches!(bus.own(name), Err(Error::Invalid(_))), "{name}");
        }
        assert!(matches!(bus.watch("a..b"), Err(Error::Invalid(_))));
    });
}
