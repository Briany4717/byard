//! Every command, on every kind of thing: it can be taken back whole, and what it
//! makes is kept whole in a file.

use estela::{commands, samples};
use estela_core::doc::Id;
use estela_core::format;

use crate::common::open;

/// What is chosen when a command is run.
#[derive(Debug, Clone, Copy)]
enum Chosen {
    Nothing,
    One(usize),
    All,
}

#[test]
fn every_command_is_taken_back_whole_and_kept_whole() {
    let ids: Vec<String> = {
        let parts = open("commands-all", "wake");
        let i = parts.studio.lock();
        commands::rows(&i, false)
            .into_iter()
            .map(|c| c.id)
            .collect()
    };
    let edits = ids
        .iter()
        .filter(|id| !id.starts_with("window.") && !["undo", "redo"].contains(&id.as_str()));
    let parts = open("commands", "wake");
    let mut did = 0;
    for id in edits {
        for start in ["wake", "byard", "drawing"] {
            for chosen in [Chosen::Nothing, Chosen::One(0), Chosen::One(3), Chosen::All] {
                let mut i = parts.studio.lock();
                let mut document = samples::make(start);
                // An icon with a line and a drop, and one beside it.
                document
                    .boards
                    .retain(|b| ["Wake", "Drawing", "bell", "heart"].contains(&&*b.name));
                i.show(document, None);
                let nodes: Vec<Id> = i
                    .session
                    .board()
                    .map(|b| b.nodes.iter().map(|n| n.id).collect())
                    .unwrap_or_default();
                let ids = match chosen {
                    Chosen::Nothing => Vec::new(),
                    Chosen::One(at) => nodes.get(at).copied().into_iter().collect(),
                    Chosen::All => nodes,
                };
                i.session.look(|v, _| v.choose(ids));
                let was = format::write(i.session.document());
                if !i.run(id) {
                    continue;
                }
                did += 1;
                let what = format!("{id} on {start}, {chosen:?}");
                let now = format::write(i.session.document());
                let (back, told) = format::read(&now).unwrap_or_else(|e| panic!("{what}: {e}"));
                assert_eq!(told, Vec::<String>::new(), "{what}");
                assert_eq!(format::write(&back), now, "{what}: another after a file");
                // One step of the hand is one step back.
                if now != was {
                    i.run("undo");
                    let undone = format::write(i.session.document());
                    assert_eq!(undone, was, "{what}: not taken back");
                    i.run("redo");
                    let again = format::write(i.session.document());
                    assert_eq!(again, now, "{what}: not done again");
                }
            }
        }
    }
    assert!(did > 500, "{did}");
}
