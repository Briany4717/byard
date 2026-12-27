//! The Rust half of a project in Iris's window: its language server, `cargo`
//! and its tests. The server is one that answers the same each time
//! (`common/speaker.rs`); the last test is with `rust-analyzer` itself.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use iris::lsp::trust::Trust;

use crate::code_editor::{click_on, open_in, type_keys};
use crate::common::{Glow, built, scratch};

const WAIT: Duration = Duration::from_secs(20);
/// How long `cargo` may take to build a package of two small files.
const BUILD: Duration = Duration::from_secs(120);

/// The library is not brought in, which the server says is wrong.
const MAIN: &str = "fn main() {\n    card();\n}\n";
const LIB: &str = "//! Cards.\npub fn card() {}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    \
                   fn good() {}\n\n    #[test]\n    fn bad() {\n        assert_eq!(1, 2, \"not \
                   one\");\n    }\n}\n";

/// The server of the tests, built once.
fn speaker() -> &'static Path {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| built("speaker"))
}

/// A package of a library, `app`, and a program called as the test: the
/// tests may all build in one folder, where two programs of one name would
/// take each other's place.
fn package(name: &str) -> PathBuf {
    let root = scratch(name).join("app");
    std::fs::create_dir_all(root.join("src")).unwrap();
    let manifest = format!(
        "[package]\nname = \"{name}\"\nedition = \"2024\"\n\n[lib]\nname = \"app\"\n\n[workspace]\n"
    );
    std::fs::write(root.join("Cargo.toml"), manifest).unwrap();
    std::fs::write(root.join("src/main.rs"), MAIN).unwrap();
    std::fs::write(root.join("src/lib.rs"), LIB).unwrap();
    root.canonicalize().unwrap()
}

/// Iris on the package in `root` with `file` in front, whose server is
/// `server` when there is one.
fn open(name: &str, root: &Path, file: &str, server: Option<&Path>, trusted: bool) -> Glow {
    let data = scratch(name).join("data");
    std::fs::create_dir_all(&data).unwrap();
    let server = server.map(|path| serde_json::json!({ "binary": { "path": path } }));
    let settings = serde_json::json!({ "lsp": { "rust-analyzer": server.unwrap_or_default() } });
    std::fs::write(data.join("settings.json"), settings.to_string()).unwrap();
    if trusted {
        Trust::at(&data).add(root).unwrap();
    }
    open_in(&data, name, root, file, "code", None)
}

#[test]
fn a_project_runs_nothing_of_its_own_until_it_is_trusted() {
    let root = package("rust-trust");
    let mut glow = open("rust-trust", &root, "src/main.rs", Some(speaker()), false);
    glow.wait_until("the question", WAIT, |g| g.shows("Trust this project"));
    // Run asks as well, and goes on once it is answered.
    glow.press_key("f5");
    glow.wait_until("the dialog", WAIT, |g| g.shows("Trust rust-trust?"));
    glow.tap("Cancel");
    glow.wait_until("no dialog", WAIT, |g| !g.shows("Trust rust-trust?"));
    assert!(!root.join("target").exists());
    glow.tap("Trust this project");
    glow.wait_until("its problems", WAIT, |g| g.shows("1 error"));
    assert!(!glow.shows("Trust this project"));
}

#[test]
fn the_language_server_says_what_is_wrong_and_changes_the_code() {
    let root = package("rust-server");
    let (main, lib) = (root.join("src/main.rs"), root.join("src/lib.rs"));
    let mut glow = open("rust-server", &root, "src/main.rs", Some(speaker()), true);
    glow.wait_until("what is wrong", WAIT, |g| g.shows("1 error"));
    // What is wrong is in the list, with its place.
    glow.key("mod+6");
    glow.wait_until("the list", WAIT, |g| {
        g.has("cannot find `card`, src/main.rs line 2")
    });

    // Its structure is in the tree, and in the foot of the window.
    glow.wait_until("the function", WAIT, |g| {
        g.frame
            .texts()
            .iter()
            .any(|t| t.text == "main" && t.y > g.height - 30.0)
    });

    // Go to where it is declared, and back.
    click_on(&mut glow, "card");
    glow.press_key("mod+b");
    glow.wait_until("the library", WAIT, |g| g.document_text(&lib).is_some());
    glow.wait_until("its line", WAIT, |g| g.shows("Line 2, column 8"));
    glow.key("mod+alt+Left");
    glow.wait_until("the program again", WAIT, |g| g.shows("Line 1, column 1"));

    // Where it is used.
    click_on(&mut glow, "card");
    glow.press_key("alt+f7");
    glow.wait_until("its uses", WAIT, |g| {
        g.shows("card: 2 places") && g.has("pub fn card() {}, src/lib.rs line 2")
    });

    // Another name, in both files.
    glow.press_key("f2");
    glow.wait_until("the name", WAIT, |g| g.has("New name"));
    glow.key("mod+a");
    glow.type_text("deal");
    glow.press_key("enter");
    let is = |g: &Glow, file: &Path, text: &str| g.document_text(file).unwrap().contains(text);
    glow.wait_until("the new name", WAIT, |g| {
        is(g, &main, "    deal();") && is(g, &lib, "pub fn deal() {}")
    });
    // Both were saved, as there was nothing else to save in them.
    glow.wait_until("both written", WAIT, |_| {
        std::fs::read_to_string(&main).unwrap().contains("deal();")
            && std::fs::read_to_string(&lib).unwrap().contains("fn deal()")
    });

    // What it offers to change: what mends something first.
    click_on(&mut glow, "deal");
    glow.press_key("mod+.");
    glow.wait_until("what can be changed", WAIT, |g| {
        g.shows("Import card") && g.shows("Turn it round") && !g.shows("Only for others")
    });
    glow.press_key("enter");
    glow.wait_until("the import", WAIT, |g| {
        is(g, &main, "use app::card;\nfn main()")
    });

    // One of what completes brings the line it needs.
    click_on(&mut glow, "deal");
    glow.key("end");
    type_keys(&mut glow, "\nHash");
    glow.wait_until("the list", WAIT, |g| g.shows("a map") && g.shows("HashSet"));
    glow.press_key("enter");
    glow.wait_until("the map and its line", WAIT, |g| {
        is(g, &main, "    HashMap\n") && is(g, &main, "use std::collections::HashMap;\n")
    });
}

#[test]
fn a_test_is_run_from_the_line_it_is_on() {
    let root = package("rust-tests");
    std::fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
    let mut glow = open("rust-tests", &root, "src/lib.rs", Some(speaker()), true);
    glow.wait_until("its marks", WAIT, |g| {
        g.has("Run the tests of tests") && g.has("Run the test tests::good")
    });
    glow.tap_control("Run the test tests::good");
    glow.wait_until("it passed", BUILD, |g| {
        g.shows_containing("1 passed in") && g.has("Run the test tests::good, which passed")
    });
    assert!(glow.has("Run the test tests::bad"));

    // All of them: the one that fails is first, with what it said, and goes to
    // its line.
    glow.press_key("mod+f5");
    glow.wait_until("one failed", BUILD, |g| {
        g.shows_containing("1 failed, 1 passed in")
            && g.shows_containing("not one")
            && g.has("Run the test tests::bad, which failed")
    });
    glow.tap_control("tests::bad, failed");
    glow.wait_until("its line", WAIT, |g| g.shows("Line 11, column 1"));
}

#[test]
fn the_program_is_run_and_talked_to() {
    let root = package("rust-run");
    let main = "use std::io::BufRead;\nfn main() {\n    println!(\"Who?\");\n    for line in \
                std::io::stdin().lock().lines() {\n        println!(\"Hello, {}.\", \
                line.unwrap());\n    }\n}\n";
    std::fs::write(root.join("src/main.rs"), main).unwrap();
    let mut glow = open("rust-run", &root, "src/main.rs", Some(speaker()), true);
    glow.wait_until("its mark", WAIT, |g| g.has("Run the program"));
    glow.press_key("f5");
    let says = |g: &Glow, text: &str| g.output().contains(text);
    glow.wait_until("the question", BUILD, |g| says(g, "Who?\n"));
    glow.wait_until("where to write", WAIT, |g| g.has("Write to the program"));
    glow.tap_control("Write to the program");
    glow.type_text("Ada");
    glow.press_key("enter");
    glow.wait_until("the answer", WAIT, |g| says(g, "Ada\nHello, Ada.\n"));
    glow.wait_until("the button", WAIT, |g| g.shows("Stop"));
    glow.press_key("shift+f5");
    glow.wait_until("its end", WAIT, |g| says(g, "Stopped.") && g.shows("Run"));

    // One that cannot be built says why among the problems.
    std::fs::write(
        root.join("src/main.rs"),
        "fn main() {\n\n    nothing();\n}\n",
    )
    .unwrap();
    glow.press_key("mod+shift+f5");
    glow.wait_until("why not", BUILD, |g| {
        g.has("cannot find function `nothing` in this scope, src/main.rs line 3")
    });
}

/// `cargo` says nothing while a crate is compiled, so nothing but the mark itself
/// asks for the frames it moves in.
#[test]
fn the_mark_moves_while_a_program_is_built_and_stops_with_it() {
    let root = package("rust-mark");
    // A build that lasts until it is told to end, and not for ever.
    let build = "fn main() {\n    for _ in 0..600 {\n        if std::path::Path::new(\"go\").exists() \
                 {\n            return;\n        }\n        \
                 std::thread::sleep(std::time::Duration::from_millis(100));\n    }\n}\n";
    std::fs::write(root.join("build.rs"), build).unwrap();
    std::fs::write(
        root.join("src/main.rs"),
        "fn main() {\n    println!(\"Built.\");\n}\n",
    )
    .unwrap();
    let mut glow = open("rust-mark", &root, "src/main.rs", Some(speaker()), true);
    glow.wait_until("its mark", WAIT, |g| g.has("Run the program"));
    glow.press_key("f5");
    glow.wait_until("the build", WAIT, |g| g.shows("Building"));
    // What else moved when it began has settled by then.
    for _ in 0..200 {
        glow.wakes();
        std::thread::sleep(Duration::from_millis(5));
    }
    for frame in 0..60 {
        assert_eq!(glow.wakes(), 1, "frame {frame}");
    }
    std::fs::write(root.join("go"), "").unwrap();
    glow.wait_until("the program", BUILD, |g| g.output().contains("Built.\n"));
    glow.rest();
}

/// With `rust-analyzer` itself, which not every machine that runs the tests
/// has: `cargo test -p iris --test it rust_analyzer -- --ignored`.
#[test]
#[ignore = "needs rust-analyzer"]
fn rust_analyzer_reads_a_project() {
    let root = package("rust-real");
    std::fs::write(
        root.join("src/main.rs"),
        "use app::card;\n\nfn main() {\n    card();\n    let unused = 1;\n}\n",
    )
    .unwrap();
    let (main, lib) = (root.join("src/main.rs"), root.join("src/lib.rs"));
    let long = Duration::from_secs(180);
    let mut glow = open("rust-real", &root, "src/main.rs", None, true);
    // Its own problems, and those of `cargo check`.
    glow.wait_until("a warning", long, |g| g.shows("1 warning"));

    // Typed, each change is told to it. The first `card` is where it is brought
    // in, and the second where it is called.
    let call = |glow: &mut Glow| {
        let at = glow.places_of("card")[1];
        glow.tap_at(at);
    };
    call(&mut glow);
    glow.key("end");
    type_keys(&mut glow, "\nlet map = HashMa");
    glow.wait_until("the map", long, |g| g.shows("HashMap"));
    glow.press_key("enter");
    let is = |g: &Glow, file: &Path, text: &str| g.document_text(file).unwrap().contains(text);
    glow.wait_until("its line", WAIT, |g| {
        is(g, &main, "use std::collections::HashMap;")
    });
    type_keys(&mut glow, "::<i32, i32>::new();");
    glow.key("mod+s");

    call(&mut glow);
    glow.press_key("f2");
    glow.wait_until("the name", long, |g| g.has("New name"));
    glow.key("mod+a");
    glow.type_text("deal");
    glow.press_key("enter");
    glow.wait_until("the new name everywhere", long, |g| {
        is(g, &main, "use app::deal;")
            && is(g, &main, "    deal();")
            && std::fs::read_to_string(&lib)
                .unwrap()
                .contains("pub fn deal() {}")
    });
    glow.press_key("mod+b");
    glow.wait_until("the library", long, |g| g.document_text(&lib).is_some());
    glow.key("mod+s");
}
