//! The attributes: what a field shows is what it takes, and what it takes is one step.

use estela::panel::{self, Cell};
use estela::studio::Inner;
use estela::{samples, studio::Studio};
use estela_core::doc::Id;
use estela_core::format;

use crate::common::open;

fn cells(inner: &mut Inner) -> Vec<Cell> {
    let panel = panel::read(inner);
    let rows = panel.groups.into_iter().flat_map(|g| g.rows);
    rows.flat_map(|r| r.cells).collect()
}

/// Every board of a few drawings with nothing chosen, each node of it and all of them.
fn each_choice(studio: &Studio, mut see: impl FnMut(&mut Inner, &str)) {
    let some = ["Wake", "Drawing", "bell", "gear", "file", "search"];
    for start in ["wake", "byard", "drawing"] {
        let make = || {
            let mut document = samples::make(start);
            document.boards.retain(|b| some.contains(&&*b.name));
            document
        };
        for board in make().boards {
            let nodes: Vec<Id> = board.nodes.iter().map(|n| n.id).collect();
            let mut choices = vec![Vec::new()];
            choices.extend(nodes.iter().map(|id| vec![*id]));
            choices.push(nodes);
            for ids in choices {
                let mut i = studio.lock();
                i.show(make(), None);
                i.bring(board.id);
                let what = format!("{} {ids:?}", board.name);
                i.session.look(|v, _| v.choose(ids));
                see(&mut i, &what);
            }
        }
    }
}

#[test]
fn what_a_field_shows_is_what_it_takes() {
    let parts = open("fields", "drawing");
    let mut fields = 0;
    each_choice(&parts.studio, |i, what| {
        for cell in cells(i) {
            // One with several values shows none.
            if cell.shown.is_empty() {
                continue;
            }
            fields += 1;
            panel::write(i, &cell.key, &cell.shown, 0);
            let now = cells(i).into_iter().find(|c| c.key == cell.key);
            let now = now.map(|c| c.shown);
            assert_eq!(now.as_ref(), Some(&cell.shown), "{what}: {}", cell.key);
        }
    });
    assert!(fields > 200, "{fields}");
}

#[test]
fn a_number_that_is_written_is_shown_and_is_one_step() {
    let parts = open("numbers", "drawing");
    let mut fields = 0;
    each_choice(&parts.studio, |i, what| {
        for cell in cells(i) {
            let Ok(value) = cell.shown.parse::<f64>() else {
                continue;
            };
            let was = format::write(i.session.document());
            let more = estela_core::write::number(value + 1.0, 3);
            if !panel::write(i, &cell.key, &more, 0) {
                continue;
            }
            fields += 1;
            let now = format::write(i.session.document());
            let shown = cells(i).into_iter().find(|c| c.key == cell.key);
            let shown = shown.map(|c| c.shown).unwrap_or_default();
            // Some have an end they do not go past.
            if now != was && shown != cell.shown {
                assert_eq!(shown, more, "{what}: {}", cell.key);
                assert!(i.run("undo"), "{what}: {}", cell.key);
                let back = format::write(i.session.document());
                assert!(back == was, "{what}: {} is not one step", cell.key);
            }
        }
    });
    assert!(fields > 200, "{fields}");
}

#[test]
fn a_drag_over_a_number_is_one_step() {
    let parts = open("scrub", "wake");
    let mut i = parts.studio.lock();
    let id = i.session.board().unwrap().nodes[1].id;
    i.session.look(|v, _| v.choose(vec![id]));
    let was = format::write(i.session.document());
    for value in ["10", "20", "35"] {
        assert!(panel::write(&mut i, "x", value, 7));
    }
    let x = cells(&mut i).into_iter().find(|c| c.key == "x").unwrap();
    assert_eq!(x.shown, "35");
    i.run("undo");
    assert_eq!(format::write(i.session.document()), was);
}
