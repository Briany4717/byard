//! `[desktop]` read from manifests on disk, over services that stand for the
//! real ones: what each offers does not matter here.

use std::path::PathBuf;
use std::time::Duration;

use super::*;
use crate::deps::resolve_project;
use crate::manifest::Manifest;

macro_rules! services {
    ($($name:literal),*) => {
        &[$(&Descriptor { name: $name, version: 1, needs: &[], methods: &[] }),*]
    };
}
static SERVICES: Services = services![
    "Clock",
    "Files",
    "Media",
    "Notifications",
    "Power",
    "Processes",
    "Sockets"
];

/// A project on disk, gone with the test.
struct Disk(PathBuf);

impl Disk {
    /// `files` are paths and what is in them.
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        link(SERVICES);
        let dir = std::env::temp_dir().join(format!("byard-desk-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let disk = Self(dir);
        for (path, text) in files {
            let path = disk.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        disk
    }

    /// A project of one file, with `desktop` in its manifest.
    fn of(name: &str, desktop: &str, view: &str) -> Self {
        let manifest = format!("[project]\nname = \"desk\"\nentry = \"main.byd\"\n{desktop}");
        Self::new(name, &[("byard.toml", &manifest), ("main.byd", view)])
    }

    /// Its errors, as `byard check` heads them, or why it could not be read.
    fn errors(&self) -> Vec<String> {
        let resolved = Manifest::discover(Some(&self.0)).and_then(|m| resolve_project(&m));
        match resolved {
            Ok((program, _)) => program
                .errors
                .iter()
                .map(|e| format!("{}: {}", e.kind(), e.headline()))
                .collect(),
            Err(e) => vec![e.to_string()],
        }
    }

    /// The one error there is.
    fn error(&self) -> String {
        let mut errors = self.errors();
        assert_eq!(errors.len(), 1, "{errors:?}");
        errors.remove(0)
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const FILES: &str = "View Main() { inject Files as files  Text(\"x\") }";

#[test]
fn a_service_is_there_when_the_manifest_names_it() {
    let disk = Disk::of("named", "[desktop]\nservices = [\"Files\"]\n", FILES);
    assert_eq!(disk.errors(), [""; 0]);
    let manifest = Manifest::discover(Some(&disk.0)).unwrap();
    let (program, _) = resolve_project(&manifest).unwrap();
    let span = program.views[0].span;
    let described = program.source_map.controllers_at(span).unwrap();
    assert!(described.contains_key("Files"), "its calls can be checked");
}

#[test]
fn a_service_that_is_not_named_is_an_error_with_the_line_to_add() {
    let none = Disk::of("none", "", FILES).error();
    assert!(none.starts_with("ServiceNotDeclared: `Files`"), "{none}");
    assert!(none.contains("services = [\"Files\"]"), "{none}");
    let another = Disk::of("another", "[desktop]\nservices = [\"Clock\"]\n", FILES).error();
    assert!(
        another.contains("services = [\"Clock\", \"Files\"]"),
        "{another}"
    );
}

#[test]
fn a_controller_of_the_app_with_the_name_of_a_service_is_not_one() {
    let toml = "[project]\nname = \"desk\"\nentry = \"main.byd\"\n";
    let rust = [
        ("byard.toml", toml),
        ("main.byd", FILES),
        ("Cargo.toml", ""),
    ];
    let disk = Disk::new("rust", &rust);
    assert_eq!(disk.errors(), [""; 0], "the app may have its own");
    // A store of the program has nothing to do with it either.
    let store = "store Files { open: Bool = false }\n\
                 View Main() { inject Files as files  Text(\"{files.open}\") }";
    assert_eq!(Disk::of("store", "", store).errors(), [""; 0]);
}

/// A controller called `name`, as `byard controllers` describes one.
fn described(name: &'static str) -> String {
    let descriptor = Descriptor {
        name,
        version: 1,
        needs: &[],
        methods: &[],
    };
    crate::controllers::text(&Interface::of(&descriptor).unwrap())
}

#[test]
fn a_name_two_things_have_is_told_once_at_the_manifest() {
    let toml = "[project]\nname = \"desk\"\nentry = \"main.byd\"\n\
                [desktop]\nservices = [\"Files\"]\n";
    let two = "View Main() { inject Files as files  Text(\"x\") Other() }\n\
               View Other() { inject Files as files  Text(\"y\") }";
    let json = described("Files");
    let files = [
        ("byard.toml", toml),
        ("main.byd", two),
        ("controllers/Files.json", json.as_str()),
    ];
    let said = Disk::new("taken", &files).error();
    assert!(said.starts_with("ServiceNameTaken: byard.toml:"), "{said}");
    assert!(said.contains("controllers/Files.json"), "{said}");
}

#[test]
fn what_the_table_says_wrong_is_an_error_that_shows_the_right_one() {
    for (desktop, expected) in [
        ("services = [\"File\"]", "did you mean `Files`?"),
        ("services = [\"Telepathy\"]", "there are `Clock`, `Files`"),
        ("services = [\"*\"]", "there is no service `*`"),
        ("services = \"Files\"", "`services` is a list of texts"),
        ("service = []", "did you mean `services`?"),
        ("[desktop.files]\nread = [\"a\"]", "add `\"Files\"` there"),
        (
            "services = [\"Files\"]\n[desktop.files]\nallow = []",
            "[desktop.files]: unknown key `allow`",
        ),
        (
            "services = [\"Processes\"]\n[desktop.processes]\nallow = [\"\"]",
            "`allow` is a list of texts",
        ),
        (
            "[desktop.notifications]\nkeep = 5",
            "add `\"Notifications\"` there",
        ),
    ] {
        let table = format!("[desktop]\n{desktop}\n");
        let said = Disk::of("wrong", &table, "View Main() { Text(\"x\") }").error();
        assert!(said.contains(expected), "{desktop}: {said}");
    }
}

#[test]
fn the_tables_are_read() {
    let table = "[desktop]\nservices = [\"Files\", \"Media\", \"Processes\", \"Sockets\"]\n\
                 [desktop.files]\nread = [\"a\"]\nwrite = [\"b\"]\n\
                 [desktop.media]\nremote_art = true\n\
                 [desktop.processes]\nallow = [\"grim\"]\n\
                 [desktop.sockets]\nallow = [\"c.sock\"]\n";
    let disk = Disk::of("tables", table, "View Main() { Text(\"x\") }");
    let manifest = Manifest::discover(Some(&disk.0)).unwrap();
    let list = |texts: &[&str]| texts.iter().map(|t| String::from(*t)).collect::<Vec<_>>();
    assert_eq!(
        *manifest.desktop.unwrap(),
        DesktopConfig {
            services: list(&["Files", "Media", "Processes", "Sockets"]),
            programs: list(&["grim"]),
            read: list(&["a"]),
            write: list(&["b"]),
            sockets: list(&["c.sock"]),
            notifications: NotificationsConfig::default(),
            media_remote_art: true,
        }
    );
}

#[test]
fn how_notifications_are_treated_is_read_and_has_limits() {
    let read = |name: &str, table: &str| {
        let table = format!(
            "[desktop]\nservices = [\"Notifications\"]\n[desktop.notifications]\n{table}\n"
        );
        let disk = Disk::of(name, &table, "View Main() { Text(\"x\") }");
        Manifest::discover(Some(&disk.0))
            .map(|manifest| manifest.desktop.unwrap().notifications)
            .map_err(|e| e.to_string())
    };
    let all = "timeout = \"1.5s\"\nkeep = 20\nreplace = true";
    assert_eq!(
        read("notes-all", all),
        Ok(NotificationsConfig {
            timeout: Duration::from_millis(1_500),
            keep: 20,
            replace: true,
        })
    );
    let none = NotificationsConfig {
        timeout: Duration::from_secs(5),
        keep: 100,
        replace: false,
    };
    assert_eq!(read("notes-none", ""), Ok(none));
    for (table, expected) in [
        ("timeout = 5", "as in `timeout = \"5s\"`"),
        ("timeout = \"0s\"", "as in `timeout = \"5s\"`"),
        ("timeout = \"100000s\"", "from a millisecond to a day"),
        ("keep = 0", "from 1 to 100"),
        ("keep = 101", "from 1 to 100"),
        ("keep = \"all\"", "from 1 to 100"),
        ("replace = \"yes\"", "`true` or `false`"),
        ("allow = [\"*\"]", "unknown key `allow`"),
    ] {
        let said = read("notes-wrong", table).unwrap_err();
        assert!(said.contains("[desktop.notifications]"), "{table}: {said}");
        assert!(said.contains(expected), "{table}: {said}");
    }
}

#[test]
fn media_remote_art_defaults_false_and_validates() {
    let disk = Disk::of(
        "media-default",
        "[desktop]\nservices = [\"Media\"]\n",
        "View Main() { Text(\"x\") }",
    );
    let manifest = Manifest::discover(Some(&disk.0)).unwrap();
    assert!(!manifest.desktop.unwrap().media_remote_art);

    for (desktop, expected) in [
        (
            "[desktop.media]\nremote_art = true",
            "add `\"Media\"` there",
        ),
        (
            "services = [\"Media\"]\n[desktop.media]\nremote_art = \"yes\"",
            "`remote_art` is a boolean, as in `remote_art = true`",
        ),
        (
            "services = [\"Media\"]\n[desktop.media]\nallow = true",
            "[desktop.media]: unknown key `allow`",
        ),
    ] {
        let table = format!("[desktop]\n{desktop}\n");
        let said = Disk::of("media-bad", &table, "View Main() { Text(\"x\") }").error();
        assert!(said.contains(expected), "{desktop}: {said}");
    }
}

/// A project that uses `weather`, which uses `deep`: each view injects what is
/// asked, and the lines are given what is said.
fn packages(name: &str, desktop: &str, weather: &str, deep: &str, injects: &str) -> Disk {
    let toml = format!(
        "[project]\nname = \"desk\"\nentry = \"main.byd\"\n\
         [desktop]\nservices = [{desktop}]\n\
         [dependencies]\nweather = {{ path = \"weather\"{weather} }}\n"
    );
    let weather = format!(
        "[package]\nname = \"weather\"\n\
         [desktop]\nservices = [\"Files\", \"Notifications\"]\n\
         [desktop.files]\nread = [\"/**\"]\n\
         [dependencies]\ndeep = {{ path = \"../deep\"{deep} }}\n"
    );
    let view = |name: &str| format!("View {name}() {{ {injects} Text(\"x\") }}");
    let used = format!(
        "use deep as d\n{}\nView Both() {{ Weather() d.Deep() }}",
        view("Weather")
    );
    let files = [
        ("byard.toml", toml.as_str()),
        ("main.byd", "use weather as w\nView Main() { w.Both() }"),
        ("weather/byard.toml", &weather),
        ("weather/src/weather.byd", &used),
        ("deep/byard.toml", "[package]\nname = \"deep\"\n"),
        ("deep/src/deep.byd", &view("Deep")),
    ];
    Disk::new(name, &files)
}

const CLOCK: &str = "inject Clock as clock";

#[test]
fn a_package_gets_what_its_line_gives_it_and_nothing_by_itself() {
    let given = ", services = [\"Clock\"]";
    let all = packages("given", "\"Clock\"", given, given, CLOCK);
    assert_eq!(all.errors(), [""; 0]);

    let none = packages("nothing", "\"Clock\"", "", "", CLOCK).errors();
    assert_eq!(none.len(), 2, "{none:?}");
    assert!(
        none[0].contains("the package `weather` was not given"),
        "{none:?}"
    );
    assert!(
        none[0].contains(
            "in `[dependencies]` of byard.toml, add `services = [\"Clock\"]` to the line of \
             `weather`"
        ),
        "{none:?}"
    );

    // What is given to a package is not given to those it uses.
    let one = packages("one", "\"Clock\"", given, "", CLOCK).error();
    assert!(one.contains("the package `deep` was not given"), "{one}");
    assert!(one.contains("the byard.toml of `weather`"), "{one}");

    // Nor can it give what it does not have.
    let over = packages(
        "over",
        "\"Clock\", \"Files\"",
        given,
        ", services = [\"Files\"]",
        "",
    );
    assert_eq!(over.errors(), [""; 0]);
    let over = packages(
        "over",
        "\"Clock\", \"Files\"",
        given,
        ", services = [\"Files\"]",
        "inject Files as files",
    );
    assert_eq!(over.errors().len(), 2, "{:?}", over.errors());
}

#[test]
fn a_line_cannot_give_what_the_project_does_not_have() {
    let said = packages("extra", "\"Clock\"", ", services = [\"Files\"]", "", "").error();
    assert!(said.contains("dependency `weather`"), "{said}");
    assert!(said.contains("services = [\"Clock\", \"Files\"]"), "{said}");
}

#[test]
fn a_package_never_gets_notifications_unless_its_line_names_it() {
    let inject = "inject Notifications as n";
    let has = "\"Clock\", \"Notifications\"";
    let clock = ", services = [\"Clock\"]";
    for line in ["", clock] {
        let said = packages("notes", has, line, "", inject).errors();
        assert_eq!(said.len(), 2, "{line}: {said:?}");
        assert!(said[0].contains("`Notifications`"), "{said:?}");
    }
    let star = packages("notes", has, ", services = [\"*\"]", "", inject).error();
    assert!(star.contains("names each service"), "{star}");
    let named = ", services = [\"Notifications\"]";
    let one = packages("notes", has, named, "", inject).error();
    assert!(one.contains("the package `deep`"), "{one}");
}

#[test]
fn a_package_never_gets_media_or_power_unless_its_line_names_it() {
    for (service, label, inject) in [
        ("Media", "media", "inject Media as m"),
        ("Power", "power", "inject Power as p"),
    ] {
        let has = format!("\"Clock\", \"{service}\"");
        let clock = ", services = [\"Clock\"]";
        for line in ["", clock] {
            let said = packages(label, &has, line, "", inject).errors();
            assert_eq!(said.len(), 2, "{service} ({line}): {said:?}");
            assert!(said[0].contains(&format!("`{service}`")), "{said:?}");
        }
        let named = format!(", services = [\"{service}\"]");
        let one = packages(label, &has, &named, "", inject).error();
        assert!(one.contains("the package `deep`"), "{service}: {one}");
        let both = packages(label, &has, &named, &named, inject);
        assert_eq!(both.errors(), [""; 0], "{service}");
    }
}
