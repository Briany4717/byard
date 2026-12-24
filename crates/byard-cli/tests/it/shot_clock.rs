//! `--now` fixes the clock a shot reads, so a picture of a program that shows the
//! time is the same whenever it is taken.

use crate::example::{byard, dir, tree};

const NOON: [&str; 2] = ["--now", "2026-11-05T09:00:00"];

/// The tree of the `data` example's clock, after a press on "Stamp".
fn stamped(flags: &[&str]) -> String {
    let view = ["--view", "Clock", "--size", "440x560", "--tap", "260,240"];
    tree(&dir("data"), &[&view[..], flags].concat())
}

#[test]
fn a_shot_with_now_shows_that_time_and_a_press_stamps_it() {
    let shown = stamped(&NOON);
    // `on mount` wrote the fixed time, and `every 1s` ticked once before the shot
    // settled, on the shot's own clock.
    assert!(shown.contains("Label \"09:00:01\""), "{shown}");
    assert!(shown.contains("Label \"Thursday 5 November\""), "{shown}");
    assert!(shown.contains("\"Stamped 2026-11-05T09:00:00\""), "{shown}");
    assert_eq!(shown, stamped(&NOON), "the same command, the same picture");
}

#[test]
fn a_shot_without_now_reads_the_real_clock() {
    let shown = stamped(&[]);
    assert!(shown.contains("\"Stamped 20"), "{shown}");
    assert!(!shown.contains("2026-11-05T09:00:00"), "{shown}");
}

#[test]
fn a_now_that_is_not_a_date_is_refused_before_anything_is_drawn() {
    let project = dir("data");
    let (ok, said) = byard(&[
        "shot".as_ref(),
        project.as_os_str(),
        "--now".as_ref(),
        "tomorrow".as_ref(),
    ]);
    assert!(!ok);
    assert!(
        said.contains("--now") && said.contains("2026-11-05T09:00:00"),
        "{said}"
    );
}
