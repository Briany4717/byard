//! The service against a server of the test's own, as a view sees it.

use std::path::Path;
use std::time::Duration;

use byard_core::bridge::HostValue;
use pulseaudio::protocol::{
    PulseError, SubscriptionEventFacility as Facility, SubscriptionEventType as Event,
};
use tokio::io::AsyncWriteExt as _;
use tokio::net::UnixListener;
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::Audio;
use super::system::Place;
use crate::paths::tests::Scratch;
use crate::shared::LINGER;
use crate::testing::{Items, call, field, kind, open, soon, text};

pub(crate) mod fake;
mod held;
mod pipewire;
mod real;

use fake::{Fake, State};

/// The service, with its server at `native` in `scratch`.
pub(crate) fn audio(dir: &Path) -> Audio {
    Audio::of(Place::Socket(dir.join("native")))
}

fn with_two_outputs(name: &str) -> (Scratch, Fake, Audio) {
    let scratch = Scratch::new(name);
    let fake = Fake::two_outputs(&scratch.0.join("native"));
    let audio = audio(&scratch.0);
    (scratch, fake, audio)
}

fn stream(audio: &Audio, name: &str) -> Items {
    open(audio, name, Vec::new())
}

async fn item(items: &mut Items) -> HostValue {
    items.next().await.unwrap().unwrap()
}

/// The next item with `name` being `value`.
async fn until(items: &mut Items, name: &str, value: HostValue) -> HostValue {
    items.until(|item| *field(item, name) == value).await
}

fn volume(device: &HostValue) -> f64 {
    match field(device, "volume") {
        HostValue::Float(volume) => *volume,
        other => panic!("no volume but {other:?}"),
    }
}

/// `name` of each of a list.
fn each<'a>(list: &'a HostValue, name: &str) -> Vec<&'a HostValue> {
    match list {
        HostValue::List(list) => list.iter().map(|one| field(one, name)).collect(),
        other => panic!("no list but {other:?}"),
    }
}

async fn set(audio: &Audio, method: &str, id: &str, value: HostValue) -> Result<(), String> {
    let answer = call(audio, method, vec![text(id), value]).await;
    answer.map(drop).map_err(|e| kind(&e).into())
}

#[tokio::test]
async fn it_says_what_there_is() {
    let (_scratch, fake, audio) = with_two_outputs("audio-there");
    fake.state().playing.push(fake::song(7, 2));
    fake.state().recording.push(fake::recorder(8, 1));

    let output = item(&mut stream(&audio, "output")).await;
    assert_eq!(*field(&output, "id"), text("output:one"));
    assert_eq!(*field(&output, "name"), text("ONE"));
    assert_eq!(*field(&output, "kind"), text("speakers"));
    assert_eq!(*field(&output, "volume"), HostValue::Float(0.4));
    assert_eq!(*field(&output, "muted"), HostValue::Bool(false));
    assert_eq!(*field(&output, "default"), HostValue::Bool(true));

    let input = item(&mut stream(&audio, "input")).await;
    assert_eq!(*field(&input, "id"), text("input:mic"));
    assert_eq!(*field(&input, "kind"), text("microphone"));

    let outputs = item(&mut stream(&audio, "outputs")).await;
    assert_eq!(
        each(&outputs, "id"),
        [&text("output:one"), &text("output:two")]
    );
    let inputs = item(&mut stream(&audio, "inputs")).await;
    assert_eq!(each(&inputs, "id"), [&text("input:mic")], "and no monitors");

    let playing = item(&mut stream(&audio, "playing")).await;
    assert_eq!(each(&playing, "id"), [&text("playing:7")]);
    assert_eq!(each(&playing, "app"), [&text("Player")]);
    assert_eq!(each(&playing, "title"), [&text("A song")]);
    assert_eq!(each(&playing, "icon"), [&text("icon:player")]);
    assert_eq!(each(&playing, "device"), [&text("output:two")]);

    // It records what an output plays, which is that output to a person.
    let recording = item(&mut stream(&audio, "recording")).await;
    assert_eq!(each(&recording, "id"), [&text("recording:8")]);
    assert_eq!(each(&recording, "device"), [&text("output:one")]);

    let status = item(&mut stream(&audio, "status")).await;
    assert_eq!(*field(&status, "state"), text("ready"));
    assert_eq!(fake.state().connections, 1, "one for all of them");
}

/// A finger that moves over a slider a thousand times, whose volume is shown as
/// it goes, against a server that takes `slow` to answer, and `late` more to do
/// it.
async fn drag(slow: Duration, late: Duration) {
    let (_scratch, fake, audio) = with_two_outputs(&format!("audio-drag-{slow:?}-{late:?}"));
    {
        let mut state = fake.state();
        state.slow = slow;
        state.late = late;
    }
    let mut output = stream(&audio, "output");
    assert!((volume(&item(&mut output).await) - 0.4).abs() < 1e-9);
    let mut calls = JoinSet::new();
    let mut shown = 0.4;
    for step in 1..=1_000_u32 {
        let wanted = 0.4 + f64::from(step) / 1_000.0;
        let audio = Audio {
            shared: std::sync::Arc::clone(&audio.shared),
        };
        calls.spawn(async move {
            set(&audio, "setVolume", "output:one", HostValue::Float(wanted)).await
        });
        // Every value on the way is newer than the one before it, up to the
        // one that was just asked for.
        while (shown - wanted).abs() > 1e-9 {
            let next = volume(&item(&mut output).await);
            assert!(next > shown, "{next} after {shown}, {slow:?} {late:?}");
            assert!(next < wanted + 1e-9);
            shown = next;
        }
    }
    while let Some(ended) = calls.join_next().await {
        assert_eq!(ended.unwrap(), Ok(()), "{slow:?} {late:?}");
    }
    {
        let state = fake.state();
        let last = state.volumes.last().unwrap();
        assert!((last - 1.4).abs() < 1e-4, "the last one is right: {last}");
        assert_eq!(state.unanswered, 1, "one is on its way");
        println!("{slow:?} {late:?}: {} written", state.volumes.len());
    }
    // It settled, and nothing older came. What is said next is another thing.
    tokio::time::sleep(super::system::SETTLE + late).await;
    fake.change(Facility::Sink, Event::Changed, 1, |state| {
        state.sinks[0].cvolume = fake::volume(&[0.2, 0.2]);
    });
    let next = volume(&item(&mut output).await);
    assert!((next - 0.2).abs() < 1e-9, "{next}");
}

#[tokio::test]
async fn a_held_slider_shows_nothing_older_and_the_last_volume_is_right() {
    let ms = Duration::from_millis;
    tokio::join!(
        drag(ms(0), ms(0)),
        drag(ms(5), ms(0)),
        drag(ms(50), ms(0)),
        drag(ms(0), ms(5)),
        drag(ms(0), ms(50)),
        drag(ms(5), ms(50)),
        drag(ms(50), ms(50)),
    );
}

#[tokio::test]
async fn steps_add_up_and_stop_at_the_ends() {
    let (_scratch, fake, audio) = with_two_outputs("audio-steps");
    fake.state().slow = Duration::from_millis(5);
    let mut output = stream(&audio, "output");
    item(&mut output).await;
    let up = || set(&audio, "changeVolume", "output:one", HostValue::Float(0.05));
    let all = tokio::join!(up(), up(), up(), up());
    assert_eq!(all, (Ok(()), Ok(()), Ok(()), Ok(())));
    until(&mut output, "volume", HostValue::Float(0.6)).await;
    assert!((fake.state().volumes.last().unwrap() - 0.6).abs() < 1e-4);

    for (by, end) in [(9.0, 1.5), (-9.0, 0.0)] {
        set(&audio, "changeVolume", "output:one", HostValue::Float(by))
            .await
            .unwrap();
        until(&mut output, "volume", HostValue::Float(end)).await;
    }
    let none = set(
        &audio,
        "setVolume",
        "output:one",
        HostValue::Float(f64::NAN),
    )
    .await;
    assert_eq!(none, Err("refused".into()));
}

#[tokio::test]
async fn it_changes_what_it_is_asked_to() {
    let (_scratch, fake, audio) = with_two_outputs("audio-change");
    fake.state().playing.push(fake::song(7, 1));
    fake.state().recording.push(fake::recorder(8, 3));

    let mut outputs = stream(&audio, "outputs");
    item(&mut outputs).await;
    set(&audio, "setMuted", "output:two", HostValue::Bool(true))
        .await
        .unwrap();
    let muted = [&HostValue::Bool(false), &HostValue::Bool(true)];
    outputs.until(|all| each(all, "muted") == muted).await;
    assert!(fake.state().sinks[1].muted);

    let mut output = stream(&audio, "output");
    until(&mut output, "id", text("output:one")).await;
    let chosen = call(&audio, "setDefault", vec![text("output:two")]).await;
    assert_eq!(chosen, Ok(HostValue::Unit));
    until(&mut output, "id", text("output:two")).await;
    assert_eq!(fake.state().default_sink.as_c_str(), c"two");

    let mut playing = stream(&audio, "playing");
    item(&mut playing).await;
    set(&audio, "route", "playing:7", text("output:two"))
        .await
        .unwrap();
    playing
        .until(|all| each(all, "device") == [&text("output:two")])
        .await;
    assert_eq!(fake.state().playing[0].sink_index, 2);

    // What an output plays is recorded from the input that repeats it.
    let mut recording = stream(&audio, "recording");
    item(&mut recording).await;
    set(&audio, "route", "recording:8", text("output:two"))
        .await
        .unwrap();
    recording
        .until(|all| each(all, "device") == [&text("output:two")])
        .await;
    assert_eq!(fake.state().recording[0].source_index, 2);

    for (method, id, value) in [
        ("route", "playing:7", text("input:mic")),
        ("route", "output:one", text("output:two")),
    ] {
        assert_eq!(set(&audio, method, id, value).await, Err("refused".into()));
    }
    let stream = call(&audio, "setDefault", vec![text("playing:7")]).await;
    assert_eq!(kind(&stream.unwrap_err()), "refused");
    let nobody = set(&audio, "setMuted", "output:three", HostValue::Bool(true)).await;
    assert_eq!(nobody, Err("gone".into()));
}

#[tokio::test]
async fn a_refused_write_goes_back_to_what_is_so() {
    let (_scratch, fake, audio) = with_two_outputs("audio-refuse");
    fake.state().refuse = Some(PulseError::AccessDenied);
    let mut output = stream(&audio, "output");
    until(&mut output, "volume", HostValue::Float(0.4)).await;
    fake.state().slow = Duration::from_millis(50);
    let shown = async {
        until(&mut output, "volume", HostValue::Float(0.9)).await;
        until(&mut output, "volume", HostValue::Float(0.4)).await;
    };
    let write = set(&audio, "setVolume", "output:one", HostValue::Float(0.9));
    let (answer, ()) = tokio::join!(write, shown);
    assert_eq!(answer, Err("denied".into()));
}

#[tokio::test]
async fn an_output_that_is_pulled_out_leaves_no_gap() {
    let (_scratch, fake, audio) = with_two_outputs("audio-pull");
    fake.state().slow = Duration::from_millis(5);
    let mut output = stream(&audio, "output");
    until(&mut output, "id", text("output:one")).await;
    let write = |value| set(&audio, "setVolume", "output:one", HostValue::Float(value));
    let pulled = async {
        // While the first is on its way and the last waits.
        output.until(|output| volume(output) > 0.6).await;
        fake.unplug(1);
        // The server takes a moment to say which one is used now.
        fake.choose("@DEFAULT_SINK@");
        let mut outputs = stream(&audio, "outputs");
        outputs
            .until(|all| each(all, "id") == [&text("output:two")])
            .await;
        fake.choose("two");
        // Not once nothing: from the one to the other.
        loop {
            let next = item(&mut output).await;
            if *field(&next, "id") == text("output:two") {
                assert!((volume(&next) - 0.8).abs() < 1e-9);
                break;
            }
            assert_eq!(*field(&next, "id"), text("output:one"));
        }
    };
    let (first, second, third, ()) = tokio::join!(write(0.5), write(0.6), write(0.7), pulled);
    assert_eq!(second, Ok(()));
    let gone = || Err("gone".into());
    assert!(first == Ok(()) || first == gone(), "{first:?}");
    assert_eq!(third, gone());
    assert_eq!(write(0.2).await, gone());

    // The same one comes back with another number, and has its name.
    fake.change(Facility::Sink, Event::New, 9, |state| {
        state.sinks.push(fake::sink(9, "one", 0.3));
    });
    let mut outputs = stream(&audio, "outputs");
    outputs
        .until(|all| each(all, "id") == [&text("output:two"), &text("output:one")])
        .await;
    assert_eq!(write(0.2).await, Ok(()));

    // With none left there is nothing to show, once it is sure.
    fake.unplug(2);
    fake.unplug(9);
    output.until(|output| *output == HostValue::Unit).await;
}

#[tokio::test]
async fn a_server_that_ends_is_missing_until_it_is_there_again() {
    let (scratch, fake, audio) = with_two_outputs("audio-restart");
    let mut status = stream(&audio, "status");
    let mut output = stream(&audio, "output");
    let mut outputs = stream(&audio, "outputs");
    until(&mut status, "state", text("ready")).await;
    until(&mut output, "id", text("output:one")).await;

    let had = fake.stop().await;
    let missing = until(&mut status, "state", text("missing")).await;
    assert_eq!(
        *field(&missing, "message"),
        text("the audio server is not running")
    );
    output.until(|output| *output == HostValue::Unit).await;
    outputs.until(|all| each(all, "id").is_empty()).await;
    let answer = set(&audio, "setVolume", "output:one", HostValue::Float(0.1)).await;
    assert_eq!(answer, Err("unavailable".into()));

    let _fake = Fake::start(&scratch.0.join("native"), had);
    until(&mut status, "state", text("ready")).await;
    until(&mut output, "id", text("output:one")).await;
    let answer = set(&audio, "setVolume", "output:one", HostValue::Float(0.1)).await;
    assert_eq!(answer, Ok(()));
}

#[tokio::test]
async fn one_that_lets_nobody_in_is_tried_again_when_its_socket_is_another() {
    use std::os::unix::fs::PermissionsExt as _;

    let (scratch, fake, audio) = with_two_outputs("audio-denied");
    let shut = std::fs::Permissions::from_mode(0o000);
    std::fs::set_permissions(&fake.socket, shut).unwrap();
    let mut status = stream(&audio, "status");
    let first = status
        .until(|status| *field(status, "state") != text("starting"))
        .await;
    if *field(&first, "state") == text("ready") {
        println!("skipped: this user may open everything");
        return;
    }
    assert_eq!(*field(&first, "state"), text("denied"));
    // It is not tried by the time, only when something changes there.
    let had = fake.stop().await;
    assert_eq!(had.connections, 0);
    let _fake = Fake::start(&scratch.0.join("native"), had);
    until(&mut status, "state", text("ready")).await;
}

#[tokio::test]
async fn a_server_that_says_nothing_is_missing_and_is_waited_for() {
    let (_scratch, fake, audio) = with_two_outputs("audio-silent");
    fake.state().silent = true;
    let mut status = stream(&audio, "status");
    let asked = Instant::now();
    let (answer, missing) = tokio::join!(
        set(&audio, "setMuted", "output:one", HostValue::Bool(true)),
        until(&mut status, "state", text("missing")),
    );
    assert!(asked.elapsed() < Duration::from_secs(4));
    assert_eq!(
        *field(&missing, "message"),
        text("the audio server does not answer")
    );
    assert!(["unavailable", "timeout"].contains(&&*answer.unwrap_err()));
    let answer = set(&audio, "setMuted", "output:one", HostValue::Bool(true)).await;
    assert_eq!(answer, Err("unavailable".into()), "and at once from then");
}

#[tokio::test]
async fn what_is_no_audio_server_is_not_asked_for_ever() {
    let scratch = Scratch::new("audio-other");
    let listener = UnixListener::bind(scratch.0.join("native")).unwrap();
    let audio = audio(&scratch.0);
    let mut status = stream(&audio, "status");
    let answering = async {
        for _ in 0..3 {
            let (mut client, _) = listener.accept().await.unwrap();
            let _ = client.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
            // Read to its end, so what was written is not thrown away.
            let _ = tokio::io::copy(&mut client, &mut tokio::io::sink()).await;
        }
    };
    let asked = Instant::now();
    let (missing, ()) = tokio::join!(
        until(&mut status, "state", text("missing")),
        soon("the third try", answering)
    );
    let HostValue::Str(why) = field(&missing, "message") else {
        panic!("no message in {missing:?}");
    };
    assert!(
        why.starts_with("the audio server is not understood"),
        "{why}"
    );
    assert!(
        asked.elapsed() >= Duration::from_millis(250),
        "less and less"
    );
}

#[tokio::test]
async fn ten_readers_are_one_connection_that_ends_after_the_last() {
    let (_scratch, fake, audio) = with_two_outputs("audio-readers");
    let mut readers: Vec<_> = (0..10).map(|_| stream(&audio, "output")).collect();
    for reader in &mut readers {
        item(reader).await;
    }
    assert_eq!(fake.state().connections, 1);
    drop(readers);
    let left = Instant::now();
    item(&mut stream(&audio, "outputs")).await;
    assert_eq!(fake.state().connections, 1, "a popup opened again");
    soon("its end", async {
        while fake.state().connected > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(left.elapsed() >= LINGER);
    item(&mut stream(&audio, "output")).await;
    assert_eq!(fake.state().connections, 2);
}

#[tokio::test]
async fn nothing_is_asked_while_nothing_changes_and_once_when_much_does() {
    let (_scratch, fake, audio) = with_two_outputs("audio-quiet");
    let mut outputs = stream(&audio, "outputs");
    item(&mut outputs).await;
    assert_eq!(fake.state().questions, 0, "all of it came with the lists");
    // A burst: what is asked is what is so when it is over, not each step.
    for step in 1..=200_u32 {
        fake.change(Facility::Sink, Event::Changed, 2, |state| {
            state.sinks[1].cvolume = fake::volume(&[f64::from(step) / 200.0]);
        });
    }
    outputs
        .until(|all| each(all, "volume")[1] == &HostValue::Float(1.0))
        .await;
    assert!(fake.state().questions <= 5, "{}", fake.state().questions);
}

#[tokio::test]
async fn it_keeps_so_many_and_no_more() {
    let scratch = Scratch::new("audio-many");
    let state = State {
        sinks: (0..300)
            .map(|n| fake::sink(n, &format!("n{n}"), 0.5))
            .collect(),
        ..State::default()
    };
    let fake = Fake::start(&scratch.0.join("native"), state);
    let audio = audio(&scratch.0);
    let mut outputs = stream(&audio, "outputs");
    assert_eq!(each(&item(&mut outputs).await, "id").len(), 256);
    // One that was left out has the place of one that goes.
    fake.unplug(0);
    outputs
        .until(|all| each(all, "id").last() == Some(&&text("output:n256")))
        .await;
}

#[tokio::test]
async fn a_server_elsewhere_is_not_supported() {
    let audio = Audio::of(Place::Unknown("the audio server is on the network"));
    let mut status = stream(&audio, "status");
    until(&mut status, "state", text("unsupported")).await;
    assert_eq!(item(&mut stream(&audio, "output")).await, HostValue::Unit);
    let answer = set(&audio, "setMuted", "output:one", HostValue::Bool(true)).await;
    assert_eq!(answer, Err("unsupported".into()));
}
