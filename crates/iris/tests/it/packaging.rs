//! What a released Iris promises (G17): it says which protocols it
//! speaks, and an app of another inspect protocol major is shown with both
//! versions and is never attached to.

use std::time::Duration;

use iris::Start;

use crate::common::{Glow, Sleeper};

#[test]
fn an_app_of_another_protocol_major_is_refused_naming_both_versions() {
    let mut glow = Glow::start("other-major", Start::default());
    let app = Sleeper::start();
    let pid = app.pid();
    let file = serde_json::json!({
        "protocol": [2, 0],
        "byard": "1.4.0",
        "app": "future",
        "pid": pid,
        "project": "/home/ana/future",
        "entry": "src/main.byd",
        "endpoint": glow.run.join(format!("future-{pid}.sock")).to_string_lossy(),
    });
    let temp = glow.run.join(format!(".future-{pid}.json.tmp"));
    std::fs::write(&temp, file.to_string()).unwrap();
    std::fs::rename(&temp, glow.run.join(format!("future-{pid}.json"))).unwrap();
    let ours = byard_inspect_protocol::PROTOCOL.to_string();
    let line =
        format!("future speaks inspect protocol 2.0 and Iris {ours}: run the Iris of Byard 1.4.0");
    glow.wait_until("the refusal", Duration::from_secs(5), |g| g.shows(&line));
    // There is nothing to press that would attach to it.
    assert!(!glow.shows("Attach"), "{:?}", glow.texts());
}

/// `byard check` reads what the controllers can do from `controllers/`, so
/// what is written there is what the Rust half has now.
#[cfg(debug_assertions)]
#[test]
fn the_controllers_are_described_as_they_are() {
    let fresh = crate::common::scratch("described");
    std::fs::create_dir_all(&fresh).unwrap();
    let ran = std::process::Command::new(env!("CARGO_BIN_EXE_iris"))
        .env("BYARD_DESCRIBE", &fresh)
        .status()
        .unwrap();
    assert!(ran.success());
    let read = |dir: &std::path::Path| {
        let mut files: Vec<(String, serde_json::Value)> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                let text = std::fs::read_to_string(&path).unwrap();
                (name, serde_json::from_str(&text).unwrap())
            })
            .collect();
        files.sort_by(|a, b| a.0.cmp(&b.0));
        files
    };
    let kept = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("controllers");
    let (fresh, kept) = (read(&fresh), read(&kept));
    assert!(
        fresh == kept,
        "they changed: run `byard controllers crates/iris`"
    );
}
