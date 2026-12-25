use std::time::Instant;

use byard_compiler::code::Documents;

use super::*;

const MAIN: &str = "\
#[derive(Debug)]
struct Deck {
    name: String,
    cards: Vec<i32>,
}

fn draw(deck: &mut Deck, times: i32) -> i32 {
    let card = deck.cards.pop().unwrap_or(0);
    println!(\"drew {card} of {}\", deck.name);
    card * times
}

fn main() {
    let mut deck = Deck { name: \"red\".into(), cards: vec![3, 5, 8] };
    let mut sum = 0;
    for times in 1..=3 {
        sum += draw(&mut deck, times);
    }
    assert_eq!(sum, 1, \"the sum\");
}
";

/// A package of one program, and what debugs it.
fn debugger(name: &str, path: &str) -> (Arc<Debugger>, PathBuf) {
    let root = std::env::temp_dir().join(format!("iris-debug-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    let root = root.canonicalize().unwrap();
    let manifest = "[package]\nname = \"deck\"\nedition = \"2024\"\n\n[workspace]\n";
    std::fs::write(root.join("Cargo.toml"), manifest).unwrap();
    std::fs::write(root.join("src/main.rs"), MAIN).unwrap();
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let settings = json!({ "debugger": { "path": path } }).to_string();
    std::fs::write(data.join("settings.json"), settings).unwrap();
    let cargo = Arc::new(Cargo::new(Arc::new(Documents::new())));
    cargo.open_project(Some(&root));
    let settings = Arc::new(Settings::at(&data));
    let debugger = Debugger::new(cargo, Arc::default(), settings);
    debugger.open_project(Some(&root));
    debugger.stops().open_project(&root, None);
    (debugger, root)
}

fn until(debugger: &Debugger, what: &str, done: impl Fn(&DebugNow) -> bool) -> DebugNow {
    let start = Instant::now();
    loop {
        let now = debugger.now();
        if done(&now) {
            return now;
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "{what}: {now:#?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn value<'a>(now: &'a DebugNow, name: &str) -> Option<&'a ValueRow> {
    now.values.iter().find(|v| v.name == name)
}

fn ask() -> CargoAsk {
    CargoAsk {
        command: "run".to_owned(),
        package: "deck".to_owned(),
        ..CargoAsk::default()
    }
}

/// With the debugger of this computer, which not every machine that runs the
/// tests has: `cargo test -p iris --lib a_real_program -- --ignored`.
#[test]
#[ignore = "needs a debugger"]
fn a_real_program_is_stopped_and_looked_into() {
    let (debugger, root) = debugger("real", "");
    let main = root.join("src/main.rs");
    debugger.stops().toggle(&main, 9);
    debugger.watch("card");
    debugger.start(ask()).unwrap();

    // The first stop: what the call knows, with its values as Rust's.
    let now = until(&debugger, "the first stop", |now| {
        now.state == "paused" && value(now, "times").is_some_and(|v| v.value == "1")
    });
    println!("{now:#?}");
    assert_eq!(now.why, "At a stop");
    assert_eq!((&*now.frames[0].name, now.frames[0].line), ("draw", 9));
    assert_eq!(now.frames[0].file, "src/main.rs");
    assert!(now.frames.iter().any(|f| f.name == "main" && f.ours));
    let now = until(&debugger, "what is watched", |now| {
        now.values[0].watched && now.values[0].value == "8"
    });
    let deck = value(&now, "deck").unwrap();
    assert!(deck.opens && deck.kind.contains("Deck"), "{deck:?}");
    debugger.open(&deck.path);
    let now = until(&debugger, "what is in it", |now| {
        value(now, "cards").is_some()
    });
    assert!(
        value(&now, "name").unwrap().value.contains("red"),
        "{now:#?}"
    );
    let said = debugger.value_of("times").unwrap();
    assert!(said.starts_with("times: i32 = 1"), "{said}");

    // A step is a line, and out of the call is in the one before.
    debugger.step("over").unwrap();
    until(&debugger, "a step", |now| {
        now.state == "paused" && now.frames[0].line == 10 && value(now, "cards").is_some()
    });
    debugger.step("out").unwrap();
    until(&debugger, "out of it", |now| {
        now.state == "paused" && now.frames[0].name == "main"
    });

    // Only when: the third time, which the second is gone over for.
    debugger.stops().only_when(&main, 9, "times == 3");
    debugger.follow_stops(&main);
    debugger.step("go").unwrap();
    until(&debugger, "the third time", |now| {
        now.state == "paused" && value(now, "times").is_some_and(|v| v.value == "3")
    });

    // Then it panics, and that is shown where the program does.
    debugger.step("go").unwrap();
    let now = until(&debugger, "the panic", |now| {
        now.state == "paused" && now.why == "It panicked"
    });
    let shown = now.frames.iter().find(|f| f.id == now.frame).unwrap();
    assert_eq!((&*shown.name, shown.line), ("main", 19));
    assert_eq!(shown.file, "src/main.rs");
    debugger.step("go").unwrap();
    let now = until(&debugger, "the end", |now| now.state == "off");
    assert!(now.why.starts_with("Ended"), "{}", now.why);
    std::fs::remove_dir_all(root).unwrap();
}
