//! What the services cost while nothing changes: no wake, and no thread
//! (RFC-0083 §11).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use byard_core::bridge::HostValue;
use byard_dbus::testing::PrivateBus;
use byard_project::desktop::DesktopConfig;
use tokio::net::UnixListener;

use crate::audio::tests::{audio, fake::Fake};
use crate::dbus::Bus;
use crate::paths::tests::Scratch;
use crate::testing::{Items, alone, ceiling, field, open, private_memory, soon, text};
use crate::windows::tests as windows;
use crate::{
    Bluetooth, Clock, Commands, Files, Media, Network, Notifications, Power, Processes, Sockets,
};

/// How often each thread of this process has gone to sleep by itself, which is
/// how often it has been woken.
fn threads() -> BTreeMap<OsString, u64> {
    let all = std::fs::read_dir("/proc/self/task").unwrap();
    let slept = all.filter_map(|thread| {
        let thread = thread.unwrap();
        // One that ended since it was listed is not there.
        let status = std::fs::read_to_string(thread.path().join("status")).ok()?;
        let times = status
            .lines()
            .find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"));
        Some((thread.file_name(), times?.trim().parse().unwrap()))
    });
    slept.collect()
}

/// Every way to follow something in `project`, each with its first value read.
async fn everything(project: &Path, daemon: &UnixListener, bus: Option<&PrivateBus>) -> Vec<Items> {
    let config = DesktopConfig {
        programs: vec!["sh".into()],
        read: vec!["*".into()],
        sockets: vec!["*.sock".into()],
        ..DesktopConfig::default()
    };
    let audio = audio(project);
    let files = Files::new(&config, project);
    let processes = Processes::new(&config, project);
    let sockets = Sockets::new(&config, project);
    let commands = Commands::new(&format!("byard-rest-{}", std::process::id()));
    let command = |script| {
        let words = ["sh", "-c", script].map(text);
        vec![HostValue::List(words.into())]
    };
    let (open_windows, workspaces) = windows::Compositor::new(windows::BOTH).services();
    let mail = crate::mail::tests::served(&project.join("mail.toml")).await;
    let mut all = vec![
        #[cfg(feature = "apps")]
        open(
            &crate::Apps::private(vec![project.join("data")]),
            "list",
            Vec::new(),
        ),
        open(&audio, "outputs", Vec::new()),
        open(&audio, "playing", Vec::new()),
        open(&Clock::default(), "day", Vec::new()),
        open(&files, "text", vec![text("note")]),
        open(&files, "json", vec![text("bar.json")]),
        open(&files, "dir", vec![text("sub")]),
        open(&commands, "status", Vec::new()),
        open(&processes, "lines", command("echo one; exec sleep 1000")),
        open(&processes, "lastLine", command("echo one; exec sleep 1000")),
        open(&sockets, "lines", vec![text("d.sock")]),
        open(&open_windows, "list", Vec::new()),
        open(&open_windows, "active", Vec::new()),
        open(&workspaces, "list", Vec::new()),
        open(&mail, "inbox", Vec::new()),
        open(&mail, "accounts", Vec::new()),
    ];
    if let Some(bus) = bus {
        let network = Network::on_address(bus.address(), Duration::from_secs(30));
        let bluetooth = Bluetooth::on_address(bus.address());
        let media = Media::with_bus(Bus::at(bus.address()), false);
        let power = Power::with_bus(Bus::at(bus.address()), project.join("backlight"));
        all.push(open(&network, "status", Vec::new()));
        all.push(open(&network, "connection", Vec::new()));
        all.push(open(&network, "radio", Vec::new()));
        all.push(open(&bluetooth, "status", Vec::new()));
        all.push(open(&bluetooth, "radio", Vec::new()));
        all.push(open(&bluetooth, "devices", Vec::new()));
        all.push(open(&media, "status", Vec::new()));
        all.push(open(&media, "players", Vec::new()));
        for method in ["status", "battery", "devices", "profiles", "backlights"] {
            all.push(open(&power, method, Vec::new()));
        }
    }
    let serving = async {
        let (mut caller, _) = daemon.accept().await.unwrap();
        tokio::io::AsyncWriteExt::write_all(&mut caller, b"one\n")
            .await
            .unwrap();
        // Kept open for as long as the test runs.
        std::mem::forget(caller);
    };
    let reading = async {
        for items in &mut all {
            items.next().await.unwrap().unwrap();
        }
    };
    soon("the daemon", async { tokio::join!(serving, reading) }).await;
    if let Some(bus) = bus {
        let config = config.notifications;
        let notifications = Notifications::private(config, bus.address(), || None);
        for method in ["status", "list"] {
            let mut items = open(&notifications, method, Vec::new());
            items.next().await.unwrap().unwrap();
            all.push(items);
        }
        let mut status = open(&notifications, "status", Vec::new());
        let ready = |now: &HostValue| *field(now, "state") == text("ready");
        status.until(ready).await;
        all.push(status);
    }
    let mut on = open(&commands, "on", vec![text("x")]);
    assert!(on.is_quiet().await);
    let ready = open(&commands, "status", Vec::new()).next().await;
    assert_eq!(*field(&ready.unwrap().unwrap(), "state"), text("ready"));
    all.push(on);
    all
}

#[test]
fn nothing_wakes_while_nothing_changes_and_no_service_has_a_thread() {
    const WORKERS: usize = 2;
    const PAUSE: Duration = Duration::from_secs(3);

    if !alone("rest::nothing_wakes_while_nothing_changes_and_no_service_has_a_thread") {
        return;
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(WORKERS)
        // Files are looked at on threads that end when there is nothing to
        // look at, which is long in a test.
        .thread_keep_alive(Duration::from_millis(10))
        .enable_all()
        .build()
        .unwrap();
    let scratch = Scratch::new("rest");
    // Under a directory of the test's own: to follow one is to be told of what
    // is made beside it, and every program makes files in the one for them.
    let project = scratch.0.join("desk");
    scratch.file("desk/note", "one");
    scratch.file("desk/bar.json", "1");
    scratch.file("desk/sub/item", "1");
    std::fs::create_dir(project.join("backlight")).unwrap();
    // The threads of the runtime are there before any of it is counted.
    runtime
        .block_on(async { tokio::spawn(async {}).await })
        .unwrap();
    let bus = PrivateBus::start();
    let memory = private_memory();
    let _everything = runtime.block_on(async {
        let daemon = UnixListener::bind(project.join("d.sock")).unwrap();
        let sound = Fake::two_outputs(&project.join("native"));
        (everything(&project, &daemon, bus.as_ref()).await, sound)
    });
    let memory = private_memory().saturating_sub(memory);
    let most = ceiling("services_private_bytes");
    println!("private memory of the services: {memory} bytes, ceiling {most}");
    assert!(memory <= most);
    let wakes = ceiling("idle_wakes_per_minute") * PAUSE.as_secs() / 60;
    let extra = usize::try_from(ceiling("extra_threads")).unwrap();
    // The harness has one thread and this test another.
    let limit = std::time::Instant::now() + crate::testing::LIMIT;
    let mut before = threads();
    loop {
        // What is measured is this pause: a wake a second would show in it.
        std::thread::sleep(PAUSE);
        let after = threads();
        // One that ended took its count with it, so a pause says how many wakes
        // there were only when it has the same threads at both ends.
        let same = before.keys().eq(after.keys());
        let woken = |(thread, times)| times - before.get(thread).unwrap_or(&0);
        let woken: u64 = after.iter().map(woken).sum();
        // The pause itself is one.
        if same && after.len() <= WORKERS + 2 + extra && woken <= 1 + wakes {
            return;
        }
        assert!(
            std::time::Instant::now() < limit,
            "{woken} wakes in 3 s with that of the pause, {} threads",
            after.len()
        );
        before = after;
    }
}
