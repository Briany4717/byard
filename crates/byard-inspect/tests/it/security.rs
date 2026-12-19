//! RFC-0077 §1, Q2: only the user who started the app can open its socket.
//! The socket is `0600` in a directory of mode `0700` the user owns, and the
//! server will not listen in a directory anyone else could open.

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::sync::Arc;

use byard_core::inspect::InspectChannel;
use byard_inspect::{InspectServer, ServerConfig, StartError};

use crate::common::{App, TempDir};

fn start_in(dir: &std::path::Path) -> Result<InspectServer, StartError> {
    InspectServer::start(
        ServerConfig::new("tester", "/p", "src/main.byd").in_dir(dir),
        Arc::new(InspectChannel::detached()),
    )
}

#[test]
fn the_socket_and_its_directory_are_the_users_alone() {
    let app = App::start("modes");
    let dir = std::fs::metadata(app.dir.run()).unwrap();
    assert_eq!(dir.mode() & 0o777, 0o700);
    assert_eq!(dir.uid(), rustix::process::getuid().as_raw());
    let socket = std::fs::metadata(app.server.endpoint()).unwrap();
    assert_eq!(socket.mode() & 0o777, 0o600);
    assert_eq!(socket.uid(), rustix::process::getuid().as_raw());
}

#[test]
fn a_directory_others_could_open_is_refused() {
    let base = TempDir::new("open-dir");
    let dir = base.path().join("run");
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    match start_in(&dir) {
        Err(StartError::UnsafeDirectory { path, .. }) => assert_eq!(path, dir),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        0,
        "nothing was made in it"
    );
}

#[test]
fn a_link_in_place_of_the_directory_is_refused() {
    let base = TempDir::new("link-dir");
    let real = base.path().join("real");
    std::fs::create_dir(&real).unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
    let link = base.path().join("run");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert!(matches!(
        start_in(&link),
        Err(StartError::UnsafeDirectory { .. })
    ));
}

#[test]
fn a_running_server_is_not_taken_over() {
    let app = App::start("in-use");
    match start_in(&app.dir.run()) {
        Err(StartError::InUse { path }) => {
            assert_eq!(path.to_string_lossy(), app.server.endpoint());
        }
        other => panic!("{other:?}"),
    }
    // The first still answers.
    let _client = app.connect(vec![]);
}

#[test]
fn a_socket_left_by_an_app_that_did_not_close_is_replaced() {
    let base = TempDir::new("stale");
    let dir = base.path().join("run");
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let stem = byard_inspect_protocol::discovery::file_stem("tester", std::process::id());
    let stale = dir.join(format!("{stem}.sock"));
    drop(std::os::unix::net::UnixListener::bind(&stale).unwrap());
    assert!(stale.exists());
    let server = start_in(&dir).unwrap();
    assert_eq!(server.endpoint(), stale.to_string_lossy());
    std::os::unix::net::UnixStream::connect(&stale).unwrap();
}

/// Run as root, the test can be another user: one who is refused by the
/// socket's mode before the server sees a byte. As anyone else, the modes
/// above are what keep other users out. Linux only, where a thread can take
/// another identity alone.
#[cfg(target_os = "linux")]
#[test]
fn another_user_cannot_connect() {
    if !rustix::process::geteuid().is_root() {
        return;
    }
    let app = App::start("other-user");
    // The directory is the user's alone, so open it up just enough to reach
    // the socket; the socket's own mode must still refuse.
    std::fs::set_permissions(app.dir.path(), std::fs::Permissions::from_mode(0o711)).unwrap();
    std::fs::set_permissions(app.dir.run(), std::fs::Permissions::from_mode(0o711)).unwrap();
    let endpoint = app.server.endpoint().to_owned();
    let child = std::thread::spawn(move || {
        // Only this thread takes another identity.
        rustix::thread::set_thread_res_uid(
            rustix::process::Uid::from_raw(65534),
            rustix::process::Uid::from_raw(65534),
            rustix::process::Uid::from_raw(65534),
        )
        .unwrap();
        std::os::unix::net::UnixStream::connect(&endpoint).map(|_| ())
    });
    let connected = child.join().unwrap();
    assert_eq!(
        connected.map_err(|e| e.kind()),
        Err(std::io::ErrorKind::PermissionDenied)
    );
}
