//! Glowjar's budgets that are times (RFC-0077 §9): ignored in the main run,
//! where other tests share the machine, and run alone by CI's budgets step.

use std::time::{Duration, Instant};

use glowjar::canvas::PreviewHost;

use crate::canvas::{drawn, inventory_copy, show, wait};
use crate::common::ceiling;

/// How many saves are timed; their median is held to the ceiling, so a
/// stall of the machine does not fail it and a slow path does.
const SAVES: usize = 9;

/// `[glowjar] preview_redraw_ms`: from a save of `parts.byd` that changes
/// `Tile`'s padding to every preview of `Tile` drawn again with it.
#[test]
#[ignore = "a time, measured alone by CI's budgets step"]
fn a_save_redraws_its_previews_within_budget() {
    let root = inventory_copy("budget-redraw");
    let host = PreviewHost::start().unwrap();
    host.show(show(&root, "src/parts.byd"));
    let state = wait(&host, "parts.byd drew", drawn);
    let tiles: Vec<String> = state
        .cells
        .iter()
        .filter(|c| c.view == "Tile")
        .map(|c| c.id.clone())
        .collect();
    assert_eq!(tiles.len(), 8);
    let file = root.join("src/parts.byd");
    let original = std::fs::read_to_string(&file).unwrap();
    let at = original.find("View Tile(").unwrap();
    let p = at + original[at..].find("p: 16,").unwrap();
    let mut timed = Vec::with_capacity(SAVES);
    for save in 0..SAVES {
        let padding = if save % 2 == 0 { "p: 24," } else { "p: 16," };
        let text = format!(
            "{}{padding}{}",
            &original[..p],
            &original[p + "p: 16,".len()..]
        );
        let versions: Vec<u64> = tiles
            .iter()
            .map(|id| host.frame_after(id, 0).map_or(0, |s| s.version))
            .collect();
        let saved = Instant::now();
        std::fs::write(&file, text).unwrap();
        loop {
            let all = tiles
                .iter()
                .zip(&versions)
                .all(|(id, v)| host.frame_after(id, *v).is_some());
            if all {
                break;
            }
            assert!(
                saved.elapsed() < Duration::from_secs(10),
                "save {save} was not redrawn"
            );
            std::thread::sleep(Duration::from_micros(200));
        }
        timed.push(saved.elapsed());
        // Lets the watcher's last events for this save settle.
        std::thread::sleep(Duration::from_millis(100));
    }
    timed.sort();
    let measured = timed[SAVES / 2];
    let limit = ceiling("glowjar", "preview_redraw_ms");
    println!(
        "a save redrew Tile's 8 previews in {measured:?} (median of {SAVES}: {timed:?}); \
         ceiling {limit} ms"
    );
    assert!(
        measured <= Duration::from_millis(limit),
        "{measured:?} is over the {limit} ms ceiling"
    );
}
