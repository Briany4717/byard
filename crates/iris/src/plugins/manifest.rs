//! What a plugin says of itself, in its `plugin.toml`.

use std::collections::BTreeSet;
use std::path::Path;

use byard_core::KeyChord;
use serde::Deserialize;

use crate::words::{self, Arg, Language};

/// The file that makes a folder a plugin.
pub const FILE: &str = "plugin.toml";
/// What a plugin whose panels use the network asks for.
pub const NETWORK: &str = "use the network";

/// What an action that runs `command` asks for. Two that are not the same
/// command never read the same: a word that could be two, or part of another,
/// is between quotes.
#[must_use]
pub fn asks_to_run(command: &[String]) -> String {
    command.iter().fold("run".to_owned(), |mut all, word| {
        all.push(' ');
        all.push_str(&plain(word));
        all
    })
}

/// What a plugin whose panels may run `program` asks for. It is not what an
/// action that runs it asks for: a panel gives the program what it wants.
#[must_use]
pub fn asks_for_program(program: &str) -> String {
    format!("let its panels run {} with any words", plain(program))
}

/// A parsed form of a persisted consent key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Consent<'a> {
    /// Panels may use the network.
    Network,
    /// An action may run this formatted command.
    Run(&'a str),
    /// Panels may run this formatted program with any arguments.
    Program(&'a str),
    /// An unrecognized key, kept as written.
    Other(&'a str),
}

impl<'a> Consent<'a> {
    /// Parses a canonical consent key stored in `plugins.json`.
    #[must_use]
    pub fn parse(key: &'a str) -> Self {
        if key == NETWORK {
            return Self::Network;
        }
        if let Some(program) = key
            .strip_prefix("let its panels run ")
            .and_then(|rest| rest.strip_suffix(" with any words"))
        {
            return Self::Program(program);
        }
        if let Some(command) = key.strip_prefix("run ") {
            return Self::Run(command);
        }
        Self::Other(key)
    }

    /// The display label for this consent key in English.
    #[must_use]
    pub fn display(self) -> std::borrow::Cow<'a, str> {
        self.display_in(Language::En)
    }

    /// The display label for this consent key in `lang`.
    #[must_use]
    pub fn display_in(self, lang: Language) -> std::borrow::Cow<'a, str> {
        match self {
            Self::Network => std::borrow::Cow::Borrowed(words::tr(lang, NETWORK)),
            Self::Run(command) => std::borrow::Cow::Owned(words::say(
                lang,
                "run {command}",
                &[("command", Arg::from(command))],
            )),
            Self::Program(program) => std::borrow::Cow::Owned(words::say(
                lang,
                "let its panels run {program} with any words",
                &[("program", Arg::from(program))],
            )),
            Self::Other(key) => std::borrow::Cow::Borrowed(key),
        }
    }
}

/// Describes a persisted consent key for display in English.
///
/// Canonical keys stay in English inside `plugins.json` so existing grants
/// remain valid across language switches.
#[must_use]
pub fn describe_consent(key: &str) -> std::borrow::Cow<'_, str> {
    describe_consent_in(Language::En, key)
}

/// Describes a persisted consent key for display in `lang`.
///
/// Canonical keys stay in English inside `plugins.json` so existing grants
/// remain valid across language switches.
#[must_use]
pub fn describe_consent_in(lang: Language, key: &str) -> std::borrow::Cow<'_, str> {
    Consent::parse(key).display_in(lang)
}

/// `word`, between quotes unless it reads as one word and nothing else.
fn plain(word: &str) -> std::borrow::Cow<'_, str> {
    let is_plain = |c: char| c.is_alphanumeric() || "-_./:=@%+,{}~".contains(c);
    if !word.is_empty() && word.chars().all(is_plain) {
        word.into()
    } else {
        format!("{word:?}").into()
    }
}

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
        Self::read_in(Language::En, folder)
    }

    /// Reads the one of the plugin in `folder`, reporting errors in `lang`.
    ///
    /// # Errors
    ///
    /// What is wrong with it, as its author reads it.
    pub fn read_in(lang: Language, folder: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(folder.join(FILE)).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                words::say(
                    lang,
                    "there is no {file} in it",
                    &[("file", Arg::from(FILE))],
                )
            } else {
                let err = e.to_string();
                words::say(
                    lang,
                    "{file} cannot be read: {error}",
                    &[
                        ("file", Arg::from(FILE)),
                        ("error", Arg::from(err.as_str())),
                    ],
                )
            }
        })?;
        Self::parse_in(lang, &text)
    }

    /// Reads one from its text.
    ///
    /// # Errors
    ///
    /// What is wrong with it.
    pub fn parse(text: &str) -> Result<Self, String> {
        Self::parse_in(Language::En, text)
    }

    /// Reads one from its text, reporting errors in `lang`.
    ///
    /// # Errors
    ///
    /// What is wrong with it.
    pub fn parse_in(lang: Language, text: &str) -> Result<Self, String> {
        let read: Self = toml::from_str(text).map_err(|e| {
            let line = e
                .span()
                .map(|at| text[..at.start.min(text.len())].matches('\n').count() + 1);
            match line {
                Some(line) => words::say(
                    lang,
                    "{file}, line {line}: {message}",
                    &[
                        ("file", Arg::from(FILE)),
                        ("line", Arg::from(line)),
                        ("message", Arg::from(e.message())),
                    ],
                ),
                None => words::say(
                    lang,
                    "{file}: {message}",
                    &[
                        ("file", Arg::from(FILE)),
                        ("message", Arg::from(e.message())),
                    ],
                ),
            }
        })?;
        read.check(lang)?;
        Ok(read)
    }

    fn check(&self, lang: Language) -> Result<(), String> {
        known_by(lang, words::tr(lang, "the plugin"), &self.id)?;
        if self.name.trim().is_empty() {
            return Err(words::tr(lang, "its name is empty").into());
        }
        let mut ids = BTreeSet::new();
        for action in &self.actions {
            known_by(lang, words::tr(lang, "an action"), &action.id)?;
            if !ids.insert(&action.id) {
                return Err(words::say(
                    lang,
                    "two of its actions are \"{id}\"",
                    &[("id", Arg::from(action.id.as_str()))],
                ));
            }
            if action.run.first().is_none_or(|p| p.trim().is_empty()) {
                return Err(words::say(
                    lang,
                    "the action \"{id}\" runs nothing",
                    &[("id", Arg::from(action.id.as_str()))],
                ));
            }
            if !action.keys.is_empty() {
                KeyChord::parse(&action.keys).map_err(|e| {
                    words::say(
                        lang,
                        "the keys of \"{id}\": {error}",
                        &[
                            ("id", Arg::from(action.id.as_str())),
                            ("error", Arg::from(e.as_str())),
                        ],
                    )
                })?;
            }
        }
        ids.clear();
        for panel in &self.panels {
            known_by(lang, words::tr(lang, "a panel"), &panel.id)?;
            if !ids.insert(&panel.id) {
                return Err(words::say(
                    lang,
                    "two of its panels are \"{id}\"",
                    &[("id", Arg::from(panel.id.as_str()))],
                ));
            }
            // What the side has of its own.
            if ["Attributes", "Live"].contains(&panel.title.trim()) {
                return Err(words::say(
                    lang,
                    "a panel cannot be called \"{title}\"",
                    &[("title", Arg::from(panel.title.as_str()))],
                ));
            }
            let named = panel.view.chars().next().is_some_and(char::is_uppercase)
                && panel.view.chars().all(|c| c.is_alphanumeric() || c == '_');
            if !named {
                return Err(words::say(
                    lang,
                    "\"{view}\" is not the name of a view",
                    &[("view", Arg::from(panel.view.as_str()))],
                ));
            }
        }
        Ok(())
    }

    /// Everything it needs a yes for, as a person reads it: what its actions
    /// run, the programs of its panels, and the network. Each kind begins with
    /// words of its own, so a yes to one is never a yes to another.
    #[must_use]
    pub fn asks(&self) -> BTreeSet<String> {
        let actions = self.actions.iter().map(|a| asks_to_run(&a.run));
        let programs = self.programs.iter().map(|p| asks_for_program(p.trim()));
        let network = self.network.then(|| NETWORK.to_owned());
        actions.chain(programs).chain(network).collect()
    }
}

/// An id is part of file names and of the ids the views run things by.
fn known_by(lang: Language, what: &str, id: &str) -> Result<(), String> {
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    if id.is_empty() || id.len() > 60 || !id.chars().all(plain) || id.starts_with('-') {
        return Err(words::say(
            lang,
            "the id of {what} is \"{id}\": it is small letters, digits and hyphens",
            &[("what", Arg::from(what)), ("id", Arg::from(id))],
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        Consent, Gives, Manifest, NETWORK, Reads, asks_for_program, asks_to_run, describe_consent,
    };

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
        let asks: Vec<String> = read.asks().into_iter().collect();
        assert_eq!(
            asks,
            ["let its panels run git with any words", "run jq -S ."]
        );
        let least = Manifest::parse("id = \"a\"\nname = \"A\"").unwrap();
        assert!(least.asks().is_empty());
    }

    #[test]
    fn a_yes_to_one_thing_is_not_a_yes_to_another() {
        let run = |words: &[&str]| {
            let words: Vec<String> = words.iter().map(|w| (*w).to_owned()).collect();
            asks_to_run(&words)
        };
        assert_eq!(run(&["tr", "a-z", "A-Z"]), "run tr a-z A-Z");
        assert_eq!(run(&["tr", "a-z A-Z"]), "run tr \"a-z A-Z\"");
        assert_ne!(run(&["git"]), asks_for_program("git"));
        assert_ne!(
            run(&["git", "with", "any", "words"]),
            asks_for_program("git")
        );
        assert_ne!(run(&["a", ""]), run(&["a"]));
        assert_ne!(run(&["a", "\"b", "c\""]), run(&["a", "b c"]));
        assert!(
            [run(&["use", "the", "network"]), run(&[])]
                .iter()
                .all(|r| r != NETWORK)
        );
        assert_ne!(asks_for_program("the network"), NETWORK);
    }

    #[test]
    fn consent_keys_parse_and_describe_without_changing_storage() {
        assert_eq!(Consent::parse(NETWORK), Consent::Network);
        assert_eq!(describe_consent(NETWORK), NETWORK);

        let cmd = asks_to_run(&["jq".to_owned(), "-S".to_owned(), ".".to_owned()]);
        assert_eq!(Consent::parse(&cmd), Consent::Run("jq -S ."));
        assert_eq!(describe_consent(&cmd), cmd);

        let prog = asks_for_program("git");
        assert_eq!(Consent::parse(&prog), Consent::Program("git"));
        assert_eq!(describe_consent(&prog), prog);

        assert_eq!(Consent::parse("other"), Consent::Other("other"));
        assert_eq!(describe_consent("other"), "other");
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
