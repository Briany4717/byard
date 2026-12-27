//! Watching the open file for external disk changes.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use estela::{Estela, Parts, files, samples};
use estela_core::eval::Evaluator;
use estela_core::format;

use crate::common::scratch;
use crate::hand::Hand;

/// Wait until the platform watcher has had a moment to attach.
const ATTACH: Duration = Duration::from_millis(120);

/// How long to wait for a debounced watcher event on a busy machine.
const WAIT: Duration = Duration::from_secs(5);

fn doc_with_board_name(name: &str) -> estela_core::doc::Document {
    let mut doc = samples::make("wake");
    let first = doc.boards.first().map_or(0, |b| b.id);
    if let Some(board) = doc.board_mut(first) {
        board.name = name.into();
    }
    doc
}

fn write_doc(path: &Path, name: &str) {
    let doc = doc_with_board_name(name);
    let text = format::write(&doc);
    std::fs::write(path, text.as_bytes()).unwrap();
}

fn open_file(test_name: &str, file_name: &str, board_name: &str) -> (std::path::PathBuf, Hand) {
    let folder = scratch(test_name);
    let path = folder.join(file_name);
    write_doc(&path, board_name);

    let parts = Parts::new(folder.join("data"));
    let estela = Estela::new(
        Arc::clone(&parts.studio),
        Arc::clone(&parts.workshop),
        Arc::clone(&parts.shelf),
        Box::new(byard_core::clipboard::MemoryClipboard::new()),
    );
    estela.open_path(&path).unwrap();

    let mut hand = Hand::on(parts);
    std::thread::sleep(ATTACH);
    hand.step(&[]);
    (path, hand)
}

fn wait_until(hand: &mut Hand, check: impl Fn(&estela::studio::Inner) -> bool) {
    let started = Instant::now();
    loop {
        hand.rest();
        if hand.look(&check) {
            return;
        }
        assert!(started.elapsed() < WAIT, "watcher did not react in time");
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn board_name(hand: &Hand) -> String {
    hand.look(|i| {
        let name = i.session.board().unwrap().name.as_str();
        let mut out = String::with_capacity(name.len());
        out.push_str(name);
        out
    })
}

#[test]
fn reloads_when_file_changes_with_nothing_unsaved_and_undo_restores() {
    let (path, mut hand) = open_file("watch-clean", "drawing.estela", "Before");
    assert_eq!(board_name(&hand), "Before");
    assert!(!hand.look(|i| i.session.is_changed()));

    write_doc(&path, "After");
    wait_until(&mut hand, |i| {
        i.session.board().is_some_and(|b| b.name == "After")
    });

    assert_eq!(board_name(&hand), "After");
    assert!(!hand.look(|i| i.session.is_changed()));
    assert!(hand.look(|i| i.pending_disk.is_none()));

    hand.key("mod+z");
    assert_eq!(board_name(&hand), "Before");
    assert!(hand.look(|i| i.session.is_changed()));
}

#[test]
fn prompts_on_unsaved_edits_and_supports_keep_mine_and_use_the_file() {
    let (path, mut hand) = open_file("watch-conflict", "drawing.estela", "Original");

    hand.parts.studio.change(|i| {
        i.session.edit("Rename", "", |d, v, _| {
            if let Some(board) = d.board_mut(v.board) {
                board.name = "Mine".into();
            }
        });
    });
    hand.rest();
    assert!(hand.look(|i| i.session.is_changed()));
    assert_eq!(board_name(&hand), "Mine");

    write_doc(&path, "Disk One");
    wait_until(&mut hand, |i| i.pending_disk.is_some());
    assert_eq!(board_name(&hand), "Mine");

    hand.tap("Keep mine");
    assert!(hand.look(|i| i.pending_disk.is_none()));
    assert_eq!(board_name(&hand), "Mine");
    assert!(hand.look(|i| i.session.is_changed()));

    // Wait past debounce to confirm Keep mine does not re-prompt for Disk One.
    std::thread::sleep(Duration::from_millis(250));
    hand.rest();
    assert!(hand.look(|i| i.pending_disk.is_none()));

    write_doc(&path, "Disk Two");
    wait_until(&mut hand, |i| i.pending_disk.is_some());
    assert_eq!(board_name(&hand), "Mine");

    hand.tap("Use the file");
    assert!(hand.look(|i| i.pending_disk.is_none()));
    assert_eq!(board_name(&hand), "Disk Two");
    assert!(!hand.look(|i| i.session.is_changed()));

    hand.key("mod+z");
    assert_eq!(board_name(&hand), "Mine");
    assert!(hand.look(|i| i.session.is_changed()));
}

#[test]
fn own_save_is_ignored() {
    let (_path, mut hand) = open_file("watch-own-save", "drawing.estela", "Start");

    hand.parts.studio.change(|i| {
        i.session.edit("Rename", "", |d, v, _| {
            if let Some(board) = d.board_mut(v.board) {
                board.name = "Saved".into();
            }
        });
    });
    hand.rest();
    assert!(hand.look(|i| i.session.is_changed()));

    hand.key("mod+s");
    assert!(!hand.look(|i| i.session.is_changed()));

    std::thread::sleep(Duration::from_millis(300));
    hand.rest();

    assert_eq!(board_name(&hand), "Saved");
    assert!(!hand.look(|i| i.session.is_changed()));
    assert!(hand.look(|i| i.pending_disk.is_none()));
    assert_eq!(
        hand.look(|i| {
            i.session.can_undo().map(|s| {
                let mut out = String::with_capacity(s.len());
                out.push_str(s);
                out
            })
        })
        .as_deref(),
        Some("Rename")
    );
}

#[test]
fn atomic_delete_and_recreate_is_detected() {
    let (path, mut hand) = open_file("watch-atomic", "drawing.estela", "Initial");
    let temp = path.with_extension("estela.tmp");

    let mut evaluator = Evaluator::new(estela::letters());
    let doc = doc_with_board_name("Atomic");
    files::save(&temp, &doc, &mut evaluator).unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::rename(&temp, &path).unwrap();

    wait_until(&mut hand, |i| {
        i.session.board().is_some_and(|b| b.name == "Atomic")
    });
    assert_eq!(board_name(&hand), "Atomic");
    assert!(!hand.look(|i| i.session.is_changed()));
}
