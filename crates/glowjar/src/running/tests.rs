use std::sync::mpsc;

use super::*;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("glowjar-run-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn discovery_file(pid: u32) -> String {
    format!(
        "{{\"protocol\":[1,0],\"byard\":\"0.2.0\",\"app\":\"demo\",\"pid\":{pid},\
         \"project\":\"/p\",\"entry\":\"src/main.byd\",\"endpoint\":\"/e.sock\"}}"
    )
}

#[test]
fn the_directory_is_made_when_first_listed() {
    let dir = scratch("made");
    let listing = DiscoverySource::at(&dir).list();
    assert_eq!(listing.apps, []);
    assert!(listing.problems.is_empty(), "{:?}", listing.problems);
    assert!(dir.is_dir());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_app_that_arrives_is_reported_by_the_watch() {
    let dir = scratch("watch");
    let source = DiscoverySource::at(&dir);
    let (tx, rx) = mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let _watch = source
        .watch(Arc::new(move || {
            let _ = tx.lock().map(|tx| tx.send(()));
        }))
        .unwrap();
    // Written under a temporary name and renamed, as an app writes it.
    let pid = std::process::id();
    let tmp = dir.join(format!(".demo-{pid}.json.tmp"));
    std::fs::write(&tmp, discovery_file(pid)).unwrap();
    std::fs::rename(&tmp, dir.join(format!("demo-{pid}.json"))).unwrap();
    rx.recv_timeout(Duration::from_secs(5))
        .expect("the watch reports the new file");
    let listing = source.list();
    assert_eq!(listing.apps.len(), 1);
    assert_eq!(listing.apps[0].pid, i64::from(pid));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_source_without_a_directory_says_so() {
    let source = DiscoverySource::nowhere();
    let listing = source.list();
    assert_eq!(listing.apps, []);
    assert_eq!(
        listing.problems,
        ["no directory for running apps on this system"]
    );
    assert!(source.watch(Arc::new(|| {})).is_err());
    let hello = ClientHello::new("glowjar", "0", vec![]);
    assert_eq!(
        source.attach("demo-1", &hello).map(|_| ()),
        Err("no directory for running apps on this system".to_owned())
    );
}
