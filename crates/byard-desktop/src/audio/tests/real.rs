//! The service against a real server, private to each test.

use super::pipewire::{Client, Server};
use super::*;

fn follow(server: &Server) -> Audio {
    Audio::of(Place::Socket(server.socket()))
}

/// Waits until the server has an output with these channels: it may answer
/// before it does what it was asked.
async fn has(other: &mut Client, called: &str, wanted: [f64; 2]) {
    let is_near = |(a, b): (&f64, &f64)| (a - b).abs() < 1e-3;
    let what = format!("`{called}` with {wanted:?}");
    soon(&what, async {
        while !other.channels(called).iter().zip(&wanted).all(is_near) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
}

/// The next list whose first has `name` as `value`, or is empty for nothing.
async fn first(items: &mut Items, name: &str, value: Option<HostValue>) -> HostValue {
    items
        .until(|all| each(all, name).first().copied() == value.as_ref())
        .await
}

#[tokio::test]
async fn a_real_server_does_what_it_is_asked() {
    let Some(server) = Server::start("audio-real") else {
        return;
    };
    let audio = follow(&server);
    let mut outputs = stream(&audio, "outputs");
    let mut output = stream(&audio, "output");
    // Nothing of this computer is in it, and what stands in for an output when
    // there is none is not one.
    let nothing = HostValue::List(Vec::new());
    assert_eq!(item(&mut outputs).await, nothing);
    assert_eq!(item(&mut stream(&audio, "inputs")).await, nothing);
    assert_eq!(item(&mut output).await, HostValue::Unit);

    let mut other = server.program();
    other.plug("one", 0.4);
    other.plug("two", 0.8);
    let volumes = [&HostValue::Float(0.4), &HostValue::Float(0.8)];
    let all = outputs.until(|all| each(all, "volume") == volumes).await;
    assert_eq!(each(&all, "id"), [&text("output:one"), &text("output:two")]);
    assert_eq!(each(&all, "name"), [&text("ONE"), &text("TWO")]);
    assert_eq!(each(&all, "kind"), [&text("virtual"), &text("virtual")]);

    // The volume, with the balance somebody gave it, and that one comes back
    // from silence.
    let write = |method, value| set(&audio, method, "output:one", HostValue::Float(value));
    write("setVolume", 0.42).await.unwrap();
    has(&mut other, "one", [0.42, 0.42]).await;
    other.set("one", &[0.6, 0.3]);
    first(&mut outputs, "volume", Some(HostValue::Float(0.6))).await;
    write("setVolume", 0.3).await.unwrap();
    has(&mut other, "one", [0.3, 0.15]).await;
    write("setVolume", 0.0).await.unwrap();
    first(&mut outputs, "volume", Some(HostValue::Float(0.0))).await;
    write("changeVolume", 0.6).await.unwrap();
    has(&mut other, "one", [0.6, 0.3]).await;

    // The one programs use, there and back.
    for wanted in ["output:two", "output:one"] {
        let chosen = call(&audio, "setDefault", vec![text(wanted)]).await;
        assert_eq!(chosen, Ok(HostValue::Unit));
        until(&mut output, "id", text(wanted)).await;
    }
    set(&audio, "setMuted", "output:one", HostValue::Bool(true))
        .await
        .unwrap();
    until(&mut output, "muted", HostValue::Bool(true)).await;
}

#[tokio::test]
async fn a_program_is_there_while_it_plays_or_records() {
    let Some(server) = Server::start("audio-programs") else {
        return;
    };
    let audio = follow(&server);
    let mut other = server.program();
    other.plug("one", 0.5);
    other.plug("two", 0.5);
    let mut outputs = stream(&audio, "outputs");
    outputs.until(|all| each(all, "id").len() == 2).await;
    let mut playing = stream(&audio, "playing");
    let mut recording = stream(&audio, "recording");
    first(&mut playing, "id", None).await;

    other.play("A song", "one");
    // The server has a new one silent for a moment, and nowhere.
    let song = playing
        .until(|all| {
            each(all, "device") == [&text("output:one")]
                && each(all, "volume") == [&HostValue::Float(0.5)]
        })
        .await;
    assert_eq!(each(&song, "title"), [&text("A song")]);
    assert_eq!(each(&song, "app"), [&text("Player")]);
    let HostValue::Str(id) = each(&song, "id")[0] else {
        panic!("no id in {song:?}");
    };
    set(&audio, "setVolume", id, HostValue::Float(0.25))
        .await
        .unwrap();
    first(&mut playing, "volume", Some(HostValue::Float(0.25))).await;
    set(&audio, "setMuted", id, HostValue::Bool(true))
        .await
        .unwrap();
    first(&mut playing, "muted", Some(HostValue::Bool(true))).await;
    set(&audio, "route", id, text("output:two")).await.unwrap();
    let two = || Some(text("output:two"));
    let song = first(&mut playing, "device", two()).await;
    assert_eq!(each(&song, "id"), [&text(id)], "it is the same one");

    // What records the sound of an output shows that output.
    other.record("one.monitor");
    let one = Some(text("output:one"));
    let take = first(&mut recording, "device", one).await;
    let HostValue::Str(id) = each(&take, "id")[0] else {
        panic!("no id in {take:?}");
    };
    set(&audio, "route", id, text("output:two")).await.unwrap();
    first(&mut recording, "device", two()).await;

    drop(other);
    first(&mut playing, "id", None).await;
    first(&mut recording, "id", None).await;
}

#[tokio::test]
async fn the_output_is_pulled_out_while_a_finger_holds_its_slider() {
    let Some(server) = Server::start("audio-held") else {
        return;
    };
    let audio = follow(&server);
    let mut other = server.program();
    let one = other.plug("one", 0.1);
    other.plug("two", 0.77);
    let mut output = stream(&audio, "output");
    let volume_is =
        |level: f64| move |output: &HostValue| *field(output, "volume") == HostValue::Float(level);
    let mut outputs = stream(&audio, "outputs");
    outputs.until(|all| each(all, "id").len() == 2).await;
    let chosen = call(&audio, "setDefault", vec![text("output:one")]).await;
    assert_eq!(chosen, Ok(HostValue::Unit));
    output.until(volume_is(0.1)).await;

    // The finger moves on through it all, and no call ends otherwise than well
    // or with the output having gone.
    let mut calls = JoinSet::new();
    let mut shown = 0.1;
    let mut pulled = false;
    let mut left = 0;
    for step in 1..=400_u32 {
        let wanted = 0.1 + f64::from(step) / 1_000.0;
        let audio = Audio {
            shared: std::sync::Arc::clone(&audio.shared),
        };
        calls.spawn(async move {
            set(&audio, "setVolume", "output:one", HostValue::Float(wanted)).await
        });
        if step == 200 {
            other.pull(one);
            pulled = true;
        }
        // What is shown goes up with the finger, or is the other output as it
        // was. It is never nothing, and never the first one again.
        while left == 0 && (shown - wanted).abs() > 1e-9 {
            let next = item(&mut output).await;
            if *field(&next, "id") == text("output:two") {
                assert!(pulled);
                assert_eq!(*field(&next, "volume"), HostValue::Float(0.77));
                left = step;
            } else {
                assert_eq!(*field(&next, "id"), text("output:one"), "{step}");
                assert!(volume(&next) > shown, "{next:?} after {shown}");
                shown = volume(&next);
            }
        }
    }
    println!("pulled out at 200, the other one shown at {left}");
    assert!(left >= 200);
    while let Some(ended) = calls.join_next().await {
        let ended = ended.unwrap();
        assert!(ended == Ok(()) || ended == Err("gone".into()), "{ended:?}");
    }
    has(&mut other, "two", [0.77, 0.77]).await;

    // It is plugged in again, and is the same one.
    other.plug("one", 0.3);
    outputs
        .until(|all| each(all, "id").contains(&&text("output:one")))
        .await;
    let answer = set(&audio, "setVolume", "output:one", HostValue::Float(0.35)).await;
    assert_eq!(answer, Ok(()));
}

#[tokio::test]
async fn a_real_server_is_found_again_when_it_is_started_again() {
    let Some(mut server) = Server::start("audio-again") else {
        return;
    };
    let audio = follow(&server);
    let mut status = stream(&audio, "status");
    until(&mut status, "state", text("ready")).await;
    for _ in 0..2 {
        server.stop();
        until(&mut status, "state", text("missing")).await;
        server.run();
        until(&mut status, "state", text("ready")).await;
        server.program().plug("one", 0.5);
        let mut output = stream(&audio, "output");
        until(&mut output, "id", text("output:one")).await;
    }
}
