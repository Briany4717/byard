//! Plugins in Iris's window: a panel that runs beside it, the snippets and the
//! actions one brings, and the yes each asks for.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use byard::{ByardError, Shot};
use byard_core::frame::RenderFrame;
use byard_core::render::OwnedTextureSource;
use iris::layout::{Layout, Shelf};
use iris::plugins::Plugins;
use iris::running::DiscoverySource;
use iris::{Iris, Start};

use crate::canvas::project;
use crate::canvas_shots::{near, patiently, picture};
use crate::code_editor::{click_on, open_in, type_keys};
use crate::common::{Glow, run_dir, scratch};

const WAIT: Duration = Duration::from_secs(20);
const MAIN: &str = "View Main() {\n    Text(\"hello\")\n}\n";

const PLUGIN: &str = r#"
id = "tools"
name = "Tools"
programs = ["tr"]

[[action]]
id = "loud"
title = "Shout it"
run = ["tr", "a-z", "A-Z"]
reads = "file"
gives = "text"

[[panel]]
id = "notes"
title = "Notes"
view = "Notes"
"#;

const PANEL: &str = r#"
use iris

type File = { path: Str, line: Int, words: Int }

View Notes() {
    inject Theme as t
    inject Editor as editor

    var file: File = { path: "", line: 0, words: 0 }
    var pressed = 0
    var name = ""
    on mount => { editor.file() each now => { file = now as File } }

    Column #[p: 10, gap: 10] {
        Text("{file.path}: {file.words} words, at {file.line}") #[typo: t.ui, color: t.ink]
        Text("Pressed {pressed}")
        iris.Action(label: "Press", name: "plus", on_tap: { pressed++ })
        iris.Action(label: "Sign", on_tap: {
            editor.insert("// signed\n") err e => { editor.notify(e.message) }
        })
        iris.Action(label: "Shout", on_tap: {
            editor.run(["tr", "a-z", "A-Z"], "abc")
                ok said => { editor.notify(said) }
                err e => { editor.notify(e.message) }
        })
        TextField #[bind: name, placeholder: "A name"]
        Text("Name: {name}.")
    }
}
"#;

fn put(folder: &Path, file: &str, text: &str) {
    let path = folder.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// Iris on a project of one file with the plugin in its folder, and the file.
fn with_plugin(name: &str) -> (Glow, PathBuf, PathBuf) {
    let root = project(name, &[("main.byd", MAIN)]).canonicalize().unwrap();
    let plugin = root.parent().unwrap().join(format!("{name}-plugin"));
    put(&plugin, "plugin.toml", PLUGIN);
    put(&plugin, "src/notes.byd", PANEL);
    let snippet = r#"{"Line": {"prefix": "line", "body": "Text(\"${1:one}\", ${2:two})$0"}}"#;
    put(&plugin, "snippets/byld.json", snippet);
    // As a run before this one left it.
    let data = scratch(name).join("data");
    Plugins::at(&data).add(plugin.to_str().unwrap()).unwrap();
    let mut glow = open_in(&data, name, &root, "src/main.byd", "code", None);
    glow.wait_until("its panel", WAIT, |g| g.shows("Notes"));
    (glow, root.join("src/main.byd"), plugin)
}

/// What a panel drew last, which is handed to Iris's frame once.
#[derive(Default)]
struct Panel(Option<Arc<RenderFrame>>);

impl Panel {
    fn look(&mut self, glow: &Glow) -> &Self {
        for request in glow.frame.native_textures() {
            if let OwnedTextureSource::Frame { frame, .. } = &request.source {
                self.0 = Some(Arc::clone(frame));
            }
        }
        self
    }

    fn shows(&self, text: &str) -> bool {
        let texts = self.0.iter().flat_map(|f| f.texts());
        texts.into_iter().any(|t| t.text.contains(text))
    }

    /// Where `text` is in Iris's window, the panel being at `at`.
    fn place_of(&self, text: &str, at: (f32, f32)) -> (f32, f32) {
        let mut texts = self.0.iter().flat_map(|f| f.texts());
        let found = texts.find(|t| t.text == text).unwrap();
        (at.0 + found.x + 4.0, at.1 + found.y + 6.0)
    }

    fn wait(&mut self, glow: &mut Glow, text: &str) {
        let until = Instant::now() + WAIT;
        while !self.look(glow).shows(text) {
            let texts = self.0.iter().flat_map(|f| f.texts());
            let shown = || texts.map(|t| t.text.as_str()).collect::<Vec<_>>();
            assert!(Instant::now() < until, "{text} is not in {:?}", shown());
            glow.apply();
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

/// Where the panel's top left is.
fn corner(glow: &mut Glow) -> (f32, f32) {
    let panels = glow.controls(|n| n.name.as_deref() == Some("Notes"));
    let (_, at) = panels.last().unwrap();
    (at.x, at.y)
}

#[test]
fn a_panel_runs_beside_iris_and_follows_the_file_in_front() {
    let (mut glow, file, plugin) = with_plugin("plugin-panel");
    let mut panel = Panel::default();
    glow.tap("Notes");
    panel.wait(&mut glow, "src/main.byd: 5 words, at 1");

    // It is told where the caret is and what is typed.
    click_on(&mut glow, "\"hello\"");
    glow.key("end");
    type_keys(&mut glow, "\n// a note");
    panel.wait(&mut glow, "src/main.byd: 8 words, at 3");

    // The pointer is the panel's over it, and what it writes goes where the
    // caret is.
    let at = corner(&mut glow);
    glow.tap_at(panel.place_of("Press", at));
    panel.wait(&mut glow, "Pressed 1");
    glow.tap_at(panel.place_of("Sign", at));
    glow.wait_until("what it wrote", WAIT, |g| {
        let text = g.document_text(&file).unwrap();
        text.contains("// a note// signed\n")
    });

    // So are the keys, once it has the focus.
    let (x, y) = panel.place_of("Shout", at);
    glow.tap_at((x, y + 42.0));
    glow.type_text("Ada");
    panel.wait(&mut glow, "Name: Ada.");

    // An edit to its file is in it at once, and keeps what it had.
    let edited = PANEL.replace("Pressed {pressed}", "Pressed {pressed} times");
    put(&plugin, "src/notes.byd", &edited);
    panel.wait(&mut glow, "Pressed 1 times");
    // One with a mistake says where it is, and the next one is as it was.
    put(
        &plugin,
        "src/notes.byd",
        &edited.replace("Column #[", "Colum #["),
    );
    panel.wait(&mut glow, "Notes has a mistake");
    assert!(panel.shows("src/notes.byd:"), "it says where");
    put(&plugin, "src/notes.byd", &edited);
    panel.wait(&mut glow, "Pressed");
}

#[test]
fn a_panel_runs_a_program_only_after_a_yes() {
    let (mut glow, ..) = with_plugin("plugin-asks");
    let mut panel = Panel::default();
    glow.tap("Notes");
    panel.wait(&mut glow, "Pressed 0");
    let at = corner(&mut glow);
    glow.press_at(panel.place_of("Shout", at));
    glow.wait_until("why not", WAIT, |g| {
        g.shows_containing("not one of the programs this plugin may run")
    });

    // The panel of plugins says what it asks for.
    glow.key("mod+shift+p");
    glow.type_text("plugins");
    glow.wait_until("the action", WAIT, |g| g.has("Plugins"));
    glow.key("enter");
    glow.wait_until("what it asks for", WAIT, |g| {
        g.shows("let its panels run tr with any words")
            && g.shows("run tr a-z A-Z")
            && g.shows("Let it")
    });
    glow.tap("Let it");
    glow.wait_until("nothing more to ask", WAIT, |g| !g.shows("Let it"));
    glow.key("escape");

    // The panel is another now: one that may.
    panel = Panel::default();
    panel.wait(&mut glow, "Pressed 0");
    #[cfg(unix)]
    {
        glow.press_at(panel.place_of("Shout", at));
        glow.wait_until("what it ran", WAIT, |g| g.shows_containing("ABC"));
    }
}

#[test]
fn a_snippet_is_gone_through_with_tab() {
    let (mut glow, file, _) = with_plugin("plugin-snippet");
    click_on(&mut glow, "\"hello\"");
    glow.key("end");
    type_keys(&mut glow, "\nline");
    glow.wait_until("the snippet in the list", WAIT, |g| g.shows("Line"));
    glow.key("enter");
    let has = |g: &Glow, text: &str| g.document_text(&file).unwrap().contains(text);
    glow.wait_until("the snippet", WAIT, |g| has(g, "    Text(\"one\", two)"));
    glow.type_text("bye");
    glow.key("tab");
    glow.type_text("size: 3");
    glow.key("tab");
    glow.type_text(" // end");
    assert!(
        has(&glow, "    Text(\"bye\", size: 3) // end\n"),
        "{:?}",
        glow.document_text(&file)
    );
}

#[cfg(unix)]
#[test]
fn an_action_is_found_and_changes_the_file() {
    let (mut glow, file, _) = with_plugin("plugin-action");
    let run = |glow: &mut Glow| {
        glow.key("mod+shift+p");
        glow.type_text("shout it");
        glow.wait_until("the action", WAIT, |g| g.has("Shout it"));
        glow.press_key("enter");
    };
    run(&mut glow);
    glow.wait_until("the question", WAIT, |g| {
        g.shows_containing("waits for your yes")
    });
    glow.key("mod+shift+p");
    glow.type_text("plugins");
    glow.wait_until("the action", WAIT, |g| g.has("Plugins"));
    glow.press_key("enter");
    glow.wait_until("what it asks for", WAIT, |g| g.shows("Let it"));
    glow.tap("Let it");
    glow.key("escape");
    run(&mut glow);
    glow.wait_until("what it wrote", WAIT, |g| {
        g.document_text(&file).unwrap() == MAIN.to_uppercase()
    });
    click_on(&mut glow, "\"HELLO\"");
    glow.key("mod+z");
    assert_eq!(glow.document_text(&file).unwrap(), MAIN);
}

/// A panel in Iris's window as it is seen, with one of Iris's icons, which is
/// not in the plugin's folder.
#[test]
fn a_panel_is_drawn_with_the_icons_of_iris() {
    let root = project("plugin-shot", &[("main.byd", MAIN)]);
    let plugin = root.parent().unwrap().join("plugin-shot-plugin");
    put(&plugin, "plugin.toml", PLUGIN);
    let panel = PANEL.replace(
        "        Text(\"Pressed",
        "        iris.Icon(name: \"plug\", color: 0xFF2EC4, size: 120)\n        Text(\"Pressed",
    );
    put(&plugin, "src/notes.byd", &panel);
    let png = picture("plugin-panel");
    let shoot = |ms| {
        let data = scratch("plugin-shot").join("data");
        Plugins::at(&data).add(plugin.to_str().unwrap()).unwrap();
        let layout = Layout {
            mode: "code".to_owned(),
            side: "tools/notes".to_owned(),
            tabs: vec!["src/main.byd".to_owned()],
            active: "src/main.byd".to_owned(),
            ..Layout::default()
        };
        Shelf::at(&data).save_layout(&root, &layout).unwrap();
        let apps = Arc::new(DiscoverySource::at(run_dir("plugin-shot")));
        let project = Some(root.as_path().to_owned());
        let start = Start {
            project,
            attach: None,
        };
        let shot = Shot::after(ms).system_dark(true).scale(1.0);
        match iris::with(
            Iris::with_source(data, apps, start).with_system_language(iris::words::Language::En),
        )
        .shot(&png, &shot)
        {
            Err(ByardError::Platform(why)) if why.starts_with("no GPU") => {
                println!("skipped: {why}");
                false
            }
            done => done.is_ok(),
        }
    };
    let Some(found) = patiently(800, shoot, || near(&png, [0xFF, 0x2E, 0xC4], 24)) else {
        return;
    };
    assert!(
        found > 800,
        "{found} points of the icon in {}",
        png.display()
    );
}

#[test]
fn the_plugin_iris_writes_to_begin_with_runs() {
    let root = project("plugin-new", &[("main.byd", MAIN)]);
    let data = scratch("plugin-new").join("data");
    Plugins::at(&data).create(&data).unwrap();
    let mut glow = open_in(&data, "plugin-new", &root, "src/main.byd", "code", None);
    glow.wait_until("its panel", WAIT, |g| g.shows("File"));
    let mut panel = Panel::default();
    glow.tap("File");
    panel.wait(&mut glow, "4 lines, 5 words");
    let panels = glow.controls(|n| n.name.as_deref() == Some("File"));
    let (_, at) = panels.last().unwrap();
    let at = (at.x, at.y);
    glow.press_at(panel.place_of("Write the date here", at));
    let file = root.join("src/main.byd");
    glow.wait_until("the date", WAIT, |g| {
        let text = g.document_text(&file).unwrap();
        let day = text.split("View").next().unwrap();
        day.len() == 10 && day.split('-').count() == 3
    });
}

#[test]
fn a_panel_reaches_the_network_only_after_a_yes() {
    let (mut glow, _, plugin) = with_plugin("plugin-network");
    let panel = r#"
View Notes() {
    inject System as system
    Button("Go") => system.openUrl("https://example.com")
}
"#;
    put(&plugin, "src/notes.byd", panel);
    glow.tap("Notes");
    let mut panel = Panel::default();
    panel.wait(&mut glow, "Notes has a mistake");
    let texts: Vec<&str> = panel
        .0
        .iter()
        .flat_map(|f| f.texts())
        .map(|t| t.text.as_str())
        .collect();
    assert!(
        texts.iter().any(|t| t.contains("need `network = true`")),
        "{texts:?}"
    );

    let manifest = PLUGIN.replace("programs", "network = true\nprograms");
    put(&plugin, "plugin.toml", &manifest);
    glow.key("mod+shift+p");
    glow.type_text("plugins");
    glow.wait_until("the action", WAIT, |g| g.has("Plugins"));
    glow.key("enter");
    glow.wait_until("the question", WAIT, |g| g.shows("use the network"));
    glow.tap("Let it");
    glow.key("escape");
    panel = Panel::default();
    panel.wait(&mut glow, "Go");
}
