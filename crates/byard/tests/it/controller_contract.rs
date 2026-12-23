//! Integration tests for `BYARD_DESCRIBE` emission and startup contract
//! checks (RFC-0080 §2–§4) through `App::run` and `App::shot`.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use byard::bridge::contract::{AnswerRef, Descriptor, FieldRef, Interface, MethodRef, TypeRef};
use byard::bridge::{Controller, HostValue};
use byard::{App, ByardError, RegistrationError, Shot};

static TEMP_SEQ: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("byard-it-ctrl-{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

struct MockStock {
    desc: Option<&'static Descriptor>,
    called: &'static AtomicBool,
}

impl Controller for MockStock {
    fn type_name(&self) -> &'static str {
        "Stock"
    }

    fn descriptor(&self) -> Option<&'static Descriptor> {
        self.desc
    }

    fn invoke(
        &self,
        _method: &str,
        _args: Vec<HostValue>,
    ) -> Pin<Box<dyn Future<Output = Result<HostValue, HostValue>> + Send>> {
        self.called.store(true, Ordering::SeqCst);
        Box::pin(async { Ok(HostValue::Unit) })
    }
}

const INT: TypeRef = TypeRef::Int {
    min: i64::MIN,
    max: i64::MAX,
};

static STOCK_NEED_DESC: Descriptor = Descriptor {
    name: "Stock",
    version: 1,
    needs: &[],
    methods: &[
        MethodRef {
            name: "take",
            doc: "",
            params: &[FieldRef {
                name: "id",
                ty: TypeRef::Str,
            }],
            secret: &[],
            answer: AnswerRef::Once(TypeRef::Bool),
            err: None,
            mode: None,
        },
        MethodRef {
            name: "list",
            doc: "",
            params: &[],
            secret: &[],
            answer: AnswerRef::Once(INT),
            err: None,
            mode: None,
        },
        MethodRef {
            name: "unused",
            doc: "",
            params: &[],
            secret: &[],
            answer: AnswerRef::Once(TypeRef::Str),
            err: None,
            mode: None,
        },
    ],
};

/// Mismatched on both `take` (param type changed) and `list` (missing), and
/// omits `unused`.
static STOCK_BROKEN_OFFER_DESC: Descriptor = Descriptor {
    name: "Stock",
    version: 1,
    needs: &[],
    methods: &[MethodRef {
        name: "take",
        doc: "",
        params: &[FieldRef {
            name: "id",
            ty: INT,
        }],
        secret: &[],
        answer: AnswerRef::Once(TypeRef::Bool),
        err: None,
        mode: None,
    }],
};

/// Only omits uncalled `unused`.
static STOCK_WITHOUT_UNUSED_DESC: Descriptor = Descriptor {
    name: "Stock",
    version: 1,
    needs: &[],
    methods: &[
        MethodRef {
            name: "take",
            doc: "",
            params: &[FieldRef {
                name: "id",
                ty: TypeRef::Str,
            }],
            secret: &[],
            answer: AnswerRef::Once(TypeRef::Bool),
            err: None,
            mode: None,
        },
        MethodRef {
            name: "list",
            doc: "",
            params: &[],
            secret: &[],
            answer: AnswerRef::Once(INT),
            err: None,
            mode: None,
        },
    ],
};

fn write_contract(dir: &std::path::Path, desc: &Descriptor) {
    let cdir = dir.join(byard_project::controllers::DIR);
    let iface = Interface::of(desc).unwrap();
    byard_project::controllers::write(&cdir, &iface).unwrap();
}

const CALLING_VIEW: &str = "\
View Main() {
    inject Stock as stock
    on mount => {
        stock.take(\"sku\")
        stock.list()
    }
    Text(\"hi\")
}
";

#[test]
fn mismatch_reports_every_difference_before_any_call() {
    static CALLED: AtomicBool = AtomicBool::new(false);
    CALLED.store(false, Ordering::SeqCst);

    let dir = temp_dir("mismatch");
    std::fs::write(dir.join("byard.toml"), "[project]\nname = \"app\"\n").unwrap();
    std::fs::write(dir.join("main.byd"), CALLING_VIEW).unwrap();
    write_contract(&dir, &STOCK_NEED_DESC);

    let err = App::new(&dir)
        .provide(MockStock {
            desc: Some(&STOCK_BROKEN_OFFER_DESC),
            called: &CALLED,
        })
        .run()
        .unwrap_err();

    assert!(!CALLED.load(Ordering::SeqCst));
    let ByardError::Registration(RegistrationError::Mismatch(ref ms)) = err else {
        panic!("expected RegistrationError::Mismatch, got: {err}");
    };
    assert_eq!(ms.len(), 1);
    let msg = format!("{err}");
    assert!(msg.contains("take"), "missing take in: {msg}");
    assert!(msg.contains("list"), "missing list in: {msg}");
    assert!(
        msg.contains("main.byd:4:9"),
        "missing take call site in: {msg}"
    );
    assert!(
        msg.contains("main.byd:5:9"),
        "missing list call site in: {msg}"
    );
    assert!(
        !msg.contains("unused"),
        "uncalled method reported in: {msg}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn uncalled_method_dropped_passes_contract_check() {
    static CALLED: AtomicBool = AtomicBool::new(false);
    CALLED.store(false, Ordering::SeqCst);

    let dir = temp_dir("uncalled");
    // A missing icon fails right after check_contracts without opening a window.
    std::fs::write(
        dir.join("byard.toml"),
        "[project]\nname = \"app\"\nicon = \"missing.png\"\n",
    )
    .unwrap();
    std::fs::write(dir.join("main.byd"), CALLING_VIEW).unwrap();
    write_contract(&dir, &STOCK_NEED_DESC);

    let err = App::new(&dir)
        .provide(MockStock {
            desc: Some(&STOCK_WITHOUT_UNUSED_DESC),
            called: &CALLED,
        })
        .run()
        .unwrap_err();

    assert!(!CALLED.load(Ordering::SeqCst));
    let msg = format!("{err}");
    assert!(matches!(err, ByardError::Project(_)), "got: {msg}");
    assert!(msg.contains("icon"), "got: {msg}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn no_controllers_directory_passes_contract_check() {
    static CALLED: AtomicBool = AtomicBool::new(false);
    CALLED.store(false, Ordering::SeqCst);

    let dir = temp_dir("no-dir");
    std::fs::write(
        dir.join("byard.toml"),
        "[project]\nname = \"app\"\nicon = \"missing.png\"\n",
    )
    .unwrap();
    std::fs::write(dir.join("main.byd"), CALLING_VIEW).unwrap();

    let err = App::new(&dir)
        .provide(MockStock {
            desc: Some(&STOCK_BROKEN_OFFER_DESC),
            called: &CALLED,
        })
        .run()
        .unwrap_err();

    assert!(!CALLED.load(Ordering::SeqCst));
    let msg = format!("{err}");
    assert!(matches!(err, ByardError::Project(_)), "got: {msg}");
    assert!(msg.contains("icon"), "got: {msg}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn handwritten_controller_skips_contract_check() {
    static CALLED: AtomicBool = AtomicBool::new(false);
    CALLED.store(false, Ordering::SeqCst);

    let dir = temp_dir("handwritten");
    std::fs::write(
        dir.join("byard.toml"),
        "[project]\nname = \"app\"\nicon = \"missing.png\"\n",
    )
    .unwrap();
    std::fs::write(dir.join("main.byd"), CALLING_VIEW).unwrap();
    write_contract(&dir, &STOCK_NEED_DESC);

    let err = App::new(&dir)
        .provide(MockStock {
            desc: None,
            called: &CALLED,
        })
        .run()
        .unwrap_err();

    assert!(!CALLED.load(Ordering::SeqCst));
    let msg = format!("{err}");
    assert!(matches!(err, ByardError::Project(_)), "got: {msg}");
    assert!(msg.contains("icon"), "got: {msg}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn package_contract_mismatch_names_package_and_file() {
    static CALLED: AtomicBool = AtomicBool::new(false);
    CALLED.store(false, Ordering::SeqCst);

    let root = temp_dir("pkg");
    let pkg = root.join("shop");
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::write(
        pkg.join("byard.toml"),
        "[package]\nname = \"shop\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(
        pkg.join("lib.byd"),
        "View Shelf() {\n    inject Stock as stock\n    on mount => {\n        stock.take(\"a\")\n    }\n    Text(\"hi\")\n}\n",
    )
    .unwrap();
    write_contract(&pkg, &STOCK_NEED_DESC);

    std::fs::write(
        root.join("byard.toml"),
        "[project]\nname = \"app\"\n\n[dependencies]\nshop = { path = \"shop\" }\n",
    )
    .unwrap();
    std::fs::write(
        root.join("main.byd"),
        "use shop\nView Main() {\n    shop.Shelf {}\n}\n",
    )
    .unwrap();

    let err = App::new(&root)
        .provide(MockStock {
            desc: Some(&STOCK_BROKEN_OFFER_DESC),
            called: &CALLED,
        })
        .run()
        .unwrap_err();

    assert!(!CALLED.load(Ordering::SeqCst));
    let ByardError::Registration(RegistrationError::Mismatch(ref ms)) = err else {
        panic!("expected RegistrationError::Mismatch, got: {err}");
    };
    assert_eq!(ms.len(), 1);
    assert_eq!(ms[0].package.as_deref(), Some("shop"));
    assert_eq!(ms[0].file, "controllers/Stock.json");
    let msg = format!("{err}");
    assert!(msg.contains("shop"), "missing package name in: {msg}");
    assert!(
        msg.contains("controllers/Stock.json"),
        "missing file in: {msg}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn broken_contract_json_returns_project_error_with_file_and_line() {
    static CALLED: AtomicBool = AtomicBool::new(false);
    CALLED.store(false, Ordering::SeqCst);

    let dir = temp_dir("broken-json");
    std::fs::write(dir.join("byard.toml"), "[project]\nname = \"app\"\n").unwrap();
    std::fs::write(dir.join("main.byd"), CALLING_VIEW).unwrap();
    let cdir = dir.join(byard_project::controllers::DIR);
    std::fs::create_dir_all(&cdir).unwrap();
    std::fs::write(cdir.join("Stock.json"), "{\n  \"bad\": [\n}").unwrap();

    let err = App::new(&dir)
        .provide(MockStock {
            desc: Some(&STOCK_NEED_DESC),
            called: &CALLED,
        })
        .run()
        .unwrap_err();

    assert!(!CALLED.load(Ordering::SeqCst));
    assert!(matches!(err, ByardError::Project(_)), "got: {err}");
    let msg = format!("{err}");
    assert!(msg.contains("Stock.json"), "missing file in: {msg}");
    assert!(msg.contains(":3:"), "missing line in: {msg}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn describe_env_in_run_and_shot_writes_without_window_or_calls() {
    if std::env::var_os("BYARD_DESCRIBE_CHILD").is_some() {
        static CALLED: AtomicBool = AtomicBool::new(false);
        CALLED.store(false, Ordering::SeqCst);
        let dir = PathBuf::from(std::env::var_os("BYARD_DESCRIBE_PROJECT").unwrap());
        let mode = std::env::var("BYARD_DESCRIBE_MODE").unwrap();
        let app = App::new(&dir).provide(MockStock {
            desc: Some(&STOCK_NEED_DESC),
            called: &CALLED,
        });
        if mode == "run" {
            app.run().unwrap();
        } else {
            // Invalid scale proves maybe_describe exits before scale validation,
            // GPU setup, or mounting.
            let plan = Shot::after(0).scale(0.0);
            app.shot(dir.join("never.png"), &plan).unwrap();
        }
        assert!(!CALLED.load(Ordering::SeqCst));
        return;
    }

    let exe = std::env::current_exe().unwrap();
    for mode in ["run", "shot"] {
        let root = temp_dir(mode);
        let out = root.join("described");
        std::fs::write(root.join("byard.toml"), "[project]\nname = \"app\"\n").unwrap();
        std::fs::write(root.join("main.byd"), "View Main() { Text(\"hi\") }\n").unwrap();

        let status = Command::new(&exe)
            .args([
                "--exact",
                "controller_contract::describe_env_in_run_and_shot_writes_without_window_or_calls",
                "--nocapture",
            ])
            .env("BYARD_DESCRIBE_CHILD", "1")
            .env("BYARD_DESCRIBE_MODE", mode)
            .env("BYARD_DESCRIBE_PROJECT", &root)
            .env("BYARD_DESCRIBE", &out)
            .status()
            .unwrap();
        assert!(status.success(), "child failed for mode {mode}");

        let written = byard_project::controllers::read(&out.join("Stock.json"))
            .unwrap()
            .unwrap();
        assert_eq!(written.name.as_ref(), "Stock");
        assert!(written.method("take").is_some());
        assert!(!root.join("never.png").exists());

        let _ = std::fs::remove_dir_all(&root);
    }
}
