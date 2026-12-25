//! What a plugin says of itself, in its `plugin.toml`.

use std::collections::BTreeSet;
use std::path::Path;

use byard_core::KeyChord;
use serde::Deserialize;

/// The file that makes a folder a plugin.
pub const FILE: &str = "plugin.toml";
/// What a plugin that uses the network asks for, among its commands.
pub const NETWORK: &str = "the network";

/// A plugin, as its file describes it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// What it is known by: small letters, digits and hyphens.
    pub id: String,
    /// Its name, as it is read.
    pub name: String,
    /// Its version.
    #[serde(default)]
    pub version: String,
    /// What it is for, in a line.
    #[serde(default)]
    pub about: String,
    /// Who made it.
    #[serde(default)]
    pub by: String,
    /// The programs its panels may run.
    #[serde(default)]
    pub programs: Vec<String>,
    /// Whether its panels use the network.
    #[serde(default)]
    pub network: bool,
    /// What it adds to the actions.
    #[serde(default, rename = "action")]
    pub actions: Vec<Action>,
    /// What it adds to the side.
    #[serde(default, rename = "panel")]
    pub panels: Vec<Panel>,
}

/// A program of a plugin's that a person runs from the search or with keys.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Action {
    /// What it is known by in its plugin.
    pub id: String,
    /// Its name, as a menu says it.
    pub title: String,
    /// The program and what it is given, each a word: no shell reads them.
    /// `{file}`, `{root}`, `{line}`, `{column}` and `{language}` are where the
    /// caret is, and a program that starts with `./` is in the plugin's folder.
    pub run: Vec<String>,
    /// The keys that run it too.
    #[serde(default)]
    pub keys: String,
    /// What it reads.
    #[serde(default)]
    pub reads: Reads,
    /// What is done with what it writes.
    #[serde(default)]
    pub gives: Gives,
    /// The languages it is for, or none for all.
    #[serde(default)]
    pub languages: Vec<String>,
}

/// What an action's program reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reads {
    /// Nothing.
    #[default]
    Nothing,
    /// What is selected, or the whole file when nothing is.
    Selection,
    /// The whole file.
    File,
}

/// What is done with what an action's program writes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Gives {
    /// Nothing.
    #[default]
    Nothing,
    /// It is said over the sheet.
    Notice,
    /// It goes where what was read is, or at the caret when nothing was.
    Text,
}

/// A view of a plugin's, shown beside the attributes.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Panel {
    /// What it is known by in its plugin.
    pub id: String,
    /// Its name.
    pub title: String,
    /// The view it is, of those in the plugin's `src/`.
    pub view: String,
}

impl Manifest {
    /// Reads the one of the plugin in `folder`.
    ///
    /// # Errors
    ///
    /// What is wrong with it, as its author reads it.
    pub fn read(folder: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(folder.join(FILE)).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => format!("there is no {FILE} in it"),
            _ => format!("{FILE} cannot be read: {e}"),
        })?;
        Self::parse(&text)
    }

    /// Reads one from its text.
    ///
    /// # Errors
    ///
    /// What is wrong with it.
    pub fn parse(text: &str) -> Result<Self, String> {
        let read: Self = toml::from_str(text).map_err(|e| {
            let line = e
                .span()
                .map(|at| text[..at.start.min(text.len())].matches('\n').count() + 1);
            match line {
                Some(line) => format!("{FILE}, line {line}: {}", e.message()),
                None => format!("{FILE}: {}", e.message()),
            }
        })?;
        read.check()?;
        Ok(read)
    }

    fn check(&self) -> Result<(), String> {
        known_by("the plugin", &self.id)?;
        if self.name.trim().is_empty() {
            return Err("its name is empty".to_owned());
        }
        let mut ids = BTreeSet::new();
        for action in &self.actions {
            known_by("an action", &action.id)?;
            if !ids.insert(&action.id) {
                return Err(format!("two of its actions are \"{}\"", action.id));
            }
            if action.run.first().is_none_or(|p| p.trim().is_empty()) {
                return Err(format!("the action \"{}\" runs nothing", action.id));
            }
            if !action.keys.is_empty() {
                KeyChord::parse(&action.keys)
                    .map_err(|e| format!("the keys of \"{}\": {e}", action.id))?;
            }
        }
        ids.clear();
        for panel in &self.panels {
            known_by("a panel", &panel.id)?;
            if !ids.insert(&panel.id) {
                return Err(format!("two of its panels are \"{}\"", panel.id));
            }
            // What the side has of its own.
            if ["Attributes", "Live"].contains(&panel.title.trim()) {
                return Err(format!("a panel cannot be called \"{}\"", panel.title));
            }
            let named = panel.view.chars().next().is_some_and(char::is_uppercase)
                && panel.view.chars().all(|c| c.is_alphanumeric() || c == '_');
            if !named {
                return Err(format!("\"{}\" is not the name of a view", panel.view));
            }
        }
        Ok(())
    }

    /// Every command it may run, as a person reads it: those of its actions
    /// whole, and the programs of its panels by name. The network is one more,
    /// [`NETWORK`], for a plugin whose panels use it.
    #[must_use]
    pub fn commands(&self) -> BTreeSet<String> {
        let actions = self.actions.iter().map(|a| a.run.join(" "));
        let programs = self.programs.iter().map(|p| p.trim().to_owned());
        let network = self.network.then(|| NETWORK.to_owned());
        actions.chain(programs).chain(network).collect()
    }
}

/// An id is part of file names and of the ids the views run things by.
fn known_by(what: &str, id: &str) -> Result<(), String> {
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    if id.is_empty() || id.len() > 60 || !id.chars().all(plain) || id.starts_with('-') {
        return Err(format!(
            "the id of {what} is \"{id}\": it is small letters, digits and hyphens"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Gives, Manifest, Reads};

    const WHOLE: &str = r#"
id = "json-tools"
name = "JSON tools"
version = "1.0.0"
about = "Sorts JSON"
programs = ["git"]

[[action]]
id = "sort"
title = "Sort the keys"
keys = "mod+alt+s"
run = ["jq", "-S", "."]
reads = "selection"
gives = "text"
languages = ["json"]

[[panel]]
id = "notes"
title = "Notes"
view = "Notes"
"#;

    #[test]
    fn a_plugin_says_what_it_brings_and_what_it_runs() {
        let read = Manifest::parse(WHOLE).unwrap();
        assert_eq!(read.actions[0].reads, Reads::Selection);
        assert_eq!(read.actions[0].gives, Gives::Text);
        assert_eq!(read.panels[0].view, "Notes");
        let commands: Vec<String> = read.commands().into_iter().collect();
        assert_eq!(commands, ["git", "jq -S ."]);
        let least = Manifest::parse("id = \"a\"\nname = \"A\"").unwrap();
        assert!(least.commands().is_empty());
    }

    #[test]
    fn what_is_wrong_is_said_where_it_is() {
        let said = |text: &str| Manifest::parse(text).unwrap_err();
        assert!(said("id = \"a\"").contains("missing field `name`"));
        assert!(said("id = \"a\"\nname = \"A\"\ncolor = 1").starts_with("plugin.toml, line 3:"));
        assert!(said("id = \"../a\"\nname = \"A\"").contains("small letters"));
        assert!(said("id = \"-a\"\nname = \"A\"").contains("small letters"));
        assert!(said(&WHOLE.replace("[\"jq\", \"-S\", \".\"]", "[]")).contains("runs nothing"));
        assert!(said(&WHOLE.replace("mod+alt+s", "hyper+s")).starts_with("the keys of \"sort\""));
        assert!(said(&WHOLE.replace("\"Notes\"\n", "\"notes\"\n")).contains("name of a view"));
        let twice = format!("{WHOLE}\n[[panel]]\nid = \"notes\"\ntitle = \"N\"\nview = \"N\"");
        assert!(said(&twice).contains("two of its panels"));
    }
}
