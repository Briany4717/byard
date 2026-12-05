//! `byard new <name>`, scaffold a new Byard project (RFC-0006 §4, decision C6).

use crate::style;
use byard_compiler::edition::Edition;
use std::path::{Path, PathBuf};

pub fn run(name: &str) -> Result<(), String> {
    validate_name(name)?;

    let dir = PathBuf::from(name);
    if dir.exists() {
        return Err(format!("directory `{name}` already exists"));
    }

    // Create the directory first so we can track files for atomic rollback (C6).
    std::fs::create_dir(&dir).map_err(|e| format!("cannot create `{name}/`: {e}"))?;

    let mut created: Vec<PathBuf> = vec![];

    let result = write_project_files(&dir, name, &mut created);
    if let Err(e) = result {
        // Atomic rollback: remove everything we touched (C6).
        for f in &created {
            let _ = std::fs::remove_file(f);
        }
        let _ = std::fs::remove_dir(&dir);
        return Err(e);
    }

    style::info(&format!("created {name}/"));
    for f in &created {
        style::info(&format!("created {}", f.display()));
    }
    style::ok(&format!("run `cd {name} && byard dev` to start"), None);
    Ok(())
}

fn write_project_files(dir: &Path, name: &str, created: &mut Vec<PathBuf>) -> Result<(), String> {
    let write = |rel: &str, contents: String, created: &mut Vec<PathBuf>| -> Result<(), String> {
        let path = dir.join(rel);
        std::fs::write(&path, contents)
            .map_err(|e| format!("cannot write `{}`: {e}", path.display()))?;
        created.push(path);
        Ok(())
    };

    write("byard.toml", starter_manifest(name), created)?;

    write("main.byd", starter_view(name), created)?;

    write(".gitignore", "/target\n".to_string(), created)?;

    Ok(())
}

/// A new project is written in the newest edition: it has no program yet whose
/// meaning an older one would keep, and a manifest that named none would hold
/// it to the baseline for good.
fn starter_manifest(name: &str) -> String {
    format!(
        "[project]\nname    = \"{name}\"\nentry   = \"main.byd\"\nedition = \"{}\"\n",
        Edition::LATEST
    )
}

fn starter_view(name: &str) -> String {
    format!(
        r#"// {name}, starter view
// Edit and save; the window updates instantly.
View Main() {{
    var count = 0
    var label = "hello"

    Column #[gap: 20, p: 32, align: center, justify: center] {{
        Text("{{label}}, tapped {{count}} times") #[size: 24, color: 0xFFFFFF]

        Button("Tap me") #[bg: 0x3B82F6, radius: 8, p: (vertical: 10, horizontal: 20),
                           color: 0xFFFFFF, weight: bold] => count++

        TextField #[bg: 0x374151, radius: 6, p: (horizontal: 12), height: 36,
                    color: 0xFFFFFF, bind: label]
    }}
}}
"#
    )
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
    fn a_new_project_is_in_the_newest_edition_and_checks_clean() {
        // RFC-0006 §4: the scaffold must pass `byard check` as it is written,
        // read from disk through its own manifest, with no warning either.
        let dir = std::env::temp_dir().join(format!("byard-new-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a temporary directory");
        write_project_files(&dir, "demo", &mut Vec::new()).expect("the files are written");

        let manifest = crate::manifest::Manifest::discover(Some(&dir)).expect("a manifest");
        assert_eq!(manifest.edition, Edition::LATEST);
        let (program, _) = crate::deps::resolve_project(&manifest).expect("a program");
        let found = crate::commands::check::check_program(&program);
        assert!(found.is_empty(), "the scaffold must check clean: {found:?}");
        // The new `Len` forms, with no `px`/`py`.
        let src = starter_view("demo");
        assert!(
            !src.contains("px:") && !src.contains("py:"),
            "starter still uses px/py"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn name_validation_rejects_bad_names() {
        assert!(validate_name("").is_err());
        assert!(validate_name(".hidden").is_err());
        assert!(validate_name("-dash").is_err());
        assert!(validate_name("has space").is_err());
        assert!(validate_name("good_name-1").is_ok());
    }
}
