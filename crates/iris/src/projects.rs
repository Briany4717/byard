//! A project made in Iris: where it goes, and what it begins as
//! (`byard_project::starter`, which `byard new` uses too).

use std::path::{Path, PathBuf};

use byard_project::starter::{self, Starter};

use crate::layout::Recent;
use crate::tree;
use crate::words::{self, Arg, Language};

/// The folder of the projects of someone who has none yet, in their own.
const FIRST: &str = "Byard";

/// Where a new project would go.
#[derive(Debug, Clone, PartialEq, Eq, byard::IntoHostValue)]
pub struct Place {
    /// The folder it goes in.
    pub within: String,
    /// Its own folder, as a person reads it.
    pub shown: String,
    /// Why it cannot go there, or the empty text.
    pub problem: String,
}

/// The folder `within` names, or beside the last project that was opened, or
/// where a first one goes.
fn folder(within: &str, recent: &[Recent]) -> PathBuf {
    if !within.is_empty() {
        return PathBuf::from(within);
    }
    let beside = recent
        .first()
        .and_then(|last| Path::new(&last.path).parent());
    beside.map_or_else(
        || tree::home().unwrap_or_default().join(FIRST),
        Path::to_path_buf,
    )
}

/// Where a project called `title` goes in the folder `within`.
#[must_use]
pub fn place(title: &str, within: &str, recent: &[Recent]) -> Place {
    place_in(Language::En, title, within, recent)
}

/// As [`place`], with user-facing messages spoken in `lang`.
#[must_use]
pub fn place_in(lang: Language, title: &str, within: &str, recent: &[Recent]) -> Place {
    let within = folder(within, recent);
    let name = starter::folder_name(title);
    let own = name.as_ref().map(|name| within.join(name));
    let taken = own.as_ref().is_some_and(|own| own.exists());
    Place {
        shown: tree::home_relative(own.as_deref().unwrap_or(&within)),
        problem: match name {
            Some(name) if taken => words::say(
                lang,
                "There is a {name} there already.",
                &[("name", Arg::from(name.as_str()))],
            ),
            None if !title.trim().is_empty() => {
                words::tr(lang, "Its name needs a letter or a number.").to_owned()
            }
            _ => String::new(),
        },
        within: within.to_string_lossy().into_owned(),
    }
}

/// Makes the project called `title` in the folder `within`, beginning as
/// `starter`, and gives its folder.
///
/// # Errors
///
/// What a person can do something about: its name, its folder, or the disk.
pub fn create(title: &str, within: &str, starter: &str) -> Result<PathBuf, String> {
    create_in(Language::En, title, within, starter)
}

/// As [`create`], with user-facing errors spoken in `lang`.
///
/// # Errors
///
/// What a person can do something about: its name, its folder, or the disk.
pub fn create_in(
    lang: Language,
    title: &str,
    within: &str,
    starter: &str,
) -> Result<PathBuf, String> {
    let title = title.trim();
    let place = place_in(lang, title, within, &[]);
    if !place.problem.is_empty() {
        return Err(place.problem);
    }
    let name =
        starter::folder_name(title).ok_or_else(|| words::tr(lang, "Give the project a name."))?;
    let starter = Starter::named(starter).unwrap_or_default();
    let within = PathBuf::from(place.within);
    let failed = |why: &dyn std::fmt::Display| {
        let error = why.to_string();
        words::say(
            lang,
            "cannot make {shown}: {error}",
            &[
                ("shown", Arg::from(place.shown.as_str())),
                ("error", Arg::from(error.as_str())),
            ],
        )
    };
    std::fs::create_dir_all(&within).map_err(|e| failed(&e))?;
    let own = within.join(name);
    starter::create(&own, title, starter).map_err(|e| failed(&e))?;
    Ok(own)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_goes_beside_the_last_one_that_was_opened() {
        let last = Recent {
            name: "shop".into(),
            path: "/work/shop".into(),
            shown: String::new(),
        };
        let place = place("Tea list", "", &[last]);
        assert_eq!(Path::new(&place.within), Path::new("/work"));
        assert!(place.shown.ends_with("tea-list"), "{place:?}");
        assert_eq!(place.problem, "");
        assert!(folder("", &[]).ends_with(FIRST));
        assert_eq!(folder("/other", &[]), Path::new("/other"));
    }

    #[test]
    fn it_is_made_once() {
        let within = std::env::temp_dir().join(format!("iris-project-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&within);
        let path = within.to_string_lossy();
        let own = create(" Tea list ", &path, "list").unwrap();
        assert!(own.ends_with("tea-list") && own.join("main.byd").is_file());
        let again = create("tea LIST", &path, "list").unwrap_err();
        assert_eq!(again, "There is a tea-list there already.");
        assert!(create("...", &path, "list").is_err());
        assert!(create("", &path, "list").is_err());
        let _ = std::fs::remove_dir_all(&within);
    }
}
