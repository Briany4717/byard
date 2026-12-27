//! A picture under the board, to trace: how it is read, where it goes, what a hand does
//! with it and that it comes out in nothing.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use byard::Shot;
use estela::files::{self, How, Kind};
use estela::trace::{self, MOST};
use estela::{Estela, Parts, panel};
use estela_core::doc::{Board, Document, Trace};
use estela_core::eval::Evaluator;
use estela_core::paint::{Ink, Paint, Rgba};
use image::RgbaImage;
use kurbo::{Rect, Size};

use crate::common::{open, scratch, shot};
use crate::hand::Hand;

/// A picture of one colour at `path`, which says how it is written.
fn picture(path: &Path, (w, h): (u32, u32), color: [u8; 4]) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let whole = RgbaImage::from_pixel(w, h, image::Rgba(color));
    if path.extension().is_some_and(|e| e == "png") {
        whole.save(path).unwrap();
    } else {
        image::DynamicImage::from(whole)
            .into_rgb8()
            .save(path)
            .unwrap();
    }
    path.into()
}

fn controller(parts: &Parts) -> Estela {
    Estela::new(
        Arc::clone(&parts.studio),
        Arc::clone(&parts.workshop),
        Arc::clone(&parts.shelf),
        Box::new(byard_core::clipboard::MemoryClipboard::new()),
    )
}

/// An empty drawing with the picture at `path` under it.
fn traced(name: &str, path: &Path) -> Parts {
    let parts = open(name, "blank");
    let size = trace::size(path).unwrap();
    parts.studio.change(|i| i.set_trace(path, size)).unwrap();
    parts
}

fn of<T>(parts: &Parts, read: impl FnOnce(&Trace) -> T) -> T {
    let i = parts.studio.lock();
    read(i.session.board().unwrap().trace.as_ref().unwrap())
}

#[test]
fn a_picture_is_read_once_no_larger_than_a_window_and_the_right_way_up() {
    let dir = scratch("trace-read");
    let large = picture(&dir.join("large.png"), (4000, 1000), [9, 8, 7, 255]);
    assert_eq!(trace::size(&large), Ok(Size::new(4000.0, 1000.0)));
    let read = trace::read(&large).unwrap();
    assert_eq!(read.size, (MOST, MOST / 4));
    assert_eq!(read.bytes.len(), (MOST * MOST / 4 * 4) as usize);
    let small = picture(&dir.join("small.webp"), (30, 20), [9, 8, 7, 255]);
    assert_eq!(trace::read(&small).unwrap().size, (30, 20));

    // A photograph of a phone that was held upright: lying down, and which way is up.
    let photo = picture(&dir.join("photo.jpg"), (80, 40), [200, 20, 20, 255]);
    let mut bytes = std::fs::read(&photo).unwrap();
    let turned =
        b"\xFF\xE1\0\x22Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
    bytes.splice(2..2, turned.iter().copied());
    std::fs::write(&photo, bytes).unwrap();
    assert_eq!(trace::size(&photo), Ok(Size::new(40.0, 80.0)));
    assert_eq!(trace::read(&photo).unwrap().size, (40, 80));

    let why = trace::read(&dir.join("gone.png")).unwrap_err();
    assert!(
        why.contains("is not there") && why.contains("gone.png"),
        "{why}"
    );
    std::fs::write(dir.join("words.png"), "not a picture").unwrap();
    assert!(trace::size(&dir.join("words.png")).is_err());
}

#[test]
fn it_goes_in_the_middle_whole_and_no_larger_than_it_is() {
    let board = Size::new(200.0, 100.0);
    let fitted = |w, h| trace::fitted(Size::new(w, h), board);
    assert_eq!(fitted(400.0, 100.0), Rect::new(0.0, 25.0, 200.0, 75.0));
    assert_eq!(fitted(20.0, 10.0), Rect::new(90.0, 45.0, 110.0, 55.0));
}

#[test]
fn its_path_is_from_the_file_wherever_that_is_saved() {
    let dir = scratch("trace-path");
    let art = picture(&dir.join("refs/art.png"), (40, 20), [255, 0, 0, 255]);
    let parts = traced("trace-path-app", &art);
    let estela = controller(&parts);
    let whole = art.display().to_string();
    let saved = |at: &Path, says: &str| {
        estela.save_at(at).unwrap();
        let text = std::fs::read_to_string(at).unwrap();
        assert!(text.contains(&format!("path = \"{says}\"")), "{text}");
        // What is open says all of it, and saving is nothing to undo.
        assert_eq!(of(&parts, |t| String::from(t.path.as_str())), whole);
        assert!(!parts.studio.lock().session.is_changed());
    };
    saved(&dir.join("one.estela"), "refs/art.png");
    std::fs::create_dir_all(dir.join("deep/er")).unwrap();
    saved(&dir.join("deep/er/two.estela"), "../../refs/art.png");
    let undo = parts.studio.lock().session.can_undo().map(String::from);
    assert_eq!(undo.as_deref(), Some("Trace a picture"));

    // The folder is moved whole, and the picture is found from there.
    let moved = scratch("trace-path-moved");
    std::fs::rename(&dir, moved.join("all")).unwrap();
    let again = Parts::new(scratch("trace-path-again"));
    let file = moved.join("all/deep/er/two.estela");
    controller(&again).open_path(&file).unwrap();
    assert_eq!(
        of(&again, |t| PathBuf::from(&t.path)),
        moved.join("all/refs/art.png")
    );
}

#[test]
fn it_comes_out_in_nothing() {
    let art = picture(
        &scratch("trace-out").join("a.png"),
        (40, 40),
        [255, 0, 0, 255],
    );
    let board = |trace| {
        let mut document = Document::default();
        let mut board = Board::new(document.fresh(), "art", 64.0, 64.0);
        board.trace = trace;
        document.boards.push(Arc::new(board));
        document
    };
    let trace = Trace::new(art.display().to_string(), 64.0, 64.0);
    let (without, with) = (board(None), board(Some(trace)));
    let mut evaluator = Evaluator::new(estela::letters());
    for kind in [Kind::Byld, Kind::Svg, Kind::Png] {
        let how = How {
            kind,
            ground: true,
            ..How::default()
        };
        let mut out = |d: &Document| files::board(d, &d.boards[0], how, &mut evaluator).unwrap();
        assert_eq!(out(&without), out(&with), "{kind:?}");
    }
}

#[test]
fn the_panel_and_the_commands_change_it_and_each_is_a_step() {
    let art = picture(
        &scratch("trace-panel").join("a.png"),
        (300, 150),
        [0, 99, 255, 255],
    );
    let parts = traced("trace-panel-app", &art);
    let was = of(&parts, Trace::duplicate);
    let set = |key: &str, value: &str| parts.studio.change(|i| panel::write(i, key, value, 0));
    assert!(set("trace.width", "80"));
    assert_eq!(of(&parts, |t| (t.width, t.height)), (80.0, 40.0));
    assert!(set("trace.height", "20"));
    assert_eq!(of(&parts, |t| (t.width, t.height)), (40.0, 20.0));
    assert!(set("trace.x", "25") && set("trace.y", "-10") && set("trace.opacity", "75"));
    assert_eq!(of(&parts, |t| (t.x, t.y, t.opacity)), (25.0, -10.0, 0.75));
    for (command, on) in [("trace.lock", false), ("trace.toggle", true)] {
        parts.studio.change(|i| assert!(i.run(command)));
        let (locked, hidden) = of(&parts, |t| (t.locked, t.hidden));
        assert_eq!(if on { hidden } else { locked }, on, "{command}");
    }
    parts.studio.change(|i| assert!(i.run("trace.remove")));
    assert_eq!(parts.studio.lock().session.board().unwrap().trace, None);
    parts.studio.change(|i| {
        while i.session.can_undo() != Some("Trace a picture") {
            assert!(i.run("undo"));
        }
    });
    assert_eq!(of(&parts, Trace::duplicate), was);
}

#[test]
fn a_hand_moves_it_only_when_it_is_not_locked() {
    let art = picture(
        &scratch("trace-hand").join("a.png"),
        (90, 90),
        [0, 200, 120, 255],
    );
    let mut hand = Hand::on(traced("trace-hand-app", &art));
    let place = |hand: &Hand| of(&hand.parts, Trace::rect);
    let was = place(&hand);
    let middle = (was.center().x, was.center().y);
    let there = (middle.0 + 20.0, middle.1 + 10.0);
    hand.draw_on(middle, there, "");
    assert_eq!(place(&hand), was);

    hand.parts.studio.change(|i| assert!(i.run("trace.lock")));
    hand.draw_on(middle, there, "");
    let now = place(&hand);
    assert!((now.x0 - was.x0 - 20.0).abs() < 0.5, "{now:?}");
    assert!((now.y0 - was.y0 - 10.0).abs() < 0.5, "{now:?}");
    assert!((now.width() - was.width()).abs() < 1e-9);
    hand.key("mod+z");
    assert_eq!(place(&hand), was);
}

#[test]
fn it_goes_to_the_gpu_once_however_it_is_seen() {
    let dir = scratch("trace-once");
    let art = picture(&dir.join("a.png"), (3000, 1500), [0, 200, 120, 255]);
    let mut hand = Hand::on(open("trace-once-app", "blank"));
    // Let go of over the window, as a file that is dragged there.
    hand.drop_file(&art);
    hand.until("it is read", |h| !h.uploads.is_empty());
    let once = [(MOST, MOST / 2)];
    assert_eq!(hand.uploads, once);
    for change in [
        ("trace.opacity", "20"),
        ("trace.width", "50"),
        ("trace.x", "9"),
    ] {
        hand.parts.studio.change(|i| {
            assert!(panel::write(i, change.0, change.1, 0));
            i.camera.zoom_at(kurbo::Point::new(300.0, 300.0), 1.3);
        });
        hand.rest();
    }
    assert_eq!(hand.uploads, once, "nothing that is seen of it is new");
    assert_eq!(hand.released, 0);
    hand.parts.studio.change(|i| assert!(i.run("trace.toggle")));
    hand.rest();
    assert_eq!(hand.released, 1, "hidden, it holds nothing");
}

#[test]
fn one_that_is_not_there_is_said_once_and_in_the_panel() {
    let dir = scratch("trace-gone");
    let art = picture(&dir.join("a.png"), (30, 30), [0, 200, 120, 255]);
    let parts = traced("trace-gone-app", &art);
    std::fs::remove_file(&art).unwrap();
    let mut hand = Hand::on(parts);
    hand.until("it is said", |h| h.look(|i| i.notice.wrong));
    let (id, says) = hand.look(|i| (i.notice.id, String::from(i.notice.says.as_str())));
    assert!(
        says.contains("is not there") && says.contains("a.png"),
        "{says}"
    );
    hand.rest();
    assert_eq!(hand.look(|i| i.notice.id), id);
    let panel = hand.parts.studio.change(panel::read);
    let mut rows = panel.groups.iter().flat_map(|g| &g.rows);
    let row = rows.find(|r| r.key == "trace.missing").unwrap();
    assert_eq!(row.value, says);
}

/// How many pixels of the picture `name` are of `color`, within two of each of its parts.
fn count(name: &str, color: [u8; 3]) -> f64 {
    let folder = std::env::var_os("ESTELA_SHOTS")
        .map_or_else(|| env!("CARGO_TARGET_TMPDIR").into(), PathBuf::from);
    let all = image::open(folder.join(format!("{name}.png")))
        .unwrap()
        .into_rgb8();
    let near = |p: &&image::Rgb<u8>| p.0.iter().zip(color).all(|(a, b)| a.abs_diff(b) <= 2);
    f64::from(u32::try_from(all.pixels().filter(near).count()).unwrap())
}

#[test]
fn it_shows_through_the_board_as_much_as_it_is_to_be_seen() {
    let art = picture(
        &scratch("trace-seen").join("a.png"),
        (64, 64),
        [255, 0, 0, 255],
    );
    let parts = traced("trace-seen-app", &art);
    let white = Paint::Flat(Ink::Own(Rgba::WHITE));
    parts.studio.change(|i| i.looks.grid = false);
    // Red alone, and with half of a white board over it, mixed as a design tool does.
    for (opacity, seen) in [(1.0, [255, 0, 0]), (0.5, [255, 128, 128])] {
        parts.studio.change(|i| {
            i.edit("", "", |b, _, _| {
                b.ground = white.duplicate();
                b.trace.as_mut().unwrap().opacity = opacity;
            });
        });
        let name = format!("trace-{}", if opacity < 1.0 { "half" } else { "whole" });
        let plan = Shot::after(1500).system_dark(true).scale(1.0);
        if !shot(&parts, &name, &plan) {
            return;
        }
        let side = of(&parts, |t| t.width) * parts.studio.lock().camera.zoom;
        let found = count(&name, seen) / (side * side);
        assert!((found - 1.0).abs() < 0.05, "{opacity}: {found} of it");
    }
}
