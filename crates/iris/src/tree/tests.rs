use std::path::Path;

use super::*;

/// A folder under the system's temporary directory, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("iris-tree-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn file(&self, rel: &str, text: &str) {
        let path = self.0.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn ids(rows: &[TreeRow]) -> Vec<&str> {
    rows.iter().map(|r| r.id.as_str()).collect()
}

#[test]
fn folders_come_before_files_and_names_sort_without_case() {
    let s = Scratch::new("order");
    s.file("b.toml", "");
    s.file("A.md", "");
    s.file("src/main.byd", "View Main() {}\n");
    s.file("assets/x.png", "");
    let (rows, cut) = walk(&s.0, "demo", None, &Listed::default()).unwrap();
    assert!(!cut);
    assert_eq!(
        ids(&rows),
        [
            "",
            "assets",
            "assets/x.png",
            "src",
            "src/main.byd",
            "src/main.byd#Main",
            "A.md",
            "b.toml"
        ]
    );
    assert_eq!(rows[0].kind, "project");
    assert_eq!(rows[0].name, "demo");
}

#[test]
fn a_byd_file_holds_its_views_with_their_lines() {
    let s = Scratch::new("views");
    s.file(
        "src/parts.byd",
        "// parts\n\nView Card() {}\n\nView Tile(label: Str) {}\n",
    );
    let (rows, _) = walk(
        &s.0,
        "demo",
        Some(Path::new("src/parts.byd")),
        &Listed::default(),
    )
    .unwrap();
    let file = rows.iter().find(|r| r.id == "src/parts.byd").unwrap();
    assert!(file.expandable);
    assert_eq!(file.kind, "byd");
    assert_eq!(file.hint, "entry");
    let views: Vec<(&str, i64)> = rows
        .iter()
        .filter(|r| r.kind == "view")
        .map(|r| (r.name.as_str(), r.line))
        .collect();
    assert_eq!(views, [("Card", 3), ("Tile", 5)]);
    let card = rows.iter().find(|r| r.name == "Card").unwrap();
    assert_eq!(card.ancestors, ["", "src", "src/parts.byd"]);
    assert_eq!(card.depth, 3);
}

#[test]
fn a_file_that_does_not_parse_keeps_the_views_the_parser_recovered() {
    let s = Scratch::new("broken");
    s.file("a.byd", "View Good() {}\nView Bad( {\n");
    let (rows, _) = walk(&s.0, "demo", None, &Listed::default()).unwrap();
    assert!(rows.iter().any(|r| r.id == "a.byd#Good"));
}

#[test]
fn build_output_and_version_control_are_left_out() {
    let s = Scratch::new("skip");
    s.file("target/debug/x", "");
    s.file(".git/HEAD", "");
    s.file("node_modules/a/b.js", "");
    s.file("src/main.byd", "");
    let (rows, _) = walk(&s.0, "demo", None, &Listed::default()).unwrap();
    assert_eq!(ids(&rows), ["", "src", "src/main.byd"]);
}

#[test]
fn an_empty_folder_cannot_be_expanded() {
    let s = Scratch::new("empty");
    std::fs::create_dir_all(s.0.join("empty")).unwrap();
    let (rows, _) = walk(&s.0, "demo", None, &Listed::default()).unwrap();
    assert!(!rows[1].expandable);
}

#[test]
fn a_path_that_is_not_a_folder_is_an_error() {
    let s = Scratch::new("notdir");
    s.file("only.txt", "");
    let err = walk(&s.0.join("only.txt"), "demo", None, &Listed::default()).unwrap_err();
    assert!(matches!(err, TreeError::NotAFolder { .. }));
    assert!(err.to_string().contains("only.txt"));
}

#[test]
fn file_kinds_follow_the_extension() {
    assert_eq!(file_kind("main.byd"), "byd");
    assert_eq!(file_kind("Cargo.TOML"), "toml");
    assert_eq!(file_kind("lib.rs"), "rust");
    assert_eq!(file_kind("logo.svg"), "image");
    assert_eq!(file_kind("Manrope.ttf"), "font");
    assert_eq!(file_kind("README.md"), "text");
    assert_eq!(file_kind("LICENSE"), "file");
}

#[test]
fn a_verbatim_windows_path_is_shown_as_a_person_writes_it() {
    assert_eq!(plain(r"\\?\D:\work\shop"), r"D:\work\shop");
    assert_eq!(plain(r"\\?\UNC\server\share\shop"), r"\\server\share\shop");
    assert_eq!(plain(r"D:\work\shop"), r"D:\work\shop");
    assert_eq!(plain("/work/shop"), "/work/shop");
}

#[cfg(unix)]
#[test]
fn a_link_to_a_folder_is_shown_and_not_followed() {
    let s = Scratch::new("link");
    s.file("src/main.byd", "");
    std::os::unix::fs::symlink(&s.0, s.0.join("loop")).unwrap();
    let (rows, _) = walk(&s.0, "demo", None, &Listed::default()).unwrap();
    let link = rows.iter().find(|r| r.id == "loop").unwrap();
    assert!(!link.expandable);
    assert_eq!(rows.len(), 4);
}

#[test]
fn the_settings_say_what_is_listed_and_how() {
    let s = Scratch::new("listed");
    for file in ["b.txt", ".env", "a/one/two/x.txt", "c/y.txt", "c/gen/z.txt"] {
        s.file(file, "");
    }
    let names = |prefs: Prefs| {
        let (rows, _) = walk(&s.0, "demo", None, &Listed::of(&prefs)).unwrap();
        let names = rows.into_iter().skip(1).map(|r| r.name);
        names.collect::<Vec<_>>().join(" ")
    };
    assert_eq!(
        names(Prefs::default()),
        "a one two x.txt c gen z.txt y.txt .env b.txt"
    );
    assert_eq!(
        names(Prefs {
            project_hide_hidden: true,
            project_fold: true,
            project_sort: "files_first".to_string(),
            scan_exclusions: vec!["**/gen".to_string()],
            ..Prefs::default()
        }),
        "b.txt a/one/two x.txt c y.txt"
    );
}
