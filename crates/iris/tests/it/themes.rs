//! The themes: chosen in their panel, tried on with the arrows, kept between
//! runs, and read again when a file of the user's changes.

use std::path::Path;
use std::time::Duration;

use iris::Start;
use iris::layout::{Settings, Shelf};

use crate::common::{Glow, H, W, inventory, run_dir, scratch};

const SOON: Duration = Duration::from_secs(5);

/// The sheet's colour in the scheme that is shown.
fn sheet(g: &Glow) -> i64 {
    let dark = g.interp.theme_is_dark();
    g.interp.theme.color("sheet", dark).unwrap()
}

fn settings(g: &Glow) -> Settings {
    Shelf::at(&g.data).settings()
}

/// The project open and the panel of themes over it.
fn choosing(name: &str) -> Glow {
    let mut glow = Glow::start(
        name,
        Start {
            project: Some(inventory()),
            attach: None,
        },
    );
    glow.wait_until("the project", SOON, |g| g.shows("stockroom"));
    open(&mut glow);
    glow
}

fn open(glow: &mut Glow) {
    glow.key("mod+shift+p");
    glow.type_text("choose a theme");
    glow.wait_until("the action", SOON, |g| g.has("Choose a theme"));
    glow.key("Enter");
    glow.wait_until("the themes", SOON, |g| {
        g.shows_containing("Byard") || g.shows_containing("enki")
    });
}

const DARK: i64 = 0x0019_1E26;

#[test]
fn a_theme_is_tried_on_and_worn() {
    let mut glow = choosing("themes-worn");
    assert_eq!(sheet(&glow), DARK);

    // The arrows go on from the one that is worn, and Escape puts it back.
    glow.key("ArrowDown");
    glow.wait_until("the next theme", SOON, |g| sheet(g) == 0x000B_0E13);
    glow.key("Escape");
    glow.wait_until("the one worn", SOON, |g| {
        sheet(g) == DARK && !g.shows("Iris Midnight")
    });
    assert_eq!(settings(&glow), Settings::default());

    // One is found by its name, and Enter wears it.
    open(&mut glow);
    glow.type_text("nord");
    glow.wait_until("it is tried on", SOON, |g| sheet(g) == 0x002E_3440);
    glow.key("Enter");
    glow.wait_until("Nord", SOON, |g| !g.shows("Sven Greb"));
    glow.wait_until("it is kept", SOON, |g| settings(g).theme_dark == "Nord");
    assert_eq!(
        settings(&glow).scheme,
        "system",
        "the system asks for the dark too"
    );

    // A press wears one of the other scheme, which is then the one shown.
    open(&mut glow);
    glow.type_text("solarized");
    glow.tap_control("Solarized, light");
    glow.wait_until("Solarized", SOON, |g| sheet(g) == 0x00FD_F6E3);
    glow.wait_until("it is kept", SOON, |g| {
        settings(g).theme_light == "Solarized"
    });
    assert_eq!(
        (
            settings(&glow).scheme.as_str(),
            settings(&glow).theme_dark.as_str()
        ),
        ("light", "Nord")
    );
    assert!(
        glow.shows("Ethan Schoonover"),
        "the panel stays for another"
    );
}

/// The scheme goes with the system's until one is chosen, each with its theme.
#[test]
fn the_scheme_follows_the_system() {
    let data = scratch("themes-system").join("data");
    let kept = Settings {
        theme_light: "Iris Paper".to_string(),
        ..Settings::default()
    };
    Shelf::at(&data).save_settings(&kept).unwrap();
    let run = run_dir("themes-system");
    let mut glow = Glow::start_in(&data, &run, Start::default(), W, H);
    assert_eq!(sheet(&glow), DARK);
    glow.interp.set_system_dark(false);
    glow.settle();
    assert_eq!(sheet(&glow), 0x00F6_F0E4);
}

fn write(folder: &Path, sheet: &str) {
    std::fs::create_dir_all(folder).unwrap();
    std::fs::write(
        folder.join("mine.toml"),
        format!("name = \"Mine\"\n[dark]\nground = \"#000000\"\nsheet = \"{sheet}\"\nink = \"#FFFFFF\"\naccent = \"#00FF00\"\n"),
    )
    .unwrap();
}

#[test]
fn a_theme_of_the_user_changes_as_its_file_does() {
    let mut glow = choosing("themes-own");
    let folder = glow.data.join("themes");
    write(&folder, "#101010");
    glow.type_text("mine");
    glow.wait_until("it is listed", SOON, |g| g.has("Mine, dark"));
    glow.tap_control("Mine, dark");
    glow.wait_until("it is worn", SOON, |g| sheet(g) == 0x0010_1010);
    glow.key("Escape");
    write(&folder, "#202020");
    glow.wait_until("what was saved", SOON, |g| sheet(g) == 0x0020_2020);

    // One that cannot be read is told, and Iris wears its own.
    write(&folder, "grey");
    glow.wait_until("Iris's own", SOON, |g| sheet(g) == DARK);
    open(&mut glow);
    assert!(glow.shows_containing("`dark.sheet` is no colour"));
}

/// The list goes with the arrows, and opens where the one worn is.
#[test]
fn the_theme_tried_on_is_in_sight() {
    let mut glow = choosing("themes-sight");
    let last = "Tokyo Night, light";
    let looks = iris::themes::Wardrobe::at(&glow.data).all().looks.len();
    for _ in 1..looks {
        glow.key("ArrowDown");
    }
    glow.wait_until("the last theme", SOON, |g| sheet(g) == 0x00E1_E2E7);
    glow.settle();
    // A press on it, where it is drawn, is on the panel and not outside.
    glow.tap_control(last);
    glow.wait_until("it is worn", SOON, |g| {
        settings(g).theme_light == "Tokyo Night"
    });
    assert!(glow.has(last), "the panel stays");
    glow.key("Escape");
    open(&mut glow);
    glow.tap_control(last);
    assert!(glow.has(last), "it opened with the one worn in sight");
}
