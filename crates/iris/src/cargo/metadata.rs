//! What there is to build and to run in a project, as `cargo metadata` tells
//! it.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;

use super::CargoAsk;
use crate::words::{self, Language};

/// Something `cargo` builds, for the menu it is chosen from.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct Target {
    /// The package it is of.
    pub package: String,
    /// `bin`, `example`, `test`, `bench` or `lib`.
    pub kind: String,
    /// Its name.
    pub name: String,
    /// Whether it is of the project that is open, and not of another one in its
    /// workspace.
    pub own: bool,
}

/// What a project has.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct Targets {
    /// The package in the project's folder, or the empty text for a folder that
    /// holds several.
    pub package: String,
    /// What can be run: the programs of the project first, then its examples,
    /// then those of the rest.
    pub programs: Vec<Target>,
    /// What `cargo` says is wrong with the project's files, or the empty text.
    pub problem: String,
}

#[derive(Debug, Deserialize)]
struct Read {
    packages: Vec<Package>,
}

#[derive(Debug, Deserialize)]
struct Package {
    name: String,
    manifest_path: PathBuf,
    default_run: Option<String>,
    targets: Vec<Built>,
}

#[derive(Debug, Deserialize)]
struct Built {
    name: String,
    kind: Vec<String>,
    src_path: PathBuf,
}

impl Built {
    /// The word `cargo` picks it with.
    fn word(&self) -> Option<&'static str> {
        self.kind.iter().find_map(|kind| match kind.as_str() {
            "bin" => Some("bin"),
            "example" => Some("example"),
            "test" => Some("test"),
            "bench" => Some("bench"),
            "lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro" => Some("lib"),
            _ => None,
        })
    }
}

/// The packages of a workspace, with what each builds.
#[derive(Debug, Default)]
pub struct Workspace {
    packages: Vec<Package>,
}

// Cargo metadata can spell the same path without the verbatim prefix
// that canonicalize adds on Windows. Compare both in the same form.
fn comparable(path: &Path) -> Cow<'_, Path> {
    if cfg!(windows) && path.to_str().is_some_and(|s| s.starts_with(r"\\?\")) {
        Cow::Owned(PathBuf::from(crate::tree::shown(path)))
    } else {
        Cow::Borrowed(path)
    }
}

impl Workspace {
    /// That of the project in `root`.
    ///
    /// # Errors
    ///
    /// What `cargo` says is wrong with its files.
    pub fn read(root: &Path) -> Result<Self, String> {
        Self::read_in(Language::En, root)
    }

    /// [`read`](Self::read) with errors written in `lang`.
    ///
    /// # Errors
    ///
    /// What `cargo` says is wrong with its files.
    pub fn read_in(lang: Language, root: &Path) -> Result<Self, String> {
        let cargo = crate::programs::find("cargo")
            .ok_or_else(|| words::tr(lang, "`cargo` is not installed"))?;
        let mut command = Command::new(cargo);
        crate::programs::with_its_own(&mut command);
        let out = command
            .args(["metadata", "--no-deps", "--format-version", "1"])
            .args(["--color", "never"])
            .current_dir(root)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            let said = String::from_utf8_lossy(&out.stderr);
            let said = said.trim().trim_start_matches("error: ");
            return Err(said
                .lines()
                .next()
                .unwrap_or_else(|| words::tr(lang, "it failed"))
                .to_owned());
        }
        Self::parse(&out.stdout)
    }

    fn parse(json: &[u8]) -> Result<Self, String> {
        let mut read: Read = serde_json::from_slice(json).map_err(|e| e.to_string())?;
        for package in &mut read.packages {
            if let Cow::Owned(path) = comparable(&package.manifest_path) {
                package.manifest_path = path;
            }
            for target in &mut package.targets {
                if let Cow::Owned(path) = comparable(&target.src_path) {
                    target.src_path = path;
                }
            }
        }
        Ok(Self {
            packages: read.packages,
        })
    }

    /// What there is for the project in `root`.
    #[must_use]
    pub fn targets(&self, root: &Path) -> Targets {
        let root = comparable(root);
        let root = root.as_ref();
        let is_own = |p: &Package| p.manifest_path.parent() == Some(root);
        let mut programs: Vec<(u8, Target)> = Vec::new();
        for package in &self.packages {
            let own = is_own(package);
            for built in &package.targets {
                let Some(kind @ ("bin" | "example")) = built.word() else {
                    continue;
                };
                // The one a package says is run comes first.
                let first = package.default_run.as_ref() == Some(&built.name);
                let place = u8::from(!own) * 4 + u8::from(kind != "bin") * 2 + u8::from(!first);
                programs.push((
                    place,
                    Target {
                        package: package.name.as_str().to_owned(),
                        kind: kind.to_owned(),
                        name: built.name.as_str().to_owned(),
                        own,
                    },
                ));
            }
        }
        programs.sort_by(|a, b| (a.0, &a.1.name).cmp(&(b.0, &b.1.name)));
        let own = self.packages.iter().find(|p| is_own(p));
        Targets {
            package: own.map(|p| p.name.as_str().to_owned()).unwrap_or_default(),
            programs: programs.into_iter().map(|p| p.1).collect(),
            problem: String::new(),
        }
    }

    /// What builds the file at `path`: its package, and which of its targets,
    /// as `command` would be asked for it.
    #[must_use]
    pub fn ask_for(&self, path: &Path, command: &str) -> CargoAsk {
        let path = comparable(path);
        let path = path.as_ref();
        let mut ask = CargoAsk {
            command: command.to_owned(),
            ..CargoAsk::default()
        };
        // The nearest one, for a package that is in the folder of another.
        let packages = self.packages.iter().filter_map(|p| {
            let folder = p.manifest_path.parent()?;
            path.starts_with(folder).then_some((folder, p))
        });
        let Some((folder, package)) = packages.max_by_key(|(f, _)| f.as_os_str().len()) else {
            return ask;
        };
        package.name.clone_into(&mut ask.package);
        // The one whose first file it is, or whose folder it is in when that is
        // one of its own (`tests/it/`, and not `tests/`).
        let shared = ["src", "tests", "examples", "benches", "src/bin"].map(|f| folder.join(f));
        let of = package.targets.iter().filter_map(|t| {
            let its = t.src_path.parent()?;
            let near = if t.src_path == path {
                usize::MAX
            } else if path.starts_with(its) && its != folder && !shared.iter().any(|f| f == its) {
                its.as_os_str().len()
            } else {
                return None;
            };
            Some((near, t))
        });
        let in_src = || {
            let lib = package.targets.iter().find(|t| t.word() == Some("lib"));
            let bin = || package.targets.iter().find(|t| t.word() == Some("bin"));
            lib.or_else(bin).filter(|_| path.starts_with(&shared[0]))
        };
        let target = of.max_by_key(|(near, _)| *near).map(|(_, t)| t);
        if let Some((target, kind)) = target.or_else(in_src).and_then(|t| Some((t, t.word()?))) {
            kind.clone_into(&mut ask.kind);
            target.name.clone_into(&mut ask.target);
        }
        ask
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace() -> Workspace {
        let target = |kind: &str, name: &str, path: &str| serde_json::json!({ "kind": [kind], "name": name, "src_path": path });
        let json = serde_json::json!({ "packages": [
            { "name": "other", "manifest_path": "/w/other/Cargo.toml", "targets": [
                target("bin", "other", "/w/other/src/main.rs"),
            ] },
            { "name": "app", "manifest_path": "/w/app/Cargo.toml", "default_run": "tool", "targets": [
                target("lib", "app", "/w/app/src/lib.rs"),
                target("bin", "app", "/w/app/src/main.rs"),
                target("bin", "tool", "/w/app/src/bin/tool/main.rs"),
                target("example", "demo", "/w/app/examples/demo.rs"),
                target("test", "it", "/w/app/tests/it/main.rs"),
                target("test", "one", "/w/app/tests/one.rs"),
            ] },
            { "name": "inner", "manifest_path": "/w/app/crates/inner/Cargo.toml", "targets": [
                target("lib", "inner", "/w/app/crates/inner/src/lib.rs"),
                target("test", "it", "/w/app/crates/inner/tests/it/main.rs"),
            ] },
        ] });
        Workspace::parse(json.to_string().as_bytes()).unwrap()
    }

    #[test]
    fn the_programs_of_the_project_come_first() {
        let targets = workspace().targets(Path::new("/w/app"));
        assert_eq!(targets.package, "app");
        let names: Vec<_> = targets
            .programs
            .iter()
            .map(|t| (&*t.kind, &*t.name, t.own))
            .collect();
        assert_eq!(
            names,
            [
                ("bin", "tool", true),
                ("bin", "app", true),
                ("example", "demo", true),
                ("bin", "other", false),
            ]
        );
    }

    #[cfg(windows)]
    #[test]
    fn canonical_paths_match_cargo_metadata() {
        let json = serde_json::json!({ "packages": [{
            "name": "app", "manifest_path": r"C:\w\app\Cargo.toml",
            "targets": [
                { "kind": ["bin"], "name": "tool", "src_path": r"C:\w\app\src\bin\tool.rs" }
            ]
        }] });
        let workspace = Workspace::parse(json.to_string().as_bytes()).unwrap();
        let root = Path::new(r"\\?\C:\w\app");
        assert_eq!(workspace.targets(root).package, "app");
        let ask = workspace.ask_for(&root.join("src/bin/tool.rs"), "run");
        assert_eq!(
            (&*ask.package, &*ask.kind, &*ask.target),
            ("app", "bin", "tool")
        );
    }

    #[test]
    fn a_file_is_built_by_the_target_it_is_of() {
        let workspace = workspace();
        let of = |path: &str| {
            let ask = workspace.ask_for(Path::new(path), "test");
            (ask.package, ask.kind, ask.target)
        };
        let ask = |package: &str, kind: &str, target: &str| {
            (package.to_owned(), kind.to_owned(), target.to_owned())
        };
        assert_eq!(of("/w/app/src/a/b.rs"), ask("app", "lib", "app"));
        assert_eq!(of("/w/app/src/main.rs"), ask("app", "bin", "app"));
        assert_eq!(of("/w/app/src/bin/tool/more.rs"), ask("app", "bin", "tool"));
        assert_eq!(
            of("/w/app/tests/it/common/mod.rs"),
            ask("app", "test", "it")
        );
        assert_eq!(of("/w/app/tests/one.rs"), ask("app", "test", "one"));
        assert_eq!(of("/w/app/examples/demo.rs"), ask("app", "example", "demo"));
        assert_eq!(of("/w/other/src/a.rs"), ask("other", "bin", "other"));
        assert_eq!(
            of("/w/app/crates/inner/src/a.rs"),
            ask("inner", "lib", "inner")
        );
        assert_eq!(
            of("/w/app/crates/inner/tests/it/helper.rs"),
            ask("inner", "test", "it")
        );
        assert_eq!(
            of("/w/app/crates/inner/tests/it-extra/a.rs"),
            ask("inner", "", "")
        );
        assert_eq!(of("/w/app/crates/inner-extra/src/a.rs"), ask("app", "", ""));
        assert_eq!(of("/w/app-extra/src/a.rs"), ask("", "", ""));
        assert_eq!(of("/elsewhere/a.rs"), ask("", "", ""));
    }
}
