use super::*;

const STOCKROOM: &str = r#"{"protocol":[1,0],"byard":"0.9.0","app":"stockroom","pid":48211,
 "project":"/home/ana/stockroom","entry":"src/main.byd",
 "endpoint":"/run/user/1000/byard/stockroom-48211.sock"}"#;

fn malformed(file: &str, text: &str) -> String {
    match parse(file, text) {
        Err(DiscoveryError::Malformed { reason, .. }) => reason,
        other => panic!("{text}: {other:?}"),
    }
}

#[test]
fn a_discovery_file_is_read_field_by_field() {
    let app = parse("stockroom-48211.json", STOCKROOM).unwrap();
    assert_eq!(app.key, "stockroom-48211");
    assert_eq!(app.app, "stockroom");
    assert_eq!(app.pid, 48211);
    assert_eq!(app.byard, "0.9.0");
    assert_eq!(app.protocol, "1.0");
    assert!(app.compatible);
    assert_eq!(app.project, "/home/ana/stockroom");
    assert_eq!(app.entry, "src/main.byd");
    assert_eq!(app.endpoint, "/run/user/1000/byard/stockroom-48211.sock");
}

#[test]
fn a_field_from_a_later_minor_is_ignored() {
    let text = STOCKROOM.replace(
        "\"protocol\":[1,0]",
        "\"protocol\":[1,3],\"colour\":\"teal\"",
    );
    let app = parse("stockroom-48211.json", &text).unwrap();
    assert_eq!(app.protocol, "1.3");
    assert!(app.compatible);
}

#[test]
fn another_major_is_listed_as_one_this_glowjar_cannot_inspect() {
    let text = STOCKROOM.replace("[1,0]", "[2,0]");
    let app = parse("stockroom-48211.json", &text).unwrap();
    assert!(!app.compatible);
    assert_eq!(app.protocol, "2.0");
}

#[test]
fn malformed_files_say_what_is_wrong() {
    let file = "stockroom-48211.json";
    assert!(malformed(file, "").starts_with("not JSON"));
    assert!(malformed(file, "{\"protocol\":[1,0]").starts_with("not JSON"));
    assert_eq!(malformed(file, "[1, 2]"), "not a JSON object");
    assert_eq!(
        malformed(file, &STOCKROOM.replace("[1,0]", "\"1.0\"")),
        "`protocol` is not a pair of whole numbers"
    );
    assert_eq!(
        malformed(file, &STOCKROOM.replace("[1,0]", "[1,0,2]")),
        "`protocol` is not a pair of whole numbers"
    );
    assert_eq!(
        malformed(file, &STOCKROOM.replace("[1,0]", "[-1,0]")),
        "`protocol` is not a pair of whole numbers"
    );
    assert_eq!(
        malformed(file, &STOCKROOM.replace("48211,", "\"48211\",")),
        "`pid` is not a process id"
    );
    assert_eq!(
        malformed(file, &STOCKROOM.replace("48211,", "0,")),
        "`pid` is not a process id"
    );
    assert_eq!(
        malformed(file, &STOCKROOM.replace("48211,", "99999999999,")),
        "`pid` is not a process id"
    );
    assert_eq!(
        malformed(file, &STOCKROOM.replace("\"byard\":\"0.9.0\",", "")),
        "`byard` is missing or not text"
    );
    assert_eq!(
        malformed(file, &STOCKROOM.replace("\"src/main.byd\"", "7")),
        "`entry` is missing or not text"
    );
    assert_eq!(
        malformed(file, &STOCKROOM.replace("\"stockroom\"", "\"\"")),
        "`app` is empty"
    );
}

#[test]
fn the_name_of_the_file_must_agree_with_what_it_says() {
    let reason = malformed("stockroom-1.json", STOCKROOM);
    assert_eq!(
        reason,
        "its name says `stockroom-1` and it says `stockroom-48211`"
    );
}

#[test]
fn the_directory_is_where_rfc_0077_puts_it() {
    let env = |vars: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            vars.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| OsString::from(*v))
        }
    };
    if cfg!(windows) {
        let dir = directory_in(
            &env(&[("LOCALAPPDATA", "C:\\Users\\ana\\AppData\\Local")]),
            0,
        );
        assert!(dir.unwrap().ends_with("byard\\run"));
        assert_eq!(directory_in(&env(&[]), 0), Err(DiscoveryError::NoDirectory));
    } else if cfg!(target_os = "macos") {
        let dir = directory_in(&env(&[("TMPDIR", "/var/folders/x/T/")]), 501).unwrap();
        assert_eq!(dir, PathBuf::from("/var/folders/x/T/byard"));
    } else {
        let dir = directory_in(&env(&[("XDG_RUNTIME_DIR", "/run/user/1000")]), 1000).unwrap();
        assert_eq!(dir, PathBuf::from("/run/user/1000/byard"));
        let dir = directory_in(&env(&[]), 1000).unwrap();
        assert_eq!(dir, PathBuf::from("/tmp/byard-1000"));
        let dir = directory_in(&env(&[("XDG_RUNTIME_DIR", "")]), 7).unwrap();
        assert_eq!(dir, PathBuf::from("/tmp/byard-7"));
    }
}

/// A fresh directory for one test.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("glowjar-disc-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn write(dir: &Path, app: &str, pid: u32) {
    let text = STOCKROOM
        .replace("stockroom", app)
        .replace("48211", &pid.to_string());
    std::fs::write(dir.join(format!("{app}-{pid}.json")), text).unwrap();
}

#[test]
fn a_scan_lists_live_apps_removes_dead_ones_and_reports_broken_files() {
    let dir = scratch("scan");
    prepare(&dir).unwrap();
    write(&dir, "stockroom", 10);
    write(&dir, "aura", 11);
    write(&dir, "plan", 12);
    std::fs::write(dir.join("broken-13.json"), "{").unwrap();
    std::fs::write(dir.join("stockroom-10.sock"), "").unwrap();
    std::fs::write(dir.join(".plan-14.json.tmp"), "{").unwrap();

    let listing = scan(&dir, &|pid| {
        if pid == 12 {
            Liveness::Gone
        } else {
            Liveness::Alive
        }
    });
    let keys: Vec<&str> = listing.apps.iter().map(|a| a.key.as_str()).collect();
    assert_eq!(keys, ["aura-11", "stockroom-10"]);
    assert_eq!(listing.problems.len(), 1);
    assert!(listing.problems[0].starts_with("broken-13.json is not a discovery file"));
    // The dead app's file is gone, the broken one and the socket are left.
    assert!(!dir.join("plan-12.json").exists());
    assert!(dir.join("broken-13.json").exists());
    assert!(dir.join("stockroom-10.sock").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_too_large_to_be_a_discovery_file_is_not_read() {
    let dir = scratch("large");
    prepare(&dir).unwrap();
    let big = format!("{{\"pad\":\"{}\"}}", "x".repeat(70 * 1024));
    std::fs::write(dir.join("big-1.json"), big).unwrap();
    let listing = scan(&dir, &|_| Liveness::Alive);
    assert_eq!(listing.apps, []);
    assert!(listing.problems[0].contains("larger than any discovery file"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn no_directory_is_no_app() {
    let listing = scan(&scratch("none"), &|_| Liveness::Alive);
    assert_eq!(listing, Listing::default());
}

#[cfg(unix)]
#[test]
fn the_directory_is_made_for_this_user_only_and_a_shared_one_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("mode");
    prepare(&dir).unwrap();
    let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let err = prepare(&dir).unwrap_err();
    assert!(matches!(err, DiscoveryError::Unsafe { .. }), "{err:?}");
    assert!(err.to_string().contains("755"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(any(unix, windows))]
#[test]
fn this_process_is_alive_and_an_unused_pid_is_not() {
    assert_eq!(liveness(std::process::id()), Liveness::Alive);
    // Linux and macOS never hand out a pid this high.
    assert_eq!(liveness(i32::MAX as u32 - 1), Liveness::Gone);
    assert_eq!(liveness(0x8000_0000), Liveness::Gone);
}
