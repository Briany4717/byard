//! RFC-0077 §2 on a real app: with inspection on, every element drawn on
//! every screen of Stockroom says which `.byd` file of the project or of its
//! `kit` package it is written in, where,
//! and through which view calls it was reached, and its key does not change
//! when the screen is drawn again.

use std::path::Path;

use byard_core::inspect::{ElementKey, FrameRecord, SourceOrigin};
use byard_project::manifest::DepSource;

use crate::common::{App, Sandbox};

/// Checks every element of `record` against the project's files, and
/// returns how many it checked.
fn check_record(record: &FrameRecord, screen: &str) -> usize {
    let dictionary = record.dictionary.as_ref().expect("a filled record");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest = byard_project::manifest::Manifest::discover(Some(root)).unwrap();
    let sources: Vec<String> = dictionary
        .files
        .iter()
        .map(|f| {
            // A project file is named from the project root; a package's as
            // the resolver names it, `<package>/<path in the package>`.
            let path = match &f.origin {
                SourceOrigin::Project => root.join(&f.path),
                SourceOrigin::Package(name) => {
                    let dep = manifest
                        .dependencies
                        .iter()
                        .find(|d| &d.name == name)
                        .unwrap_or_else(|| panic!("{} names no dependency", f.path));
                    let DepSource::Path(dir) = &dep.source else {
                        panic!("{name} is not a path package");
                    };
                    let rel = f
                        .path
                        .strip_prefix(&format!("{name}/"))
                        .unwrap_or_else(|| panic!("{} is not under {name}/", f.path));
                    root.join(dir).join(rel)
                }
            };
            std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("{} is not a file: {e}", path.display()))
        })
        .collect();
    // Stockroom's own views draw most of what is on screen; the kit's
    // brackets and buttons the rest.
    assert!(
        dictionary
            .files
            .iter()
            .any(|f| f.origin == SourceOrigin::Project),
        "{screen}: no project file"
    );
    let at = |span: byard_core::inspect::FileSpan| -> &str {
        let source = sources
            .get(span.file as usize)
            .unwrap_or_else(|| panic!("{screen}: span {span:?} names no file"));
        source
            .get(span.start as usize..span.end as usize)
            .unwrap_or_else(|| panic!("{screen}: span {span:?} is outside its file"))
    };
    let by_uid: std::collections::HashMap<u32, &byard_core::inspect::RecordedElement> =
        record.elements.iter().map(|e| (e.uid, e)).collect();
    for element in &record.elements {
        let kind = dictionary.name(element.kind).expect("a known kind");
        let written = at(element.span);
        // A button's label is made from the button, and carries its span.
        let made = by_uid
            .get(&element.parent)
            .is_some_and(|p| p.span == element.span);
        if made {
            assert_eq!(kind, "Text", "{screen}: only a label is made");
        } else {
            assert!(
                written.starts_with(kind),
                "{screen}: a {kind} is written as {:?}",
                written.lines().next()
            );
        }
        // The instance chain ends at the root view, through calls that are
        // written where the dictionary says.
        let mut inst = element.inst;
        let mut depth = 0;
        while inst != 0 {
            let instance = dictionary
                .instance(inst)
                .unwrap_or_else(|| panic!("{screen}: instance {inst} is not in the dictionary"));
            let view = dictionary.name(instance.view).expect("a view name");
            let call = at(instance.call);
            // A package's view is named canonically (`kit.Mark`) and called
            // through the alias its `use` gave the package (`k.Mark`).
            let callee = call
                .split(|c: char| c == '(' || c == '{' || c.is_whitespace())
                .next()
                .unwrap_or_default();
            let short = view.rsplit('.').next().unwrap_or(view);
            assert!(
                callee == view || callee.rsplit('.').next() == Some(short),
                "{screen}: a call of {view} is written as {:?}",
                call.lines().next()
            );
            inst = instance.parent;
            depth += 1;
            assert!(depth < 64, "{screen}: the instance chain loops");
        }
    }
    record.elements.len()
}

#[test]
fn every_element_on_every_screen_maps_to_its_source() {
    let sb = Sandbox::new();
    let mut app = App::start_inspected(&sb);
    let mut checked = 0;
    checked += check_record(&app.record(), "Dashboard");
    for screen in ["Products", "Movements", "Settings"] {
        app.tap(screen);
        checked += check_record(&app.record(), screen);
    }
    app.tap("Products");
    app.tap("9V battery");
    checked += check_record(&app.record(), "a product");
    assert!(checked > 300, "only {checked} elements were drawn");
}

#[test]
fn keys_are_the_same_every_time_a_screen_is_drawn() {
    let sb = Sandbox::new();
    let mut app = App::start_inspected(&sb);
    app.tap("Products");
    let keys = |record: &FrameRecord| -> Vec<ElementKey> {
        record.elements.iter().map(|e| e.key).collect()
    };
    let first = keys(&app.record());
    app.tap("Dashboard");
    app.tap("Products");
    assert_eq!(keys(&app.record()), first, "back on the same screen");
}

#[test]
fn an_app_not_started_inspected_keeps_no_table() {
    let sb = Sandbox::new();
    let app = App::start(&sb);
    assert!(!app.interp.inspect_enabled());
    assert_eq!(app.interp.inspect_table_len(), 0);
    assert_eq!(app.interp.inspect_record_capacity(), 0);
}
