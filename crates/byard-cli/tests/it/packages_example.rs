//! The `packages` example, an app and the package beside it: what the app draws of
//! the package, and what it is told when it asks for what is not offered.

use std::path::Path;

use crate::example::{Scratch, byard, dir, tree};

/// Copies the directory `from` into `to`, the files under it at any depth.
fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// The app and the package in a directory of their own, for a test that writes in
/// one of them.
fn copied() -> Scratch {
    let to = Scratch::new();
    for part in ["app", "ui"] {
        copy(&dir("packages").join(part), &to.join(part));
    }
    to
}

fn check(project: &Path) -> (bool, String) {
    byard(&["check".as_ref(), project.as_os_str()])
}

#[test]
fn the_app_is_checked_with_its_package_from_the_folder_or_the_manifest() {
    let app = dir("packages").join("app");
    for path in [app.join("byard.toml"), app] {
        let (ok, said) = check(&path);
        assert!(ok, "{said}");
        assert!(
            said.contains("1 package(s)") && said.contains("0 errors"),
            "{said}"
        );
    }
}

/// What the package's constant, enum and `else when` say is drawn. The tree names
/// every text and needs no GPU.
#[test]
fn the_app_draws_its_variants_and_each_arm_of_the_chain() {
    let shown = tree(&dir("packages").join("app"), &[]);
    for wanted in [
        "Button \"Save\"",
        "Button \"Cancel\"",
        "Button \"More\"",
        "Button \"The language's\"",
        "\"no messages\"",
        "\"one message\"",
        "\"4 messages\"",
        "\"more than 9 messages\"",
    ] {
        assert!(shown.contains(wanted), "{wanted} in:\n{shown}");
    }
}

#[test]
fn what_the_package_does_not_offer_is_told_in_words() {
    let at = copied();
    let said_of = |body: &str| {
        std::fs::write(
            at.join("app/src/main.byd"),
            format!("use ui as u\n\nView Main() {{\n    {body}\n}}\n"),
        )
        .unwrap();
        let (ok, said) = check(&at.join("app"));
        assert!(!ok, "{body}: {said}");
        said
    };

    let said = said_of("u.Caption(\"x\")");
    assert!(said.contains("error[PrivateName]"), "{said}");
    assert!(
        said.contains("`Caption` is private to package `ui`"),
        "{said}"
    );

    let said = said_of("Box #[bg: u.fill(u.Variant.tonal, 0x111111, 0x222222, 0x333333)]");
    assert!(said.contains("`fill` is private to package `ui`"), "{said}");

    let said = said_of("u.Button(\"a\", variant: .tonl)");
    assert!(said.contains("error[UnknownEnumCase]"), "{said}");
    assert!(said.contains("did you mean `tonal`"), "{said}");

    let said = said_of("u.Button(\"a\", variant: \"tonal\")");
    assert!(said.contains("error[ArgumentTypeMismatch]"), "{said}");
}

/// A broken arm of an `else when` chain that is not the one showing is found by
/// `byard check`, as a broken `when` arm is.
#[test]
fn every_arm_of_an_else_when_chain_is_checked() {
    let at = copied();
    std::fs::write(
        at.join("app/src/inbox.byd"),
        "View Inbox(count: Int) {\n    when count == 0 {\n        Text(\"none\")\n    } else when count == 1 {\n        Text(\"one\")\n    } else when count == 2 {\n        Bogus()\n    } else {\n        Text(\"many\")\n    }\n}\n",
    )
    .unwrap();
    let (ok, said) = check(&at.join("app"));
    assert!(!ok, "{said}");
    assert!(said.contains("Bogus"), "{said}");
}

/// Its private names included, and with nothing of the app that uses it.
#[test]
fn the_package_checks_on_its_own() {
    let at = copied();
    std::fs::remove_dir_all(at.join("app")).unwrap();
    let (ok, said) = check(&at.join("ui"));
    assert!(ok, "{said}");
}
