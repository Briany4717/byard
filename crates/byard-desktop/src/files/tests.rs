use std::path::Path;

use super::*;
use crate::paths::tests::Scratch;
use crate::testing::{call, kind, open, text};

fn files(scratch: &Scratch) -> Files {
    let all = || vec![String::from("open/**")];
    let config = DesktopConfig {
        read: all(),
        write: all(),
        ..DesktopConfig::default()
    };
    Files::new(&config, &scratch.0)
}

fn save(path: &Path, content: &str) {
    let beside = path.with_extension("new");
    std::fs::write(&beside, content).unwrap();
    std::fs::rename(beside, path).unwrap();
}

/// The `value.height` and the `problem` of a `JsonFile`.
fn bar(item: &HostValue) -> (Option<i64>, Option<&str>) {
    let height = item.field("value").and_then(|value| value.field("height"));
    let problem = item.field("problem");
    (
        match height {
            Some(HostValue::Int(height)) => Some(*height),
            _ => None,
        },
        match problem {
            Some(HostValue::Str(problem)) => Some(problem),
            _ => None,
        },
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_text_is_told_saved_in_place_renamed_over_removed_and_made_again() {
    let scratch = Scratch::new("text");
    let path = scratch.file("open/note", "one");
    let files = files(&scratch);
    let mut note = open(&files, "text", vec![text("open/note")]);
    assert_eq!(note.next().await, Some(Ok(text("one"))));

    std::fs::write(&path, "two").unwrap();
    note.until(|item| *item == text("two")).await;
    save(&path, "three");
    note.until(|item| *item == text("three")).await;
    std::fs::remove_file(&path).unwrap();
    note.until(|item| *item == HostValue::Unit).await;
    std::fs::write(&path, "four").unwrap();
    note.until(|item| *item == text("four")).await;
    std::fs::remove_dir_all(scratch.0.join("open")).unwrap();
    note.until(|item| *item == HostValue::Unit).await;
    scratch.file("open/note", "five");
    note.until(|item| *item == text("five")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_is_not_there_yet_is_waited_for() {
    let scratch = Scratch::new("later");
    let files = files(&scratch);
    let mut note = open(&files, "text", vec![text("open/a/b/note")]);
    assert_eq!(note.next().await, Some(Ok(HostValue::Unit)));
    scratch.file("open/a/b/note", "here");
    note.until(|item| *item == text("here")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_configuration_leaves_the_last_good_one_and_says_what_is_wrong() {
    let scratch = Scratch::new("json");
    let path = scratch.file("open/bar.json", r#"{"height": 32}"#);
    let files = files(&scratch);
    let mut config = open(&files, "json", vec![text("open/bar.json")]);
    let first = config.next().await.unwrap().unwrap();
    assert_eq!(bar(&first), (Some(32), None));

    save(&path, r#"{"height": 32"#);
    let broken = config.until(|item| bar(item).1.is_some()).await;
    assert_eq!(bar(&broken).0, Some(32));
    assert!(bar(&broken).1.unwrap().contains("line 1"), "{broken:?}");
    std::fs::remove_file(&path).unwrap();
    let gone = config
        .until(|item| bar(item).1.is_some_and(|p| p.contains("does not exist")))
        .await;
    assert_eq!(bar(&gone).0, Some(32));
    save(&path, r#"{"height": 40}"#);
    config.until(|item| bar(item) == (Some(40), None)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hundred_changes_in_a_moment_are_a_few() {
    let scratch = Scratch::new("many");
    let path = scratch.file("open/note", "0");
    let files = files(&scratch);
    let mut note = open(&files, "text", vec![text("open/note")]);
    assert_eq!(note.next().await, Some(Ok(text("0"))));
    let began = std::time::Instant::now();
    for n in 1..=100 {
        save(&path, &n.to_string());
    }
    let mut told = 1;
    while note.next().await != Some(Ok(text("100"))) {
        told += 1;
    }
    // At most one for each time the changes were gathered.
    let most = began.elapsed().as_millis() / TOGETHER.as_millis() + 1;
    assert!(told <= most, "{told} times, at most {most}");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_link_is_followed_to_where_it_leads_now() {
    let scratch = Scratch::new("link");
    scratch.file("open/first", "one");
    let second = scratch.file("open/dots/second", "two");
    scratch.link("open/now", "first");
    let files = files(&scratch);
    let mut now = open(&files, "text", vec![text("open/now")]);
    assert_eq!(now.next().await, Some(Ok(text("one"))));
    scratch.link("open/now", "dots/second");
    now.until(|item| *item == text("two")).await;
    std::fs::write(&second, "three").unwrap();
    now.until(|item| *item == text("three")).await;

    // Once it leads out of what is allowed there is nothing to see.
    scratch.file("secret", "key");
    scratch.link("open/now", "../secret");
    now.until(|item| *item == HostValue::Unit).await;
    scratch.link("open/now", "first");
    now.until(|item| *item == text("one")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_directory_is_told_with_what_changes_in_it() {
    let scratch = Scratch::new("dir");
    let path = scratch.file("open/b", "12345");
    scratch.file("open/a/inside", "");
    let files = files(&scratch);
    let mut dir = open(&files, "dir", vec![text("open")]);
    let names = |item: &HostValue| -> Vec<(String, bool, i64)> {
        let HostValue::List(entries) = item else {
            return Vec::new();
        };
        entries
            .iter()
            .map(|entry| {
                let (Some(HostValue::Str(name)), Some(HostValue::Bool(dir))) =
                    (entry.field("name"), entry.field("dir"))
                else {
                    panic!("{entry:?}");
                };
                let Some(HostValue::Int(size)) = entry.field("size") else {
                    panic!("{entry:?}");
                };
                // A directory's size is the file system's own business.
                (String::from(&**name), *dir, if *dir { 0 } else { *size })
            })
            .collect()
    };
    let is = |expected: &[(&str, bool, i64)], item: &HostValue| {
        let found = names(item);
        found.len() == expected.len()
            && found
                .iter()
                .zip(expected)
                .all(|((name, dir, size), (n, d, s))| {
                    (name, dir, size) == (&String::from(*n), d, s)
                })
    };
    let first = dir.next().await.unwrap().unwrap();
    assert!(is(&[("a", true, 0), ("b", false, 5)], &first), "{first:?}");
    std::fs::write(&path, "123").unwrap();
    dir.until(|item| is(&[("a", true, 0), ("b", false, 3)], item))
        .await;
    std::fs::rename(&path, scratch.0.join("open/c")).unwrap();
    dir.until(|item| is(&[("a", true, 0), ("c", false, 3)], item))
        .await;
    std::fs::remove_dir_all(scratch.0.join("open")).unwrap();
    dir.until(|item| *item == HostValue::Unit).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_outside_the_tables_is_denied_before_it_is_opened() {
    let scratch = Scratch::new("denied");
    scratch.file("secret", "key");
    let files = files(&scratch);
    for method in ["text", "json", "dir"] {
        let mut stream = open(&files, method, vec![text("secret")]);
        let error = stream.next().await.unwrap().unwrap_err();
        assert_eq!(kind(&error), "denied", "{method}");
        assert_eq!(stream.next().await, None);
    }
    let write = call(&files, "write", vec![text("made/here"), text("x")]).await;
    assert_eq!(kind(&write.unwrap_err()), "denied");
    assert!(!scratch.0.join("made").exists(), "nothing was made");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_is_written_whole_and_its_readers_are_told() {
    let scratch = Scratch::new("write");
    let files = files(&scratch);
    let mut state = open(&files, "text", vec![text("open/state")]);
    assert_eq!(state.next().await, Some(Ok(HostValue::Unit)));
    for content in ["one", "two"] {
        let written = call(&files, "write", vec![text("open/state"), text(content)]).await;
        assert_eq!(written, Ok(HostValue::Unit));
        state.until(|item| *item == text(content)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_is_too_large_or_no_text_is_a_problem() {
    let scratch = Scratch::new("large");
    let path = scratch.file("open/bar.json", "1");
    let files = files(&scratch);
    let mut config = open(&files, "json", vec![text("open/bar.json")]);
    config.next().await;
    for (content, said) in [
        (vec![b' '; 16 * 1024 * 1024], "16 MiB"),
        (vec![b'"', 0xff, b'"'], "UTF-8"),
        // Small on disk, and many values for a view.
        (
            [b"[".as_slice(), &b"0,".repeat(3 << 20), b"0]"].concat(),
            "16 MiB",
        ),
        ("[".repeat(100).into_bytes(), "line 1"),
    ] {
        std::fs::write(&path, content).unwrap();
        config
            .until(|item| bar(item).1.is_some_and(|p| p.contains(said)))
            .await;
    }
}
