//! The `theme` example, measured in what it draws: a flip of the scheme fades the
//! text and what is under it as one, every word can be read on what is under it in
//! both schemes, and the colour the roles come from is the one that counts in the
//! picture.
//!
//! The theme is the one the app loads from the example's `byard.toml`, over the
//! kit's, so this is about the files a reader runs.

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::interp::theme::Theme;
use byard_core::frame::RenderFrame;
use byard_project::manifest::Manifest;

const SIZE: (f32, f32) = (1280.0, 720.0);

fn frame_at(interp: &mut Interpreter, tree: &[RenderNode], ms: u32) -> RenderFrame {
    interp.set_now_ms(ms);
    interp.tick();
    let mut frame = RenderFrame::new();
    interp.render(tree, &mut frame, SIZE.0, SIZE.1);
    frame
}

/// Every box of `frame` that is filled, with its colour.
fn fills(frame: &RenderFrame) -> impl Iterator<Item = ([f32; 4], [f32; 4])> {
    let plain = frame.instances().iter().map(|b| (b.rect, b.color));
    let decorated = frame.decorated().iter();
    plain.chain(decorated.map(|d| (d.base.rect, d.base.color)))
}

#[test]
fn a_flip_fades_text_and_surfaces_together() {
    let manifest = Manifest::discover(Some(&crate::example::dir("theme"))).unwrap();
    assert_eq!(manifest.theme.transition_ms, 300, "the manifest's");
    let (mut interp, tree) = crate::example::start("theme", "Main");
    // The manifest follows the system's scheme; the test starts from light.
    interp.set_theme_dark(false);

    let colours = |interp: &mut Interpreter, ms: u32| -> [Vec<[f32; 4]>; 2] {
        let frame = frame_at(interp, &tree, ms);
        [
            frame.texts().iter().map(|t| t.color).collect(),
            fills(&frame).map(|(_, color)| color).collect(),
        ]
    };
    let light = colours(&mut interp, 1000);
    interp.set_theme_dark(true);
    let _ = colours(&mut interp, 1000);
    let between = colours(&mut interp, 1150);
    let dark = colours(&mut interp, 2000);

    // Half way, some of each kind is between its two ends: the text does not jump
    // while the surfaces ease.
    let apart = |a: &[f32; 4], b: &[f32; 4]| -> f32 {
        a.iter().zip(b).take(3).map(|(p, q)| (p - q).abs()).sum()
    };
    for (kind, what) in ["text", "surface"].into_iter().enumerate() {
        let ends = light[kind].iter().zip(&dark[kind]);
        assert!(
            ends.zip(&between[kind]).any(|((a, b), m)| {
                apart(a, b) > 0.05 && apart(m, a) > 1e-3 && apart(m, b) > 1e-3
            }),
            "no {what} is part way at 150 ms"
        );
    }
}

/// WCAG relative luminance of a linear colour, which is what a frame holds.
fn luminance(c: [f32; 4]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// The roles are derived, so nobody chose these pairs: what is measured is what
/// the example paints with them.
#[test]
fn every_word_on_a_derived_role_can_be_read_in_both_schemes() {
    let (mut interp, tree) = crate::example::start("theme", "Roles");
    for dark in [false, true] {
        interp.set_theme_dark(dark);
        // Past the cross-fade, so the colours are the scheme's own.
        let frame = frame_at(&mut interp, &tree, if dark { 10_000 } else { 0 });
        let mut read = 0;
        for line in frame.texts() {
            let (px, py) = (line.x + 1.0, line.y + 1.0);
            let under = fills(&frame)
                .filter(|(r, c)| {
                    c[3] > 0.99
                        && (r[0]..=r[0] + r[2]).contains(&px)
                        && (r[1]..=r[1] + r[3]).contains(&py)
                })
                .min_by(|a, b| (a.0[2] * a.0[3]).total_cmp(&(b.0[2] * b.0[3])));
            // What is on the window itself is the kit's, not a derived role's.
            let Some((_, under)) = under else { continue };
            let (a, b) = (luminance(line.color), luminance(under));
            let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
            assert!(
                ratio >= 4.5,
                "dark: {dark}, `{}` is {ratio:.2}:1 on what is under it",
                line.text
            );
            read += 1;
        }
        assert!(read >= 4, "dark: {dark}, only {read} words are on a role");
    }
}

/// Almost all of `brand.png` is grey; the kite in it is filled with this colour.
const KITE: i64 = 0xE8_543F;

#[test]
fn the_seed_is_the_kite_and_not_the_sky() {
    let manifest = Manifest::discover(Some(&crate::example::dir("theme"))).unwrap();
    let mut from_kite = Theme::byard_base();
    from_kite.apply_seed(KITE);
    for dark in [false, true] {
        for role in [
            "primary",
            "onPrimary",
            "primaryContainer",
            "tertiary",
            "surface",
        ] {
            assert_eq!(
                manifest.theme.color(role, dark),
                from_kite.color(role, dark),
                "{role}, dark: {dark}"
            );
        }
    }
}
