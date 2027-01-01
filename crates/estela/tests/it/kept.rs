//! What is kept on disk: files, drafts and what goes out.

use std::path::Path;

use estela::files::{self, How, Kind, Shelf};
use estela::samples;
use estela_core::eval::Evaluator;
use estela_core::format;

use crate::common::{open, scratch};
use crate::hand::Hand;

fn names(folder: &Path) -> Vec<String> {
    let mut all: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    all.sort();
    all
}

#[test]
fn a_drawing_is_the_same_after_it_is_saved_and_opened() {
    let folder = scratch("saved");
    let mut evaluator = Evaluator::new(estela::letters());
    for (start, name) in [("wake", "wake.estela"), ("byard", "icons.toml")] {
        let document = samples::make(start);
        let path = folder.join(name);
        files::save(&path, &document, &mut evaluator).unwrap();
        let opened = files::open(&path, &mut evaluator).unwrap();
        assert!(opened.own, "{name} is saved where it was");
        assert_eq!(opened.document.boards.len(), document.boards.len());
        // Saved again it is the same to the byte.
        let was = std::fs::read(&path).unwrap();
        files::save(&path, &opened.document, &mut evaluator).unwrap();
        assert!(was == std::fs::read(&path).unwrap(), "{name}");
    }
    assert_eq!(
        names(&folder),
        ["icons.toml", "wake.estela"],
        "nothing else is left"
    );
}

#[test]
fn what_was_not_saved_is_there_the_next_time() {
    let folder = scratch("draft");
    let file = folder.join("wake.estela");
    let shelf = Shelf::at(folder);
    assert!(shelf.left().is_none());
    let document = samples::make("wake");
    shelf.draft(&document, Some(&file)).unwrap();
    drop(shelf);
    let shelf = Shelf::at(file.parent().unwrap().into());
    let (left, of) = shelf.recover().unwrap();
    assert_eq!(format::write(&left), format::write(&document));
    assert_eq!(of.as_deref(), Some(&*file));
    shelf.saved();
    assert!(shelf.left().is_none());
}

#[test]
fn running_instances_keep_and_clear_only_their_own_drafts() {
    let folder = scratch("separate-drafts");
    let first = Shelf::at(folder.clone());
    let second = Shelf::at(folder.clone());
    let observer = Shelf::at(folder);
    let a = std::path::Path::new("a.estela");
    let b = std::path::Path::new("b.estela");
    first.draft(&samples::make("wake"), Some(a)).unwrap();
    second.draft(&samples::make("byard"), Some(b)).unwrap();
    assert!(observer.left().is_none());
    first.saved();
    assert!(observer.left().is_none());
    drop(second);
    let (_, recovered) = observer.recover().unwrap();
    assert_eq!(recovered.as_deref(), Some(b));
    assert!(first.left().is_none());
    observer.saved();
    assert!(first.left().is_none());
}

#[test]
fn recovering_one_draft_leaves_the_others_available() {
    let folder = scratch("multiple-drafts");
    let a = std::path::Path::new("a.estela");
    let b = std::path::Path::new("b.estela");
    {
        let first = Shelf::at(folder.clone());
        let second = Shelf::at(folder.clone());
        first.draft(&samples::make("wake"), Some(a)).unwrap();
        second.draft(&samples::make("byard"), Some(b)).unwrap();
    }
    let shelf = Shelf::at(folder);
    let (_, first) = shelf.recover().unwrap();
    shelf.saved();
    let (_, second) = shelf.recover().unwrap();
    assert_ne!(first, second);
    assert!(matches!(first.as_deref(), Some(p) if p == a || p == b));
    assert!(matches!(second.as_deref(), Some(p) if p == a || p == b));
    shelf.saved();
    assert!(shelf.left().is_none());
}

#[test]
fn the_files_opened_before_are_those_still_there() {
    let folder = scratch("recent");
    let shelf = Shelf::at(folder.join("kept"));
    let paths = ["a", "b", "c"].map(|n| folder.join(format!("{n}.estela")));
    for path in &paths {
        std::fs::write(path, "").unwrap();
        shelf.opened(path);
    }
    shelf.opened(&paths[0]);
    let list = || -> Vec<String> { shelf.recent().into_iter().map(|r| r.name).collect() };
    assert_eq!(list(), ["a", "c", "b"]);
    std::fs::remove_file(&paths[2]).unwrap();
    assert_eq!(list(), ["a", "b"]);
}

#[test]
fn a_board_goes_out_as_each_kind() {
    let mut evaluator = Evaluator::new(estela::letters());
    let document = samples::make("wake");
    let board = document.boards.first().unwrap();
    let mut write = |kind: &str| {
        let how = How {
            kind: Kind::named(kind).unwrap(),
            ..How::default()
        };
        files::board(&document, board, how, &mut evaluator).unwrap()
    };
    assert!(write("png").starts_with(b"\x89PNG"));
    let svg = String::from_utf8(write("svg")).unwrap();
    assert!(svg.contains("<svg") && svg.trim_end().ends_with("</svg>"));
    let byld = String::from_utf8(write("byld")).unwrap();
    assert!(byld.contains("View "));
}

#[test]
fn a_family_goes_out_a_file_for_each_icon() {
    let folder = scratch("every");
    let mut evaluator = Evaluator::new(estela::letters());
    let document = samples::make("byard");
    let how = How {
        kind: Kind::Svg,
        ..How::default()
    };
    let n = files::every(&document, how, &folder, &mut evaluator).unwrap();
    assert_eq!(n, document.boards.len());
}

#[test]
fn what_follows_a_drawing_is_written_each_time_it_is_saved() {
    let parts = open("follows", "wake");
    {
        let mut i = parts.studio.lock();
        i.file = Some(scratch("follows-file").join("wake.estela"));
        let how = How {
            kind: Kind::Svg,
            ..How::default()
        };
        i.follows = Some((scratch("follows-out"), how));
    }
    let mut hand = Hand::on(parts);
    hand.key("mod+s");
    assert!(hand.look(|i| i.file.as_ref().unwrap().exists()));
    let read = |hand: &Hand| {
        hand.look(|i| {
            let folder = &i.follows.as_ref().unwrap().0;
            let out = names(folder);
            std::fs::read_to_string(folder.join(&out[0])).unwrap()
        })
    };
    let was = read(&hand);
    hand.key("r");
    hand.draw_on((200.0, 200.0), (500.0, 400.0), "");
    assert!(hand.look(|i| i.session.is_changed()));
    hand.key("mod+s");
    assert!(!hand.look(|i| i.session.is_changed()));
    assert_ne!(read(&hand), was);
}
