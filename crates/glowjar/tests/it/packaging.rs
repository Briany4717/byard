//! What a released Glowjar promises (G17): it says which protocols it
//! speaks, and an app of another inspect protocol major is shown with both
//! versions and is never attached to.

use std::time::Duration;

use glowjar::Start;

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
    let line = format!(
        "future speaks inspect protocol 2.0 and Glowjar {ours}: run the Glowjar of Byard 1.4.0"
    );
    glow.wait_until("the refusal", Duration::from_secs(5), |g| g.shows(&line));
    // There is nothing to press that would attach to it.
    assert!(!glow.shows("Attach"), "{:?}", glow.texts());
}
