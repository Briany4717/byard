//! A bus that says nothing, too much, or nonsense.

use std::time::Duration;

use byard_dbus::{Connection, Error, Event, Kind, Message, Rule, Value};

use crate::run;
use crate::stand_in::StandIn;

const SHORT: Duration = Duration::from_millis(20);

fn question() -> Message {
    Message::call("org.example", "/", "org.example.Thing", "Ask")
}

fn signal(value: impl Into<Value>) -> Message {
    Message::signal("/", "org.example.Thing", "Changed").arg(value)
}

/// The body of the next signal, a text.
fn text(event: Event) -> String {
    let Event::Signal(signal) = event else {
        panic!("{event:?} is not a signal");
    };
    signal.body[0].as_str().unwrap().into()
}

#[test]
fn a_peer_that_says_nothing_costs_a_deadline_and_no_more() {
    run(async {
        let stand_in = StandIn::new();
        let (bus, mut far) = stand_in.connect().await;

        let (answer, late) = tokio::join!(bus.call_within(question(), SHORT), far.read());
        assert!(matches!(answer, Err(Error::TimedOut)), "{answer:?}");

        // Its answer comes when nobody waits any more, and is nobody else's.
        let (answer, ()) = tokio::join!(bus.call(question()), async {
            far.answer(late, |late| late.arg("late")).await;
            let call = far.read().await;
            far.answer(call, |answer| answer.arg("in time")).await;
        });
        assert_eq!(answer.unwrap().body, ["in time".into()]);
    });
}

#[test]
fn a_bus_that_lets_nobody_in_costs_a_deadline() {
    run(async {
        // Listens, and never accepts.
        let stand_in = StandIn::new();
        let opened = Connection::open(&stand_in.address()).await;
        assert!(matches!(opened, Err(Error::TimedOut)), "{opened:?}");
    });
}

#[test]
fn a_bus_that_refuses_says_why() {
    run(async {
        let stand_in = StandIn::new();
        let address = stand_in.address();
        let (opened, ()) = tokio::join!(Connection::open(&address), async {
            let mut far = stand_in.accept_raw().await;
            // With the user's number, and then by the socket alone.
            assert!(far.line().await.starts_with("\0AUTH EXTERNAL 3"));
            far.write(b"REJECTED EXTERNAL\r\n").await;
            assert_eq!(far.line().await, "AUTH EXTERNAL");
            far.write(b"DATA\r\n").await;
            assert_eq!(far.line().await, "DATA");
            far.write(b"REJECTED EXTERNAL\r\n").await;
            far.closed().await;
        });
        assert!(matches!(opened, Err(Error::NoBus(_))), "{opened:?}");
    });
}

#[test]
fn the_first_address_that_answers_is_used() {
    run(async {
        let stand_in = StandIn::new();
        let addresses = format!(
            "tcp:host=localhost,port=1;unix:path=/nowhere/bus;{}",
            stand_in.address()
        );
        let (bus, ()) = tokio::join!(Connection::open(&addresses), async {
            let mut far = stand_in.accept().await;
            let hello = far.read().await;
            far.answer(hello, |answer| answer.arg(":1.1")).await;
        });
        assert_eq!(bus.unwrap().name(), ":1.1");

        let nowhere = Connection::open("unix:path=/nowhere/bus").await;
        assert!(matches!(nowhere, Err(Error::NoBus(_))), "{nowhere:?}");
    });
}

#[test]
fn what_is_not_a_message_ends_the_connection_and_every_wait() {
    run(async {
        let stand_in = StandIn::new();
        let (bus, mut far) = stand_in.connect().await;
        let mut heard = bus
            .subscribe(Rule::new("org.example.Thing", "Changed"))
            .unwrap();
        let mut owned = bus.own("org.example").unwrap();
        let (answer, ()) = tokio::join!(bus.call(question()), async {
            while far.read().await.member.as_deref() != Some("Ask") {}
            far.send(signal("whole")).await;
            far.write(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
            far.closed().await;
        });
        assert!(matches!(answer, Err(Error::Closed(_))), "{answer:?}");
        // What came before is still there to be read.
        assert_eq!(text(heard.next().await.unwrap()), "whole");
        assert!(matches!(heard.next().await, Err(Error::Closed(_))));
        assert!(matches!(owned.next().await, Err(Error::Closed(_))));
        assert!(!bus.is_open());
        assert!(matches!(bus.call(question()).await, Err(Error::Closed(_))));
        assert!(matches!(bus.send(signal("x")), Err(Error::Closed(_))));
        assert!(matches!(bus.watch("org.example"), Err(Error::Closed(_))));
    });
}

/// A length the specification does not allow is refused from the header: this
/// would otherwise be a wait for 4 GiB.
#[test]
fn a_message_longer_than_any_may_be_ends_the_connection() {
    run(async {
        let stand_in = StandIn::new();
        let (bus, mut far) = stand_in.connect().await;
        let mut heard = bus
            .subscribe(Rule::new("org.example.Thing", "Changed"))
            .unwrap();
        let mut bytes = far.bytes(signal("x"));
        bytes[4..8].fill(0xff);
        far.write(&bytes).await;
        far.closed().await;
        assert!(matches!(heard.next().await, Err(Error::Closed(_))));
    });
}

#[test]
fn a_message_too_large_to_keep_is_said_and_the_next_is_read() {
    run(async {
        let stand_in = StandIn::new();
        let (bus, mut far) = stand_in.connect().await;
        let mut heard = bus
            .subscribe(Rule::new("org.example.Thing", "Changed"))
            .unwrap();
        let large = || Value::Bytes(vec![7; (16 << 20) + 1]);

        far.send(signal(large())).await;
        far.send(signal("small")).await;
        assert_eq!(heard.next().await.unwrap(), Event::Missed);
        assert_eq!(text(heard.next().await.unwrap()), "small");

        // Few bytes that would be many values are as large.
        let many = vec![Value::Struct(vec![Value::Byte(1)]); (1 << 18) + 1];
        far.send(signal(Value::array("(y)", many))).await;
        assert_eq!(heard.next().await.unwrap(), Event::Missed);

        // One nobody listens to is not even that.
        far.send(Message {
            member: Some("Other".into()),
            ..signal(large())
        })
        .await;
        let (answer, ()) = tokio::join!(bus.call(question()), async {
            let call = loop {
                let call = far.read().await;
                if call.member.as_deref() == Some("Ask") {
                    break call;
                }
            };
            far.answer(call, |answer| answer.arg(large())).await;
        });
        assert!(matches!(answer, Err(Error::TooLarge)), "{answer:?}");
        assert!(bus.is_open());
    });
}

/// The specification: a kind of message or a header field that is not known is
/// left alone.
#[test]
fn a_kind_of_message_of_tomorrow_is_ignored() {
    run(async {
        let stand_in = StandIn::new();
        let (bus, mut far) = stand_in.connect().await;
        let mut heard = bus
            .subscribe(Rule::new("org.example.Thing", "Changed"))
            .unwrap();
        let mut bytes = far.bytes(signal("tomorrow's"));
        bytes[1] = 9;
        far.write(&bytes).await;
        far.send(signal("today's")).await;
        assert_eq!(text(heard.next().await.unwrap()), "today's");
    });
}

#[test]
fn a_message_that_comes_byte_by_byte_is_the_same() {
    run(async {
        let stand_in = StandIn::new();
        let (bus, mut far) = stand_in.connect().await;
        let mut heard = bus
            .subscribe(Rule::new("org.example.Thing", "Changed"))
            .unwrap();
        let mut bytes = far.bytes(signal("one"));
        bytes.extend(far.bytes(signal("two")));
        for byte in bytes {
            far.write(&[byte]).await;
        }
        assert_eq!(text(heard.next().await.unwrap()), "one");
        assert_eq!(text(heard.next().await.unwrap()), "two");
    });
}

#[test]
fn two_users_of_a_signal_are_one_rule() {
    run(async {
        let stand_in = StandIn::new();
        let (bus, mut far) = stand_in.connect().await;
        let rule = || Rule::new("org.example.Thing", "Changed").path("/");
        let mut one = bus.subscribe(rule()).unwrap();
        let mut two = bus.subscribe(rule()).unwrap();
        far.send(signal("x")).await;
        assert_eq!(text(one.next().await.unwrap()), "x");
        assert_eq!(text(two.next().await.unwrap()), "x");
        drop(one);
        far.send(signal("y")).await;
        assert_eq!(text(two.next().await.unwrap()), "y");
        drop(two);
        // Something after all of it, to know when it has all been read.
        let (_, said) = tokio::join!(bus.call_within(question(), SHORT), async {
            let mut said = Vec::new();
            loop {
                let call = far.read().await;
                let member = call.member.unwrap();
                if member == "Ask" {
                    return said;
                }
                said.push((member, call.body));
            }
        });
        let text = "type='signal',interface='org.example.Thing',member='Changed',path='/'";
        assert_eq!(
            said,
            [
                ("AddMatch".into(), vec![text.into()]),
                ("RemoveMatch".into(), vec![text.into()]),
            ]
        );
    });
}

#[test]
fn a_rule_the_bus_refuses_ends_its_subscription_and_no_other() {
    run(async {
        let stand_in = StandIn::new();
        let (bus, mut far) = stand_in.connect().await;
        let mut refused = bus
            .subscribe(Rule::new("org.example.Thing", "Changed"))
            .unwrap();
        let mut kept = bus
            .subscribe(Rule::new("org.example.Thing", "Changed").path("/"))
            .unwrap();
        let add = far.read().await;
        let limit = "org.freedesktop.DBus.Error.LimitsExceeded";
        far.send(add.into_refusal(limit, "too many rules")).await;
        assert!(matches!(refused.next().await, Err(Error::Closed(_))));
        far.send(signal("x")).await;
        assert_eq!(text(kept.next().await.unwrap()), "x");
    });
}

/// Nobody reads for a while, and what is left says that something is lost
/// instead of growing for ever.
#[test]
fn a_reader_that_falls_behind_is_told() {
    run(async {
        let stand_in = StandIn::new();
        let (bus, mut far) = stand_in.connect().await;
        let rule = Rule::new("org.example.Thing", "Changed").sender("org.example");
        let mut heard = bus.subscribe(rule).unwrap();
        loop {
            let call = far.read().await;
            if call.member.as_deref() == Some("GetNameOwner") {
                far.answer(call, |answer| answer.arg(":1.9")).await;
                break;
            }
        }
        for nth in 0..3000_u32 {
            let one = Message {
                sender: Some(":1.9".into()),
                ..signal(nth)
            };
            far.send(one).await;
        }
        // Answered after all of them, so they have all been taken.
        let (answer, ()) = tokio::join!(bus.call(question()), async {
            while {
                let call = far.read().await;
                let asked = call.member.as_deref() == Some("Ask");
                if asked {
                    far.answer(call, |answer| answer).await;
                }
                !asked
            } {}
        });
        answer.unwrap();

        assert_eq!(heard.next().await.unwrap(), Event::Missed);
        let owner = Event::Owner(Some(":1.9".into()));
        assert_eq!(heard.next().await.unwrap(), owner);
        let mut last = None;
        while last != Some(2999) {
            let Event::Signal(signal) = heard.next().await.unwrap() else {
                panic!("only signals are left");
            };
            let nth = signal.body[0].as_int();
            assert!(last.is_none() || nth == last.map(|last| last + 1));
            last = nth;
        }
    });
}

#[test]
fn a_bus_that_reads_nothing_is_said_and_not_filled() {
    run(async {
        let stand_in = StandIn::new();
        let (bus, mut far) = stand_in.connect().await;
        let mut sent = 0;
        let end = loop {
            match bus.send(signal(Value::Bytes(vec![7; 1 << 20]))) {
                Ok(()) => sent += 1,
                Err(end) => break end,
            }
            assert!(sent < 64, "nothing stops it");
        };
        assert!(matches!(end, Error::Busy), "{end:?}");
        // Once it reads, all of it is there and the connection goes on.
        for _ in 0..sent {
            assert_eq!(far.read().await.kind, Kind::Signal);
        }
        bus.send(signal("again")).unwrap();
        assert_eq!(far.read().await.body, ["again".into()]);
    });
}

#[test]
fn a_connection_nobody_has_is_closed_after_what_it_had_to_say() {
    run(async {
        let stand_in = StandIn::new();
        let (bus, mut far) = stand_in.connect().await;
        bus.send(signal("goodbye")).unwrap();
        drop(bus);
        assert_eq!(far.read().await.body, ["goodbye".into()]);
        far.closed().await;
    });
}
