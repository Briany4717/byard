//! What the D-Bus target does with one input, as a plain function.
//!
//! In a file of its own because it is Linux's: the crate it is about is empty
//! elsewhere. `cargo fuzz` runs it on inputs it makes up
//! (`fuzz/fuzz_targets/dbus.rs`), and the crate's own tests on stable, over
//! the seeds in `fuzz/seeds/dbus` (`crates/byard-dbus/tests/it/fuzzed.rs`).

use byard_dbus::testing::framed;
use byard_dbus::{Kind, Limits, Malformed, Message, Order};

/// Longer inputs are skipped, as by the other targets.
const MAX_LEN: usize = 8 * 1024;

/// Any program of the session can send any bytes. Reading them ends, keeps no
/// more than was asked for, and gives the same messages however they were cut
/// on their way; and what was read can be written, in both byte orders, and
/// reads back the same.
pub fn dbus(data: &[u8]) {
    if data.len() > MAX_LEN {
        return;
    }
    let mut rest = data;
    let mut read = Vec::new();
    let mut whole = true;
    loop {
        match Message::read(rest, Limits::CONNECTION) {
            Ok(Some((message, size))) => {
                assert!(size > 0 && size <= rest.len(), "a message of {size} bytes");
                rest = &rest[size..];
                read.push(message);
            }
            Ok(None) => break,
            Err(why) => {
                whole = why == Malformed::TooLarge;
                break;
            }
        }
    }

    for message in read.iter().filter(|message| message.kind != Kind::Unknown) {
        write_and_read(message);
    }

    // The first byte says how the rest was cut.
    let step = data.first().map_or(1, |&first| usize::from(first));
    for step in [step, data.len()] {
        let (framed, went_on) = framed(data, step);
        assert!(
            framed.len() >= read.len(),
            "cut in {step}: {framed:?} is not {read:?}"
        );
        for (cut, message) in framed.iter().zip(&read) {
            assert!(
                same(cut, message),
                "cut in {step}: {cut:?} is not {message:?}"
            );
        }
        // What is too large to be read is passed over there, so more may
        // follow; what is broken is broken in both.
        assert!(whole || !went_on, "cut in {step}: what is broken went on");
    }
}

fn write_and_read(message: &Message) {
    for order in [Order::Little, Order::Big] {
        let mut bytes = Vec::new();
        if let Err(why) = message.write(order, &mut bytes) {
            panic!("{message:?} was read and cannot be written: {why}");
        }
        match Message::read(&bytes, Limits::SPECIFICATION) {
            Ok(Some((again, size))) => {
                assert_eq!(size, bytes.len());
                assert!(same(&again, message), "{again:?} is not {message:?}");
            }
            other => panic!("{message:?} was written and does not read: {other:?}"),
        }
    }
}

/// Whether two messages are one. By what they print, since a number that is
/// not a number is not equal to itself.
fn same(one: &Message, other: &Message) -> bool {
    one == other || format!("{one:?}") == format!("{other:?}")
}
