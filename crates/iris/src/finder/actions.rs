//! Iris's actions as Search Everywhere finds them. The view runs one by
//! its id (`toolbar.byd`, `runAction`); this list is what is searched and
//! shown, with the shortcut that does the same where there is one.

use byard_core::KeyChord;

use super::index::{Entry, Kind};

/// One action.
#[derive(Debug, Clone, Copy)]
pub struct Action {
    /// What the view runs it by.
    pub id: &'static str,
    /// Its name, as a menu would say it.
    pub name: &'static str,
    /// The chord that runs it too, as a `shortcut` writes it, or empty.
    pub chord: &'static str,
    /// Other words it is found by.
    pub words: &'static str,
}

impl Action {
    /// Its entry in the index: the shortcut, as the platform writes it, is
    /// its detail.
    #[must_use]
    pub fn entry(&self) -> Entry {
        let detail = if self.chord.is_empty() {
            String::new()
        } else {
            KeyChord::parse(self.chord).map_or_else(|_| String::new(), |c| c.label())
        };
        Entry {
            kind: Kind::Action,
            name: self.name.to_string(),
            detail,
            also: self.words.to_string(),
            file: String::new(),
            line: 0,
            action: self.id.to_string(),
        }
    }
}

/// Every action, in the order an empty query lists them.
pub const ACTIONS: &[Action] = &[
    Action {
        id: "recent",
        name: "Recent Locations",
        chord: "mod+shift+e",
        words: "history visited edited places",
    },
    Action {
        id: "open",
        name: "Open...",
        chord: "mod+o",
        words: "project folder",
    },
    Action {
        id: "close",
        name: "Close project",
        chord: "",
        words: "",
    },
    Action {
        id: "check",
        name: "Check the project",
        chord: "",
        words: "problems errors byard check",
    },
    Action {
        id: "editor",
        name: "Open in editor",
        chord: "",
        words: "external code",
    },
    Action {
        id: "code",
        name: "Show the code",
        chord: "",
        words: "mode text",
    },
    Action {
        id: "split",
        name: "Show the code and the canvas",
        chord: "",
        words: "mode split design",
    },
    Action {
        id: "design",
        name: "Show the canvas",
        chord: "",
        words: "mode design previews",
    },
    Action {
        id: "project",
        name: "Show or hide the project",
        chord: "mod+1",
        words: "files tree left",
    },
    Action {
        id: "problems",
        name: "Show or hide the problems",
        chord: "mod+6",
        words: "errors warnings",
    },
    Action {
        id: "structure",
        name: "Show the structure of the file",
        chord: "mod+7",
        words: "outline elements tree",
    },
    Action {
        id: "attributes",
        name: "Show the attributes",
        chord: "mod+9",
        words: "properties inspector right",
    },
    Action {
        id: "live",
        name: "Show or hide the running app",
        chord: "mod+8",
        words: "live running apps attach inspect",
    },
    Action {
        id: "run",
        name: "Run with byard dev",
        chord: "",
        words: "start app",
    },
    Action {
        id: "trace",
        name: "Run with a frame trace",
        chord: "",
        words: "profile start app",
    },
    Action {
        id: "stop",
        name: "Stop the app",
        chord: "",
        words: "end quit run",
    },
    Action {
        id: "detach",
        name: "Detach from the app",
        chord: "",
        words: "inspect disconnect",
    },
    Action {
        id: "reformat",
        name: "Reformat the code",
        chord: "",
        words: "fmt format",
    },
    Action {
        id: "back",
        name: "Back",
        chord: "",
        words: "navigate previous",
    },
    Action {
        id: "forward",
        name: "Forward",
        chord: "",
        words: "navigate next",
    },
    Action {
        id: "settings",
        name: "Settings",
        chord: "mod+,",
        words: "preferences density editor",
    },
    Action {
        id: "themes",
        name: "Choose a theme",
        chord: "",
        words: "colours colors dark light appearance palette",
    },
    Action {
        id: "notifications",
        name: "Notifications",
        chord: "",
        words: "messages",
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
        for action in ACTIONS.iter().filter(|a| !a.chord.is_empty()) {
            assert!(KeyChord::parse(action.chord).is_ok(), "{}", action.chord);
            assert_ne!(action.entry().detail, "");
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
