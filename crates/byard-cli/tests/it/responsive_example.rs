//! Guards the committed RFC-0016 responsive example: it checks clean, and at
//! a phone, a tablet and a desktop width it lays out one, two and three
//! columns of cards.
//!
//! The breakpoints come from the example's own `byard.toml`, loaded as the app
//! loads it, rather than written again here, so the test cannot pass against
//! widths the example does not declare.

use byard_core::frame::RenderFrame;
use std::path::PathBuf;
use std::process::Command;

fn example_dir() -> PathBuf {
    crate::example::dir("responsive")
}

#[test]
fn responsive_example_checks_clean() {
    let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .arg("check")
        .arg(example_dir())
        .output()
        .expect("run `byard check`");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "check failed:\n{stdout}");
    assert!(stdout.contains("0 errors"), "{stdout}");
}

/// The breakpoints the example's manifest declares, by name.
fn declared_breakpoints() -> Vec<String> {
    let manifest: toml::Table = std::fs::read_to_string(example_dir().join("byard.toml"))
        .unwrap()
        .parse()
        .unwrap();
    manifest["theme"]["breakpoints"]
        .as_table()
        .expect("declared")
        .keys()
        .cloned()
        .collect()
}

/// How many distinct columns the example's cards occupy at `width`.
fn columns_at(width: f32) -> usize {
    let (mut interp, tree) = crate::example::start("responsive");
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    interp.tick();
    let mut frame = RenderFrame::new();
    interp.render(&tree, &mut frame, width, 900.0);
    // The cards are the 110px-tall boxes; their distinct left edges are the
    // columns.
    let mut xs: Vec<i32> = frame
        .instances()
        .iter()
        .map(|b| b.rect)
        .chain(frame.decorated().iter().map(|d| d.base.rect))
        .filter(|r| (r[3] - 110.0).abs() < 0.5)
        .map(|r| {
            #[allow(clippy::cast_possible_truncation)]
            let x = r[0].round() as i32;
            x
        })
        .collect();
    xs.sort_unstable();
    xs.dedup();
    xs.len()
}

#[test]
fn the_card_grid_has_one_two_and_three_columns_at_three_widths() {
    let mut declared = declared_breakpoints();
    declared.sort();
    assert_eq!(
        declared,
        ["lg", "md"],
        "the widths the grid's style compares against"
    );
    assert_eq!(columns_at(400.0), 1, "a phone width: one column");
    assert_eq!(columns_at(800.0), 2, "a tablet width: two columns");
    assert_eq!(columns_at(1200.0), 3, "a desktop width: three columns");
}
