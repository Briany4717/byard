//! What Estela writes, given to who reads it: the compiler for byld.

use std::sync::Arc;

use estela::samples;
use estela_core::byld::{self, Options};
use estela_core::eval::Evaluator;
use estela_core::motion::REST;
use estela_core::raster;

use crate::common::{scratch, turn};

/// `text` as a program that draws `call`, checked as `byard check` does. Gives the
/// folder it is in.
fn program(name: &str, text: &str, call: &str) -> std::path::PathBuf {
    let dir = scratch(name);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let toml = "[project]\nname = \"drawn\"\nentry = \"src/main.byd\"\n";
    std::fs::write(dir.join("byard.toml"), toml).unwrap();
    let main = format!("View Main() {{\n    {call}\n}}\n\n{text}");
    std::fs::write(dir.join("src/main.byd"), main).unwrap();
    let manifest = byard_project::manifest::Manifest::discover(Some(&dir)).unwrap();
    let (program, _) = byard_project::deps::resolve_project(&manifest).unwrap();
    assert!(program.errors.is_empty(), "{name}: {:?}", program.errors);
    dir
}

#[test]
fn byld_of_every_start_is_byld() {
    for (key, ..) in samples::STARTS {
        let document = samples::make(key);
        let mut evaluator = Evaluator::new(Arc::default());
        for board in document.boards.iter().step_by(17) {
            let text = byld::write(&document, board, &mut evaluator, Options::default());
            let name = byld::view_name(&board.name);
            program(&format!("byld-{key}"), &text, &format!("{name}()"));
        }
    }
}

/// How far two pictures of one size are from each other, in the mean over their pixels
/// and at the worst of blocks of 16 by 16, from 0 to 255.
fn apart(a: &image::RgbaImage, b: &image::RgbaImage) -> (f64, f64) {
    assert_eq!(a.dimensions(), b.dimensions());
    let (w, h) = a.dimensions();
    let (mut all, mut worst) = (0.0, 0.0_f64);
    for (x0, y0) in (0..h)
        .step_by(16)
        .flat_map(|y| (0..w).step_by(16).map(move |x| (x, y)))
    {
        let mut sum = 0.0;
        for (x, y) in (0..16).flat_map(|j| (0..16).map(move |i| (x0 + i, y0 + j))) {
            if x < w && y < h {
                let (one, other) = (a.get_pixel(x, y).0, b.get_pixel(x, y).0);
                sum += (0..3)
                    .map(|i| f64::from(one[i].abs_diff(other[i])))
                    .sum::<f64>()
                    / 3.0;
            }
        }
        all += sum;
        worst = worst.max(sum / 256.0);
    }
    (all / f64::from(w * h), worst)
}

#[test]
fn byld_draws_what_the_sheet_and_a_picture_do() {
    let document = samples::make("wake");
    let mut evaluator = Evaluator::new(Arc::default());
    let board = &document.boards[0];
    let text = byld::write(&document, board, &mut evaluator, Options::default());
    let pose = board.motion.poses[0].id;
    for (name, call, pose) in [
        ("byld-rest", "Wake()", REST),
        ("byld-open", "Wake(on: true)", pose),
    ] {
        let dir = program(name, &text, call);
        let png = dir.join("drawn.png");
        let _turn = turn();
        let app = byard::App::new(&dir).size(1024, 1024);
        let plan = byard::Shot::after(300).system_dark(true).scale(1.0);
        match app.shot(&png, &plan) {
            Err(byard::ByardError::Platform(says)) if says.starts_with("no GPU") => return,
            done => done.unwrap(),
        }
        let posed = estela_core::motion::posed(board, pose);
        let options = raster::Options {
            scale: 1.0,
            dark: true,
            ground: true,
        };
        let own = raster::draw(&document, &posed, &mut evaluator, options);
        let own = image::RgbaImage::from_raw(own.width, own.height, own.rgba).unwrap();
        if let Some(to) = std::env::var_os("ESTELA_SHOTS") {
            let to = std::path::PathBuf::from(to);
            own.save(to.join(format!("{name}-own.png"))).unwrap();
            std::fs::copy(&png, to.join(format!("{name}.png"))).unwrap();
        }
        let drawn = image::open(&png).unwrap().to_rgba8();
        let (mean, worst) = apart(&drawn, &own);
        assert!(mean < 1.5 && worst < 24.0, "{name}: {mean} {worst}");
    }
}
