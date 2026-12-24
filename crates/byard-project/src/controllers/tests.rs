//! The file of a controller, read and written.

use super::*;

/// The `Stock` of RFC-0080, with each member of a method on its own line.
const STOCK: &str =
    include_str!("../../../../docs/language/controller-contract/controllers/Stock.json");

#[track_caller]
fn parsed(source: &str) -> Interface {
    match parse(source) {
        Ok(interface) => interface,
        Err(e) => panic!("{} at {:?}", e.message, &source[e.at..]),
    }
}

/// What is wrong with `source`, and the text it is told at.
#[track_caller]
fn told(source: &str) -> (String, String) {
    match parse(source) {
        Ok(interface) => panic!("it was read: {interface:?}"),
        Err(e) => {
            let at = source[e.at..].chars().take_while(|c| *c != '\n').collect();
            (e.message, at)
        }
    }
}

#[test]
fn the_file_of_the_rfc_is_read_and_written_as_it_is() {
    let stock = parsed(STOCK);
    assert_eq!(digest(&stock), "57035e038ad0401a0096f2aa67b55497");
    assert_eq!(text(&stock), STOCK);
    assert_eq!(stock.needs, [Need::Files]);
    let modes: Vec<_> = stock.methods.iter().map(|m| m.mode).collect();
    assert_eq!(
        modes,
        [Some(Mode::Read), Some(Mode::Complete), Some(Mode::State)]
    );
}

#[test]
fn only_what_the_interface_is_counts_for_its_digest() {
    let same = digest(&parsed(STOCK));
    // Methods, fields and kinds in another order, and other docs.
    let mut other = parsed(STOCK);
    other.methods.reverse();
    other.types.swap(0, 1);
    for method in &mut other.methods {
        method.doc = Text::Borrowed("");
        // The types changed places.
        for ty in [Some(answered(&mut method.answer)), method.err.as_mut()]
            .into_iter()
            .flatten()
        {
            swap_named(ty);
        }
    }
    for (_, shape) in &mut other.types {
        match shape {
            Shape::Record(fields) => fields.reverse(),
            Shape::Enum(cases) | Shape::Error(cases) => cases.reverse(),
        }
    }
    assert_ne!(text(&other), text(&parsed(STOCK)));
    assert_eq!(digest(&other), same);
    // Parameters are given by their order.
    let mut other = parsed(STOCK);
    other.methods[1].params.reverse();
    assert_ne!(digest(&other), same);
    let mut other = parsed(STOCK);
    other.needs.clear();
    assert_ne!(digest(&other), same);
}

fn answered(answer: &mut Answer) -> &mut Type {
    match answer {
        Answer::Once(ty) | Answer::Each(ty) => ty,
    }
}

fn swap_named(ty: &mut Type) {
    match ty {
        Type::Named(at) => *at = 1 - *at,
        Type::List(inner) => swap_named(inner),
        _ => {}
    }
}

#[test]
fn one_digest_is_one_interface() {
    let (a, b) = (parsed(STOCK), parsed(&text(&parsed(STOCK))));
    assert_eq!(digest(&a), digest(&b));
    let called = ["list", "take", "lowStock"];
    let found = byard_core::bridge::contract::differences(&a, &b, called, "F");
    assert_eq!(found, []);
}

#[test]
fn everything_a_type_can_say_is_read_back() {
    let source = r#"{
  "format": [1, 0],
  "name": "Odd",
  "version": 3,
  "digest": "",
  "needs": [],
  "types": {
    "Page<Map<Str, Int>>": { "record": { "items": "List<Map<Str, Int>>" } },
    "Status": { "enum": { "paid": {}, "late": { "days": { "type": "Int", "min": 0, "max": 255 } } } },
    "Empty": { "record": {} },
    "Tree": { "record": { "doc": "Str", "digest": "Str", "inside": "List<Tree>" } }
  },
  "methods": {
    "everything": {
      "doc": "Says \"hi\" — and a \\.",
      "params": [
        { "name": "a", "type": "List<Int?>", "min": -128, "max": 127 },
        { "name": "b", "type": "Int", "min": 0 },
        { "name": "c", "type": "Map<Int, Int>", "ranges": [[0, 255], [null, null]] },
        { "name": "d", "type": "Set<Status>?" },
        { "name": "e", "type": "Map<Status, Any>" },
        { "name": "f", "type": "Duration" }
      ],
      "ok": null,
      "err": null
    },
    "page": { "params": [], "ok": "Page<Map<Str, Int>>" },
    "tick": { "params": [], "each": null }
  }
}"#;
    let odd = parsed(source);
    let written = text(&odd);
    let again = parsed(&written);
    assert_eq!(again, odd);
    assert_eq!(text(&again), written, "written twice, it does not change");
    let method = &odd.methods[0];
    assert_eq!(method.doc, "Says \"hi\" — and a \\.");
    assert_eq!(method.answer, Answer::Once(Type::Nothing));
    assert_eq!(method.err, Some(Type::Nothing));
    let int = |min, max| Type::Int(Range { min, max });
    let list = Type::List(Box::new(Type::Optional(Box::new(int(-128, 127)))));
    assert_eq!(method.params[0].ty, list);
    assert_eq!(method.params[1].ty, int(0, i64::MAX));
    let map = Type::Map(Box::new(int(0, 255)), Box::new(int(i64::MIN, i64::MAX)));
    assert_eq!(method.params[2].ty, map);
    // A field called `doc` is no doc: the digest counts it.
    let mut without = again;
    if let Shape::Record(fields) = &mut without.types[3].1 {
        fields.remove(0);
    }
    assert_ne!(digest(&without), digest(&odd));
}

#[test]
fn a_method_that_changes_changes_its_own_lines() {
    let before = text(&parsed(STOCK));
    let mut stock = parsed(STOCK);
    stock.methods[1].params.truncate(1);
    stock.methods[1].answer = Answer::Once(Type::Str);
    let after = text(&stock);
    let around = |text: &str| -> Vec<String> {
        let mut inside = false;
        let mut lines = Vec::new();
        for line in text.lines() {
            inside = (inside || line.starts_with("    \"take\"")) && line != "    },";
            if !inside && !line.contains("\"digest\"") {
                lines.push(line.to_owned());
            }
        }
        lines
    };
    assert_ne!(before, after);
    assert_eq!(around(&before), around(&after));
}

#[test]
fn a_file_of_another_major_is_refused_before_it_is_read() {
    let (message, at) = told(r#"{ "format": [2, 0], "methods": 7 }"#);
    assert!(
        message.starts_with("this file is of format 2.0, which is newer"),
        "{message}"
    );
    assert!(message.contains("hint: update Byard"), "{message}");
    assert!(at.starts_with("[2, 0]"), "{at}");
}

#[test]
fn what_a_later_minor_added_is_passed_over() {
    let newer = STOCK
        .replace("[1, 0]", "[1, 9]")
        .replace("[\"files\"]", "[\"files\", \"moon\"]")
        .replace(
            "\"mode\": \"read\"",
            "\"mode\": \"eager\", \"deadline_ms\": 5",
        );
    let stock = parsed(&newer);
    assert_eq!(stock.needs, [Need::Files]);
    assert_eq!(stock.methods[0].mode, None);
    // In this one they are mistakes, but a member that is not known never is.
    let (message, _) = told(&newer.replace("[1, 9]", "[1, 0]"));
    assert!(message.contains("`moon` is not something"), "{message}");
    parsed(&STOCK.replace("\"version\": 1", "\"version\": 1, \"by\": \"hand\""));
}

#[test]
fn a_file_that_is_broken_says_what_and_where() {
    let changed = |from: &str, to: &str| {
        assert!(STOCK.contains(from), "{from}");
        told(&STOCK.replacen(from, to, 1))
    };
    let (message, at) = changed("\"List<Item>\"", "\"List<Thing>\"");
    assert_eq!(
        message,
        "the type of `list` names `Thing`, which is not in `types`"
    );
    assert!(at.starts_with("\"List<Thing>\""), "{at}");
    let (message, _) = changed("\"List<Item>\"", "\"List<\"");
    assert_eq!(message, "`List<`, the type of `list`, is not a type");
    let (message, at) = changed("\"ok\": \"Int\"", "\"okay\": \"Int\"");
    assert_eq!(message, "`take` has neither `ok` nor `each`");
    assert_eq!(at, "{");
    let (message, _) = changed("\"state\"", "\"complete\"");
    assert_eq!(
        message,
        "`lowStock` is a stream, which cannot be `complete`"
    );
    let (message, _) = changed("\"state\"", "\"steady\"");
    assert!(message.starts_with("`steady` is not a mode"), "{message}");
    let (message, at) = changed("\"take\":", "\"list\":");
    assert_eq!(message, "`methods` has two `list`");
    assert_eq!(at, "\"list\": {");
    let (message, _) = changed("\"min\": 0", "\"min\": 5000000000");
    assert_eq!(message, "no number is from 5000000000 to 4294967295");
    let (message, _) = changed("\"params\": []", "\"params\": {}");
    assert_eq!(
        message,
        "the `params` of `lowStock` is a list, and this is an object"
    );
    let (message, _) = changed("\"Item\": {", "\"Int\": {");
    assert_eq!(message, "`Int` is a type of Byld's own");
    let (message, at) = changed("\"sku\": \"Str\", \"name\"", "\"sku\": 5, \"name\"");
    assert_eq!(
        message,
        "`sku` of `Item` is an object, and this is a number"
    );
    assert!(at.starts_with("5,"), "{at}");
    // What a merge leaves behind.
    let (_, at) = changed("    \"take\": {", "<<<<<<< ours\n    \"take\": {");
    assert_eq!(at, "<<<<<<< ours");
}

#[test]
fn a_file_is_read_from_its_project_or_is_not_there() {
    let root = std::env::temp_dir().join(format!("byard-controllers-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join(DIR)).unwrap();
    let file = path(&root, "Stock");
    assert!(matches!(read(&file), Ok(None)));
    std::fs::write(&file, STOCK).unwrap();
    assert!(matches!(read(&file), Ok(Some(stock)) if stock == parsed(STOCK)));
    std::fs::write(&file, STOCK.replace("\"needs\": [", "\"needs\": 3, [")).unwrap();
    match read(&file) {
        Err(ProjectError::Controller {
            path: at,
            line,
            message,
        }) => {
            assert_eq!((at, line), (path(&root, "Stock"), 6));
            let lead = format!("{}:6:15: ", file.display());
            assert!(message.starts_with(&lead), "{message}");
        }
        other => panic!("{other:?}"),
    }
    let other = path(&root, "Shelf");
    std::fs::write(&other, STOCK).unwrap();
    let message = match read(&other) {
        Err(e) => e.to_string(),
        Ok(found) => panic!("{found:?}"),
    };
    assert!(message.contains("this describes `Stock`"), "{message}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn multibyte_utf8_syntax_error_does_not_panic_and_reports_exact_line() {
    let source = "{\n  \"name\": \"café — 日本語\",\n  \"broken\": [1,,]\n}";
    let err = match parse(source) {
        Ok(interface) => panic!("should fail: {interface:?}"),
        Err(e) => e,
    };
    let before = &source[..err.at];
    let line = before.matches('\n').count() + 1;
    assert_eq!(line, 3, "expected line 3, got {line}: {}", err.message);

    // Syntax error on the same line right after multi-byte characters.
    let same_line = "{\n  \"doc\": \"ééé日本語\" 123\n}";
    let err = match parse(same_line) {
        Ok(interface) => panic!("should fail: {interface:?}"),
        Err(e) => e,
    };
    let before = &same_line[..err.at];
    let line = before.matches('\n').count() + 1;
    assert_eq!(line, 2, "expected line 2, got {line}: {}", err.message);

    // Also via `read` so the full line/column slicing path is exercised.
    let root = std::env::temp_dir().join(format!("byard-controllers-utf8-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join(DIR)).unwrap();
    let file = path(&root, "Utf8");
    std::fs::write(&file, same_line).unwrap();
    match read(&file) {
        Err(ProjectError::Controller { line, .. }) => assert_eq!(line, 2),
        other => panic!("{other:?}"),
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn negative_minor_format_version_is_rejected() {
    let (message, _) = told(&STOCK.replacen("[1, 0]", "[1, -1]", 1));
    assert!(
        message.contains("not negative"),
        "unexpected error: {message}"
    );
    let (message, _) = told(r#"{ "format": [2, -3], "methods": {} }"#);
    assert!(
        message.contains("not negative"),
        "unexpected error: {message}"
    );
}

#[test]
fn invalid_ranges_and_conflicting_min_max_are_rejected() {
    let base = r#"{
  "format": [1, 0],
  "name": "Ranges",
  "version": 1,
  "needs": [],
  "types": {},
  "methods": {
    "put": {
      "params": [{ "name": "m", "type": "Map<Int, Int>", "ranges": [[0, 10], [1, 20]] }],
      "ok": null
    }
  }
}"#;
    parsed(base);

    let (message, _) = told(&base.replace("[0, 10]", "[0]"));
    assert!(
        message.contains("two ends"),
        "expected range length error, got: {message}"
    );

    let (message, _) = told(&base.replace("[0, 10]", "[0, 1, 2]"));
    assert!(
        message.contains("two ends"),
        "expected range length error, got: {message}"
    );

    let conflict = base.replace(
        "\"ranges\": [[0, 10], [1, 20]]",
        "\"min\": 0, \"ranges\": [[0, 10], [1, 20]]",
    );
    let (message, _) = told(&conflict);
    assert!(
        message.contains("not both"),
        "expected conflicting min/ranges error, got: {message}"
    );
}

#[test]
fn digest_is_invariant_under_reordering_and_doc_changes_but_not_param_order() {
    let base_src = r#"{
  "format": [1, 0],
  "name": "Inv",
  "version": 1,
  "needs": ["files", "network"],
  "types": {
    "Item": { "record": { "a": "Str", "b": "Int" } },
    "Kind": { "enum": { "alpha": {}, "beta": { "x": "Int" } } },
    "Err": { "error": { "one": { "m": "Str" }, "two": {} } }
  },
  "methods": {
    "first": {
      "doc": "Original doc.",
      "params": [{ "name": "x", "type": "Int" }, { "name": "y", "type": "Str" }],
      "ok": "Item",
      "err": "Err",
      "mode": "read"
    },
    "second": {
      "doc": "Another doc.",
      "params": [],
      "each": "Kind",
      "mode": "state"
    }
  }
}"#;
    let reordered_src = r#"{
  "methods": {
    "second": {
      "mode": "state",
      "each": "Kind",
      "params": [],
      "doc": "Changed doc."
    },
    "first": {
      "err": "Err",
      "ok": "Item",
      "params": [{ "type": "Int", "name": "x" }, { "type": "Str", "name": "y" }],
      "mode": "read",
      "doc": "Completely different documentation!"
    }
  },
  "types": {
    "Err": { "error": { "two": {}, "one": { "m": "Str" } } },
    "Kind": { "enum": { "beta": { "x": "Int" }, "alpha": {} } },
    "Item": { "record": { "b": "Int", "a": "Str" } }
  },
  "needs": ["network", "files"],
  "version": 1,
  "name": "Inv",
  "format": [1, 0]
}"#;
    let base = parsed(base_src);
    let reordered = parsed(reordered_src);
    assert_eq!(base.needs, [Need::Files, Need::Network]);
    assert_eq!(reordered.needs, [Need::Files, Need::Network]);
    assert_eq!(digest(&base), digest(&reordered));

    // Also verify digest invariance when `needs` is out of order in memory.
    let mut mem_reordered = parsed(base_src);
    mem_reordered.needs.reverse();
    assert_eq!(digest(&mem_reordered), digest(&base));

    // Reordering parameters changes the digest.
    let swapped_params = base_src.replace(
        r#"[{ "name": "x", "type": "Int" }, { "name": "y", "type": "Str" }]"#,
        r#"[{ "name": "y", "type": "Str" }, { "name": "x", "type": "Int" }]"#,
    );
    assert_ne!(digest(&parsed(&swapped_params)), digest(&base));
}

const STOCK_ERR_CASES: &[byard_core::bridge::contract::CaseRef] = &[
    byard_core::bridge::contract::CaseRef {
        name: "missing",
        fields: &[byard_core::bridge::contract::FieldRef {
            name: "sku",
            ty: byard_core::bridge::contract::TypeRef::Str,
        }],
    },
    byard_core::bridge::contract::CaseRef {
        name: "short",
        fields: &[byard_core::bridge::contract::FieldRef {
            name: "left",
            ty: byard_core::bridge::contract::TypeRef::Int {
                min: i64::MIN,
                max: i64::MAX,
            },
        }],
    },
];
const STOCK_ERR_SHAPE: byard_core::bridge::contract::ShapeRef =
    byard_core::bridge::contract::ShapeRef::Error(STOCK_ERR_CASES);
fn stock_err_shape() -> &'static byard_core::bridge::contract::ShapeRef {
    &STOCK_ERR_SHAPE
}
const STOCK_ERR_TY: byard_core::bridge::contract::TypeRef =
    byard_core::bridge::contract::TypeRef::Named {
        name: "StockError",
        args: &[],
        key: false,
        shape: stock_err_shape,
    };

const STOCK_ITEM_FIELDS: &[byard_core::bridge::contract::FieldRef] = &[
    byard_core::bridge::contract::FieldRef {
        name: "sku",
        ty: byard_core::bridge::contract::TypeRef::Str,
    },
    byard_core::bridge::contract::FieldRef {
        name: "name",
        ty: byard_core::bridge::contract::TypeRef::Str,
    },
    byard_core::bridge::contract::FieldRef {
        name: "qty",
        ty: byard_core::bridge::contract::TypeRef::Int {
            min: i64::MIN,
            max: i64::MAX,
        },
    },
    byard_core::bridge::contract::FieldRef {
        name: "note",
        ty: byard_core::bridge::contract::TypeRef::Optional(
            &byard_core::bridge::contract::TypeRef::Str,
        ),
    },
];
const STOCK_ITEM_SHAPE: byard_core::bridge::contract::ShapeRef =
    byard_core::bridge::contract::ShapeRef::Record(STOCK_ITEM_FIELDS);
fn stock_item_shape() -> &'static byard_core::bridge::contract::ShapeRef {
    &STOCK_ITEM_SHAPE
}
const STOCK_ITEM_TY: byard_core::bridge::contract::TypeRef =
    byard_core::bridge::contract::TypeRef::Named {
        name: "Item",
        args: &[],
        key: false,
        shape: stock_item_shape,
    };

const STOCK_METHODS: &[byard_core::bridge::contract::MethodRef] = &[
    byard_core::bridge::contract::MethodRef {
        name: "list",
        doc: "The parts whose name contains `query`.",
        params: &[byard_core::bridge::contract::FieldRef {
            name: "query",
            ty: byard_core::bridge::contract::TypeRef::Str,
        }],
        secret: &[],
        answer: byard_core::bridge::contract::AnswerRef::Once(
            byard_core::bridge::contract::TypeRef::List(&STOCK_ITEM_TY),
        ),
        err: Some(STOCK_ERR_TY),
        mode: Some(Mode::Read),
    },
    byard_core::bridge::contract::MethodRef {
        name: "take",
        doc: "Takes `count` of a part off the shelf and says how many are left.",
        params: &[
            byard_core::bridge::contract::FieldRef {
                name: "sku",
                ty: byard_core::bridge::contract::TypeRef::Str,
            },
            byard_core::bridge::contract::FieldRef {
                name: "count",
                ty: byard_core::bridge::contract::TypeRef::Int {
                    min: 0,
                    max: 4_294_967_295,
                },
            },
        ],
        secret: &[],
        answer: byard_core::bridge::contract::AnswerRef::Once(
            byard_core::bridge::contract::TypeRef::Int {
                min: i64::MIN,
                max: i64::MAX,
            },
        ),
        err: Some(STOCK_ERR_TY),
        mode: Some(Mode::Complete),
    },
    byard_core::bridge::contract::MethodRef {
        name: "lowStock",
        doc: "How many parts are below their minimum, now and whenever it changes.",
        params: &[],
        secret: &[],
        answer: byard_core::bridge::contract::AnswerRef::Each(
            byard_core::bridge::contract::TypeRef::Int {
                min: i64::MIN,
                max: i64::MAX,
            },
        ),
        err: None,
        mode: Some(Mode::State),
    },
];

fn stock_descriptor() -> byard_core::bridge::contract::Descriptor {
    byard_core::bridge::contract::Descriptor {
        name: "Stock",
        version: 1,
        needs: &[Need::Files],
        methods: STOCK_METHODS,
    }
}

#[test]
fn stock_descriptor_matches_python_style_json_digest() {
    let from_rust = Interface::of(&stock_descriptor()).unwrap();
    let python_json = r#"{
  "methods": {
    "lowStock": {"mode": "state", "each": "Int", "params": []},
    "take": {"err": "StockError", "ok": "Int", "mode": "complete", "params": [{"type": "Str", "name": "sku"}, {"max": 4294967295, "min": 0, "type": "Int", "name": "count"}]},
    "list": {"params": [{"type": "Str", "name": "query"}], "mode": "read", "err": "StockError", "ok": "List<Item>"}
  },
  "types": {
    "StockError": {"error": {"short": {"left": "Int"}, "missing": {"sku": "Str"}}},
    "Item": {"record": {"note": "Str?", "qty": "Int", "name": "Str", "sku": "Str"}}
  },
  "needs": ["files"],
  "version": 1,
  "name": "Stock",
  "format": [1, 0]
}"#;
    let from_json = parsed(python_json);
    assert_eq!(digest(&from_rust), digest(&from_json));
    assert_eq!(digest(&from_rust), "57035e038ad0401a0096f2aa67b55497");
}

#[test]
fn package_checksum_and_publishable_files_include_controllers_when_present() {
    let root = std::env::temp_dir().join(format!("byard-controllers-deps-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("byard.toml"), "[package]\nname = \"demo\"\n").unwrap();
    std::fs::write(root.join("main.byd"), "view App { Text(\"hi\") }\n").unwrap();

    let checksum_without = crate::deps::package_checksum(&root).unwrap();
    let files_without = crate::deps::publishable_files(&root).unwrap();
    assert!(
        !files_without
            .iter()
            .any(|(rel, _)| rel.starts_with("controllers/"))
    );

    // Writing a controller file via `write` creates `controllers/Stock.json`.
    let stock = parsed(STOCK);
    let written_path = write(&root.join(DIR), &stock).unwrap();
    assert_eq!(written_path, path(&root, "Stock"));

    let checksum_with = crate::deps::package_checksum(&root).unwrap();
    let files_with = crate::deps::publishable_files(&root).unwrap();
    assert_ne!(checksum_with, checksum_without);
    assert!(
        files_with
            .iter()
            .any(|(rel, _)| rel == "controllers/Stock.json")
    );

    // Removing controllers/ restores the exact original checksum and file list.
    std::fs::remove_dir_all(root.join(DIR)).unwrap();
    assert_eq!(
        crate::deps::package_checksum(&root).unwrap(),
        checksum_without
    );
    assert_eq!(
        crate::deps::publishable_files(&root).unwrap(),
        files_without
    );

    let _ = std::fs::remove_dir_all(&root);
}

const SHELF: &str = include_str!("../../../../docs/language/controller-contract/main.byd");

#[test]
fn the_controller_cases_follow_the_edition_of_the_call() {
    use byard_compiler::edition::Edition;
    use byard_compiler::resolve::{Controllers, PackageProvider, SourceFile, resolve_program_in};
    struct Shelf;
    impl PackageProvider for Shelf {
        fn package_files(&mut self, _: &str, _: &str) -> Result<Vec<SourceFile>, String> {
            Err("no dependencies".into())
        }
        fn controllers(&mut self, _: &str) -> Result<Controllers, String> {
            Ok(Controllers::from([("Stock".into(), parsed(STOCK))]))
        }
    }
    for edition in Edition::ALL {
        for (old, new, code) in [
            ("stock.list", "stock.lsit", "UnknownControllerMethod"),
            ("stock.list(\"nut\")", "stock.list()", "ArityMismatch"),
            (
                "stock.take(\"nut\", 2)",
                "stock.take(\"nut\", -1)",
                "ArgumentTypeMismatch",
            ),
            ("rows[0].sku", "rows[0].skuu", "UnknownField"),
            ("rows[0].sku", "rows[0].qty", "TypeMismatch"),
            ("rows[0].sku", "rows[0].qty as Str", "TypeMismatch"),
            ("ok rows", "each rows", "NotAStream"),
            ("each count", "ok count", "StreamNeedsEach"),
            ("\"short\"", "\"shrt\"", "UnknownErrorKind"),
            (
                "Stock.take(_, 2)",
                "Stock.take(_, true)",
                "ArgumentTypeMismatch",
            ),
            (
                "Stock.take(_, 2)",
                "Stock.tak(_, 2)",
                "UnknownControllerMethod",
            ),
            ("ok(3)", "ok(true)", "TypeMismatch"),
            ("ok(3)", "items([3])", "NotAStream"),
            ("e.message", "e.path ?? e.message", ""),
            ("\"short\"", "\"bad_argument\"", ""),
            ("rows[0].sku", "rows[0].sku as Str", ""),
            (
                "stock.take(\"nut\", 2)",
                "stock.take(\"nut\", 4294967296)",
                "ArgumentTypeMismatch",
            ),
            ("", "", ""),
        ] {
            let program = resolve_program_in(
                vec![SourceFile {
                    name: "main.byd".into(),
                    source: SHELF.replace(old, new),
                }],
                &mut Shelf,
                edition,
            );
            let diagnostics = crate::check::check_program(
                &program,
                byard_compiler::interp::theme::Theme::byard_base(),
            );
            if code.is_empty() {
                assert!(diagnostics.is_empty(), "{diagnostics:?}");
                continue;
            }
            let Some(d) = diagnostics.iter().find(|d| d.kind() == code) else {
                panic!("{edition:?} {new}: wanted {code}, got {diagnostics:?}");
            };
            assert_eq!(
                d.is_warning(),
                edition == Edition::E2026 || code == "UnknownErrorKind",
                "{d:?}"
            );
            if new == "stock.lsit" {
                assert!(d.headline().contains("`list`"));
            }
            assert!(!diagnostics.iter().any(|d| d.kind() == "UncheckableInject"));
        }
    }
}

#[test]
fn packages_read_their_own_stock_once() {
    use byard_compiler::edition::Edition;
    use byard_compiler::resolve::{
        Controllers, PackageProvider, ROOT_PACKAGE, SourceFile, resolve_program_in,
    };
    struct Packages {
        read: Vec<String>,
    }
    impl PackageProvider for Packages {
        fn package_files(&mut self, _: &str, _: &str) -> Result<Vec<SourceFile>, String> {
            Ok(vec![SourceFile {
                name: "chip.byd".into(),
                source: r#"View Chip() {
                inject Stock as stock
                on mount => { stock.take("nut", 1) }
                Text("chip")
            }"#
                .into(),
            }])
        }
        fn controllers(&mut self, package: &str) -> Result<Controllers, String> {
            self.read.push(package.into());
            let mut api = parsed(STOCK);
            if package == "kit" {
                api.methods.retain(|m| m.name != "take");
            }
            Ok(Controllers::from([("Stock".into(), api)]))
        }
        fn package_edition(&mut self, _: &str) -> Result<Edition, String> {
            Ok(Edition::E2026)
        }
    }
    let mut packages = Packages { read: Vec::new() };
    let app = SourceFile {
        name: "main.byd".into(),
        source: r#"use kit as k
        View Main() {
            inject Stock as stock
            on mount => { stock.take("nut", 1) }
            k.Chip()
        }"#
        .into(),
    };
    let program = resolve_program_in(vec![app], &mut packages, Edition::E2027);
    assert_eq!(packages.read, [ROOT_PACKAGE, "kit"]);
    assert_eq!(program.errors.len(), 1, "{:?}", program.errors);
    let error = &program.errors[0];
    assert_eq!(error.kind(), "UnknownControllerMethod");
    assert!(error.is_warning());
    assert_eq!(
        program.source_map.locate(error.span()).unwrap().0.package,
        "kit"
    );
}

#[test]
fn secret_parameter_round_trips_and_changes_digest() {
    let source = r#"{
  "format": [1, 0],
  "name": "Auth",
  "version": 1,
  "needs": [],
  "types": {},
  "methods": {
    "login": {
      "params": [
        { "name": "user", "type": "Str" },
        { "name": "password", "type": "Str", "secret": true }
      ],
      "ok": null
    }
  }
}"#;
    let auth = parsed(source);
    assert!(!auth.methods[0].is_secret(0));
    assert!(auth.methods[0].is_secret(1));

    let written = text(&auth);
    assert!(written.contains("\"secret\": true"), "{written}");
    assert!(!written.contains("\"secret\": false"), "{written}");
    let again = parsed(&written);
    assert_eq!(again, auth);
    assert!(again.methods[0].is_secret(1));
    assert_eq!(text(&again), written);

    let plain_source = source.replace(", \"secret\": true", "");
    let plain = parsed(&plain_source);
    assert!(!plain.methods[0].is_secret(1));
    assert_ne!(digest(&auth), digest(&plain));

    let false_source = source.replace("\"secret\": true", "\"secret\": false");
    let explicit_false = parsed(&false_source);
    assert!(!explicit_false.methods[0].is_secret(1));
    assert_eq!(digest(&explicit_false), digest(&plain));
    assert!(!text(&explicit_false).contains("\"secret\""));

    let (message, _) = told(&source.replace("\"secret\": true", "\"secret\": \"yes\""));
    assert_eq!(message, "`secret` of `password` is a truth value");
}
