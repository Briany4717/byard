use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use byard_core::bridge::{HostValue, next_item};
use tokio::sync::Notify;

use crate::ServiceError;
use crate::dbus::Bus;
use crate::power::Power;
use crate::power::backlight::BacklightState;
use crate::testing::{field, open, soon};

mod dbus;
mod fakes;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory scoped to `/tmp` that cleans up on drop.
pub(super) struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub(super) fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "byard-power-test-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn owned_path(&self) -> PathBuf {
        PathBuf::from(self.path.as_os_str())
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub(super) fn write_backlight(
    root: &Path,
    id: &str,
    max: u32,
    actual: u32,
    screen_link: Option<&str>,
) {
    let dir = root.join(id);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("max_brightness"), format!("{max}\n")).unwrap();
    fs::write(dir.join("actual_brightness"), format!("{actual}\n")).unwrap();
    if let Some(target) = screen_link {
        let link = dir.join("device");
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(target, link).unwrap();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn find_backlight_level(list: &HostValue, id: &str) -> Option<f64> {
    let HostValue::List(items) = list else {
        return None;
    };
    items.iter().find_map(|item| {
        if field(item, "id") == &HostValue::Str(String::from(id)) {
            match field(item, "level") {
                HostValue::Float(v) => Some(*v),
                _ => None,
            }
        } else {
            None
        }
    })
}

fn find_backlight<'a>(list: &'a HostValue, id: &str) -> Option<&'a HostValue> {
    let HostValue::List(items) = list else {
        return None;
    };
    items
        .iter()
        .find(|item| field(item, "id") == &HostValue::Str(String::from(id)))
}

#[tokio::test]
async fn backlight_watcher_live_updates_on_temp_dir() {
    let temp = TempDir::new("watcher");
    write_backlight(
        temp.path(),
        "intel_backlight",
        1000,
        500,
        Some("../../drm/card0-eDP-1"),
    );

    let power = Power::with_bus(Bus::at("unix:path=/nonexistent"), temp.owned_path());
    let mut stream = open(&power, "backlights", vec![]);

    let initial = stream
        .until(|value| find_backlight(value, "intel_backlight").is_some())
        .await;
    let entry = find_backlight(&initial, "intel_backlight").unwrap();
    assert_eq!(
        field(entry, "screen"),
        &HostValue::Str(String::from("eDP-1"))
    );
    match field(entry, "level") {
        HostValue::Float(level) => assert!((*level - 0.5).abs() < 1e-6, "got {level}"),
        other => panic!("unexpected level: {other:?}"),
    }

    let bright_dir = temp.path().join("intel_backlight");
    let staging = bright_dir.join("actual_brightness.tmp");
    fs::write(&staging, "800\n").unwrap();
    fs::rename(&staging, bright_dir.join("actual_brightness")).unwrap();

    let updated = stream
        .until(|value| {
            find_backlight_level(value, "intel_backlight")
                .is_some_and(|lvl| (lvl - 0.8).abs() < 1e-6)
        })
        .await;
    let level = find_backlight_level(&updated, "intel_backlight").unwrap();
    assert!((level - 0.8).abs() < 1e-6, "got {level}");

    let root_path = temp.owned_path();
    drop(stream);
    drop(power);
    drop(temp);
    assert!(!root_path.exists(), "temp dir should be removed on drop");
}

#[tokio::test]
async fn coalesced_set_level_success_clears_override_for_external_sysfs_write() {
    let temp = TempDir::new("coalesce-clear-override");
    write_backlight(temp.path(), "edp", 1000, 200, Some("../../drm/card0-eDP-1"));

    let state = Arc::new(BacklightState::new(temp.owned_path()));
    let mut stream = Box::pin(state.follow());
    let initial = soon("initial backlight", next_item(&mut stream))
        .await
        .unwrap();
    assert!((initial[0].level - 0.2).abs() < 1e-6);

    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let calls = Arc::new(AtomicUsize::new(0));

    let make_writer = || {
        let started = Arc::clone(&started);
        let release = Arc::clone(&release);
        let calls = Arc::clone(&calls);
        move |_id: String, _raw: u32| {
            let started = Arc::clone(&started);
            let release = Arc::clone(&release);
            let calls = Arc::clone(&calls);
            async move {
                let index = calls.fetch_add(1, Ordering::SeqCst);
                if index == 0 {
                    started.notify_one();
                    release.notified().await;
                }
                Ok(())
            }
        }
    };

    let s1 = Arc::clone(&state);
    let w1 = make_writer();
    let t1 = tokio::spawn(async move { s1.set_level(String::from("edp"), 0.4, w1).await });
    soon("first write starts", started.notified()).await;

    let s2 = Arc::clone(&state);
    let w2 = make_writer();
    let t2 = tokio::spawn(async move { s2.set_level(String::from("edp"), 0.8, w2).await });
    soon("second override visible", async {
        loop {
            let item = next_item(&mut stream).await.unwrap();
            if (item[0].level - 0.8).abs() < 1e-6 {
                break;
            }
        }
    })
    .await;

    release.notify_one();
    assert!(soon("first task", t1).await.unwrap().is_ok());
    assert!(soon("second task", t2).await.unwrap().is_ok());

    // Write an external value to sysfs; if the coalesced override was properly
    // cleared using the final write's generation, the new value shows through.
    let bright_dir = temp.path().join("edp");
    let staging = bright_dir.join("actual_brightness.tmp");
    fs::write(&staging, "350\n").unwrap();
    fs::rename(&staging, bright_dir.join("actual_brightness")).unwrap();

    let updated = soon("external sysfs update visible", async {
        loop {
            let item = next_item(&mut stream).await.unwrap();
            if (item[0].level - 0.35).abs() < 1e-6 {
                break item;
            }
        }
    })
    .await;
    assert!((updated[0].level - 0.35).abs() < 1e-6);
}

#[tokio::test]
async fn coalesced_set_level_final_denied_reverts_override_to_actual() {
    let temp = TempDir::new("coalesce-final-denied");
    write_backlight(temp.path(), "edp", 1000, 250, Some("../../drm/card0-eDP-1"));

    let state = Arc::new(BacklightState::new(temp.owned_path()));
    let mut stream = Box::pin(state.follow());
    let initial = soon("initial backlight", next_item(&mut stream))
        .await
        .unwrap();
    assert!((initial[0].level - 0.25).abs() < 1e-6);

    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let calls = Arc::new(AtomicUsize::new(0));

    let make_writer = || {
        let started = Arc::clone(&started);
        let release = Arc::clone(&release);
        let calls = Arc::clone(&calls);
        move |_id: String, _raw: u32| {
            let started = Arc::clone(&started);
            let release = Arc::clone(&release);
            let calls = Arc::clone(&calls);
            async move {
                let index = calls.fetch_add(1, Ordering::SeqCst);
                if index == 0 {
                    started.notify_one();
                    release.notified().await;
                    Ok(())
                } else {
                    Err(ServiceError::denied("final denied"))
                }
            }
        }
    };

    let s1 = Arc::clone(&state);
    let w1 = make_writer();
    let t1 = tokio::spawn(async move { s1.set_level(String::from("edp"), 0.5, w1).await });
    soon("first write starts", started.notified()).await;

    let s2 = Arc::clone(&state);
    let w2 = make_writer();
    let t2 = tokio::spawn(async move { s2.set_level(String::from("edp"), 0.9, w2).await });
    soon("second override visible", async {
        loop {
            let item = next_item(&mut stream).await.unwrap();
            if (item[0].level - 0.9).abs() < 1e-6 {
                break;
            }
        }
    })
    .await;

    release.notify_one();
    assert!(soon("first task", t1).await.unwrap().is_ok());
    assert!(matches!(
        soon("second task", t2).await.unwrap(),
        Err(ServiceError::Denied { .. })
    ));

    let reverted = soon("reverted to actual sysfs level", async {
        loop {
            let item = next_item(&mut stream).await.unwrap();
            if (item[0].level - 0.25).abs() < 1e-6 {
                break item;
            }
        }
    })
    .await;
    assert!((reverted[0].level - 0.25).abs() < 1e-6);
}

#[tokio::test]
async fn dropping_in_flight_set_level_does_not_wedge_write_slot() {
    let temp = TempDir::new("timeout-no-wedge");
    write_backlight(temp.path(), "edp", 1000, 300, Some("../../drm/card0-eDP-1"));

    let state = Arc::new(BacklightState::new(temp.owned_path()));
    let mut stream = Box::pin(state.follow());
    let initial = soon("initial backlight", next_item(&mut stream))
        .await
        .unwrap();
    assert!((initial[0].level - 0.3).abs() < 1e-6);

    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let s1 = Arc::clone(&state);
    let started_tx = Arc::clone(&started);
    let release_rx = Arc::clone(&release);
    let calls_first = Arc::clone(&calls);

    let timed_out = tokio::time::timeout(
        std::time::Duration::from_millis(50),
        s1.set_level(String::from("edp"), 0.6, move |_id, _raw| {
            let started_tx = Arc::clone(&started_tx);
            let release_rx = Arc::clone(&release_rx);
            let calls_first = Arc::clone(&calls_first);
            async move {
                if calls_first.fetch_add(1, Ordering::SeqCst) == 0 {
                    started_tx.notify_one();
                    release_rx.notified().await;
                }
                Ok(())
            }
        }),
    )
    .await;
    assert!(timed_out.is_err(), "first call should time out");
    soon("first write entered", started.notified()).await;

    // Queue a second write while the first is still running, then let the first finish.
    let s2 = Arc::clone(&state);
    let t2 = tokio::spawn(async move {
        s2.set_level(String::from("edp"), 0.8, move |_id, _raw| async { Ok(()) })
            .await
    });
    soon("second override visible", async {
        loop {
            let item = next_item(&mut stream).await.unwrap();
            if (item[0].level - 0.8).abs() < 1e-6 {
                break;
            }
        }
    })
    .await;

    release.notify_one();
    assert!(soon("second write completes", t2).await.unwrap().is_ok());

    // After the drained task exits, a fresh set_level still runs its own writer.
    let seen_raw = Arc::new(Mutex::new(Vec::<u32>::new()));
    let seen_copy = Arc::clone(&seen_raw);
    let res = state
        .set_level(String::from("edp"), 0.7, move |_id, raw| {
            let seen_copy = Arc::clone(&seen_copy);
            async move {
                lock(&seen_copy).push(raw);
                Ok(())
            }
        })
        .await;
    assert!(res.is_ok());
    assert_eq!(*lock(&seen_raw), vec![700]);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn backlight_watcher_hotplug_add_and_remove() {
    let temp = TempDir::new("hotplug");
    write_backlight(
        temp.path(),
        "intel_backlight",
        1000,
        500,
        Some("../../drm/card0-eDP-1"),
    );

    let power = Power::with_bus(Bus::at("unix:path=/nonexistent"), temp.owned_path());
    let mut stream = open(&power, "backlights", vec![]);

    stream
        .until(|val| find_backlight(val, "intel_backlight").is_some())
        .await;

    write_backlight(
        temp.path(),
        "acpi_video0",
        100,
        40,
        Some("../../drm/card0-DP-1"),
    );
    let added = stream
        .until(|val| find_backlight(val, "acpi_video0").is_some())
        .await;
    let level = find_backlight_level(&added, "acpi_video0").unwrap();
    assert!((level - 0.4).abs() < 1e-6);

    fs::remove_dir_all(temp.path().join("acpi_video0")).unwrap();
    stream
        .until(|val| find_backlight(val, "acpi_video0").is_none())
        .await;
}

#[tokio::test]
async fn backlight_set_level_coalesces_ten_rapid_writes_and_reverts_on_denied() {
    let temp = TempDir::new("coalesce-ten");
    write_backlight(temp.path(), "edp", 1000, 200, Some("../../drm/card0-eDP-1"));

    let state = Arc::new(BacklightState::new(temp.owned_path()));
    let mut stream = Box::pin(state.follow());
    let initial = soon("initial backlight", next_item(&mut stream))
        .await
        .unwrap();
    assert!((initial[0].level - 0.2).abs() < 1e-6);

    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(Mutex::new(Vec::<u32>::new()));

    let make_writer = || {
        let started = Arc::clone(&started);
        let release = Arc::clone(&release);
        let calls = Arc::clone(&calls);
        let seen = Arc::clone(&seen);
        move |_id: String, raw: u32| {
            let started = Arc::clone(&started);
            let release = Arc::clone(&release);
            let calls = Arc::clone(&calls);
            let seen = Arc::clone(&seen);
            async move {
                let index = calls.fetch_add(1, Ordering::SeqCst);
                lock(&seen).push(raw);
                if index == 0 {
                    started.notify_one();
                    release.notified().await;
                }
                Ok(())
            }
        }
    };

    let first_state = Arc::clone(&state);
    let first_writer = make_writer();
    let first_task = tokio::spawn(async move {
        first_state
            .set_level(String::from("edp"), 0.1, first_writer)
            .await
    });
    soon("first write starts", started.notified()).await;

    let mut tasks = Vec::with_capacity(10);
    for i in 1..=10u32 {
        let target = 0.2 + f64::from(i) * 0.07; // 0.27, 0.34, ..., 0.90
        let task_state = Arc::clone(&state);
        let task_writer = make_writer();
        tasks.push(tokio::spawn(async move {
            task_state
                .set_level(String::from("edp"), target, task_writer)
                .await
        }));
        // Wait until this call applied its optimistic override so the 10 calls
        // enter the coalescing slot strictly in order.
        soon("optimistic override", async {
            loop {
                let item = next_item(&mut stream).await.unwrap();
                if (item[0].level - target).abs() < 1e-6 {
                    break;
                }
            }
        })
        .await;
        tokio::task::yield_now().await;
    }

    release.notify_one();
    assert!(soon("first task", first_task).await.unwrap().is_ok());
    for task in tasks {
        assert!(soon("queued task", task).await.unwrap().is_ok());
    }

    let recorded: Vec<u32> = lock(&seen).iter().copied().collect();
    assert_eq!(recorded, vec![100, 900], "only first and 10th write run");

    let denied = state
        .set_level(String::from("edp"), 0.95, |_, _| async {
            Err(ServiceError::denied("no"))
        })
        .await;
    assert!(matches!(denied, Err(ServiceError::Denied { .. })));

    let reverted = soon("reverted backlight", async {
        loop {
            let item = next_item(&mut stream).await.unwrap();
            if (item[0].level - 0.2).abs() < 1e-6 {
                break item;
            }
        }
    })
    .await;
    assert!((reverted[0].level - 0.2).abs() < 1e-6);

    let root_path = temp.owned_path();
    drop(stream);
    drop(state);
    drop(temp);
    assert!(!root_path.exists(), "temp dir should be removed on drop");
}
