use super::*;
use std::time::Duration;

fn ask(command: &str) -> CargoAsk {
    CargoAsk {
        command: command.to_owned(),
        ..CargoAsk::default()
    }
}

#[test]
fn a_command_is_written_as_a_person_would() {
    assert_eq!(
        ask("check").shown(),
        "cargo check --workspace --all-targets"
    );
    assert_eq!(ask("fmt").shown(), "cargo fmt --all");
    assert_eq!(ask("clean").shown(), "cargo clean");
    let test = CargoAsk {
        package: "iris".to_owned(),
        kind: "lib".to_owned(),
        target: "iris".to_owned(),
        filter: "cargo::tests".to_owned(),
        ..ask("test")
    };
    assert_eq!(
        test.shown(),
        "cargo test -p iris --lib --no-fail-fast -- cargo::tests"
    );
    let run = CargoAsk {
        package: "app".to_owned(),
        kind: "example".to_owned(),
        target: "demo".to_owned(),
        release: true,
        words: vec!["--fast".to_owned()],
        ..ask("run")
    };
    assert_eq!(
        run.shown(),
        "cargo run -p app --example demo --release -- --fast"
    );
    assert!(
        run.argv()
            .join(" ")
            .contains("--message-format json -- --fast")
    );
}

/// A package in a folder of its own, with `src/main.rs` and `src/lib.rs`.
fn package(name: &str, main: &str, lib: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("iris-cargo-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    let manifest = format!("[package]\nname = \"{name}\"\nedition = \"2024\"\n\n[workspace]\n");
    std::fs::write(root.join(FILE), manifest).unwrap();
    std::fs::write(root.join("src/main.rs"), main).unwrap();
    std::fs::write(root.join("src/lib.rs"), lib).unwrap();
    root.canonicalize().unwrap()
}

/// `cargo` after `ask`, once it ended.
fn done(cargo: &Arc<Cargo>, ask: CargoAsk) -> Arc<CargoNow> {
    cargo.start(ask).unwrap();
    until(cargo, |now| !now.is_going())
}

fn until(cargo: &Cargo, is: impl Fn(&CargoNow) -> bool) -> Arc<CargoNow> {
    let began = Instant::now();
    loop {
        let now = cargo.now();
        if is(&now) {
            return now;
        }
        assert!(began.elapsed() < Duration::from_secs(120), "{now:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn said(documents: &Documents) -> String {
    documents.get(output::KEY).unwrap().snapshot().text
}

#[test]
fn it_checks_and_tests_a_project() {
    // Its warning is one also where `RUSTFLAGS` makes errors of them.
    let lib = "#![warn(warnings)] pub fn two() -> i32 {\n    let left = 1;\n    2\n}\n\n#[cfg(test)]\nmod tests {\n    \
               #[test]\n    fn good() {}\n\n    #[test]\n    fn bad() {\n        \
               assert_eq!(super::two(), 3, \"no three\");\n    }\n}\n";
    let root = package("tested", "fn main() {}\n", lib);
    let documents = Arc::new(Documents::new());
    let cargo = Arc::new(Cargo::new(Arc::clone(&documents)));
    cargo.open_project(Some(&root));
    let now = done(&cargo, ask("check"));
    let problems = cargo.problems();
    assert_eq!(
        (&*now.state, problems.len()),
        ("done", 1),
        "{}",
        said(&documents)
    );
    let p = &problems[0];
    assert_eq!(
        (
            &*p.severity,
            &*p.kind,
            &*p.file,
            p.line,
            p.column,
            p.in_project
        ),
        ("warning", "unused_variables", "src/lib.rs", 2, 9, true)
    );
    let text = said(&documents);
    assert!(text.starts_with("$ cargo check"), "{text}");
    assert!(text.contains("unused variable: `left`"), "{text}");
    assert!(!text.contains("\"reason\""), "{text}");
    let at = text.lines().position(|l| l.contains("--> ")).unwrap();
    assert_eq!(
        cargo.place(i64::try_from(at).unwrap() + 1),
        Some((root.join("src/lib.rs"), 2, 9))
    );
    assert_eq!(cargo.place(1), None);
    cargo.outdated(&root.join("src/lib.rs"));
    assert_eq!(cargo.problems(), []);

    let now = done(&cargo, ask("test"));
    assert_eq!((now.turn, &*now.state), (3, "failed"));
    assert_eq!((now.passed, now.failed, now.ignored), (1, 1, 0));
    let bad = &now.tests[0];
    assert_eq!(
        (&*bad.name, &*bad.program, &*bad.file, bad.line),
        ("tests::bad", "src/lib.rs", "src/lib.rs", 13)
    );
    assert!(bad.said.contains("no three"), "{}", bad.said);

    let lib = root.join("src/lib.rs");
    let one = cargo.ask_of(&lib, "test", "tests::good").unwrap();
    let now = done(&cargo, one);
    assert_eq!((now.passed, now.failed, &*now.state), (1, 0, "done"));
    assert_eq!(
        now.shown,
        "cargo test -p tested --lib --no-fail-fast -- tests::good --exact"
    );
    assert_eq!(cargo.targets().programs.len(), 1);
    // Again, and with another project open nothing of it is left.
    cargo.again().unwrap();
    assert_eq!(cargo.now().shown, now.shown);
    cargo.open_project(None);
    let now = cargo.now();
    assert_eq!((&*now.state, &*now.shown, now.tests.len()), ("idle", "", 0));
    assert_eq!(said(&documents), "");
    assert!(cargo.again().is_err());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_program_is_talked_to_and_stopped() {
    let main = "use std::io::Write;\nfn main() {\n    print!(\"Name? \");\n    \
                std::io::stdout().flush().unwrap();\n    let mut name = String::new();\n    \
                std::io::stdin().read_line(&mut name).unwrap();\n    \
                println!(\"Hello, {}.\", name.trim());\n    \
                loop { std::thread::sleep(std::time::Duration::from_secs(1)); }\n}\n";
    let root = package("talks", main, "");
    let documents = Arc::new(Documents::new());
    let cargo = Arc::new(Cargo::new(Arc::clone(&documents)));
    cargo.open_project(Some(&root));
    assert!(cargo.say("nobody").is_err());
    let run = CargoAsk {
        package: "talks".to_owned(),
        ..ask("run")
    };
    cargo.start(run).unwrap();
    until(&cargo, |now| now.state == "running");
    let wait = |text: &str| {
        until(&cargo, |now| {
            assert!(now.is_going(), "{}", said(&documents));
            said(&documents).contains(text)
        });
    };
    wait("Name? ");
    cargo.say("Ada").unwrap();
    wait("Name? Ada\nHello, Ada.\n");
    cargo.stop();
    let now = until(&cargo, |now| !now.is_going());
    assert_eq!(now.state, "stopped");
    assert!(said(&documents).ends_with("Stopped.\n"));

    // A mistake in its file is told as `cargo` tells it.
    std::fs::write(root.join(FILE), "[package\n").unwrap();
    assert!(Workspace::read(&root).is_err());
    assert_eq!(done(&cargo, ask("run")).state, "failed");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_workspace_is_the_nearest_that_says_it_is_one() {
    let root = package("inner", "", "");
    let member = root.join("crates/one");
    std::fs::create_dir_all(member.join("src")).unwrap();
    assert_eq!(workspace_of(&member).as_deref(), Some(&*root));
    std::fs::write(member.join(FILE), "[package]\nname = \"one\"\n").unwrap();
    assert_eq!(workspace_of(&member).as_deref(), Some(&*root));
    std::fs::write(
        member.join(FILE),
        "[package]\nname = \"one\"\n[workspace]\n",
    )
    .unwrap();
    assert_eq!(workspace_of(&member), Some(member));
    let _ = std::fs::remove_dir_all(&root);
}
