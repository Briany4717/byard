//! What only Unix has: a socket anybody can write to by hand, and processes
//! that are asked to end.

use std::io::{BufRead as _, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::process::{Child, Stdio};

use super::{Left, app, ask, listen};
use crate::commands::{Commands, Instance};
use crate::testing::{LIMIT, field, open, text};
use byard_core::bridge::HostValue;

#[tokio::test(flavor = "multi_thread")]
async fn a_caller_that_says_nothing_or_nonsense_is_let_go() {
    let app = Left(app());
    let commands = Commands::new(&app.0);
    let _x = listen(&commands, "x").await;
    let socket = byard_shared::paths::runtime_dir().unwrap();
    let socket = socket.join(format!("{}.sock", app.0));
    let talk = |said: &'static [u8]| {
        let mut line = UnixStream::connect(&socket).unwrap();
        line.set_read_timeout(Some(LIMIT)).unwrap();
        tokio::task::spawn_blocking(move || {
            let _ = line.write_all(said);
            let mut answer = Vec::new();
            // Let go with what it wrote unread is an error, and an end too.
            let _ = line.read_to_end(&mut answer);
            answer
        })
    };
    for said in [&b""[..], b"{", b"nonsense\n", b"{\"call\":7}\n"] {
        assert_eq!(talk(said).await.unwrap(), b"");
    }
    assert_eq!(ask(&app.0, &[]).await.0, 0, "the others are still heard");
}

/// The words in the environment that tell the process below what to be.
const APP: &str = "BYARD_TEST_APP";

/// Does nothing unless a test below started it: then it is an instance.
#[test]
fn an_instance() {
    let Ok(app) = std::env::var(APP) else {
        return;
    };
    let _instance = Instance::claim(&app).unwrap().unwrap();
    println!("claimed");
    std::thread::park();
}

fn another(app: &str) -> Child {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "commands::tests::unix::an_instance",
            "--nocapture",
        ])
        .env(APP, app)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let out = std::io::BufReader::new(child.stdout.take().unwrap());
    let claimed = out.lines().any(|line| line.unwrap().contains("claimed"));
    assert!(claimed);
    child
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_instance_waits_for_the_first_to_end() {
    let app = Left(app());
    let mut first = another(&app.0);
    let commands = Commands::new(&app.0);
    let mut status = open(&commands, "status", Vec::new());
    let taken = status.next().await.unwrap().unwrap();
    assert_eq!(*field(&taken, "state"), text("taken"));
    let owner = format!("{} ({})", app.0, first.id());
    assert_eq!(*field(&taken, "owner"), text(&owner));

    first.kill().unwrap();
    first.wait().unwrap();
    let state = |item: &HostValue| *field(item, "state") == text("ready");
    status.until(state).await;
}

#[test]
fn an_instance_is_replaced_by_the_one_that_asks() {
    let app = Left(app());
    let mut first = another(&app.0);
    assert_eq!(Instance::claim(&app.0).unwrap().unwrap_err(), first.id());
    let ours = Instance::replace(&app.0, LIMIT).unwrap();
    // It ended because it was asked to.
    let status = first.wait().unwrap();
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&status),
        Some(15)
    );
    assert_eq!(
        Instance::claim(&app.0).unwrap().unwrap_err(),
        std::process::id()
    );
    assert!(Instance::replace(&app.0, LIMIT).is_err(), "not by itself");
    drop(ours);
    assert!(Instance::claim(&app.0).unwrap().is_ok());
}

#[tokio::test(start_paused = true)]
async fn nobody_is_served_once_no_view_listens() {
    let app = Left(app());
    let commands = Commands::new(&app.0);
    let mut status = open(&commands, "status", Vec::new());
    let ready = status.next().await.unwrap().unwrap();
    assert_eq!(*field(&ready, "state"), text("ready"), "{ready:?}");
    let socket = byard_shared::paths::runtime_dir().unwrap();
    let socket = socket.join(format!("{}.sock", app.0));
    assert!(socket.exists());
    drop(status);
    tokio::time::sleep(crate::shared::LINGER * 2).await;
    assert!(!socket.exists());
}
