//! The rules of RFC-0083 §6, with a clock the tests move.

use super::*;
use crate::icons::Channels;
use crate::notifications::looks::{Pixels, Source};

const SECOND: Duration = Duration::from_secs(1);

fn arrived(app: &str, summary: &str) -> Arrived {
    Arrived {
        replaces: 0,
        tag: None,
        card: Card {
            sender: ":1.5".into(),
            app: app.into(),
            app_id: None,
            summary: summary.into(),
            body: String::new(),
            urgency: Urgency::Normal,
            category: String::new(),
            actions: Vec::new(),
            at: "2026-12-22T14:30:05".into(),
            progress: None,
            reply: None,
            default: false,
            resident: false,
        },
        looks: Looks::default(),
        lasting: Lasting::Unsaid,
        transient: false,
    }
}

/// One with a square picture of `width`, all of `shade`.
fn pictured(app: &str, width: u32, shade: u8) -> Arrived {
    let data = vec![shade; width as usize * width as usize * 4];
    let size = [width.into(), width.into(), i64::from(width) * 4];
    let pixels = Pixels::new(size, Channels::Rgba, data).unwrap();
    Arrived {
        looks: Looks {
            icon: vec![Source::Icon("icon:app".into())],
            image: vec![Source::Pixels(pixels)],
        },
        ..arrived(app, "pictured")
    }
}

fn shelf() -> (Shelf, Instant) {
    let config = NotificationsConfig::default();
    (Shelf::new(config, 6), Instant::now())
}

/// Their summaries, the newest first, with `*` after those that are fresh.
fn shown(shelf: &Shelf) -> Vec<String> {
    let rows = shelf.rows();
    let each = rows.iter().map(Row::shown).map(|mut one| {
        if one.fresh {
            one.summary.push('*');
        }
        one.summary
    });
    each.collect()
}

fn expired(id: u32) -> Vec<Closed> {
    let why = Reason::Expired;
    vec![Closed { id, why }]
}

#[test]
fn one_is_fresh_for_as_long_as_its_sender_or_the_manifest_says_and_then_stays() {
    let (mut shelf, now) = shelf();
    assert_eq!(shelf.next(), None, "nothing to wake for");
    let short = Arrived {
        lasting: Lasting::For(SECOND),
        ..arrived("a", "short")
    };
    assert_eq!(shelf.add(short, now), (7, Vec::new()));
    shelf.add(arrived("a", "unsaid"), now);
    let always = Arrived {
        lasting: Lasting::Always,
        ..arrived("a", "always")
    };
    shelf.add(always, now);
    assert_eq!(shown(&shelf), ["always*", "unsaid*", "short*"]);

    assert_eq!(shelf.next(), Some(now + SECOND));
    assert_eq!(shelf.pass(now + SECOND), []);
    assert_eq!(shown(&shelf), ["always*", "unsaid*", "short"]);
    assert_eq!(shelf.next(), Some(now + 5 * SECOND));
    assert_eq!(shelf.pass(now + 5 * SECOND), []);
    assert_eq!(shown(&shelf), ["always*", "unsaid", "short"]);
    assert_eq!(shelf.next(), None, "nothing to wake for");
}

#[test]
fn a_critical_one_stays_fresh_whatever_its_sender_asks() {
    let (mut shelf, now) = shelf();
    let mut critical = Arrived {
        lasting: Lasting::For(SECOND),
        ..arrived("a", "critical")
    };
    critical.card.urgency = Urgency::Critical;
    shelf.add(critical, now);
    assert_eq!(shelf.next(), None);
    shelf.pass(now + 100 * SECOND);
    assert_eq!(shown(&shelf), ["critical*"]);
}

#[test]
fn a_transient_one_is_over_with_its_time() {
    let (mut shelf, now) = shelf();
    let transient = Arrived {
        transient: true,
        ..arrived("a", "transient")
    };
    let (id, _) = shelf.add(transient, now);
    assert_eq!(shelf.pass(now + 4 * SECOND), []);
    assert_eq!(shelf.pass(now + 5 * SECOND), expired(id));
    assert_eq!(shelf.rows().len(), 0);
}

#[test]
fn a_held_one_does_not_age() {
    let (mut shelf, now) = shelf();
    let (id, _) = shelf.add(arrived("a", "held"), now);
    assert!(shelf.hold(id, true, now + 4 * SECOND));
    // As a pointer that goes from one part of the card to another says.
    assert!(shelf.hold(id, true, now + 5 * SECOND));
    assert_eq!(shelf.next(), None);
    shelf.pass(now + 100 * SECOND);
    assert_eq!(shown(&shelf), ["held*"]);
    // One second was left.
    assert!(shelf.hold(id, false, now + 100 * SECOND));
    assert_eq!(shelf.next(), Some(now + 101 * SECOND));
    shelf.pass(now + 101 * SECOND);
    assert_eq!(shown(&shelf), ["held"]);
    // One that is not fresh does not become so.
    assert!(shelf.hold(id, true, now + 102 * SECOND));
    assert_eq!(shown(&shelf), ["held"]);
    assert!(!shelf.hold(99, true, now), "nobody has this number");
}

#[test]
fn one_that_is_replaced_under_the_pointer_is_still_held() {
    let (mut shelf, now) = shelf();
    let (id, _) = shelf.add(arrived("a", "one"), now);
    shelf.hold(id, true, now);
    let two = Arrived {
        replaces: id,
        ..arrived("a", "two")
    };
    shelf.add(two, now + SECOND);
    assert_eq!(shelf.next(), None);
    shelf.hold(id, false, now + 9 * SECOND);
    assert_eq!(shelf.next(), Some(now + 14 * SECOND), "all of its time");
}

#[test]
fn one_that_replaces_another_keeps_its_number_and_its_place_and_is_fresh() {
    let (mut shelf, now) = shelf();
    let (first, _) = shelf.add(arrived("a", "first"), now);
    shelf.add(arrived("a", "second"), now);
    let later = now + 6 * SECOND;
    shelf.pass(later);
    assert_eq!(shown(&shelf), ["second", "first"]);
    let again = Arrived {
        replaces: first,
        ..arrived("a", "again")
    };
    assert_eq!(shelf.add(again, later), (first, Vec::new()));
    assert_eq!(shown(&shelf), ["second", "again*"]);
}

#[test]
fn a_number_nobody_has_any_more_is_answered_with_the_same() {
    let (mut shelf, now) = shelf();
    let late = Arrived {
        replaces: 40,
        ..arrived("a", "late")
    };
    assert_eq!(shelf.add(late, now).0, 40);
    // And none is given twice, nor 0.
    let mut shelf = Shelf::new(NotificationsConfig::default(), u32::MAX - 1);
    let one = Arrived {
        replaces: 1,
        ..arrived("a", "one")
    };
    shelf.add(one, now);
    assert_eq!(shelf.add(arrived("a", "last"), now).0, u32::MAX);
    assert_eq!(shelf.add(arrived("a", "over"), now).0, 2);
}

#[test]
fn a_name_replaces_among_those_of_its_program() {
    let tagged = |app, summary| Arrived {
        tag: Some("volume".into()),
        ..arrived(app, summary)
    };
    let (mut shelf, now) = shelf();
    let (id, _) = shelf.add(tagged("a", "40%"), now);
    shelf.add(tagged("b", "theirs"), now);
    assert_eq!(shelf.add(tagged("a", "50%"), now).0, id);
    assert_eq!(shown(&shelf), ["theirs*", "50%*"]);
}

#[test]
fn the_newest_are_kept_and_a_program_in_a_loop_pushes_out_its_own() {
    let config = NotificationsConfig {
        keep: 25,
        ..NotificationsConfig::default()
    };
    let now = Instant::now();
    let mut shelf = Shelf::new(config, 0);
    shelf.add(arrived("quiet", "kept"), now);
    for n in 0..20 {
        assert_eq!(shelf.add(arrived("loop", &n.to_string()), now).1, []);
    }
    assert_eq!(shelf.add(arrived("loop", "20"), now).1, expired(2));
    assert_eq!(shelf.rows().len(), 21);

    // From here on it is all of them that are too many.
    for app in ["a", "b", "c", "d"] {
        assert_eq!(shelf.add(arrived(app, "one"), now).1, []);
    }
    assert_eq!(shelf.add(arrived("e", "one"), now).1, expired(1));
    assert_eq!(shelf.rows().len(), 25);

    // The oldest one that is replaced is the newest that came.
    let again = Arrived {
        replaces: 3,
        ..arrived("loop", "again")
    };
    assert_eq!(shelf.add(again, now), (3, Vec::new()));
}

#[test]
fn one_waits_for_its_picture_and_not_for_ever() {
    let (mut shelf, now) = shelf();
    let (first, _) = shelf.add(pictured("a", 2, 1), now);
    assert_eq!(shelf.rows().len(), 0, "it comes with its picture");
    let mut looks = shelf.take_looks();
    assert!(shelf.take_looks().is_empty(), "each is given once");
    let (arrival, looks) = looks.pop().unwrap();
    shelf.looked(arrival, looks.look());
    let row = shelf.rows()[0].shown();
    assert!(row.image.unwrap().starts_with("picture:"));
    assert_eq!(row.icon, "icon:app");

    // One whose picture does not come is shown with what is known of it.
    shelf.add(pictured("a", 2, 2), now);
    let mut looks = shelf.take_looks();
    assert_eq!(shelf.next(), Some(now + PATIENCE));
    shelf.pass(now + PATIENCE);
    let row = shelf.rows()[0].shown();
    assert_eq!((row.image, row.icon.as_str()), (None, "icon:app"));
    // And has it when it does.
    let (arrival, looks) = looks.pop().unwrap();
    shelf.looked(arrival, looks.look());
    assert!(shelf.rows()[0].shown().image.is_some());

    // One found for what was replaced is not that of the new one.
    let again = Arrived {
        replaces: first,
        ..pictured("a", 2, 3)
    };
    shelf.add(again, now);
    let (arrival, looks) = shelf.take_looks().pop().unwrap();
    let last = Arrived {
        replaces: first,
        ..arrived("a", "without")
    };
    shelf.add(last, now);
    shelf.looked(arrival, looks.look());
    assert_eq!(shelf.rows()[1].shown().image, None);
}

#[test]
fn one_that_is_replaced_without_a_pause_is_still_seen() {
    let (mut shelf, now) = shelf();
    let (id, _) = shelf.add(pictured("a", 2, 0), now);
    let step = PATIENCE / 5;
    for nth in 1..5_u8 {
        let again = Arrived {
            replaces: id,
            ..pictured("a", 2, nth)
        };
        shelf.add(again, now + step * nth.into());
        shelf.pass(now + step * nth.into());
        assert!(shelf.rows().is_empty());
    }
    shelf.pass(now + PATIENCE);
    assert_eq!(shelf.rows().len(), 1);
}

#[test]
fn pictures_that_wait_have_a_limit_and_what_they_come_with_is_shown() {
    let (mut shelf, now) = shelf();
    for shade in 0..3 {
        // 4 MiB each.
        shelf.add(pictured("a", 1024, shade), now);
    }
    assert_eq!(shelf.take_looks().len(), 1, "two have no room");
    assert_eq!(shelf.rows().len(), 2, "and are shown without");
    // What is taken waits no more.
    shelf.add(pictured("a", 1024, 9), now);
    assert_eq!(shelf.take_looks().len(), 1);
}

#[test]
fn the_oldest_give_their_pictures_up_for_the_newest() {
    let (mut shelf, now) = shelf();
    for shade in [1, 1, 2, 3] {
        shelf.add(pictured("a", 1024, shade), now);
        for (arrival, looks) in shelf.take_looks() {
            shelf.looked(arrival, looks.look());
        }
    }
    // Two of 4 MiB fit in 8, and the first two were the same one.
    let has: Vec<bool> = shelf
        .rows()
        .iter()
        .map(|row| row.shown().image.is_some())
        .collect();
    assert_eq!(has, [true, true, false, false]);
}

#[test]
fn what_a_person_acted_on_is_not_what_came_since() {
    let (mut shelf, now) = shelf();
    let (id, _) = shelf.add(arrived("a", "one"), now);
    let card = Arc::clone(shelf.card(id).unwrap());
    assert!(shelf.is(id, &card));
    let coming = Arrived {
        replaces: id,
        ..pictured("a", 2, 1)
    };
    shelf.add(coming, now);
    assert_eq!(shelf.card(id).unwrap().summary, "one", "what is on screen");
    assert!(!shelf.is(id, &card), "and another is on its way");
}

#[test]
fn all_are_put_away_at_once() {
    let (mut shelf, now) = shelf();
    shelf.add(arrived("a", "one"), now);
    shelf.add(pictured("a", 2, 1), now);
    let ids: Vec<u32> = shelf
        .clear(Reason::Dismissed)
        .iter()
        .map(|closed| closed.id)
        .collect();
    assert_eq!(ids, [8, 7]);
    assert!(shelf.take_looks().is_empty());
    assert_eq!(shelf.next(), None);
    assert_eq!(shelf.close(7, Reason::Dismissed), None);
}
