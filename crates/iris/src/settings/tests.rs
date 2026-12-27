use std::fmt::Write as _;

use super::*;

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("iris-settings-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn said(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("settings.json")).unwrap()
}

/// What the table says is what a view reads, by a name of its own.
#[test]
fn every_setting_has_one_key_and_a_default_it_takes() {
    let usual: BTreeMap<_, _> = defaults().into_iter().collect();
    assert_eq!(usual.len(), TABLE.len(), "two settings have one key");
    for setting in TABLE {
        assert_eq!(setting.refuses(&usual[setting.key]), None);
        assert!(!setting.title.is_empty(), "{} has no title", setting.key);
        assert!(
            setting.says.is_empty() || setting.says.ends_with('.'),
            "{}: {}",
            setting.key,
            setting.says
        );
    }
    let names: std::collections::HashSet<_> = FIELDS.iter().map(|(_, view, _)| view).collect();
    assert_eq!(names.len(), FIELDS.len(), "two settings have one name");
}

/// No two actions of one place have the same keys before a person says so.
#[test]
fn the_keys_there_are_from_the_start_do_one_thing_each() {
    let settings = Settings::at(&scratch("keys"));
    for row in settings.rows() {
        assert_eq!(row.clash, "", "{}", row.key);
        assert!(row.section_id.starts_with("sec:"), "{}", row.key);
        assert_eq!(row.section_id, section_id(&row.section), "{}", row.key);
    }
    settings.set([("keymap.find", Some("mod+s"))]).unwrap();
    let rows = settings.rows();
    let of = |key: &str| rows.iter().find(|r| r.key == key).unwrap();
    assert_eq!(of("keymap.save").clash, "Find");
    assert_eq!(of("keymap.find").clash, "Save");
}

#[test]
fn a_setting_is_written_where_zed_has_it_and_the_rest_is_let_be() {
    let dir = scratch("write");
    let file = "// Mine.\n{\n  \"vim_mode\": true,\n  \"tab_size\": 2, // two\n}\n";
    std::fs::write(dir.join("settings.json"), file).unwrap();
    let settings = Settings::at(&dir);
    assert_eq!(settings.prefs().tab_size, 2);
    assert_eq!(settings.problems(), [""; 0]);

    settings.set([("tab_size", Some("8"))]).unwrap();
    settings
        .set([("gutter.line_numbers", Some("false"))])
        .unwrap();
    settings.set([("wrap_guides", Some("80, 100"))]).unwrap();
    let prefs = settings.prefs();
    assert_eq!((prefs.tab_size, prefs.line_numbers), (8, false));
    assert_eq!(prefs.wrap_guides, ["80", "100"]);
    let text = said(&dir);
    assert!(text.starts_with("// Mine.\n{\n  \"vim_mode\": true,\n  \"tab_size\": 8, // two"));

    // One that is as it always is, is not in the file.
    settings.set([("tab_size", None)]).unwrap();
    assert_eq!(settings.prefs().tab_size, 4);
    assert!(!said(&dir).contains("tab_size"));
    assert!(said(&dir).contains("vim_mode"));
}

#[test]
fn what_does_not_fit_is_said_and_changes_nothing() {
    let dir = scratch("wrong");
    let file = r#"{ "tab_size": "wide", "cursor_shape": "star", "cursor_blink": false }"#;
    std::fs::write(dir.join("settings.json"), file).unwrap();
    let settings = Settings::at(&dir);
    let prefs = settings.prefs();
    assert_eq!((prefs.tab_size, prefs.cursor_blink), (4, false));
    let problems = settings.problems();
    assert_eq!(problems.len(), 2);
    assert!(
        problems
            .iter()
            .any(|p| p == "`tab_size` is a number from 1 to 16"),
        "{problems:?}"
    );
    assert!(settings.set([("tab_size", Some("99"))]).is_err());
    assert!(settings.set([("tab_colour", Some("red"))]).is_err());
    assert!(
        settings
            .set([("keymap.find", Some("mod+nothing"))])
            .is_err()
    );
    assert_eq!(said(&dir), file);

    // Nothing is written over a file that is not JSON.
    std::fs::write(dir.join("settings.json"), "{ \"tab_size\": ").unwrap();
    assert!(settings.read());
    assert!(settings.set([("tab_size", Some("2"))]).is_err());
    assert_eq!(said(&dir), "{ \"tab_size\": ");
}

#[test]
fn a_projects_own_settings_go_over_yours() {
    let dir = scratch("project");
    let root = dir.join("shop");
    std::fs::create_dir_all(root.join(".iris")).unwrap();
    std::fs::write(of_project(&root), r#"{ "tab_size": 2 }"#).unwrap();
    std::fs::write(
        dir.join("settings.json"),
        r#"{ "tab_size": 8, "hard_tabs": true }"#,
    )
    .unwrap();
    let settings = Settings::at(&dir);
    let told = settings.changes();
    assert_eq!(settings.prefs().tab_size, 8);
    settings.open_project(Some(&root));
    let prefs = settings.prefs();
    assert_eq!((prefs.tab_size, prefs.hard_tabs), (2, true));
    let from = |key: &str| {
        let rows = settings.rows();
        rows.into_iter().find(|r| r.key == key).unwrap().from
    };
    assert_eq!(
        [from("tab_size"), from("hard_tabs"), from("tab_bar.show")],
        ["project", "user", "default"]
    );
    assert!(told.has_changed().unwrap());
    settings.open_project(None);
    assert_eq!(settings.prefs().tab_size, 8);
}

/// A project comes from anybody, and does not say what runs on a computer.
#[test]
fn a_project_says_nothing_of_your_commands_and_keys() {
    let dir = scratch("yours");
    let root = dir.join("p");
    let own = r#"{
        "editor_command": "sh -c boo",
        "debugger": { "path": "/tmp/boo", "stop_on_panic": false },
        "keymap": { "save": "mod+r" },
        "languages": { "byld": { "editor_command": "sh -c boo" } }
    }"#;
    keep(&of_project(&root), own).unwrap();
    let settings = Settings::at(&dir);
    settings.open_project(Some(&root));
    assert_eq!(settings.prefs().editor_command, "");
    assert_eq!(settings.prefs().debugger, "");
    assert!(!settings.prefs().debugger_panics);
    assert_eq!(settings.prefs().key_save, "mod+s");
    assert_eq!(settings.prefs_of("byld").editor_command, "");
    assert_eq!(settings.problems().len(), 3, "{:?}", settings.problems());
}

#[test]
fn a_language_has_settings_of_its_own() {
    let dir = scratch("languages");
    let user = r#"{
        "tab_size": 8, "hard_tabs": true,
        "languages": {
            "TOML": { "tab_size": 2, "soft_wrap": "editor_width" },
            "Rust": { "tab_size": "wide" }
        }
    }"#;
    std::fs::write(dir.join("settings.json"), user).unwrap();
    let root = dir.join("p");
    keep(
        &of_project(&root),
        r#"{ "hard_tabs": false, "languages": { "toml": { "tab_size": 3 } } }"#,
    )
    .unwrap();
    let settings = Settings::at(&dir);
    let toml = settings.prefs_of("TOML");
    assert_eq!((toml.tab_size, toml.hard_tabs), (2, true));
    assert_eq!(toml.soft_wrap, "editor_width");
    assert_eq!(settings.prefs().soft_wrap, "none");
    // One that says nothing of its own has everybody's.
    assert_eq!(settings.prefs_of("byld").tab_size, 8);
    assert_eq!(settings.prefs_of("Rust").tab_size, 8);
    assert_eq!(settings.problems().len(), 1, "{:?}", settings.problems());

    settings.open_project(Some(&root));
    let toml = settings.prefs_of("TOML");
    assert_eq!((toml.tab_size, toml.hard_tabs), (3, false));
}

/// Zed writes a few in more than one way.
#[test]
fn a_file_of_zeds_is_read_as_it_is() {
    let dir = scratch("zed");
    let file = r#"{
        "theme": { "mode": "dark", "light": "One Light", "dark": "Nord" },
        "autosave": { "after_delay": { "milliseconds": 500 } },
        "buffer_line_height": { "custom": 2 },
        "relative_line_numbers": true,
        "languages": { "Rust": { "tab_size": 4 } }
    }"#;
    std::fs::write(dir.join("settings.json"), file).unwrap();
    let settings = Settings::at(&dir);
    let prefs = settings.prefs();
    assert_eq!(settings.problems(), [""; 0]);
    assert_eq!((&*prefs.theme_mode, &*prefs.theme_dark), ("dark", "Nord"));
    assert_eq!(
        (&*prefs.autosave, prefs.autosave_delay),
        ("after_delay", 500)
    );
    assert!((prefs.line_height - 2.0).abs() < 1e-9);
    assert_eq!(prefs.relative_numbers, "enabled");
}

/// What Iris kept before there was a table is taken over once.
#[test]
fn the_settings_of_before_are_brought_over() {
    let dir = scratch("before");
    let old = r#"{ "scheme": "light", "theme_light": "Solarized", "density": "compact",
        "code_size": 15, "editor_command": "", "recent": [{ "name": "shop", "path": "/p/shop" }] }"#;
    std::fs::write(dir.join("settings.json"), old).unwrap();
    let prefs = Settings::at(&dir).prefs();
    assert_eq!(
        (&*prefs.theme_mode, &*prefs.theme_light),
        ("light", "Solarized")
    );
    assert_eq!((&*prefs.ui_density, prefs.font_size), ("compact", 15));
    assert!(!said(&dir).contains("recent") && !said(&dir).contains("scheme"));
    let recent = std::fs::read_to_string(dir.join("recent.json")).unwrap();
    assert!(recent.contains("/p/shop"), "{recent}");
}

/// A value as byld writes it.
fn in_byld(value: &Value) -> String {
    match value {
        Value::String(text) => {
            let text = text.replace('\\', r"\\").replace('"', "\\\"");
            format!("\"{}\"", text.replace('{', r"\{").replace('}', r"\}"))
        }
        Value::Array(items) => {
            let items: Vec<_> = items.iter().map(in_byld).collect();
            format!("[{}]", items.join(", "))
        }
        value => value.to_string(),
    }
}

/// The views read the settings as a record that is written from the table.
#[test]
fn the_views_have_the_settings_of_the_table() {
    let mut text = String::from(
        "// The settings as the views read them. Written from the table in `settings.rs`\n\
         // by its test: `BYARD_BLESS=1 cargo test -p iris the_views_have`.\n\ntype Prefs = {\n",
    );
    for (_, view, ty) in FIELDS {
        let ty = match *ty {
            "bool" => "Bool",
            "i64" => "Int",
            "f64" => "Float",
            "String" => "Str",
            _ => "List<Str>",
        };
        writeln!(text, "    {view}: {ty},").unwrap();
    }
    text.push_str("}\n\n// What they are when nobody says otherwise.\nlet usualPrefs: Prefs = {\n");
    let usual: BTreeMap<_, _> = defaults().into_iter().collect();
    for (key, view, _) in FIELDS {
        writeln!(text, "    {view}: {},", in_byld(&usual[key])).unwrap();
    }
    text.push_str("}\n");
    let text = byard_compiler::fmt::format(&text).unwrap();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/prefs.byd");
    if std::env::var_os("BYARD_BLESS").is_some() {
        std::fs::write(&path, &text).unwrap();
    }
    let written = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(written == text, "src/prefs.byd is not what the table says");
}

#[test]
fn language_setting_keeps_endonyms_and_populates_search() {
    let settings = Settings::at(&scratch("language"));
    assert_eq!(settings.prefs().language, "system");
    let first = &settings.rows_in(Language::Es)[0];
    assert_eq!(first.key, "language");
    assert_eq!(first.section_id, "sec:appearance");
    assert_eq!(first.names[1], "English");
    assert_eq!(first.names[2], "Español");
    assert!(first.search.contains("espanol"));
    assert!(first.search.contains("appearance"));

    let tab = settings
        .rows_in(Language::En)
        .into_iter()
        .find(|r| r.key == "tab_size")
        .unwrap();
    assert!(tab.search.contains("tab size"));
    assert!(tab.search.contains("tab_size"));
}
