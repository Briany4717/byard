//! What is left of what a program sends (RFC-0083 §13).

use super::*;

fn dict(entries: Vec<(&str, Value)>) -> Value {
    Value::record(entries)
}

fn notify(hints: Value, actions: &[&str]) -> Vec<Value> {
    vec![
        "Mail".into(),
        0u32.into(),
        "mail".into(),
        "Title".into(),
        "Body".into(),
        Value::texts(actions.iter().map(|text| &**text)),
        hints,
        (-1i32).into(),
    ]
}

fn sent(arguments: Vec<Value>) -> Arrived {
    match read(":1.7", arguments, "2026-12-22T14:30:05".into()) {
        Ok(arrived) => arrived,
        Err(fault) => panic!("{fault:?}"),
    }
}

fn hinted(entries: Vec<(&str, Value)>) -> Arrived {
    sent(notify(dict(entries), &[]))
}

fn acting(actions: &[&str]) -> Card {
    sent(notify(dict(Vec::new()), actions)).card
}

/// What `Image` is given for the picture.
fn image(arrived: Arrived) -> Option<String> {
    arrived.looks.look().image().map(String::from)
}

fn picture(size: [i32; 3], alpha: bool, last: [i32; 2], len: usize) -> Value {
    Value::Struct(vec![
        size[0].into(),
        size[1].into(),
        size[2].into(),
        alpha.into(),
        last[0].into(),
        last[1].into(),
        Value::Bytes(vec![9; len]),
    ])
}

#[test]
fn a_call_that_is_not_the_one_of_the_specification_is_refused() {
    assert!(read("", Vec::new(), String::new()).is_err());
    for at in 0..8 {
        let mut arguments = notify(dict(Vec::new()), &[]);
        arguments[at] = 0.5.into();
        assert!(read("", arguments, String::new()).is_err(), "{at}");
    }
    let mut more = notify(dict(Vec::new()), &[]);
    more.push(true.into());
    assert!(read("", more, String::new()).is_err());
}

#[test]
fn a_plain_one_has_what_it_said_and_nothing_else() {
    let arrived = sent(notify(dict(Vec::new()), &[]));
    assert_eq!(arrived.replaces, 0);
    assert_eq!(arrived.tag, None);
    assert_eq!(arrived.lasting, Lasting::Unsaid);
    assert!(!arrived.transient);
    let card = arrived.card;
    assert_eq!(&*card.sender, ":1.7");
    assert_eq!((card.app.as_str(), card.app_id), ("Mail", None));
    assert_eq!(
        (card.summary.as_str(), card.body.as_str()),
        ("Title", "Body")
    );
    assert_eq!(
        (card.urgency, card.category.as_str()),
        (Urgency::Normal, "")
    );
    assert_eq!((card.progress, card.reply), (None, None));
    assert!(card.actions.is_empty() && !card.default && !card.resident);
    assert_eq!(arrived.looks.known().icon(), "icon:mail");
}

#[test]
fn how_long_it_lasts_is_what_its_sender_said() {
    for (time, lasting) in [
        (-1, Lasting::Unsaid),
        (-7, Lasting::Unsaid),
        (0, Lasting::Always),
        (1_500, Lasting::For(Duration::from_millis(1_500))),
    ] {
        let mut arguments = notify(dict(Vec::new()), &[]);
        arguments[7] = time.into();
        assert_eq!(sent(arguments).lasting, lasting, "{time}");
    }
}

#[test]
fn the_hints_are_read_in_the_types_programs_send_them_in() {
    let arrived = hinted(vec![
        ("urgency", 2u8.into()),
        ("transient", true.into()),
        ("resident", 1i32.into()),
        ("category", "email.arrived".into()),
        ("desktop-entry", "org.example.Mail.desktop".into()),
        ("value", 40i32.into()),
        ("x-canonical-private-synchronous", "volume".into()),
        ("nobody-knows-this", Value::texts(["x"])),
    ]);
    assert!(arrived.transient && arrived.card.resident);
    assert_eq!(arrived.tag.as_deref(), Some("volume"));
    assert_eq!(arrived.card.urgency, Urgency::Critical);
    assert_eq!(arrived.card.category, "email.arrived");
    assert_eq!(arrived.card.app_id.as_deref(), Some("org.example.Mail"));
    assert_eq!(arrived.card.progress, Some(0.4));

    // One of another type says nothing, and the others are read all the same.
    let arrived = hinted(vec![
        ("urgency", "high".into()),
        ("transient", "yes".into()),
        ("value", "half".into()),
        ("desktop-entry", 7i32.into()),
        ("resident", true.into()),
    ]);
    assert!(!arrived.transient && arrived.card.resident);
    assert_eq!(arrived.card.urgency, Urgency::Normal);
    assert_eq!((arrived.card.progress, arrived.card.app_id), (None, None));

    for (value, progress) in [
        (Value::from(250i32), Some(1.0)),
        (Value::from(-3i32), Some(0.0)),
        (Value::from(12.5), Some(0.125)),
        (Value::from(f64::NAN), None),
        (Value::from(f64::INFINITY), None),
    ] {
        assert_eq!(hinted(vec![("value", value)]).card.progress, progress);
    }
}

#[test]
fn a_program_with_no_name_has_the_one_of_its_desktop_file() {
    let mut arguments = notify(
        dict(vec![("desktop-entry", "org.example.Mail".into())]),
        &[],
    );
    arguments[0] = "".into();
    arguments[2] = "".into();
    let arrived = sent(arguments);
    assert_eq!(arrived.card.app, "org.example.Mail");
    assert_eq!(arrived.looks.known().icon(), "icon:org.example.Mail");
}

#[test]
fn the_default_action_and_the_answer_are_no_buttons() {
    let card = acting(&[
        "default",
        "Open",
        "archive",
        "Archive",
        "inline-reply",
        "Reply…",
        "archive",
        "Again",
        "half",
    ]);
    assert!(card.default);
    assert_eq!(card.reply.as_deref(), Some("Reply…"));
    let buttons: Vec<_> = card.actions.iter().map(|a| (&*a.id, &*a.label)).collect();
    assert_eq!(buttons, [("archive", "Archive")]);
    assert_eq!(card.actions[0].icon, None);

    // What the field says is its own hint, and is nothing without a field.
    let words = || ("x-kde-reply-placeholder-text", Value::from("Say something"));
    let card = sent(notify(dict(vec![words()]), &["inline-reply", "Reply"])).card;
    assert_eq!(card.reply.as_deref(), Some("Say something"));
    assert_eq!(hinted(vec![words()]).card.reply, None);
}

#[test]
fn an_action_has_an_icon_when_its_program_says_that_keys_are_icons() {
    let actions = ["media-skip-forward", "Next", "../../x", "Odd"];
    let card = sent(notify(dict(vec![("action-icons", true.into())]), &actions)).card;
    let icons: Vec<_> = card.actions.iter().map(|a| a.icon.as_deref()).collect();
    assert_eq!(icons, [Some("icon:media-skip-forward"), None]);
}

#[test]
fn what_is_too_much_is_cut_or_left_out() {
    let long = "é".repeat(5_000);
    let mut arguments = notify(
        dict(vec![
            ("category", long.as_str().into()),
            ("desktop-entry", long.as_str().into()),
            ("x-dunst-stack-tag", long.as_str().into()),
        ]),
        &[],
    );
    for at in [0, 2, 3, 4] {
        arguments[at] = long.as_str().into();
    }
    let keys: Vec<String> = (0..40).map(|n| n.to_string()).collect();
    let mut actions = vec![long.as_str(), "too long a key"];
    for key in &keys {
        actions.extend([key.as_str(), long.as_str()]);
    }
    arguments[5] = Value::texts(actions);
    let arrived = sent(arguments);
    let count = |text: &str| text.chars().count();
    let card = &arrived.card;
    for text in [&card.app, &card.summary, &card.category] {
        assert_eq!(count(text), LINE);
        assert!(text.ends_with('…'));
    }
    assert_eq!(count(card.app_id.as_deref().unwrap()), LINE);
    assert_eq!(count(&card.body), BODY);
    assert_eq!(card.actions.len(), ACTIONS);
    assert_eq!(
        card.actions[0].id, "0",
        "the key that is too long is not one"
    );
    assert_eq!(count(&card.actions[15].label), LINE);
    assert_eq!(arrived.tag, None);
    assert_eq!(arrived.looks.known().icon(), "", "nor is it an icon");
}

#[test]
fn what_programs_write_for_other_servers_does_not_reach_the_view() {
    let mut arguments = notify(dict(Vec::new()), &["a", "Op\u{202e}en"]);
    arguments[0] = "Ma\u{202e}il\n".into();
    // The specification has markup in the body and nowhere else.
    arguments[3] = "Vec<b>\nis &amp;".into();
    arguments[4] = "<a href=\"https://x\">One</a> &amp;\n<script>two</script>".into();
    let card = sent(arguments).card;
    assert_eq!(card.app, "Mail");
    assert_eq!(card.summary, "Vec<b> is &amp;");
    assert_eq!(card.body, "One &\n<script>two</script>");
    assert_eq!(card.actions[0].label, "Open");
}

#[test]
fn pictures_are_tried_in_the_order_of_the_specification() {
    let scratch = crate::paths::tests::Scratch::new("message-pictures");
    let file = scratch.file("a.svg", "<svg xmlns=\"http://www.w3.org/2000/svg\"/>");
    let good = || picture([2, 2, 8], true, [8, 4], 16);
    let bad = || picture([2, 2, 8], true, [8, 4], 15);
    let path = || Value::from(file.to_str().unwrap());

    let all = hinted(vec![
        ("icon_data", picture([1, 1, 4], true, [8, 4], 4)),
        ("image-path", path()),
        ("image-data", good()),
    ]);
    let data = image(all).unwrap();
    assert!(data.starts_with("picture:"));
    // Under the names of the versions before.
    assert_eq!(image(hinted(vec![("image_data", good())])), Some(data));

    let second = image(hinted(vec![
        ("image-data", bad()),
        ("image_path", path()),
        ("icon_data", good()),
    ]));
    assert!(second.unwrap().starts_with("icon:file:"));
    let last = image(hinted(vec![
        ("image-path", "/nowhere.png".into()),
        ("icon_data", good()),
    ]));
    assert!(last.unwrap().starts_with("picture:"));
    assert_eq!(
        image(hinted(vec![("image-path", "avatar-default".into())])).as_deref(),
        Some("icon:avatar-default")
    );
}

#[test]
fn a_picture_that_does_not_agree_with_itself_is_not_kept() {
    for (size, alpha, last, len) in [
        ([2, 2, 8], true, [8, 4], 15),
        ([2, 2, 8], true, [8, 3], 16),
        ([2, 2, 8], false, [8, 4], 16),
        ([2, 2, 8], true, [16, 4], 16),
        ([-2, 2, 8], true, [8, 4], 16),
        ([2, 2, 0], true, [8, 4], 16),
        ([i32::MAX, i32::MAX, i32::MAX], true, [8, 4], 16),
        ([1_025, 1, 4_100], true, [8, 4], 4_100),
    ] {
        let arrived = hinted(vec![("image-data", picture(size, alpha, last, len))]);
        assert_eq!(arrived.looks.bytes(), 0, "{size:?} {alpha} {last:?} {len}");
    }
    let three = hinted(vec![("image-data", picture([1, 1, 3], false, [8, 3], 3))]);
    assert_eq!(three.looks.bytes(), 3);
}
