//! Which program debugs, and how it is told what to run.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

use crate::programs;
use crate::words::{self, Arg, Language};

/// The ones Iris knows how to talk to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// LLVM's, which comes with Xcode.
    Lldb,
    /// The one of a VS Code extension.
    CodeLldb,
    /// GDB, from its version 14.
    Gdb,
}

/// A program that debugs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Adapter {
    kind: Kind,
    program: PathBuf,
}

/// What is run in it.
pub(super) struct Launch<'a> {
    pub(super) program: &'a Path,
    pub(super) words: &'a [String],
    pub(super) folder: &'a Path,
}

impl Adapter {
    /// The one at `own`, or the first there is when that is empty.
    ///
    /// # Errors
    ///
    /// How to get one, when there is none.
    pub(super) fn find(lang: Language, own: &str) -> Result<Self, String> {
        if !own.is_empty() {
            let program = PathBuf::from(own);
            return if program.is_file() {
                Ok(Self::of(program))
            } else {
                Err(words::say(
                    lang,
                    "there is no debugger at {path}, as the settings say",
                    &[("path", Arg::from(own))],
                ))
            };
        }
        let found = ["lldb-dap", "codelldb", "gdb"]
            .into_iter()
            .find_map(|name| programs::find(name).or_else(|| of_the_system(name)));
        found.map(Self::of).ok_or_else(|| {
            let how = if cfg!(target_os = "macos") {
                words::tr(lang, "`xcode-select --install` gets one")
            } else if cfg!(windows) {
                words::tr(lang, "LLVM has one, `lldb-dap`")
            } else {
                words::tr(lang, "install `gdb` or `lldb`")
            };
            words::say(
                lang,
                "there is no debugger on this computer: {how}",
                &[("how", Arg::from(how))],
            )
        })
    }

    fn of(program: PathBuf) -> Self {
        let name = program.file_stem().unwrap_or_default().to_string_lossy();
        let kind = if name.contains("codelldb") {
            Kind::CodeLldb
        } else if name.contains("gdb") {
            Kind::Gdb
        } else {
            Kind::Lldb
        };
        Self { kind, program }
    }

    /// What starts it. `helpers` is the folder of what shows Rust's values as
    /// they are written, when it is known.
    pub(super) fn command(&self, helpers: Option<&Path>) -> Command {
        let mut command = Command::new(&self.program);
        if self.kind == Kind::Gdb {
            command.arg("--interpreter=dap");
            if let Some(helpers) = helpers {
                let folder = helpers.display();
                command
                    .arg(format!("--directory={folder}"))
                    .args(["-iex", &format!("add-auto-load-safe-path {folder}")]);
                let paths = std::env::var_os("PYTHONPATH");
                let paths = paths.iter().flat_map(std::env::split_paths);
                let paths = paths.chain([helpers.to_path_buf()]);
                if let Ok(paths) = std::env::join_paths(paths) {
                    command.env("PYTHONPATH", paths);
                }
            }
        }
        command
    }

    /// The function every panic goes through once it has said what it is, by the
    /// names it knows it by.
    pub(super) fn panics(&self) -> &'static [&'static str] {
        match self.kind {
            // A name is looked for whole, and it was in no module before.
            Kind::Gdb => &["std::panicking::rust_panic", "rust_panic"],
            Kind::Lldb | Kind::CodeLldb => &["rust_panic"],
        }
    }

    /// What it is told to run `what`.
    pub(super) fn launch(&self, what: &Launch, helpers: Option<&Path>) -> Value {
        let mut launch = json!({
            "program": what.program,
            "args": what.words,
            "cwd": what.folder,
            "stopOnEntry": false,
        });
        match self.kind {
            Kind::Lldb => {
                let helper = helpers.map(|h| h.join("lldb_lookup.py"));
                if let Some(helper) = helper.filter(|h| h.is_file()) {
                    let load = format!("command script import \"{}\"", helper.display());
                    launch["initCommands"] = json!([load]);
                }
            }
            Kind::CodeLldb => {
                launch["type"] = json!("lldb");
                launch["sourceLanguages"] = json!(["rust"]);
                launch["terminal"] = json!("console");
            }
            Kind::Gdb => {}
        }
        launch
    }
}

/// The program `name` where the system keeps its own, off the `PATH`.
fn of_the_system(name: &str) -> Option<PathBuf> {
    if cfg!(target_os = "macos") && name == "lldb-dap" {
        let mut find = Command::new("/usr/bin/xcrun");
        let said = find.args(["-f", name]).output().ok()?;
        let path = PathBuf::from(String::from_utf8(said.stdout).ok()?.trim());
        return Some(path).filter(|p| p.is_file());
    }
    if cfg!(target_os = "linux") && name == "lldb-dap" {
        // Debian and Ubuntu put the version after its name.
        let newest = (18..=30).rev();
        return newest
            .into_iter()
            .find_map(|v| programs::find(&format!("{name}-{v}")));
    }
    None
}

/// Where the compiler that `folder` uses keeps what shows Rust's values.
pub(super) fn helpers(folder: &Path) -> Option<PathBuf> {
    let mut rustc = Command::new(programs::find("rustc")?);
    programs::with_its_own(&mut rustc);
    let said = rustc
        .args(["--print", "sysroot"])
        .current_dir(folder)
        .output()
        .ok()?;
    let root = PathBuf::from(String::from_utf8(said.stdout).ok()?.trim());
    Some(root.join("lib/rustlib/etc")).filter(|p| p.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_one_is_told_in_its_own_way() {
        let at = |path: &str| Adapter::of(PathBuf::from(path));
        assert_eq!(at("/opt/lldb-dap-18").kind, Kind::Lldb);
        assert_eq!(at("/opt/codelldb.exe").kind, Kind::CodeLldb);
        assert_eq!(at("/usr/bin/rust-gdb").kind, Kind::Gdb);

        let what = Launch {
            program: Path::new("/a/app"),
            words: &["one".to_owned()],
            folder: Path::new("/a"),
        };
        let gdb = at("/usr/bin/gdb");
        let command = gdb.command(Some(Path::new("/etc/rust")));
        let words: Vec<_> = command.get_args().collect();
        assert_eq!(words[..2], ["--interpreter=dap", "--directory=/etc/rust"]);
        let launch = gdb.launch(&what, None);
        assert_eq!(
            (&launch["program"], &launch["args"][0]),
            (&json!("/a/app"), &json!("one"))
        );
        assert_eq!(at("codelldb").launch(&what, None)["type"], "lldb");
        assert!(Adapter::find(Language::En, "/nowhere/gdb").is_err());
    }
}
