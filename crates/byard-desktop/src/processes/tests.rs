use byard_core::bridge::HostValue;
use rustix::process::{Pid, test_kill_process};

use super::*;
use crate::paths::tests::Scratch;
use crate::testing::{Items, LIMIT, alone, call, kind, open, text};

fn processes(allow: &[&str]) -> Processes {
    let config = DesktopConfig {
        programs: allow.iter().map(|word| String::from(*word)).collect(),
        ..DesktopConfig::default()
    };
    Processes::new(&config, std::path::Path::new("/"))
}

fn words(words: &[&str]) -> HostValue {
    HostValue::List(words.iter().map(|word| text(word)).collect())
}

/// `sh -c script`, with no options.
fn script(script: &str) -> Vec<HostValue> {
    vec![words(&["sh", "-c", script])]
}

fn with(script: &str, options: Vec<(&str, HostValue)>) -> Vec<HostValue> {
    let options = options.into_iter().map(|(k, v)| (String::from(k), v));
    vec![
        words(&["sh", "-c", script]),
        HostValue::Record(options.collect()),
    ]
}

fn field<'a>(value: &'a HostValue, name: &str) -> &'a HostValue {
    value.field(name).unwrap_or(&HostValue::Unit)
}

async fn line(items: &mut Items) -> String {
    match items.next().await {
        Some(Ok(HostValue::Str(line))) => line,
        other => panic!("no line: {other:?}"),
    }
}

/// Waits until no process has the number `pid`, a zombie included.
fn gone(pid: &str) {
    let pid = Pid::from_raw(pid.trim().parse().unwrap()).unwrap();
    let end = std::time::Instant::now() + LIMIT;
    while test_kill_process(pid).is_ok() {
        assert!(std::time::Instant::now() < end, "{pid:?} is still there");
        std::thread::yield_now();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_is_run_to_its_end_and_its_code_is_an_answer() {
    let processes = processes(&["sh"]);
    let output = call(&processes, "run", script("echo out; echo err >&2; exit 3"))
        .await
        .unwrap();
    assert_eq!(*field(&output, "code"), HostValue::Int(3));
    assert_eq!(*field(&output, "stdout"), text("out\n"));
    assert_eq!(*field(&output, "stderr"), text("err\n"));
    assert_eq!(*field(&output, "truncated"), HostValue::Bool(false));

    let killed = call(&processes, "run", script("kill -9 $$")).await.unwrap();
    assert_eq!(*field(&killed, "code"), HostValue::Int(137));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_gets_its_directory_its_variables_and_its_input() {
    let scratch = Scratch::new("options");
    let options = vec![
        ("cwd", text(&scratch.0.display().to_string())),
        (
            "env",
            HostValue::List(vec![HostValue::Record(vec![
                ("key".into(), text("WHO")),
                ("value".into(), text("me")),
            ])]),
        ),
        ("stdin", text("in")),
    ];
    let output = call(
        &processes(&["sh"]),
        "run",
        with("pwd -P; echo $WHO; cat", options),
    )
    .await
    .unwrap();
    let expected = format!("{}\nme\nin", scratch.0.display());
    assert_eq!(*field(&output, "stdout"), text(&expected));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_not_allowed_is_denied_before_it_starts() {
    let scratch = Scratch::new("deny");
    let made = scratch.0.join("made");
    let made = made.display().to_string();
    let processes = processes(&["true"]);
    let command = || vec![words(&["touch", &made])];
    for method in ["run", "launch"] {
        let error = call(&processes, method, command()).await.unwrap_err();
        assert_eq!(kind(&error), "denied", "{method}");
    }
    for method in ["lines", "lastLine"] {
        let mut stream = open(&processes, method, command());
        let error = stream.next().await.unwrap().unwrap_err();
        assert_eq!(kind(&error), "denied", "{method}");
    }
    assert!(!scratch.0.join("made").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_that_cannot_start_is_refused() {
    let processes = processes(&["*"]);
    for method in ["run", "launch"] {
        for command in [&["no-such-program"][..], &["/etc/hosts"], &[]] {
            let error = call(&processes, method, vec![words(command)]).await;
            assert_eq!(kind(&error.unwrap_err()), "refused", "{method} {command:?}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn lines_come_as_they_are_written_and_a_bad_end_is_an_error() {
    let scratch = Scratch::new("lines");
    let go = scratch.0.join("go");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&go)
            .status()
            .unwrap()
            .success()
    );
    let script_ = format!(
        "echo one; read x < {}; echo two; echo why >&2; exit 4",
        go.display()
    );
    let processes = processes(&["sh"]);
    let mut lines = open(&processes, "lines", script(&script_));
    assert_eq!(line(&mut lines).await, "one");
    // It is still running, waiting for this.
    std::fs::write(&go, "\n").unwrap();
    assert_eq!(line(&mut lines).await, "two");
    let error = lines.next().await.unwrap().unwrap_err();
    assert_eq!(kind(&error), "exited");
    assert_eq!(*field(&error, "code"), HostValue::Int(4));
    assert_eq!(*field(&error, "stderr"), text("why"));
    assert_eq!(lines.next().await, None);

    let mut lines = open(&processes, "lines", script("printf 'a\\nb'"));
    assert_eq!(line(&mut lines).await, "a");
    assert_eq!(line(&mut lines).await, "b");
    assert_eq!(lines.next().await, None, "a good end is `done`");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_that_floods_is_held_at_its_pipe() {
    let scratch = Scratch::new("flood");
    let count = scratch.0.join("count");
    // It notes how far it got after each line.
    let script_ = format!(
        "i=0; while :; do i=$((i+1)); echo $i; echo $i > {}; done",
        count.display()
    );
    let processes = processes(&["sh"]);
    let mut lines = open(&processes, "lines", script(&script_));
    assert_eq!(line(&mut lines).await, "1");
    // Nobody reads on. It writes until the pipe is full, and stops there.
    let far = || -> usize {
        let text = std::fs::read_to_string(&count).unwrap_or_default();
        text.trim().parse().unwrap_or(0)
    };
    let (mut before, end) = (0, std::time::Instant::now() + LIMIT);
    loop {
        std::thread::sleep(std::time::Duration::from_millis(200));
        let now = far();
        if now > 0 && now == before {
            break;
        }
        assert!(std::time::Instant::now() < end, "it goes on: {now}");
        before = now;
    }
    for expected in 2..200 {
        assert_eq!(line(&mut lines).await, expected.to_string(), "none is lost");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_newest_line_is_given_and_the_program_is_not_held() {
    let processes = processes(&["sh"]);
    let many = "i=0; while [ $i -lt 20000 ]; do i=$((i+1)); echo $i; done; exec sleep 1000";
    let mut state = open(&processes, "lastLine", script(many));
    // The first look may be early, and what is passed over is not kept.
    let mut looks = 0;
    loop {
        looks += 1;
        if line(&mut state).await == "20000" {
            break;
        }
    }
    assert!(looks < 20_000, "{looks} of 20000 lines were given");
}

#[tokio::test(flavor = "multi_thread")]
async fn more_output_than_a_view_can_have_is_cut_and_says_so() {
    let processes = processes(&["sh"]);
    let output = call(
        &processes,
        "run",
        script("head -c 20000000 /dev/zero | tr '\\0' a; echo end >&2"),
    )
    .await
    .unwrap();
    assert_eq!(*field(&output, "truncated"), HostValue::Bool(true));
    assert_eq!(*field(&output, "stderr"), text("end\n"));
    let message = &mut byard_core::bridge::Message::default();
    let any = byard_core::bridge::contract::TypeRef::Any;
    assert!(byard_core::bridge::Cross::cross(output, message, any, 0).is_ok());
}

/// Starts a program that says its number and that of one it starts, both of
/// which do `then`.
async fn two(processes: &Processes, then: &str) -> (Items, String, String) {
    let script_ = format!("{then} & echo $!; echo $$; {then}");
    let mut lines = open(processes, "lines", script(&script_));
    let child = line(&mut lines).await;
    let parent = line(&mut lines).await;
    (lines, parent, child)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_and_what_it_started_end_with_the_view() {
    let processes = processes(&["sh"]);
    let (lines, parent, child) = two(&processes, "sleep 1000").await;
    drop(lines);
    gone(&parent);
    gone(&child);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_that_does_not_want_to_end_is_made_to() {
    let processes = processes(&["sh"]);
    let stubborn = "sh -c 'trap \"\" TERM; echo ready; while :; do sleep 1; done'";
    let script_ = format!("echo $$; exec {stubborn}");
    let mut lines = open(&processes, "lines", script(&script_));
    let pid = line(&mut lines).await;
    assert_eq!(line(&mut lines).await, "ready");
    let asked = std::time::Instant::now();
    drop(lines);
    gone(&pid);
    assert!(asked.elapsed() >= program::GRACE, "it was given its time");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_that_is_cancelled_ends_its_program() {
    let scratch = Scratch::new("cancel");
    let pid = scratch.0.join("pid");
    let processes = processes(&["sh"]);
    let run = processes.run(
        [
            "sh",
            "-c",
            &format!("echo $$ > {}; exec sleep 1000", pid.display()),
        ]
        .map(String::from)
        .into(),
        None,
    );
    let mut run = Box::pin(run);
    let end = std::time::Instant::now() + LIMIT;
    let started = loop {
        let waited = std::time::Duration::from_millis(5);
        assert!(tokio::time::timeout(waited, &mut run).await.is_err());
        match std::fs::read_to_string(&pid) {
            Ok(pid) if pid.ends_with('\n') => break pid,
            _ => assert!(std::time::Instant::now() < end),
        }
    };
    drop(run);
    gone(&started);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_program_leaves_in_its_group_ends_with_it() {
    let processes = processes(&["sh"]);
    let output = call(&processes, "run", script("sleep 1000 & echo $!"))
        .await
        .unwrap();
    let HostValue::Str(left) = field(&output, "stdout") else {
        panic!("{output:?}");
    };
    gone(left);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_that_ended_is_no_zombie() {
    let processes = processes(&["sh"]);
    for _ in 0..20 {
        let output = call(&processes, "run", script("echo $$")).await.unwrap();
        let HostValue::Str(pid) = field(&output, "stdout") else {
            panic!("{output:?}");
        };
        gone(pid);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_launched_program_lives_on_in_its_own_session() {
    let scratch = Scratch::new("launch");
    let pid = scratch.0.join("pid");
    let processes = processes(&["sh"]);
    let script_ = format!(
        "ps -o pgid= -p $$ > {0}; echo $$ > {0}.new; mv {0}.new {0}; exec sleep 1000",
        pid.display()
    );
    call(&processes, "launch", script(&script_)).await.unwrap();
    drop(processes);
    let end = std::time::Instant::now() + LIMIT;
    let started = loop {
        match std::fs::read_to_string(&pid) {
            Ok(pid) if pid.ends_with('\n') && !pid.starts_with(' ') => break pid,
            _ => assert!(std::time::Instant::now() < end),
        }
        std::thread::yield_now();
    };
    let pid = Pid::from_raw(started.trim().parse().unwrap()).unwrap();
    assert!(test_kill_process(pid).is_ok(), "it runs");
    assert_eq!(rustix::process::getsid(Some(pid)).unwrap(), pid);
    rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
    gone(&started);
}

/// Set for the process that stands for a shell in the test below: where it says
/// which programs it started.
const SHELL: &str = "BYARD_TEST_SHELL";

/// Does nothing unless the test below started it.
#[tokio::test(flavor = "multi_thread")]
async fn a_shell() {
    let Some(said) = std::env::var_os(SHELL) else {
        return;
    };
    let processes = processes(&["sh"]);
    let (_lines, parent, child) = two(&processes, "sleep 1000").await;
    let (_more, ..) = two(&processes, "true").await;
    let beside = std::path::Path::new(&said).with_extension("new");
    std::fs::write(&beside, format!("{parent} {child}")).unwrap();
    std::fs::rename(beside, said).unwrap();
    std::future::pending::<()>().await;
}

#[test]
fn the_programs_of_a_shell_that_is_killed_end_with_it() {
    let scratch = Scratch::new("killed");
    let said = scratch.0.join("said");
    let mut shell = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "processes::tests::a_shell"])
        .env(SHELL, &said)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let end = std::time::Instant::now() + LIMIT;
    let programs = loop {
        match std::fs::read_to_string(&said) {
            Ok(programs) => break programs,
            Err(_) => assert!(std::time::Instant::now() < end, "it said nothing"),
        }
        std::thread::yield_now();
    };
    // Nothing of it runs after this.
    shell.kill().unwrap();
    shell.wait().unwrap();
    for program in programs.split(' ') {
        gone(program);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn twenty_programs_need_no_thread_more_than_one() {
    if !alone("processes::tests::twenty_programs_need_no_thread_more_than_one") {
        return;
    }
    let processes = processes(&["sh"]);
    // The first one starts the guard, and what the runtime starts once.
    let first = two(&processes, "sleep 1000").await;
    let before = threads();
    let mut open = Vec::new();
    for _ in 0..20 {
        open.push(two(&processes, "sleep 1000").await);
    }
    assert!(
        threads() <= before,
        "{} threads, {before} before",
        threads()
    );
    drop((first, open));
}

/// How many threads this process has.
fn threads() -> usize {
    let ps = std::process::Command::new("ps")
        .args(if cfg!(target_os = "linux") {
            ["-L", "-p"]
        } else {
            ["-M", "-p"]
        })
        .arg(std::process::id().to_string())
        .output()
        .unwrap();
    String::from_utf8_lossy(&ps.stdout).lines().count()
}
