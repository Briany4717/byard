//! RFC-0083 §6: the `notifications` example, pop-ups and a centre with no Rust,
//! checks and passes its scenarios on any system. And who may read what a
//! person is told (Q14).

use std::path::Path;
use std::process::{Command, Output};

fn byard(args: &[&str], dir: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .args(args)
        .arg(dir)
        .env("NO_COLOR", "1")
        .output()
        .unwrap()
}

fn said(output: &Output) -> String {
    let mut said = String::from_utf8_lossy(&output.stdout).into_owned();
    said.push_str(&String::from_utf8_lossy(&output.stderr));
    said
}

#[test]
fn it_checks_and_its_scenarios_pass_with_the_desktop_played() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/notifications");
    let checked = byard(&["check"], &dir);
    assert!(checked.status.success(), "{}", said(&checked));
    let tested = byard(&["test"], &dir);
    assert!(tested.status.success(), "{}", said(&tested));
    assert!(said(&tested).contains("7 passed; 0 failed"));
}

#[test]
fn a_package_reads_notifications_only_when_its_line_names_them() {
    let dir = std::env::temp_dir().join(format!("byard-cli-notes-{}", std::process::id()));
    let write = |file: &str, text: &str| {
        let file = dir.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    };
    write(
        "centre/byard.toml",
        "[package]\nname = \"centre\"\nversion = \"1.0.0\"\nedition = \"2027\"\n",
    );
    write(
        "centre/src/centre.byd",
        r#"View Centre() {
    inject Notifications as server
    var count = 0
    on mount => server.list() each all => count = all.len
    Text("{count}")
}
"#,
    );
    write(
        "main.byd",
        "use centre as c\n\nView Main() {\n    c.Centre()\n}\n",
    );
    let checked = |line: &str| {
        write(
            "byard.toml",
            &format!(
                "[project]\nname = \"desk\"\nentry = \"main.byd\"\nedition = \"2027\"\n\
                 [desktop]\nservices = [\"Clock\", \"Notifications\"]\n\
                 [dependencies]\ncentre = {{ path = \"centre\"{line} }}\n"
            ),
        );
        byard(&["check"], &dir)
    };
    // That the project has them says nothing of what it uses.
    for (line, why) in [
        ("", "services = [\"Notifications\"]"),
        (", services = [\"Clock\"]", "`Notifications`"),
        (", services = [\"*\"]", "names each service"),
    ] {
        let refused = checked(line);
        let said = said(&refused);
        assert!(!refused.status.success(), "{line}: {said}");
        assert!(said.contains(why), "{line}: {said}");
    }
    let named = checked(", services = [\"Notifications\"]");
    assert!(named.status.success(), "{}", said(&named));
    let _ = std::fs::remove_dir_all(&dir);
}
