use std::path::{Path, PathBuf};

use super::*;

/// A folder of a test's own, and Iris's data in it.
fn folder(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("iris-plugins-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("data")).unwrap();
    dir.canonicalize().unwrap()
}

fn put(at: &Path, file: &str, text: &str) {
    let path = at.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A plugin with one of each thing, in `at`.
fn tools(at: &Path) {
    put(
        at,
        "plugin.toml",
        r#"
id = "tools"
name = "Tools"
version = "1.2.0"
programs = ["git"]

[[action]]
id = "loud"
title = "Shout"
run = ["tr", "a-z", "A-Z"]
reads = "selection"
gives = "text"
keys = "mod+alt+u"
languages = ["lox"]

[[panel]]
id = "notes"
title = "Notes"
view = "Notes"
"#,
    );
    put(at, "themes/dusk.toml", "name = \"Dusk\"\ndark = true\n");
    put(
        at,
        "languages/lox.toml",
        "name = \"Lox\"\nextensions = [\"lox\"]\nkeywords = \"fun\"\n",
    );
    put(
        at,
        "snippets/lox.json",
        r#"{"Function": {"prefix": "fun", "body": "fun $1() {$0}"}}"#,
    );
}

#[test]
fn a_folder_brings_what_is_in_it_and_nothing_runs_without_a_yes() {
    let dir = folder("folder");
    let at = dir.join("tools");
    tools(&at);
    let plugins = Plugins::at(&dir.join("data"));
    assert_eq!(plugins.now(), PluginsNow::default());
    assert_eq!(plugins.add(at.to_str().unwrap()).unwrap(), "tools");

    let now = plugins.now();
    let row = &now.rows[0];
    assert_eq!(
        (row.name.as_str(), row.on, row.linked),
        ("Tools", true, true)
    );
    assert_eq!(
        row.brings,
        "1 action, 1 panel, 1 theme, 1 language, 1 snippet"
    );
    assert_eq!(
        row.asks,
        ["let its panels run git with any words", "run tr a-z A-Z"]
    );
    assert_eq!(now.actions[0].id, "tools/loud");
    assert_eq!(now.panels[0].id, "tools/notes");
    assert_eq!(plugins.languages().of(Path::new("a.lox")).name, "Lox");
    assert_eq!(plugins.themes().len(), 1);
    let mut found = Vec::new();
    plugins.snippets("Lox", "fu", |s| found.push(s.body.as_str().to_owned()));
    assert_eq!(found, ["fun $1() {$0}"]);

    // It asks before it runs, and the panel has no program until then.
    let place = Place::default();
    let why = plugins.run("tools/loud", &place, "abc").unwrap_err();
    assert!(
        why.contains("waits for your yes to run tr a-z A-Z"),
        "{why}"
    );
    assert_eq!(
        plugins.panel("tools/notes").unwrap().programs,
        Vec::<String>::new()
    );
    plugins.allow("tools", row.asks.to_vec()).unwrap();
    assert_eq!(plugins.now().rows[0].asks, Vec::<String>::new());
    assert_eq!(plugins.panel("tools/notes").unwrap().programs, ["git"]);
    assert_eq!(
        plugins.reads("tools/loud", Some("Lox")),
        Ok(Reads::Selection)
    );
    assert_eq!(
        plugins.reads("tools/loud", Some("Rust")).unwrap_err(),
        "Shout is for lox"
    );
    assert_eq!(
        plugins.reads("tools/loud", None).unwrap_err(),
        "Shout needs a file that is open"
    );
    #[cfg(unix)]
    assert_eq!(
        plugins.run("tools/loud", &place, "abc"),
        Ok(Came::Text("ABC".into()))
    );

    // Another command is another question.
    let text = std::fs::read_to_string(at.join("plugin.toml")).unwrap();
    put(&at, "plugin.toml", &text.replace("\"tr\"", "\"rm\""));
    plugins.read();
    assert_eq!(plugins.now().rows[0].asks, ["run rm a-z A-Z"]);

    // Put aside, it adds nothing, and it is as it was left in the next run.
    plugins.turn("tools", false).unwrap();
    let plugins = Plugins::at(&dir.join("data"));
    let now = plugins.now();
    assert!(!now.rows[0].on && now.actions.is_empty() && now.panels.is_empty());
    assert_eq!(plugins.languages().of(Path::new("a.lox")).name, "Text");
    assert!(
        plugins
            .run("tools/loud", &place, "")
            .unwrap_err()
            .contains("no action")
    );

    // Taken away, its folder is still where it was written.
    plugins.remove("tools").unwrap();
    assert!(plugins.now().rows.is_empty() && at.is_dir());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn what_is_no_plugin_is_said() {
    let dir = folder("wrong");
    let plugins = Plugins::at(&dir.join("data"));
    let why = plugins
        .add(dir.join("nothing").to_str().unwrap())
        .unwrap_err();
    assert!(why.contains("is no folder, and no address"), "{why}");
    assert!(plugins.add(dir.to_str().unwrap()).is_err());
    // Only what git fetches over a network: it has others that run a program.
    assert!(!is_address("ext::sh -c boo") && !is_address("file:///tmp/a"));
    assert!(is_address("https://example.com/a.git") && is_address("git@example.com:a/b"));

    put(&dir, "data/plugins/broken/plugin.toml", "id = 3");
    put(&dir, "data/plugins/.new-1/plugin.toml", "id = 3");
    let bad = dir.join("data/plugins/bad");
    put(&bad, "plugin.toml", "id = \"bad\"\nname = \"Bad\"\n");
    put(&bad, "languages/x.toml", "name = 1");
    put(&bad, "snippets/x.json", "[");
    plugins.read();
    let now = plugins.now();
    assert_eq!(now.problems.len(), 1);
    assert!(
        now.problems[0].starts_with("broken: "),
        "{:?}",
        now.problems
    );
    assert_eq!(now.rows[0].problems.len(), 2);

    // One that is installed goes with its folder.
    plugins.remove("bad").unwrap();
    assert!(!bad.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Lets the plugin `id` do all it asks for.
fn let_it(plugins: &Plugins, id: &str) {
    let rows = plugins.now().rows;
    let row = rows.into_iter().find(|r| r.id == id).unwrap();
    plugins.allow(id, row.asks).unwrap();
}

#[test]
fn a_plugin_does_not_get_what_was_let_to_another() {
    let dir = folder("name");
    let installed = dir.join("data/plugins");
    tools(&installed.join("tools"));
    let plugins = Plugins::at(&dir.join("data"));
    let_it(&plugins, "tools");
    assert!(plugins.now().rows[0].asks.is_empty());

    // One in another folder that says it is that one.
    let text = "id = \"tools\"\nname = \"Not tools\"\nprograms = [\"git\"]\n";
    put(&installed.join("other"), "plugin.toml", text);
    std::fs::remove_dir_all(installed.join("tools")).unwrap();
    plugins.read();
    let now = plugins.now();
    assert!(now.rows.is_empty(), "{:?}", now.rows);
    assert_eq!(
        now.problems,
        ["other: it says it is \"tools\", and it was added as \"other\""]
    );

    // Nor one that is added after the first was taken away by hand.
    put(&dir.join("new"), "plugin.toml", text);
    std::fs::remove_dir_all(installed.join("other")).unwrap();
    plugins.read();
    plugins.add(dir.join("new").to_str().unwrap()).unwrap();
    assert_eq!(
        plugins.now().rows[0].asks,
        ["let its panels run git with any words"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn one_that_is_being_written_may_change_its_name_and_have_a_mistake() {
    let dir = folder("rename");
    let at = dir.join("mine");
    tools(&at);
    let plugins = Plugins::at(&dir.join("data"));
    plugins.add(at.to_str().unwrap()).unwrap();
    let_it(&plugins, "tools");
    let text = std::fs::read_to_string(at.join("plugin.toml")).unwrap();

    // Under its new name nothing was let to it, also in the next run.
    let renamed = text.replace("id = \"tools\"", "id = \"mine\"");
    put(&at, "plugin.toml", &renamed);
    plugins.read();
    for plugins in [&plugins, &Plugins::at(&dir.join("data"))] {
        let now = plugins.now();
        assert_eq!((now.rows.len(), now.problems.len()), (1, 0));
        assert_eq!(
            (now.rows[0].id.as_str(), now.rows[0].asks.len()),
            ("mine", 2)
        );
    }

    // Its folder is still looked at while it cannot be read.
    let at = at.canonicalize().unwrap();
    put(&at, "plugin.toml", "id = ");
    plugins.read();
    assert!(plugins.now().rows.is_empty() && plugins.folders().contains(&at));
    put(&at, "plugin.toml", &renamed);
    plugins.read();
    assert_eq!(plugins.now().rows[0].id, "mine");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_plugin_to_begin_with_is_one() {
    let dir = folder("template");
    let plugins = Plugins::at(&dir.join("data"));
    let made = plugins.create(&dir).unwrap();
    assert_eq!(made, dir.join("my-plugin"));
    let row = plugins.now().rows.remove(0);
    assert_eq!(row.brings, "1 action, 1 panel, 1 snippet");
    assert!(row.problems.is_empty() && row.linked, "{row:?}");
    assert_eq!(plugins.create(&dir).unwrap(), dir.join("my-plugin-2"));
    assert_eq!(plugins.now().rows[1].name, "My plugin 2");
    let _ = std::fs::remove_dir_all(&dir);
}
