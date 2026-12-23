//! The fuzz target of the reader (`fuzz/`), on stable: over its seeds, over
//! what it once failed on, and over some thousands of inputs made from them.

#[path = "../../../../fuzz/src/dbus.rs"]
mod target;

use std::fs;
use std::path::Path;

use crate::codec::Chance;

fn inputs(dir: &str) -> Vec<Vec<u8>> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fuzz")
        .join(dir);
    let mut files: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    files.sort();
    files.iter().map(|file| fs::read(file).unwrap()).collect()
}

#[test]
fn the_target_takes_its_seeds_and_what_it_once_failed_on() {
    let seeds = inputs("seeds/dbus");
    assert!(!seeds.is_empty(), "the seeds were not read");
    for input in seeds.iter().chain(&inputs("regressions")) {
        target::dbus(input);
    }
}

/// A little of what the night does, so that a reader that is plainly broken
/// fails here.
#[test]
fn the_target_takes_inputs_made_from_its_seeds() {
    let seeds = inputs("seeds/dbus");
    let mut chance = Chance::new(23);
    let mut input = Vec::new();
    for _ in 0..20_000 {
        input.clear();
        for _ in 0..=chance.below(2) {
            input.extend_from_slice(&seeds[chance.below(seeds.len())]);
        }
        for _ in 0..chance.below(6) {
            if input.is_empty() {
                break;
            }
            let at = chance.below(input.len());
            match chance.below(4) {
                0 => input[at] = chance.byte(),
                1 => input[at] ^= 1 << chance.below(8),
                2 => drop(input.remove(at)),
                _ => input.truncate(at + 1),
            }
        }
        target::dbus(&input);
    }
}
