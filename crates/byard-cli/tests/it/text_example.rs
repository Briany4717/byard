//! The `text` example declares its families in `byard.toml`, and a name that is
//! not one of them is told with the closest that is.

use std::path::Path;

use crate::example::{Scratch, byard, dir};

/// Copies the directory `from` into `to`, the files under it at any depth.
fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// On a copy of the example, laid out as in the repository, so its manifest is
/// read as it is: the kit beside it.
#[test]
fn a_misspelt_family_is_told_with_the_closest() {
    let examples = Scratch::new();
    copy_dir(&dir("assets"), &examples.join("assets"));
    copy_dir(&dir("text"), &examples.join("text"));

    let view = examples.join("text/src/families.byd");
    let written = std::fs::read_to_string(&view).unwrap();
    assert!(written.contains("font: grotesk]"));
    std::fs::write(
        &view,
        written.replacen("font: grotesk]", "font: grotesc]", 1),
    )
    .unwrap();

    let (ok, said) = byard(&["check".as_ref(), examples.join("text").as_os_str()]);
    assert!(!ok, "{said}");
    assert!(said.contains("UnknownFontFamily"), "{said}");
    assert!(said.contains("did you mean `grotesk`"), "{said}");
}
