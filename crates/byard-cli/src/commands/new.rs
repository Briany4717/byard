//! `byard new <name>`, scaffold a new Byard project (RFC-0006 §4, decision C6).

use crate::style;
use byard_project::starter::{self, Starter};
use std::path::Path;

pub fn run(name: &str, starter: Option<&str>) -> Result<(), String> {
    validate_name(name)?;
    let starter = match starter {
        None => Starter::default(),
        Some(key) => Starter::named(key).ok_or_else(|| {
            let keys = Starter::ALL.map(Starter::key).join("`, `");
            format!("there is no starter `{key}`: they are `{keys}`")
        })?,
    };
    let dir = Path::new(name);
    if dir.exists() {
        return Err(format!("directory `{name}` already exists"));
    }
    let created = starter::create(dir, name, starter).map_err(|e| e.to_string())?;
    style::info(&format!("created {name}/"));
    for f in &created {
        style::info(&format!("created {}", f.display()));
    }
    style::ok(&format!("run `cd {name} && byard dev` to start"), None);
    Ok(())
}

fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("project name cannot be empty".to_string());
    }
    if name.starts_with('.') || name.starts_with('-') {
        return Err(format!(
            "project name `{name}` must not start with `.` or `-`"
        ));
    }
    if name
        .chars()
        .any(|c| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
    {
        return Err(format!(
            "project name `{name}` must contain only ASCII letters, digits, `-`, or `_`"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_validation_rejects_bad_names() {
        assert!(validate_name("").is_err());
        assert!(validate_name(".hidden").is_err());
        assert!(validate_name("-dash").is_err());
        assert!(validate_name("has space").is_err());
        assert!(validate_name("good_name-1").is_ok());
    }

    #[test]
    fn a_starter_there_is_not_is_told_with_those_there_are() {
        let told = run("byard-new-of-no-kind", Some("game")).unwrap_err();
        assert!(told.contains("`game`") && told.contains("`list`"), "{told}");
        assert!(!Path::new("byard-new-of-no-kind").exists());
    }
}
