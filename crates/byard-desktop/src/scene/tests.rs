//! What a scene says, how it is compared with what the services offer, and what
//! it writes down.

use serde_json::json;

use super::*;
use crate::testing::{field, text};

fn scene(json: &Value) -> Result<Scene, String> {
    let name = std::thread::current().name().unwrap().replace("::", "-");
    let file = std::env::temp_dir().join(format!("{name}-{}.json", std::process::id()));
    std::fs::write(&file, json.to_string()).unwrap();
    let scene = Scene::open(&file.display().to_string(), Path::new("/"), own());
    let _ = std::fs::remove_file(&file);
    scene.map_err(|e| e.replace(&format!("{}: ", file.display()), ""))
}

/// A controller of the program's own.
fn own() -> Vec<Interface> {
    let descriptor = Descriptor {
        name: "Wallpapers",
        version: 1,
        needs: &[],
        methods: &[],
    };
    vec![Interface::of(&descriptor).unwrap()]
}

fn call(scene: &Scene, controller: &str, method: &str, args: &[HostValue]) -> Said {
    scene.stand_in().call(controller, method, args)
}

/// What a call was answered.
fn once(said: Said) -> HostValue {
    match said {
        Said::Once(result) => result.unwrap(),
        Said::Items(items) => panic!("a stream: {items:?}"),
    }
}

/// What a stream had to begin with.
fn items(said: Said) -> Vec<HostValue> {
    match said {
        Said::Items(items) => items,
        Said::Once(result) => panic!("one answer: {result:?}"),
    }
}

/// A list of words, as a view passes it.
fn words(words: &[&str]) -> HostValue {
    HostValue::List(words.iter().map(|word| text(word)).collect())
}

#[test]
fn a_service_says_what_is_written_and_the_rest_is_what_its_type_is() {
    let scene = scene(&json!({
        "Clock": { "minute": "2026-12-22T09:41:00" },
        "Files": {
            "text": { "note.txt": "buy bread", "gone.txt": null },
            "json": { "bar.json": { "value": { "height": 32 } } },
            "dir": { "pictures": [{ "id": "a.png", "name": "a.png" }] },
        },
        "Processes": { "run": { "git status": { "stdout": "clean" } } },
    }))
    .unwrap();
    assert_eq!(
        items(call(&scene, "Clock", "minute", &[])),
        [text("2026-12-22T09:41:00")]
    );
    let note = |name| items(call(&scene, "Files", "text", &[text(name)]));
    assert_eq!(note("note.txt"), [text("buy bread")]);
    assert_eq!(note("gone.txt"), [HostValue::Unit]);
    assert_eq!(note("another.txt"), [], "nobody said how it is");

    let bar = items(call(&scene, "Files", "json", &[text("bar.json")]));
    assert_eq!(field(&bar[0], "problem"), &HostValue::Unit);
    assert_eq!(
        field(field(&bar[0], "value"), "height"),
        &HostValue::Int(32)
    );
    let pictures = items(call(&scene, "Files", "dir", &[text("pictures")]));
    let HostValue::List(pictures) = &pictures[0] else {
        panic!("{pictures:?}");
    };
    assert_eq!(field(&pictures[0], "dir"), &HostValue::Bool(false));
    assert_eq!(field(&pictures[0], "size"), &HostValue::Int(0));

    let run = |command: &[&str]| once(call(&scene, "Processes", "run", &[words(command)]));
    assert_eq!(field(&run(&["git", "status"]), "stdout"), &text("clean"));
    let other = run(&["checkupdates"]);
    assert_eq!(field(&other, "stdout"), &text(""));
    assert_eq!(field(&other, "code"), &HostValue::Int(0));
}

#[test]
fn a_service_works_unless_the_scene_says_otherwise() {
    let status = |json| {
        let scene = scene(&json).unwrap();
        let said = items(call(&scene, "Commands", "status", &[]));
        assert_eq!(said.len(), 1);
        String::from(match field(&said[0], "state") {
            HostValue::Str(state) => state.as_str(),
            other => panic!("{other:?}"),
        })
    };
    assert_eq!(status(json!({})), "ready");
    let taken = json!({ "Commands": { "status": { "state": "taken", "owner": "desk" } } });
    assert_eq!(status(taken), "taken");
}

#[test]
fn what_is_not_so_is_told_where_it_is_and_all_of_it() {
    let said = scene(&json!({
        "Clok": {},
        "Clock": { "minuet": "x", "hour": 9 },
        "Commands": { "status": { "state": "redy" } },
        "Files": {
            "text": "a",
            "json": { "bar.json": { "valeu": 1 } },
            "dir": { "a": [{ "size": "big" }] },
        },
        "Processes": { "lines": { "tail": "one" } },
    }))
    .err()
    .unwrap();
    let lines: Vec<&str> = said.lines().collect();
    assert_eq!(
        lines,
        [
            "there is no service `Clok`; did you mean `Clock`?",
            "Clock: there is no method `minuet`; did you mean `minute`?",
            "Clock.hour: expected Str, and it is 9",
            "Commands.status.state: `redy` is no `ServiceState`; there are `starting`, `ready`, \
             `missing`, `taken`, `unsupported`, `denied`",
            "Files.text: it takes `path`, so what it says is written for each: { \"…\": … }",
            "Files.json(\"bar.json\"): there is no field `valeu`; did you mean `value`?",
            "Files.dir(\"a\")[0].size: expected Int, and it is \"big\"",
            "Processes.lines(\"tail\"): expected the list of its items",
        ]
    );
    assert!(scene(&json!([])).err().unwrap().contains("a record of"));
}

#[test]
fn only_the_calls_that_act_are_written_down() {
    let scene = scene(&json!({})).unwrap();
    call(&scene, "Files", "text", &[text("a")]);
    call(&scene, "Commands", "reply", &[text("1"), text("done")]);
    call(&scene, "Files", "write", &[text("b"), text("c")]);
    let expected = |calls: &[&str]| {
        let calls: Vec<Expected> = calls.iter().map(|c| Expected::parse(c).unwrap()).collect();
        scene.was_called(&calls)
    };
    let missing = expected(&["Files.write(\"b\", \"d\")"]).unwrap_err();
    assert!(
        missing.contains("Files.write(\"b\", \"d\")")
            && missing.contains("Files.write(\"b\", \"c\")"),
        "{missing}"
    );
    assert!(!missing.contains("Files.text"), "{missing}");
    expected(&["Commands.reply(_, \"done\")"]).unwrap();
    // What was asked about is not found again.
    assert!(expected(&["Commands.reply(_, _)"]).is_err());
    expected(&["Files.write(_, _)"]).unwrap();
    assert!(
        expected(&["Files.write(_, _)"])
            .unwrap_err()
            .contains("(none)")
    );
}

#[test]
fn what_nobody_asks_about_is_not_kept_for_ever() {
    let scene = scene(&json!({})).unwrap();
    for n in 0..=CALLS {
        call(&scene, "Files", "write", &[text("a"), text(&n.to_string())]);
    }
    assert_eq!(scene.stage().calls.len(), CALLS);
}

#[test]
fn a_controller_of_the_program_is_played_only_when_the_scene_has_a_word_for_it() {
    let without = scene(&json!({})).unwrap();
    assert!(!without.stand_in().controllers().contains(&"Wallpapers"));
    // Its descriptor has no methods, so there is no word to have for it yet.
    let wrong = scene(&json!({ "Wallpapers": { "next": "a.png" } }));
    assert!(wrong.err().unwrap().contains("Wallpapers: there is no"));
}

#[test]
fn the_sample_says_how_everything_is() {
    let sample = Scene::open(SAMPLE, Path::new("/"), []).unwrap();
    assert_eq!(sample.file(), None);
    let stage = sample.stage();
    for part in stage.parts.values() {
        for method in &part.interface.methods {
            let says_by_itself = method.mode == Some(Mode::State)
                && method.params.is_empty()
                && method.name != "status";
            let at = (
                String::from(&*part.interface.name),
                String::from(&*method.name),
                String::new(),
            );
            assert!(
                !says_by_itself || stage.script.contains_key(&at),
                "the sample does not say {}.{}",
                at.0,
                at.1
            );
        }
    }
}

#[test]
fn a_scene_that_is_not_there_or_is_no_json_says_so() {
    let gone = Scene::open("no-such.json", Path::new("/"), []);
    assert!(gone.err().unwrap().contains("no-such.json could not"));
    let file = std::env::temp_dir().join(format!("byard-scene-bad-{}.json", std::process::id()));
    std::fs::write(&file, "{ \"Clock\": }").unwrap();
    let bad = Scene::open(&file.display().to_string(), Path::new("/"), []);
    let said = bad.err().unwrap();
    assert!(said.contains("line 1 column 12"), "{said}");
    let _ = std::fs::remove_file(&file);
}

#[test]
fn secret_arguments_are_redacted_in_recorded_calls() {
    use byard_core::bridge::contract::{AnswerRef, FieldRef, TypeRef};

    const AUTH_METHODS: &[MethodRef] = &[MethodRef {
        name: "login",
        doc: "",
        params: &[
            FieldRef {
                name: "user",
                ty: TypeRef::Str,
            },
            FieldRef {
                name: "password",
                ty: TypeRef::Str,
            },
        ],
        secret: &[1],
        answer: AnswerRef::Once(TypeRef::Nothing),
        err: None,
        mode: None,
    }];
    let auth = Interface::of(&Descriptor {
        name: "Auth",
        version: 1,
        needs: &[],
        methods: AUTH_METHODS,
    })
    .unwrap();
    let scene = Scene::open(SAMPLE, Path::new("/"), [auth]).unwrap();
    call(&scene, "Auth", "login", &[text("alice"), text("hunter2")]);

    {
        let stage = scene.stage();
        let recorded = stage.calls.back().unwrap();
        assert_eq!(recorded.args, [text("alice"), HostValue::Unit]);
        assert_eq!(recorded.to_string(), "Auth.login(\"alice\", none)");
    }
    let missing = scene
        .was_called(&[Expected::parse("Auth.login(\"alice\", \"hunter2\")").unwrap()])
        .unwrap_err();
    assert!(missing.contains("Auth.login(\"alice\", none)"), "{missing}");
    scene
        .was_called(&[Expected::parse("Auth.login(\"alice\", _)").unwrap()])
        .unwrap();
}
