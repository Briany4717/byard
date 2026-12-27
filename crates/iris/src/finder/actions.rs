//! Iris's actions as Search Everywhere finds them. The view runs one by
//! its id (`toolbar.byd`, `runAction`); this list is what is searched and
//! shown, with the keys that do the same, as the settings have them.

use byard_core::KeyChord;

use super::index::{Entry, Kind};
use crate::settings::Prefs;
use crate::words::{self, Language};

/// One action.
#[derive(Debug, Clone, Copy)]
pub struct Action {
    /// What the view runs it by.
    pub id: &'static str,
    /// Its name, as a menu would say it.
    pub name: &'static str,
    /// The setting with the keys that run it too, or the empty text.
    pub keys: &'static str,
    /// Other words it is found by.
    pub words: &'static str,
}

impl Action {
    /// Its entry in the index: its keys in `prefs`, as the platform writes
    /// them, are its detail.
    #[must_use]
    pub fn entry(&self, prefs: &Prefs, lang: Language) -> Entry {
        let keys = KeyChord::parse(prefs.text(self.keys));
        let detail = keys.map_or_else(|_| String::new(), |chord| crate::settings::shown(&chord));
        let also = if lang.is_spanish() {
            let mut text = String::from(self.name);
            if !self.words.is_empty() {
                text.push(' ');
                text.push_str(self.words);
                let translated = words::tr(lang, self.words);
                if translated != self.words && !translated.is_empty() {
                    text.push(' ');
                    text.push_str(translated);
                }
            }
            text
        } else {
            String::from(self.words)
        };
        Entry {
            kind: Kind::Action,
            name: String::from(words::tr(lang, self.name)),
            detail,
            also,
            file: String::new(),
            line: 0,
            action: String::from(self.id),
        }
    }
}

/// Every action, in the order an empty query lists them.
pub const ACTIONS: &[Action] = &[
    Action {
        id: "recent",
        name: "Recent Locations",
        keys: "keymap.recent",
        words: "history visited edited places",
    },
    Action {
        id: "new",
        name: "Create a project",
        keys: "",
        words: "new start begin app",
    },
    Action {
        id: "file",
        name: "New file",
        keys: "",
        words: "create add view byd",
    },
    Action {
        id: "folder",
        name: "New folder",
        keys: "",
        words: "create add directory",
    },
    Action {
        id: "rename",
        name: "Rename the file",
        keys: "",
        words: "name move",
    },
    Action {
        id: "open",
        name: "Open...",
        keys: "keymap.open",
        words: "project folder",
    },
    Action {
        id: "close",
        name: "Close project",
        keys: "",
        words: "",
    },
    Action {
        id: "check",
        name: "Check the project",
        keys: "keymap.check",
        words: "problems errors byard check",
    },
    Action {
        id: "editor",
        name: "Open in editor",
        keys: "keymap.editor",
        words: "external code",
    },
    Action {
        id: "code",
        name: "Show the code",
        keys: "keymap.code",
        words: "mode text",
    },
    Action {
        id: "split",
        name: "Show the code and the canvas",
        keys: "keymap.split",
        words: "mode split design",
    },
    Action {
        id: "design",
        name: "Show the canvas",
        keys: "keymap.design",
        words: "mode design previews",
    },
    Action {
        id: "project",
        name: "Show or hide the project",
        keys: "keymap.project",
        words: "files tree left",
    },
    Action {
        id: "problems",
        name: "Show or hide the problems",
        keys: "keymap.problems",
        words: "errors warnings",
    },
    Action {
        id: "structure",
        name: "Show the structure of the file",
        keys: "keymap.structure",
        words: "outline elements tree",
    },
    Action {
        id: "attributes",
        name: "Show the attributes",
        keys: "keymap.attributes",
        words: "properties inspector right",
    },
    Action {
        id: "live",
        name: "Show or hide the running app",
        keys: "keymap.live",
        words: "live running apps attach inspect",
    },
    Action {
        id: "run",
        name: "Run with byard dev",
        keys: "keymap.run",
        words: "start app",
    },
    Action {
        id: "cargo:test",
        name: "Run the tests with cargo",
        keys: "keymap.test",
        words: "rust test",
    },
    Action {
        id: "cargo:clippy",
        name: "Look for what can be better with cargo clippy",
        keys: "",
        words: "rust lint check",
    },
    Action {
        id: "cargo:build",
        name: "Build with cargo",
        keys: "",
        words: "rust compile",
    },
    Action {
        id: "cargo:fmt",
        name: "Reformat every Rust file",
        keys: "",
        words: "cargo fmt rustfmt",
    },
    Action {
        id: "again",
        name: "Run the last command again",
        keys: "keymap.again",
        words: "rust cargo repeat test",
    },
    Action {
        id: "debug",
        name: "Debug the program",
        keys: "keymap.debug",
        words: "rust cargo breakpoint lldb gdb",
    },
    Action {
        id: "stops",
        name: "Show where a program stops",
        keys: "",
        words: "rust debug breakpoints watch",
    },
    Action {
        id: "step:go",
        name: "Debug: go on",
        keys: "keymap.run",
        words: "continue resume",
    },
    Action {
        id: "step:pause",
        name: "Debug: pause",
        keys: "keymap.pause",
        words: "break",
    },
    Action {
        id: "step:over",
        name: "Debug: step over the call",
        keys: "keymap.step_over",
        words: "next",
    },
    Action {
        id: "step:into",
        name: "Debug: step into the call",
        keys: "keymap.step_into",
        words: "",
    },
    Action {
        id: "step:out",
        name: "Debug: step out of the call",
        keys: "keymap.step_out",
        words: "finish",
    },
    Action {
        id: "output",
        name: "Show the output",
        keys: "keymap.output",
        words: "rust cargo console terminal",
    },
    Action {
        id: "trace",
        name: "Run with a frame trace",
        keys: "",
        words: "profile start app",
    },
    Action {
        id: "stop",
        name: "Stop the app",
        keys: "keymap.stop",
        words: "end quit run",
    },
    Action {
        id: "detach",
        name: "Detach from the app",
        keys: "",
        words: "inspect disconnect",
    },
    Action {
        id: "reformat",
        name: "Reformat the code",
        keys: "keymap.reformat",
        words: "fmt format",
    },
    Action {
        id: "back",
        name: "Back",
        keys: "keymap.back",
        words: "navigate previous",
    },
    Action {
        id: "forward",
        name: "Forward",
        keys: "keymap.forward",
        words: "navigate next",
    },
    Action {
        id: "feedback",
        name: "Say what you think",
        keys: "",
        words: "feedback report bug problem issue comment telemetry",
    },
    Action {
        id: "steps",
        name: "First steps",
        keys: "",
        words: "guide tour tips help tutorial begin",
    },
    Action {
        id: "settings",
        name: "Settings",
        keys: "keymap.settings",
        words: "preferences density editor",
    },
    Action {
        id: "themes",
        name: "Choose a theme",
        keys: "keymap.themes",
        words: "colours colors dark light appearance palette",
    },
    Action {
        id: "plugins",
        name: "Plugins",
        keys: "",
        words: "extensions addons snippets languages install",
    },
    Action {
        id: "notifications",
        name: "Notifications",
        keys: "",
        words: "messages",
    },
    Action {
        id: "save",
        name: "Save",
        keys: "keymap.save",
        words: "write file",
    },
    Action {
        id: "save_all",
        name: "Save all",
        keys: "keymap.save_all",
        words: "write files",
    },
    Action {
        id: "close_tab",
        name: "Close the file",
        keys: "keymap.close_tab",
        words: "tab",
    },
    Action {
        id: "reopen_tab",
        name: "Open the file closed last",
        keys: "keymap.reopen_tab",
        words: "tab undo closed",
    },
    Action {
        id: "settings_file",
        name: "Open settings.json",
        keys: "",
        words: "preferences keymap configuration",
    },
    Action {
        id: "project_settings",
        name: "Open the project's settings",
        keys: "",
        words: "preferences .iris settings.json configuration",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_chord_reads_and_every_id_is_one_action() {
        let mut ids: Vec<&str> = ACTIONS.iter().map(|a| a.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), ACTIONS.len());
        let prefs = Prefs::default();
        for action in ACTIONS.iter().filter(|a| !a.keys.is_empty()) {
            assert_ne!(
                action.entry(&prefs, Language::En).detail,
                "",
                "{}",
                action.id
            );
        }
    }

    /// The view runs each action by its id: every id here is one
    /// `runAction` knows.
    #[test]
    fn the_view_runs_every_action() {
        let view = include_str!("../bar.byd");
        for action in ACTIONS {
            assert!(
                view.contains(&format!("id == \"{}\"", action.id)),
                "bar.byd's runAction has no \"{}\"",
                action.id
            );
        }
    }
}
