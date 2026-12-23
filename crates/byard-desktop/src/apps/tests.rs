use super::{Apps, entry};
use crate::paths::tests::Scratch;
use crate::testing::{call, field, kind, open, text};
use byard_core::bridge::HostValue;
use std::time::Instant;

const APP: &str = "[Desktop Entry]\nType=Application\nName=System\nExec=/bin/true\n";

#[test]
fn fields_are_localised_and_arguments_are_never_reparsed() {
    let data = format!(
        "{APP}Name[es]=Hola\nName[es_MX]=Notas $HOME\nIcon=note\nOnlyShowIn=KDE;\nTryExec=/bin/true\nExec=note \"two words\" %c %i %k %% %F %u\nActions=New;\n[Desktop Action New]\nName=New\nName[es]=Nueva\nExec=note --new\n"
    );
    let parse = |s: &str| {
        entry::parse(
            "test.desktop".into(),
            std::path::Path::new("/a b"),
            s,
            &entry::Settings::new("es_MX.UTF-8", "Other:KDE"),
        )
    };
    let e = parse(&data).unwrap();
    assert_eq!(
        e.words,
        [
            "note",
            "two words",
            "Notas $HOME",
            "--icon",
            "note",
            "/a b",
            "%"
        ]
    );
    assert_eq!(e.actions["New"], ["note", "--new"]);
    assert_eq!(e.app.actions[0].name, "Nueva");
    for line in [
        "Hidden=true",
        "NoDisplay=true",
        "NotShowIn=KDE;",
        "OnlyShowIn=Other2;",
        "TryExec=/missing/byard-test",
        "Exec=bad %z",
        "Exec=bad \"",
    ] {
        assert!(parse(&format!("{APP}{line}")).is_none(), "{line}");
    }
    let e = parse(&format!("{APP}Name=ab\u{202e}c\t{}", "x".repeat(600))).unwrap();
    assert_eq!(e.app.name.chars().count(), 512);
    assert!(e.app.name.starts_with("abc") && e.app.name.ends_with('…'));
}

#[test]
fn the_first_matching_desktop_decides_visibility() {
    let data = format!("{APP}OnlyShowIn=KDE;\nNotShowIn=GNOME;");
    let visible = |desktops| {
        entry::parse(
            "test.desktop".into(),
            std::path::Path::new("/test.desktop"),
            &data,
            &entry::Settings::new("C", desktops),
        )
        .is_some()
    };
    assert!(visible("Other:KDE:GNOME"));
    assert!(!visible("Other:GNOME:KDE"));
    assert!(!visible("Other"));
    assert!(!visible(""));
}

#[tokio::test]
async fn overrides_follow_installs_and_removals_including_missing_roots() {
    let scratch = Scratch::new("installed");
    scratch.file("system/applications/sub/test.desktop", APP);
    let apps = Apps::private(vec![scratch.0.join("user"), scratch.0.join("system")]);
    let mut list = open(&apps, "list", vec![]);
    let is = |name: &'static str| move |v: &HostValue| matches!(v,HostValue::List(items) if items.len()==1&&field(&items[0],"name")==&text(name)&&field(&items[0],"id")==&text("sub-test.desktop"));
    list.until(is("System")).await;
    let path = scratch.file(
        "user/applications/sub-test.desktop",
        "[Desktop Entry]\nHidden=true",
    );
    list.until(|v| matches!(v,HostValue::List(items) if items.is_empty()))
        .await;
    std::fs::write(&path, format!("{APP}Name=Mine")).unwrap();
    list.until(is("Mine")).await;
    std::fs::remove_file(path).unwrap();
    list.until(is("System")).await;
    let app = call(&apps, "find", vec![text("sub-test")]).await.unwrap();
    assert_eq!(field(&app, "name"), &text("System"));
    let error = call(&apps, "launch", vec![text("/bin/true")])
        .await
        .unwrap_err();
    assert_eq!(kind(&error), "gone");
    assert!(list.is_quiet().await);
}

#[tokio::test]
async fn ranking_and_limits() {
    let scratch = Scratch::new("ranking");
    for (i, name) in ["Calculator", "My Calc", "Cool List", "Numbers"]
        .iter()
        .enumerate()
    {
        scratch.file(
            &format!("applications/{i}.desktop"),
            &format!("{APP}Name={name}\nKeywords=cal;"),
        );
    }
    let apps = Apps::private(vec![scratch.0.join(".")]);
    let hits = apps.search("cl".into(), Some(2)).await.unwrap();
    assert_eq!(hits.len(), 2);
    let hits = apps.search("ca".into(), None).await.unwrap();
    assert_eq!(
        hits.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
        ["Calculator", "My Calc", "Cool List", "Numbers"]
    );
}

#[tokio::test]
async fn thousand_apps() {
    let scratch = Scratch::new("thousand");
    for i in 0..1000 {
        scratch.file(
            &format!("applications/{i}.desktop"),
            &format!("{APP}Name=Example Editor {i}\nKeywords=typing;"),
        );
    }
    let apps = Apps::private(vec![scratch.0.join(".")]);
    let mut list = open(&apps, "list", vec![]);
    let start = Instant::now();
    let first = list.next().await.unwrap().unwrap();
    let listing = start.elapsed();
    assert!(listing.as_millis() < u128::from(crate::testing::ceiling("apps_list_ms")));
    assert!(matches!(first,HostValue::List(items) if items.len()==1000));
    let mut times = Vec::new();
    for q in ["e", "ed", "edt", "edit", "typing", "missing"]
        .into_iter()
        .cycle()
        .take(120)
    {
        let start = Instant::now();
        let result = call(&apps, "search", vec![text(q), HostValue::Int(12)])
            .await
            .unwrap();
        times.push(start.elapsed());
        assert!(matches!(result,HostValue::List(items) if items.len()==if q=="missing"{0}else{12}));
    }
    times.sort_unstable();
    eprintln!(
        "list {listing:?}, search median {:?}, p95 {:?}",
        times[60], times[114]
    );
    assert!(times[60].as_micros() < u128::from(crate::testing::ceiling("apps_search_us")));
}

#[tokio::test(start_paused = true)]
async fn the_last_reader_releases_the_index() {
    let scratch = Scratch::new("readers");
    let apps = Apps::private(vec![scratch.0.join("missing")]);
    let readers: Vec<_> = (0..10).map(|_| apps.shared.follow()).collect();
    assert_eq!(apps.shared.running(), 1);
    drop(readers);
    tokio::task::yield_now().await;
    tokio::time::advance(crate::shared::LINGER * 2).await;
    tokio::task::yield_now().await;
    assert_eq!(apps.shared.running(), 0);
}

#[tokio::test]
async fn launch_a_listed_action_in_a_scope_and_remember_it() {
    use std::os::unix::fs::PermissionsExt as _;
    const PRIVATE: &str = "BYARD_TEST_LAUNCH_DIR";
    let Some(dir) = std::env::var_os(PRIVATE) else {
        let scratch = Scratch::new("launch");
        let runner = scratch.file(
            "systemd-run",
            r#"#!/bin/sh
printf '%s\n' "$XDG_ACTIVATION_TOKEN" "$@" > "$BYARD_TEST_LAUNCH_DIR/started"
"#,
        );
        std::fs::set_permissions(runner, std::fs::Permissions::from_mode(0o700)).unwrap();
        scratch.file("systemd/private", "");
        scratch.file("applications/a.desktop", &format!("{APP}Name=Alpha"));
        scratch.file(
            "applications/b.desktop",
            &format!(
                "{APP}Name=Beta\nActions=new;\n[Desktop Action new]\nName=New\nExec=/bin/true %c"
            ),
        );
        let run = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "apps::tests::launch_a_listed_action_in_a_scope_and_remember_it",
            ])
            .env(PRIVATE, &scratch.0)
            .env("PATH", &scratch.0)
            .env("XDG_RUNTIME_DIR", &scratch.0)
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/missing")
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&run.stdout);
        assert!(
            run.status.success() && out.contains("1 passed"),
            "{out}{}",
            String::from_utf8_lossy(&run.stderr)
        );
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let apps = || Apps::private(vec![dir.join(".")]);
    let first = apps();
    let mut observed = crate::files::watch::Watcher::watch();
    observed.inside(&dir).unwrap();
    let error = first
        .launch("b.desktop".into(), Some("other".into()))
        .await
        .unwrap_err();
    assert!(matches!(error, crate::ServiceError::Gone { .. }));
    byard_core::activation::press(|| Some("fresh".into()));
    first
        .launch("b.desktop".into(), Some("new".into()))
        .await
        .unwrap();
    crate::testing::soon("the scoped program", async {
        loop {
            observed.changed().await;
            if let Ok(output) = std::fs::read_to_string(dir.join("started"))
                && output.ends_with("Beta\n")
            {
                assert!(
                    output.starts_with("fresh\n--user\n--quiet\n--scope\n--collect\n--unit=app-b-")
                );
                assert!(output.ends_with(".scope\n--\n/bin/true\nBeta\n"));
                break;
            }
        }
    })
    .await;
    let hits = apps().search(String::new(), Some(1)).await.unwrap();
    assert_eq!(hits[0].name, "Beta");
}
