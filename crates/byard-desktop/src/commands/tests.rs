use std::sync::atomic::{AtomicU32, Ordering};

use byard_core::bridge::{Controller as _, HostValue};

use super::*;
use crate::testing::{Items, call as invoke, field, kind, open, soon, text};

/// An app that no other test has.
fn app() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("byard-test-{}-{n}", std::process::id())
}

/// Removes what an app leaves behind in the directory.
struct Left(String);

impl Drop for Left {
    fn drop(&mut self) {
        if let Ok(dir) = byard_shared::paths::runtime_dir() {
            let _ = std::fs::remove_file(dir.join(format!("{}.lock", self.0)));
        }
    }
}

/// `app --call words`, with its exit code and what it prints on each output.
async fn ask(app: &str, words: &[&str]) -> (u8, String, String) {
    let app = String::from(app);
    let words: Vec<String> = words.iter().map(|word| String::from(*word)).collect();
    let asked = tokio::task::spawn_blocking(move || {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = caller::ask(&app, &words, &mut out, &mut err);
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (code, text(out), text(err))
    });
    soon("the answer", asked).await.unwrap()
}

/// A view that listens to `name`, once the program can be called.
async fn listen(commands: &Commands, name: &str) -> Items {
    let mut on = open(commands, "on", vec![text(name)]);
    let mut status = open(commands, "status", Vec::new());
    let ready = |item: &HostValue| *field(item, "state") == text("ready");
    // The first look at a stream is what starts it.
    assert!(on.is_quiet().await);
    status.until(ready).await;
    on
}

/// The id and the arguments of the next call.
async fn next(items: &mut Items) -> (HostValue, Vec<HostValue>) {
    let Some(Ok(HostValue::Record(call))) = items.next().await else {
        panic!("no call");
    };
    let mut fields = call.into_iter().map(|(_, value)| value);
    let (Some(id), Some(HostValue::List(args))) = (fields.next(), fields.next()) else {
        panic!("a call is its id and its arguments");
    };
    (id, args)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_reaches_the_view_and_its_answer_the_caller() {
    let app = Left(app());
    let commands = Commands::new(&app.0);
    let mut volume = listen(&commands, "volume").await;
    let view = async {
        let (id, args) = next(&mut volume).await;
        assert_eq!(args, [text("0.05"), text("a b")]);
        let replied = invoke(&commands, "reply", vec![id, text("done")]).await;
        assert_eq!(replied, Ok(HostValue::Unit));
    };
    let (answer, ()) = tokio::join!(ask(&app.0, &["volume", "0.05", "a b"]), view);
    assert_eq!(answer, (0, "done\n".into(), String::new()));
}

#[tokio::test(flavor = "multi_thread")]
async fn without_an_answer_the_caller_waits_for_the_view_to_be_done() {
    let app = Left(app());
    let commands = Commands::new(&app.0);
    let mut toggle = listen(&commands, "toggle").await;
    let view = async {
        let item = toggle.next().await.unwrap().unwrap();
        // What the interpreter holds while the arm and its calls run.
        let held = commands.follow_item("on", &item);
        assert!(held.is_some());
        std::time::Instant::now()
    };
    let (answer, _) = tokio::join!(ask(&app.0, &["toggle"]), view);
    assert_eq!(answer, (0, String::new(), String::new()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_view_that_is_never_done_is_waited_for_two_seconds() {
    let app = Left(app());
    let commands = Commands::new(&app.0);
    let mut slow = listen(&commands, "slow").await;
    let began = std::time::Instant::now();
    let view = async {
        let item = slow.next().await.unwrap().unwrap();
        (commands.follow_item("on", &item), item)
    };
    let (answer, (held, item)) = tokio::join!(ask(&app.0, &["slow"]), view);
    assert_eq!((answer.0, answer.1.as_str()), (3, ""));
    assert!(answer.2.contains("did not answer"), "{}", answer.2);
    assert!(began.elapsed() >= wire::WAIT);
    drop(held);
    // The app gives it up by its own clock, which began a little later than its
    // caller's.
    soon("its end", async {
        while commands.shared.listeners.waiting() > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    })
    .await;
    // It answers too late.
    let id = HostValue::clone(field(&item, "id"));
    let gone = invoke(&commands, "reply", vec![id, text("done")]).await;
    assert_eq!(kind(&gone.unwrap_err()), "gone");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_names_are_listed_and_the_nearest_is_told() {
    let app = Left(app());
    let commands = Commands::new(&app.0);
    let _volume = listen(&commands, "volume").await;
    let launcher = listen(&commands, "launcher").await;
    let _again = listen(&commands, "launcher").await;
    let listed = ask(&app.0, &[]).await;
    assert_eq!(listed, (0, "launcher\nvolume\n".into(), String::new()));
    let (code, _, said) = ask(&app.0, &["volme", "1"]).await;
    assert_eq!(code, 1);
    assert!(said.contains("did you mean `volume`?"), "{said}");
    drop(launcher);
    let (_, _, said) = ask(&app.0, &["nothing like it"]).await;
    assert!(said.contains("it has `launcher`, `volume`"), "{said}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_reaches_every_view_and_the_first_answer_counts() {
    let app = Left(app());
    let commands = Commands::new(&app.0);
    let mut one = listen(&commands, "x").await;
    let mut two = listen(&commands, "x").await;
    let views = async {
        let ((first, _), (second, _)) = tokio::join!(next(&mut one), next(&mut two));
        assert_eq!(first, second, "it is one call");
        let first = invoke(&commands, "reply", vec![first, text("1")]).await;
        let second = invoke(&commands, "reply", vec![second, text("2")]).await;
        assert!(first.is_ok());
        assert_eq!(kind(&second.unwrap_err()), "gone");
    };
    let (answer, ()) = tokio::join!(ask(&app.0, &["x"]), views);
    assert_eq!(answer.1, "1\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_held_down_drops_nothing() {
    let app = Left(app());
    let commands = Commands::new(&app.0);
    let mut volume = listen(&commands, "volume").await;
    let callers = async {
        let mut callers = tokio::task::JoinSet::new();
        for n in 0..100 {
            let app = String::from(app.0.as_str());
            callers.spawn(async move { ask(&app, &["volume", &n.to_string()]).await.0 });
        }
        callers.join_all().await
    };
    let view = async {
        let mut heard = std::collections::BTreeSet::new();
        while heard.len() < 100 {
            let (id, args) = next(&mut volume).await;
            let [HostValue::Str(n)] = &args[..] else {
                panic!("{args:?}");
            };
            assert!(heard.insert(String::from(n.as_str())));
            invoke(&commands, "reply", vec![id, text("")])
                .await
                .unwrap();
        }
    };
    let (codes, ()) = tokio::join!(callers, view);
    assert_eq!(codes, [0; 100]);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_an_instance_the_caller_is_told_at_once() {
    let app = Left(app());
    let began = std::time::Instant::now();
    let (code, _, said) = ask(&app.0, &["x"]).await;
    assert_eq!(code, 2);
    assert!(said.contains("no instance of"), "{said}");
    assert!(began.elapsed() < wire::WAIT);
    let (code, _, said) = ask("../secret", &["x"]).await;
    assert_eq!(code, 2);
    assert!(said.contains("no name for a file"), "{said}");
}

#[cfg(unix)]
mod unix;
