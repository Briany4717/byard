use super::*;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("iris-shelf-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn a_layout_comes_back_as_it_was_kept() {
    let dir = scratch("round");
    let shelf = Shelf::at(&dir);
    let root = Path::new("/home/ana/stockroom");
    let layout = Layout {
        left_width: 300.0,
        right_width: 500.0,
        left_open: true,
        right_open: false,
        side: "live".to_string(),
        problems_open: true,
        bottom_height: 180.0,
        scope: "views".to_string(),
        mode: "split".to_string(),
        split: 0.4,
        tabs: vec!["src/main.byd".to_string(), "src/products.byd".to_string()],
        active: "src/products.byd".to_string(),
        expanded: vec![String::new(), "src".to_string()],
        device_frame: false,
    };
    shelf.save_layout(root, &layout).unwrap();
    assert_eq!(shelf.layout(root), layout);
    // Another project keeps its own.
    assert_eq!(
        shelf.layout(Path::new("/home/ana/other")),
        Layout::default()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn two_folders_of_one_name_keep_two_layouts() {
    let shelf = Shelf::at("/data");
    let a = shelf.layout_file(Path::new("/a/app"));
    let b = shelf.layout_file(Path::new("/b/app"));
    assert_ne!(a, b);
    assert!(a.file_name().unwrap().to_str().unwrap().starts_with("app-"));
    let odd = shelf.layout_file(Path::new("/x/my app (old)"));
    assert!(
        odd.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("my_app__old_-")
    );
}

#[test]
fn a_damaged_layout_falls_back_field_by_field() {
    let read = |text: &str| Layout::from_json(&serde_json::from_str(text).unwrap());
    assert_eq!(read("[]"), Layout::default());
    let layout = read(
        r#"{"left_width": "wide", "right_width": 99999, "mode": "canvas",
            "right_open": false, "side": "live", "tabs": ["a", 3], "split": 0.01,
            "scope": "everything", "bottom_height": 10}"#,
    );
    let d = Layout::default();
    assert_eq!(layout.left_width, d.left_width);
    assert_eq!(layout.right_width, 1400.0);
    assert_eq!(layout.mode, "design");
    assert!(!layout.right_open);
    assert_eq!(layout.side, "live");
    assert_eq!(layout.tabs, d.tabs);
    assert_eq!(layout.split, 0.2);
    assert_eq!(layout.scope, "project");
    assert_eq!(layout.bottom_height, 80.0);
}

#[test]
fn a_layout_file_that_is_not_json_is_the_default() {
    let dir = scratch("garbage");
    let shelf = Shelf::at(&dir);
    let root = Path::new("/p");
    let file = shelf.layout_file(root);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "{ not json").unwrap();
    assert_eq!(shelf.layout(root), Layout::default());
    // Saving over it repairs it, and leaves no temporary file behind.
    shelf.save_layout(root, &Layout::default()).unwrap();
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .contains("left_width")
    );
    let leftovers = std::fs::read_dir(file.parent().unwrap()).unwrap().count();
    assert_eq!(leftovers, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn settings_are_kept_and_unknown_values_fall_back() {
    let dir = scratch("settings");
    let shelf = Shelf::at(&dir);
    assert_eq!(shelf.settings(), Settings::default());
    let settings = Settings {
        scheme: "light".to_string(),
        theme_light: "Iris Paper".to_string(),
        theme_dark: "Nord".to_string(),
        density: "compact".to_string(),
        code_size: 17,
        editor_command: "code --goto {file}:{line}:{column}".to_string(),
    };
    shelf.save_settings(&settings).unwrap();
    assert_eq!(shelf.settings(), settings);
    std::fs::write(
        dir.join("settings.json"),
        r#"{"scheme": "sepia", "density": 3, "code_size": 90}"#,
    )
    .unwrap();
    assert_eq!(shelf.settings(), Settings::default());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn recent_projects_are_newest_first_without_repeats_and_without_lost_folders() {
    let dir = scratch("recent");
    let shelf = Shelf::at(&dir);
    let a = dir.join("a");
    let b = dir.join("b");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    shelf.remember("a", &a).unwrap();
    shelf.remember("b", &b).unwrap();
    shelf.remember("a", &a).unwrap();
    shelf.remember("gone", &dir.join("gone")).unwrap();
    let names: Vec<String> = shelf.recent().into_iter().map(|r| r.name).collect();
    assert_eq!(names, ["a", "b"]);
    shelf.forget(&a.to_string_lossy()).unwrap();
    let names: Vec<String> = shelf.recent().into_iter().map(|r| r.name).collect();
    assert_eq!(names, ["b"]);
    // Remembering a project keeps the settings.
    let settings = Settings {
        scheme: "light".to_string(),
        ..Settings::default()
    };
    shelf.save_settings(&settings).unwrap();
    shelf.remember("a", &a).unwrap();
    assert_eq!(shelf.settings().scheme, "light");
    assert_eq!(shelf.recent().len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn at_most_twelve_recent_projects_are_kept() {
    let dir = scratch("many");
    let shelf = Shelf::at(&dir);
    for i in 0..20 {
        let p = dir.join(format!("p{i}"));
        std::fs::create_dir_all(&p).unwrap();
        shelf.remember(&format!("p{i}"), &p).unwrap();
    }
    let recent = shelf.recent();
    assert_eq!(recent.len(), MAX_RECENT);
    assert_eq!(recent[0].name, "p19");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_trace_goes_under_traces_named_for_its_project() {
    let shelf = Shelf::at("/data");
    let file = shelf.trace_file(Path::new("/a/app"));
    assert_eq!(file.parent(), Some(Path::new("/data/traces")));
    let name = file.file_name().unwrap().to_str().unwrap();
    assert!(
        name.starts_with("app-") && file.extension().is_some_and(|e| e == "json"),
        "{name}"
    );
}
