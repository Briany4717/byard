//! `App::shot` at a scale other than two device pixels per logical pixel.

use byard::{App, ByardError, Shot};

/// A one-view project in a fresh folder of its own.
fn project(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("byard-shot-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("byard.toml"),
        "[project]\nname = \"scaled\"\nentry = \"src/main.byd\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.byd"),
        "View Main() {\n    Row #[grow: 1] {\n        Box #[width: 30, height: 20, bg: 0xFF0000]\n        Box #[grow: 1, bg: 0x0000FF]\n    }\n}\n",
    )
    .unwrap();
    dir
}

#[test]
fn a_scale_of_one_draws_one_device_pixel_per_logical_pixel() {
    let dir = project("one");
    let png = dir.join("shot.png");
    let res = App::new(&dir)
        .size(60, 20)
        .shot(&png, &Shot::after(16).scale(1.0));
    if let Err(ByardError::Platform(msg)) = &res {
        if msg.starts_with("no GPU") {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
    }
    res.unwrap();
    let img = image::open(&png).unwrap().to_rgba8();
    assert_eq!(img.dimensions(), (60, 20));
    // The red box is 30 logical pixels wide, so 30 device pixels.
    assert_eq!(img.get_pixel(28, 10).0, [255, 0, 0, 255]);
    assert_eq!(img.get_pixel(32, 10).0, [0, 0, 255, 255]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_scale_that_is_not_a_positive_number_is_refused() {
    let dir = project("bad");
    for scale in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        let res = App::new(&dir)
            .size(60, 20)
            .shot(dir.join("shot.png"), &Shot::after(16).scale(scale));
        match res {
            Err(ByardError::Platform(msg)) => assert!(msg.starts_with("Shot::scale"), "{msg}"),
            other => panic!("scale {scale}: {other:?}"),
        }
    }
    assert!(!dir.join("shot.png").exists());
    let _ = std::fs::remove_dir_all(&dir);
}
