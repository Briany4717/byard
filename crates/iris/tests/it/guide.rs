//! The pictures of the guide's Iris chapter (docs/guide/src/iris.md),
//! taken by `App::shot`, the renderer `byard shot` uses, from the chapter's
//! own first sample. With `BYARD_BLESS=1` they are written into the guide;
//! without it each is taken again and compared with the one committed, so a
//! change to Iris that changes a picture fails here until the picture is
//! taken again. The comparison is held on Linux, where the committed
//! pictures were taken with Mesa's software renderer; elsewhere a picture
//! is only checked to be there at its size.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use byard::{ByardError, Shot};
use iris::running::DiscoverySource;
use iris::{Iris, Start};

use crate::canvas_shots::shoot;
use crate::common::{InspectedApp, repo, run_dir, scratch};

/// The pictures' size, in logical pixels, at scale 1.
const SIZE: (u32, u32) = (1440, 810);

/// How much of a picture may differ from the committed one: pixels whose
/// largest channel moved by more than `CHANNEL`, at most `SHARE` of them.
/// Enough for a renderer's antialiasing, not for a moved or new element.
const CHANNEL: u8 = 48;
const SHARE: f64 = 0.005;

fn chapter() -> PathBuf {
    repo().join("docs/guide/src/iris.md")
}

/// The chapter's first `byld` block, which its pictures are taken of.
fn sample() -> String {
    let text = std::fs::read_to_string(chapter()).unwrap();
    let start = text
        .find("```byld\n")
        .expect("the chapter has a byld sample")
        + "```byld\n".len();
    let end = start + text[start..].find("```").unwrap();
    text[start..end].to_string()
}

/// A project holding the sample as its `src/main.byd`.
fn project(name: &str) -> PathBuf {
    let root = scratch(name).join("badge");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("byard.toml"),
        "[project]\nname = \"badge\"\nentry = \"src/main.byd\"\n",
    )
    .unwrap();
    std::fs::write(root.join("src/main.byd"), sample()).unwrap();
    root
}

/// Where the guide keeps the picture `name`.
fn kept(name: &str) -> PathBuf {
    repo().join("docs/guide/src/iris").join(name)
}

/// Writes `taken` into the guide when blessing, else holds it to the one
/// committed.
fn hold(taken: &Path, name: &str) {
    let kept = kept(name);
    if std::env::var_os("BYARD_BLESS").is_some() {
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::copy(taken, &kept).unwrap();
        println!("wrote {}", kept.display());
        return;
    }
    let committed = image::open(&kept)
        .unwrap_or_else(|e| {
            panic!(
                "{} is committed (BYARD_BLESS=1 writes it): {e}",
                kept.display()
            )
        })
        .to_rgba8();
    let fresh = image::open(taken).unwrap().to_rgba8();
    assert_eq!(
        committed.dimensions(),
        fresh.dimensions(),
        "{name} changed size; take it again with BYARD_BLESS=1"
    );
    if !cfg!(target_os = "linux") {
        return;
    }
    let moved = committed
        .pixels()
        .zip(fresh.pixels())
        .filter(|(a, b)| {
            a.0.iter()
                .zip(b.0.iter())
                .any(|(x, y)| x.abs_diff(*y) > CHANNEL)
        })
        .count();
    let total = f64::from(fresh.width()) * f64::from(fresh.height());
    #[allow(clippy::cast_precision_loss)]
    let share = moved as f64 / total;
    println!("{name}: {moved} pixels differ ({:.3}%)", share * 100.0);
    assert!(
        share <= SHARE,
        "{name} is not the picture Iris draws now ({moved} pixels differ, {} written); \
         look at it and take it again with BYARD_BLESS=1",
        taken.display()
    );
}

/// False when there is no GPU to take a picture with.
fn taken(res: Result<(), ByardError>) -> bool {
    if let Err(ByardError::Platform(msg)) = &res {
        if msg.starts_with("no GPU") {
            println!("skipped: {msg}");
            return false;
        }
    }
    res.unwrap();
    true
}

#[test]
#[cfg_attr(windows, ignore = "minutes on a software GPU; Linux and macOS draw it")]
fn the_chapter_shows_iris_drawing_its_sample_on_the_canvas() {
    let _gpu = crate::common::shot_turn();
    let root = project("guide-canvas");
    let png = scratch("guide-canvas").join("canvas.png");
    if !shoot(&root, "src/main.byd", "design", &png, SIZE, 2500) {
        return;
    }
    hold(&png, "canvas.png");
}

#[test]
#[cfg_attr(windows, ignore = "minutes on a software GPU; Linux and macOS draw it")]
fn the_chapter_shows_iris_attached_to_its_sample() {
    let _gpu = crate::common::shot_turn();
    let dir = scratch("guide-live");
    let run = run_dir("guide-live");
    let app = InspectedApp::start(&run, "badge", &sample(), 640.0, 400.0);
    let iris = Iris::with_source(
        dir.join("data"),
        Arc::new(DiscoverySource::at(&run)),
        Start {
            project: Some(app.root.clone()),
            attach: Some(std::process::id()),
        },
    )
    .with_system_language(iris::words::Language::En);
    let png = dir.join("live.png");
    let res = iris::with(iris)
        .size(SIZE.0, SIZE.1)
        .shot(&png, &Shot::after(3000).system_dark(true).scale(1.0));
    if !taken(res) {
        return;
    }
    hold(&png, "live.png");
}
