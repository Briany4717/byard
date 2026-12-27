//! The files of a project from its tree: a new one, another name, and what is
//! open of one that gets it.

use std::path::PathBuf;
use std::time::Duration;

use iris::Start;

use crate::common::{Glow, scratch};

/// Iris on a small project of its own, with its entry open.
fn open(what: &str) -> (Glow, PathBuf) {
    let root = scratch(what).join("shop");
    std::fs::create_dir_all(root.join("parts")).unwrap();
    for (name, text) in [
        (
            "byard.toml",
            "[project]\nname = \"shop\"\nentry = \"main.byd\"\n",
        ),
        ("main.byd", "View Main() {\n    Card()\n}\n"),
        ("parts/card.byd", "View Card() {\n    Text(\"One\")\n}\n"),
    ] {
        std::fs::write(root.join(name), text).unwrap();
    }
    let start = Start {
        project: Some(root.canonicalize().unwrap()),
        attach: None,
    };
    let mut glow = Glow::start(&format!("{what}-iris"), start);
    glow.wait_until("the project", Duration::from_secs(5), |g| {
        g.shows("main.byd") && g.shows("parts")
    });
    (glow, root)
}

/// The menu of the row that says `name`, and what it has for `what`.
fn menu(glow: &mut Glow, name: &str, what: &str) {
    let at = *glow.places_of(name).first().unwrap();
    glow.right_tap_at(at);
    glow.tap(what);
}

#[test]
fn a_new_file_goes_in_the_folder_it_was_asked_from_and_opens() {
    let (mut glow, root) = open("files-new");
    menu(&mut glow, "parts", "New file");
    assert!(glow.shows("In parts"), "{:?}", glow.texts());
    // One that is there is not written over.
    glow.type_text("card");
    glow.key("enter");
    assert!(
        glow.shows("There is a parts/card.byd already."),
        "{:?}",
        glow.texts()
    );
    glow.type_text("-list");
    glow.key("enter");
    glow.wait_until("the file", Duration::from_secs(5), |g| {
        !g.shows("New file") && g.shows("card-list.byd")
    });
    let text = std::fs::read_to_string(root.join("parts/card-list.byd")).unwrap();
    assert!(text.starts_with("View CardList() {"), "{text}");
}

#[test]
fn a_file_that_is_open_stays_open_under_its_new_name() {
    let (mut glow, root) = open("files-rename");
    let tabs = |g: &mut Glow| g.named("Close ");
    let before = tabs(&mut glow).len();
    menu(&mut glow, "main.byd", "Rename");
    // The name it has is there to be changed.
    glow.key("mod+a");
    glow.type_text("shop.byd");
    glow.key("enter");
    glow.wait_until("the new name", Duration::from_secs(5), |g| {
        g.shows("shop.byd") && !g.shows("main.byd")
    });
    assert_eq!(tabs(&mut glow).len(), before);
    assert!(root.join("shop.byd").is_file() && !root.join("main.byd").exists());
    // And it is what the project opens now.
    let manifest = std::fs::read_to_string(root.join("byard.toml")).unwrap();
    assert!(manifest.contains("entry = \"shop.byd\""), "{manifest}");
}
