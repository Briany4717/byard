//! `--desktop <scene>` (RFC-0083 §15).

use std::collections::BTreeSet;
use std::path::Path;

use byard_compiler::{CompileError, Span};
use byard_desktop::Scene;

/// The scene `--desktop` names, by its path from where the command runs, for
/// the project in `root`. The calls it is made are told on the standard error.
pub fn played(name: Option<&str>, root: &Path) -> Result<Option<Scene>, String> {
    let Some(name) = name else {
        return Ok(None);
    };
    let scene = Scene::of_project(name, Path::new(""), root)?;
    Ok(Some(scene.echoing(|call| eprintln!("  {call}"))))
}

/// What is wrong with the scenes the scenarios of the project in `root` name.
pub fn wrong_scenes(root: &Path) -> Vec<CompileError> {
    // A scenario that cannot be read is for `byard test` to tell of.
    let scenarios = std::fs::read_dir(root.join("tests")).into_iter().flatten();
    let mut names = BTreeSet::new();
    for file in scenarios.filter_map(|entry| Some(entry.ok()?.path())) {
        if file.extension().is_none_or(|x| x != "toml") {
            continue;
        }
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let Ok(scenario) = text.parse::<toml::Table>() else {
            continue;
        };
        let tests = scenario.get("test").and_then(toml::Value::as_array);
        let tests = tests
            .into_iter()
            .flatten()
            .filter_map(toml::Value::as_table);
        let scenes = std::iter::once(&scenario)
            .chain(tests)
            .filter_map(|table| table.get("desktop")?.as_str());
        names.extend(scenes.map(String::from));
    }
    let wrong = names
        .iter()
        .filter_map(|name| Scene::of_project(name, root, root).err());
    wrong
        .flat_map(|wrong| {
            wrong
                .lines()
                .map(|line| CompileError::Project {
                    span: Span::new(0, 0),
                    message: line.into(),
                })
                .collect::<Vec<_>>()
        })
        .collect()
}
