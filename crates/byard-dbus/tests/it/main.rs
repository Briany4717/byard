//! What the crate says to a bus and hears from it, against a real
//! `dbus-daemon` of the test's own and against a stand-in that misbehaves in
//! ways no real one does.
#![cfg(all(unix, not(target_os = "macos")))]

mod broken;
mod bus;
mod codec;
mod fuzzed;
mod names;
mod served;
mod stand_in;

use std::future::Future;
use std::time::Duration;

/// Runs a test, which has to end by itself long before this gives up.
///
/// Two threads, so that the connections' tasks run beside the test and not
/// only while it waits.
fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let limit = Duration::from_secs(60);
            let ended = tokio::time::timeout(limit, test).await;
            assert!(ended.is_ok(), "the test still waits after {limit:?}");
        });
}
