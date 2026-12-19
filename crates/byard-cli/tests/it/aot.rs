//! Compile the CLI output in isolation and compare the labels before and
//! after each action with a real interpreter frame.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::ast::Member;
use byard_core::frame::RenderFrame;

const SOURCE: &str = r#"
View Main() {
    var count = 9223372036854775806
    Column {
        Text("Count {count}")
        Button("+") => count += 1
        for item in ["A", "東京"] key item {
            Text("{item}: {count}")
        }
    }
}
"#;

struct Project(PathBuf);

impl Project {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("byard-aot-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn emit(&self, edition: &str, source: &str) -> std::process::Output {
        fs::write(
            self.0.join("byard.toml"),
            format!(
                "[project]\nname = \"counter\"\nentry = \"main.byd\"\nedition = \"{edition}\"\n"
            ),
        )
        .unwrap();
        fs::write(self.0.join("main.byd"), source).unwrap();
        Command::new(env!("CARGO_BIN_EXE_byard-cli"))
            .args(["build", "--emit-rust"])
            .arg(&self.0)
            .output()
            .unwrap()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn interpreted(dir: &Path) -> String {
    let manifest = byard_project::manifest::Manifest::discover(Some(dir)).unwrap();
    let (program, _) = byard_project::deps::resolve_project(&manifest).unwrap();
    let mut interp = Interpreter::new();
    interp.load_views(&program.views);
    let root = &program.views[0];
    let tree = interp.lower_view(root, &["Main"]);
    let Member::Element(column) = &root.body[1] else {
        panic!("missing column")
    };
    let Member::Element(button) = &column.children[1] else {
        panic!("missing button")
    };
    let mut output = String::new();
    for turn in 0..3 {
        if turn > 0 {
            interp.eval_action(button.action.as_ref().unwrap()).unwrap();
        }
        interp.tick();
        let mut frame = RenderFrame::new();
        interp.render(&tree, &mut frame, 800.0, 600.0);
        for text in frame.texts() {
            output.push_str(&text.text);
            output.push('\n');
        }
    }
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    output
}

const HOST: &str = r#"
mod native;
use native::{Node, View};
fn main() {
    assert_eq!(native::SCHEMA,1);
    assert_eq!(native::EDITION,std::env::args().nth(1).unwrap());
    let mut view=View::default();
    assert_eq!(view.state(), &[i64::MAX - 1]);
    assert!(view.tap(99).is_none());
    for turn in 0..3 {
        if turn>0 {
            let update=view.tap(0).unwrap();
            assert_eq!(update.overflow.is_some(), turn==2);
            assert_eq!(update.changed,turn!=2 || native::EDITION=="2026");
        }
        let mut keys=Vec::new();
        view.visit(|node| match node {
            Node::Text { label,row } => {
                if let Some(key)=row {keys.push(key);}
                println!("{label}");
            }
            Node::Button { label,action } => {
                assert_eq!(action,0);
                println!("{label}");
            }
        });
        assert_eq!(keys,[(2,"A"),(2,"東京")]);
    }
}
"#;

#[test]
fn compiled_labels_match_the_interpreter_in_both_editions() {
    let project = Project::new("parity");
    for edition in ["2026", "2027"] {
        let result = project.emit(edition, SOURCE);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let expected = interpreted(&project.0);
        fs::write(project.0.join("native.rs"), result.stdout).unwrap();
        fs::write(project.0.join("main.rs"), HOST).unwrap();
        fs::remove_file(project.0.join("main.byd")).unwrap();
        fs::remove_file(project.0.join("byard.toml")).unwrap();
        let exe = project
            .0
            .join(format!("counter{}", std::env::consts::EXE_SUFFIX));
        let result = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
            .args(["--edition=2024", "-Dwarnings"])
            .arg(project.0.join("main.rs"))
            .arg("-o")
            .arg(&exe)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let native = Command::new(exe).arg(edition).output().unwrap();
        assert!(
            native.status.success(),
            "{}",
            String::from_utf8_lossy(&native.stderr)
        );
        assert_eq!(String::from_utf8(native.stdout).unwrap(), expected);
    }
}

#[test]
fn unsupported_views_fail_with_a_location_and_no_partial_module() {
    let project = Project::new("unsupported");
    let output = project.emit(
        "2026",
        "View Main() {\n    Column { Text(\"Hello\") #[width: 80] }\n}",
    );
    assert!(!output.status.success());
    assert_eq!(output.stdout, b"");
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(
        err.contains("main.byd:2:") && err.contains("error[aot]"),
        "{err}"
    );
}

#[test]
fn rejects_duplicate_keys_and_unsupported_actions() {
    let project = Project::new("invalid");
    for (source, reason) in [
        (SOURCE.replace("東京", "A"), "duplicate row key"),
        (
            SOURCE.replace("count += 1", "count = count + 1"),
            "integer assignment",
        ),
        (SOURCE.replace(" key item", ""), "for item"),
    ] {
        let output = project.emit("2026", &source);
        assert!(!output.status.success());
        assert_eq!(output.stdout, b"");
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(err.contains(reason), "{err}");
    }
}

#[test]
fn static_labels_compile_without_state_or_actions() {
    let project = Project::new("static");
    let source = r#"View Main() { Column { Text("He said \"hello\"") } }"#;
    let output = project.emit("2026", source);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let module = project.0.join("native.rs");
    fs::write(&module, output.stdout).unwrap();
    let result = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .args([
            "--edition=2024",
            "--crate-type=lib",
            "--emit=metadata",
            "-Dwarnings",
        ])
        .arg(module)
        .arg("--out-dir")
        .arg(&project.0)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn window_mode_emits_an_entry_point_and_rejects_conflicting_modes() {
    let project = Project::new("window");
    let file = project.0.join("counter.byd");
    fs::write(&file, SOURCE).unwrap();
    let build = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_byard-cli"))
            .args(["build", "--emit-window"])
            .args(extra)
            .arg(&file)
            .output()
            .unwrap()
    };
    let output = build(&[]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let source = String::from_utf8(output.stdout).unwrap();
    assert!(source.contains("fn main()"));
    assert!(source.contains("byard_platform::aot::run("));
    assert!(!source.contains("byard_compiler"));
    let conflict = build(&["--emit-rust"]);
    assert!(!conflict.status.success());
    assert_eq!(conflict.stdout, b"");
    fs::write(
        file.as_path(),
        "View Main() { Row { Text(\"unsupported\") } }",
    )
    .unwrap();
    let unsupported = build(&[]);
    assert!(!unsupported.status.success());
    assert_eq!(unsupported.stdout, b"");
    assert!(String::from_utf8_lossy(&unsupported.stderr).contains("error[aot]"));
}
