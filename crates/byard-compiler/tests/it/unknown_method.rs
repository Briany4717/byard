//! A method the receiver does not have is an error at check time.
//!
//! The interpreter runs an unknown method as a call that does nothing, so
//! `xs.pusj(1)` used to draw an app that quietly never grew. The diagnostic
//! existed in the type checker but nothing ran that checker outside the
//! language server, and inside it the walk never reached a view body's
//! elements, actions or interpolations. These tests go through
//! `resolve_program`, the entry every command uses, so they cover the wiring
//! as well as the check.

use byard_compiler::CompileError;
use byard_compiler::resolve::{PackageProvider, ResolvedProgram, SourceFile, resolve_program};

struct NoPackages;

impl PackageProvider for NoPackages {
    fn package_files(
        &mut self,
        _dependent: &str,
        _package: &str,
    ) -> Result<Vec<SourceFile>, String> {
        Err("no packages in this test".to_string())
    }
}

fn resolve(body: &str) -> ResolvedProgram {
    let source = format!("View Main() {{\n{body}\n}}");
    resolve_program(
        vec![SourceFile {
            name: "main.byd".to_string(),
            source,
        }],
        &mut NoPackages,
    )
}

/// The `(name, hint)` of every `UnknownMethod` in `body`.
fn unknown_methods(body: &str) -> Vec<(String, Option<String>)> {
    resolve(body)
        .errors
        .iter()
        .filter_map(|e| match e {
            CompileError::UnknownMethod { name, hint, .. } => Some((name.clone(), hint.clone())),
            _ => None,
        })
        .collect()
}

fn assert_clean(body: &str) {
    let program = resolve(body);
    assert!(program.errors.is_empty(), "{:?}", program.errors);
}

fn one(name: &str, hint: Option<&str>) -> Vec<(String, Option<String>)> {
    vec![(name.to_string(), hint.map(str::to_string))]
}

/// `body` reports exactly one thing: that `name` is not declared.
fn assert_only_an_unknown_name(body: &str, name: &str) {
    let errors = resolve(body).errors;
    assert!(
        matches!(
            errors.as_slice(),
            [CompileError::UnknownName { name: n, .. }] if n == name
        ),
        "{errors:?}"
    );
}

#[test]
fn a_misspelt_method_on_a_list_var_is_reported() {
    let found = unknown_methods("var xs = [1, 2, 3]\nlet ys = xs.pusj(1)");
    assert_eq!(found, one("pusj", Some("push")));
}

#[test]
fn a_misspelt_method_on_a_list_let_is_reported() {
    let found = unknown_methods("let xs = [1, 2, 3]\nlet ys = xs.contain(1)");
    assert_eq!(found, one("contain", Some("contains")));
}

#[test]
fn a_misspelt_method_on_an_annotated_list_is_reported() {
    let found = unknown_methods("var xs: List<Str> = []\nlet ys = xs.removeat(0)");
    assert_eq!(found, one("removeat", Some("removeAt")));
}

#[test]
fn a_misspelt_method_inside_an_interpolation_is_reported() {
    let found = unknown_methods("var xs = [1, 2, 3]\nText(\"{xs.pusj(1).len}\")");
    assert_eq!(found, one("pusj", Some("push")));
}

#[test]
fn a_misspelt_method_inside_a_button_action_is_reported() {
    let found = unknown_methods("var xs = [1, 2, 3]\nButton(\"Add\") => { xs = xs.pusj(4) }");
    assert_eq!(found, one("pusj", Some("push")));
}

#[test]
fn a_misspelt_method_inside_an_event_attribute_is_reported() {
    let found =
        unknown_methods("var xs = [1, 2, 3]\nColumn #[pointer_down => { xs = xs.pusj(4) }] {}");
    assert_eq!(found, one("pusj", Some("push")));
}

#[test]
fn a_misspelt_method_inside_a_lifecycle_and_timer_action_is_reported() {
    let found = unknown_methods(
        "var xs = [1, 2, 3]\non mount => { xs = xs.pusj(1) }\nevery 5s => { xs = xs.pusj(2) }",
    );
    assert_eq!(found.len(), 2, "{found:?}");
}

#[test]
fn a_misspelt_method_in_a_nested_element_and_a_for_body_is_reported() {
    let found = unknown_methods(
        "var xs = [1, 2, 3]\nColumn {\n for x in xs {\n  Text(\"{xs.slic(1)}\")\n }\n}",
    );
    assert_eq!(found, one("slic", Some("slice")));
}

#[test]
fn a_misspelt_method_in_a_fn_body_and_a_when_condition_is_reported() {
    let found = unknown_methods(
        "var xs = [1]\nfn more(ys: List<Int>) -> Bool => ys.contain(1)\nwhen xs.contain(2) { Text(\"y\") }",
    );
    assert_eq!(found.len(), 2, "{found:?}");
}

#[test]
fn the_hint_names_the_closest_method() {
    let found = unknown_methods("let xs = [1, 2, 3]\nlet ys = xs.slic(1)");
    assert_eq!(found, one("slic", Some("slice")));
}

#[test]
fn a_method_nothing_resembles_has_no_hint() {
    let found = unknown_methods("let xs = [1, 2, 3]\nlet ys = xs.zzzzzzzzzz()");
    assert_eq!(found, one("zzzzzzzzzz", None));
}

#[test]
fn the_diagnostic_points_at_the_method_name() {
    let program = resolve("var xs = [1, 2, 3]\nlet ys = xs.pusj(1)");
    let line = program.source_map.render_line(&program.errors[0]);
    // `View Main() {` is line 1; `let ys = xs.pusj(1)` is line 3, and the name
    // starts at column 13 (the receiver `xs` is not underlined).
    assert!(
        line.starts_with("main.byd:3:13: error[UnknownMethod]:"),
        "{line}"
    );
    assert!(line.contains("(did you mean `push`?)"), "{line}");
}

#[test]
fn every_real_list_method_checks_clean() {
    assert_clean(
        "var xs = [1, 2, 3]\n\
         let a = xs.push(4)\n\
         let b = xs.removeAt(0)\n\
         let c = xs.contains(2)\n\
         let d = xs.map(|x| x + 1)\n\
         let e = xs.filter(|x| x > 1)\n\
         let f = xs.slice(1)\n\
         let g = xs.slice(1, 2)\n\
         Text(\"{a.len} {b.len} {c} {d.len} {e.len} {f.len} {g.len}\")",
    );
}

#[test]
fn a_method_on_the_result_of_map_is_checked_and_a_real_one_is_clean() {
    assert_clean("let xs = [1, 2]\nlet ys = xs.map(|x| x + 1).push(3)");
    let found = unknown_methods("let xs = [1, 2]\nlet ys = xs.map(|x| x + 1).pusj(3)");
    assert_eq!(found, one("pusj", Some("push")));
}

#[test]
fn str_slice_is_a_real_method_and_len_is_a_field() {
    assert_clean("var s: Str = \"hello\"\nText(\"{s.slice(1, 3)} {s.len}\")");
}

#[test]
fn a_method_a_str_does_not_have_is_reported() {
    let found = unknown_methods("var s: Str = \"hello\"\nText(\"{s.slicee(1)}\")");
    assert_eq!(found, one("slicee", Some("slice")));
    // The runtime runs none of these on text: they are silent no-ops.
    let found = unknown_methods("let s = \"hello\"\nlet a = s.padStart(8)");
    assert_eq!(found, one("padStart", None));
}

#[test]
fn every_text_and_list_method_of_rfc_0047_checks_clean() {
    assert_clean(
        "let s = \"  Hi  \"\n\
         let a = s.trim().toLower().toUpper()\n\
         let b = s.contains(\"H\") && s.startsWith(\" \") && s.endsWith(\" \")\n\
         let c = s.replace(\"H\", \"h\").split(\"i\").reverse().join(\"-\")\n\
         let d = s.indexOf(\"i\") % 2\n\
         Text(\"{a} {b} {c} {d}\")",
    );
}

#[test]
fn a_misspelt_text_method_gets_the_closest_real_one_as_a_hint() {
    let found = unknown_methods("let s = \"hello\"\nlet a = s.toLowr()");
    assert_eq!(found, one("toLowr", Some("toLower")));
}

#[test]
fn a_remainder_of_non_numbers_is_a_type_mismatch() {
    let errors = resolve("let a = \"x\" % 2").errors;
    assert!(
        errors
            .iter()
            .any(|e| matches!(e, CompileError::TypeMismatch { op, .. } if op == "%")),
        "{errors:?}"
    );
}

/// The checker does not know the methods of a controller the app wrote.
#[test]
fn a_call_on_the_apps_own_controller_is_not_checked() {
    assert_clean(
        "inject Weather as weather\n\
         Button(\"go\") => { weather.anything_at_all(1) }",
    );
}

#[test]
fn every_method_of_the_built_in_capabilities_checks_clean() {
    assert_clean(
        "inject Http as http\n\
         inject Store as store\n\
         inject Json as json\n\
         on mount => {\n\
             http.get(\"https://example.com\")\n\
                 ok r => { store.set(\"k\", r) }\n\
                 err e => { store.remove(\"k\") }\n\
             http.post(\"https://example.com\")\n\
             http.post(\"https://example.com\", { a: 1 })\n\
             http.request({ url: \"https://example.com\" })\n\
             store.get(\"k\") ok v => { json.stringify(v) }\n\
             store.get(\"k\", []) ok v => { json.parse(\"1\") }\n\
             store.keys()\n\
         }",
    );
}

#[test]
fn a_misspelt_method_of_a_built_in_capability_is_reported() {
    for (capability, call, name, hint) in [
        ("Http", "gett(\"/x\")", "gett", Some("get")),
        ("Http", "delete(\"/x\")", "delete", None),
        ("Json", "pars(\"1\")", "pars", Some("parse")),
        ("Store", "wipe(\"k\")", "wipe", None),
        ("Store", "removee(\"k\")", "removee", Some("remove")),
        ("System", "openUr(\"u\")", "openUr", Some("openUrl")),
    ] {
        let found = unknown_methods(&format!(
            "inject {capability} as api\nButton(\"go\") => {{ api.{call} ok r => {{}} }}"
        ));
        assert_eq!(found, one(name, hint), "{capability}.{call}");
    }
}

/// The `(expected, found)` of every `ArityMismatch` of a button that does
/// `call` on a handle to `capability`.
fn arity_errors(capability: &str, call: &str) -> Vec<(usize, usize)> {
    resolve(&format!(
        "inject {capability} as api\nButton(\"go\") => {{ api.{call} }}"
    ))
    .errors
    .iter()
    .filter_map(|e| match e {
        CompileError::ArityMismatch {
            expected, found, ..
        } => Some((*expected, *found)),
        _ => None,
    })
    .collect()
}

#[test]
fn the_wrong_number_of_arguments_to_a_built_in_capability_is_reported() {
    for (capability, call, expected, found) in [
        ("Http", "get(1, 2, 3, 4)", 1, 4),
        ("Http", "get()", 1, 0),
        ("Http", "post()", 1, 0),
        ("Http", "post(\"u\", 1, 2)", 2, 3),
        ("Json", "stringify()", 1, 0),
        ("Store", "set(\"k\")", 2, 1),
        ("Store", "keys(1)", 0, 1),
        ("System", "badge(\"1\", \"2\")", 1, 2),
    ] {
        let errors = arity_errors(capability, call);
        assert_eq!(errors, [(expected, found)], "{capability}.{call}");
    }
}

/// A name the program gives to a type of its own is that type.
#[test]
fn a_context_with_the_name_of_a_capability_is_not_taken_for_it() {
    let source = "context Store { count: Int = 0 }\n\
                  View Main() {\n\
                  inject Store as store\n\
                  Button(\"go\") => { store.add(1, 2, 3) }\n\
                  }";
    let program = resolve_program(
        vec![SourceFile {
            name: "main.byd".to_string(),
            source: source.to_string(),
        }],
        &mut NoPackages,
    );
    assert!(
        !program.errors.iter().any(|e| matches!(
            e,
            CompileError::UnknownMethod { .. } | CompileError::ArityMismatch { .. }
        )),
        "{:?}",
        program.errors
    );
}

#[test]
fn the_system_capabilitys_methods_are_checked() {
    assert_clean(
        "inject System as system\n\
         Button(\"docs\") => { system.openUrl(\"https://byard.dev\") }\n\
         Button(\"file\") => {\n\
             system.openFile({ title: \"Open\", multiple: true })\n\
                 ok paths => { system.reveal(paths[0]) }\n\
         }\n\
         Button(\"done\") => {\n\
             system.notify({ title: \"Done\", body: \"Saved\", id: \"save\" })\n\
             system.badge(\"3\")\n\
             system.progress(0.5)\n\
         }",
    );
    let found = unknown_methods(
        "inject System as system\nButton(\"go\") => { system.openUr(\"https://byard.dev\") }",
    );
    assert_eq!(found, one("openUr", Some("openUrl")));
}

#[test]
fn a_call_on_a_record_or_an_untyped_value_is_not_checked() {
    assert_clean(
        // A record is not asked about its methods. (The type of a field of a
        // literal is known, so `r.b.whatever(1)` is told: see the list tests.)
        "let r = { a: 1, b: [1, 2] }\n\
         let y = r.helper(2)",
    );
}

#[test]
fn a_call_on_an_anim_curve_is_not_checked() {
    assert_clean(
        "var on = false\n\
         Column #[opacity: (on ? 1.0 : 0.0) with anim.spring(stiffness: 180)] {}",
    );
}

#[test]
fn a_view_parameter_with_an_unmodelled_type_is_not_checked() {
    // `Item` has to be declared, as every type does; what the test is about is
    // that a type the checker does not look inside is let through.
    let source = "type Title = { text: Str }\ntype Item = { title: Title }\n\
                  View Card(item: Item) {\n Text(\"{item.title.upper()}\")\n}\nView Main() {}";
    let program = resolve_program(
        vec![SourceFile {
            name: "main.byd".to_string(),
            source: source.to_string(),
        }],
        &mut NoPackages,
    );
    assert!(program.errors.is_empty(), "{:?}", program.errors);
}

#[test]
fn a_name_that_shadows_a_list_is_not_taken_for_the_list() {
    // The for variable, a lambda parameter, an event payload and an async arm
    // binding all reuse the name of the outer list. None is that list.
    assert_clean(
        "inject Http as http\n\
         var xs = [1, 2, 3]\n\
         var rows = [[1], [2]]\n\
         Column {\n\
             for xs in rows {\n\
                 Text(\"{xs.shout()}\")\n\
             }\n\
         }\n\
         let ys = rows.map(|xs| xs.shout())\n\
         Column #[pointer_move(xs) => { xs.shout() }] {}\n\
         on mount => {\n\
             http.get(\"u\") ok xs => { xs.shout() }\n\
         }",
    );
}

#[test]
fn a_binding_local_to_a_block_does_not_outlive_it() {
    // `xs` is a list only inside the `when` branch; outside it is no name
    // at all, which is what is reported, and not a method missing from a list.
    assert_only_an_unknown_name(
        "when true {\n\
             let xs = [1]\n\
             Text(\"{xs.len}\")\n\
         }\n\
         Text(\"{xs.shout()}\")",
        "xs",
    );
}

#[test]
fn a_fn_parameter_does_not_leak_into_the_view() {
    assert_only_an_unknown_name(
        "fn head(xs: List<Int>) -> Int => xs.len\n\
         Text(\"{xs.shout()}\")",
        "xs",
    );
}

#[test]
fn the_content_slot_needs_no_annotation_but_another_bare_parameter_does() {
    let check = |source: &str| {
        resolve_program(
            vec![SourceFile {
                name: "main.byd".to_string(),
                source: source.to_string(),
            }],
            &mut NoPackages,
        )
        .errors
    };
    let errors = check("View Frame(title: Str, content) { Column { content } }\nView Main() {}");
    assert!(errors.is_empty(), "{errors:?}");
    let errors = check("View Frame(title) { Text(title) }\nView Main() {}");
    assert!(
        errors
            .iter()
            .any(|e| matches!(e, CompileError::MissingAnnotation { .. })),
        "{errors:?}"
    );
}

#[test]
fn a_misspelt_method_in_an_if_body_and_an_else_branch_is_reported() {
    let found = unknown_methods(
        "var xs = [1, 2, 3]\nButton(\"Add\") => { if xs.len > 2 { xs = xs.pusj(4) } else { xs = xs.removeat(0) } }",
    );
    assert_eq!(
        found,
        [
            ("pusj".to_string(), Some("push".to_string())),
            ("removeat".to_string(), Some("removeAt".to_string())),
        ]
    );
}

#[test]
fn an_else_if_chain_is_checked_and_real_methods_are_clean() {
    let found = unknown_methods(
        "var xs = [1]\nButton(\"Go\") => { if xs.len > 2 { xs = xs.push(1) } else if xs.len > 1 { xs = xs.contain(1) } }",
    );
    assert_eq!(found, one("contain", Some("contains")));
    assert_clean(
        "var xs = [1]\nButton(\"Go\") => { if xs.len > 2 { xs = xs.push(1) } else { xs = xs.removeAt(0) } }",
    );
}
