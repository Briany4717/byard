//! Rust vs Python controller parity tests for Stockroom (RFC-0080 §14).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use byard_core::bridge::Controller;
use byard_core::bridge::contract::Interface;
use byard_core::bridge::process::{
    DescriptorParser, ProcessController, ProcessSpec, StartMode, describe_process,
};

use crate::common::{App, Sandbox};

fn script_path() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("controllers/stockroom.py");
    format!("{}", path.display())
}

fn parser() -> DescriptorParser {
    Arc::new(byard_project::controllers::parse_json)
}

fn python_run(dir: &Path) -> Vec<String> {
    vec![
        (if cfg!(windows) { "python" } else { "python3" }).to_owned(),
        script_path(),
        "--dir".to_owned(),
        format!("{}", dir.display()),
    ]
}

#[test]
fn rust_and_python_stockroom_share_exact_contract_digest() {
    let cwd = Path::new(env!("CARGO_MANIFEST_DIR"));
    let rust_desc = stockroom::Stockroom::at(cwd).descriptor().unwrap();
    let rust_iface = Interface::of(rust_desc).unwrap();
    let rust_digest = byard_project::controllers::digest(&rust_iface);

    let py_iface = describe_process(
        "Stockroom",
        &python_run(cwd),
        cwd,
        Duration::from_secs(5),
        parser(),
    )
    .unwrap_or_else(|e| panic!("describe_process failed: {e}"));
    let py_digest = byard_project::controllers::digest(&py_iface);

    assert_eq!(
        rust_digest,
        py_digest,
        "contract digest mismatch:\nrust:\n{}\npython:\n{}",
        byard_project::controllers::text(&rust_iface),
        byard_project::controllers::text(&py_iface)
    );
}

#[test]
fn stockroom_views_export_identically_with_rust_and_python() {
    let sb_rust = Sandbox::new();
    let mut app_rust = App::start(&sb_rust);
    app_rust.tap("Settings");
    app_rust.tap("Export to CSV");
    let rust_csv_path = sb_rust.dir.join(stockroom::controller::EXPORT_FILE);
    let rust_csv = std::fs::read(&rust_csv_path).unwrap();
    let rust_said = format!("Wrote 60 products to {}", rust_csv_path.display());
    assert!(
        app_rust.shows(&rust_said),
        "{rust_said:?} in {:?}",
        app_rust.texts()
    );

    let sb_py = Sandbox::new();
    let spec = ProcessSpec::new(
        "Stockroom".to_owned(),
        python_run(&sb_py.dir),
        Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf(),
        StartMode::First,
        "0.2.0-test".to_owned(),
        None,
        parser(),
    );
    let py_ctrl = ProcessController::start(spec)
        .unwrap_or_else(|e| panic!("ProcessController::start failed: {e}"));
    let py_handle: Arc<ProcessController> = Arc::clone(&py_ctrl);
    let mut app_py = App::start_with_controller(&sb_py, py_handle);
    app_py.tap("Settings");
    app_py.tap("Export to CSV");

    let py_csv_path = sb_py.dir.join(stockroom::controller::EXPORT_FILE);
    let py_csv = std::fs::read(&py_csv_path)
        .unwrap_or_else(|e| panic!("python csv missing at {}: {e}", py_csv_path.display()));
    assert_eq!(rust_csv, py_csv, "Rust and Python CSV outputs differ");
    let py_said = format!("Wrote 60 products to {}", py_csv_path.display());
    assert!(
        app_py.shows(&py_said),
        "{py_said:?} in {:?}",
        app_py.texts()
    );

    drop(app_py);
    py_ctrl.shutdown();
    assert_eq!(py_ctrl.in_flight_count(), 0);
}

#[test]
fn python_stockroom_reports_io_error_in_view_and_recovers() {
    let sb = Sandbox::new();
    let blocker = sb.dir.join("not-a-directory");
    std::fs::write(&blocker, b"file").unwrap();

    let spec = ProcessSpec::new(
        "Stockroom".to_owned(),
        python_run(&blocker),
        Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf(),
        StartMode::First,
        "0.2.0-test".to_owned(),
        None,
        parser(),
    );
    let py_ctrl = ProcessController::start(spec)
        .unwrap_or_else(|e| panic!("ProcessController::start failed: {e}"));
    let py_handle: Arc<ProcessController> = Arc::clone(&py_ctrl);
    let mut app = App::start_with_controller(&sb, py_handle);
    app.tap("Settings");
    app.tap("Export to CSV");

    let texts = app.texts();
    assert!(
        texts.iter().any(|t| t.contains("cannot create the folder")),
        "expected io error text in view, got: {texts:?}"
    );

    drop(app);
    py_ctrl.shutdown();
    assert_eq!(py_ctrl.in_flight_count(), 0);
}
