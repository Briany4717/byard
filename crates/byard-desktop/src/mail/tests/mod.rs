use byard_core::bridge::HostValue;

use super::letter::{Coding, Decoder};
use super::*;
use crate::paths::tests::Scratch;
use crate::testing::{Items, call, field, open, soon, text};

mod server;

use server::{Held, Server};

/// A service with one account and three letters, whose server goes on for as
/// long as the test does.
#[cfg(target_os = "linux")]
pub(crate) async fn served(file: &Path) -> Mail {
    let server = Server::start(some(3)).await;
    std::fs::write(file, account(&server, "")).unwrap();
    std::mem::forget(server);
    Mail::at(Ok(file.into()), None)
}

/// The service with one account, on `server`.
fn mail(scratch: &Scratch, server: &Server, more: &str) -> Mail {
    let file = scratch.file("mail.toml", &account(server, more));
    Mail::at(Ok(file), Some(scratch.0.join("in")))
}

fn account(server: &Server, more: &str) -> String {
    format!(
        r#"
[[account]]
name = "Home"
address = "ana@example.com"
server = "127.0.0.1"
port = {}
tls = false
password = ["sh", "-c", "echo secret"]
{more}
"#,
        server.port
    )
}

fn list(value: &HostValue) -> &[HostValue] {
    match value {
        HostValue::List(list) => list,
        other => panic!("{other:?}"),
    }
}

fn subjects(inbox: &HostValue) -> Vec<String> {
    let subject = |item| match field(item, "subject") {
        HostValue::Str(subject) => String::from(subject.as_str()),
        other => panic!("{other:?}"),
    };
    list(inbox).iter().map(subject).collect()
}

/// The inbox once its letters are `wanted`.
async fn shows(inbox: &mut Items, wanted: &[&str]) -> HostValue {
    inbox.until(|value| subjects(value) == wanted).await
}

fn letter(uid: u32) -> HostValue {
    text(&format!("Home/9/{uid}"))
}

fn some(count: u32) -> Vec<Held> {
    let one = |uid| Held::plain(uid, "Luis <luis@example.com>", &format!("n{uid}"), "hello");
    (1..=count).map(one).collect()
}

#[tokio::test]
async fn the_inbox_is_shown_and_followed() {
    let scratch = Scratch::new("mail-follow");
    let mut letters = some(2);
    letters[0].flags.push("\\Seen".into());
    let server = Server::start(letters).await;
    let mail = mail(&scratch, &server, "");
    let mut inbox = open(&mail, "inbox", vec![]);
    let mut accounts = open(&mail, "accounts", vec![]);

    let now = shows(&mut inbox, &["n2", "n1"]).await;
    let [newest, oldest] = list(&now) else {
        panic!("{now:?}");
    };
    assert_eq!(field(newest, "from"), &text("Luis"));
    assert_eq!(field(newest, "address"), &text("luis@example.com"));
    assert_eq!(field(newest, "unread"), &HostValue::Bool(true));
    assert_eq!(field(oldest, "unread"), &HostValue::Bool(false));
    let one_unread = |now: &HostValue| field(&list(now)[0], "unread") == &HostValue::Int(1);
    accounts.until(one_unread).await;

    // One arrives, another is taken out elsewhere, and nobody asked.
    let mut arrivals = open(&mail, "arrivals", vec![]);
    let subject = "=?utf-8?B?wqFIb2xhIQ==?= 2";
    server.deliver(Held::plain(3, "bot@example.com", subject, "hi"));
    let arrived = soon("it arrives", arrivals.next()).await.unwrap().unwrap();
    assert_eq!(field(&arrived, "subject"), &text("¡Hola! 2"));
    assert_eq!(field(&arrived, "from"), &text("bot@example.com"));
    shows(&mut inbox, &["¡Hola! 2", "n2", "n1"]).await;
    server.remove(2);
    shows(&mut inbox, &["¡Hola! 2", "n1"]).await;

    call(&mail, "markRead", vec![letter(3), HostValue::Bool(true)])
        .await
        .unwrap();
    let read = |now: &HostValue| field(&list(now)[0], "unread") == &HostValue::Bool(false);
    inbox.until(read).await;
    let none_unread = |now: &HostValue| field(&list(now)[0], "unread") == &HostValue::Int(0);
    accounts.until(none_unread).await;
}

#[tokio::test]
async fn of_a_large_inbox_the_newest_are_kept() {
    let scratch = Scratch::new("mail-large");
    let server = Server::start(some(250)).await;
    let mail = mail(&scratch, &server, "");
    let mut inbox = open(&mail, "inbox", vec![]);
    let newest = |from: u32, to: u32| -> Vec<String> {
        (from..=to).rev().map(|uid| format!("n{uid}")).collect()
    };
    let first = inbox.until(|now| !list(now).is_empty()).await;
    assert_eq!(subjects(&first), newest(151, 250));
    assert_eq!(server.asked("FETCH 151:250"), 1);

    // One that goes leaves room for an older one, and one that comes takes it.
    server.remove(200);
    let now = inbox
        .until(|now| subjects(now).last().is_some_and(|last| last == "n150"))
        .await;
    assert_eq!(list(&now).len(), 100);
    server.deliver(some(251).remove(250));
    let now = inbox.until(|now| subjects(now)[0] == "n251").await;
    assert_eq!(list(&now).len(), 100);
    assert_eq!(subjects(&now)[99], "n151");
}

#[tokio::test]
async fn a_letter_is_read_by_its_pieces_and_its_files_are_saved() {
    let scratch = Scratch::new("mail-read");
    let mut held = Held::plain(1, "Luis <luis@example.com>", "Bill", "");
    held.head = held
        .head
        .replace("\r\n\r\n", "\r\nCc: Eva <eva@example.com>\r\n\r\n");
    held.structure = concat!(
        "((\"TEXT\" \"PLAIN\" (\"CHARSET\" \"iso-8859-1\") NIL NIL \"QUOTED-PRINTABLE\" 30 2)",
        "(\"TEXT\" \"HTML\" (\"CHARSET\" \"utf-8\") NIL NIL \"7BIT\" 30 2 NIL NIL) \"ALTERNATIVE\")",
        "(\"APPLICATION\" \"PDF\" (\"NAME\" \"x\") NIL NIL \"BASE64\" 12 NIL ",
        "(\"ATTACHMENT\" (\"FILENAME*\" \"utf-8''a%C3%B1o.pdf\")) NIL) \"MIXED\"",
    )
    .into();
    held.structure = format!("({})", held.structure);
    held.pieces = vec![
        ("1.1", b"Ma=F1ana a las 9=\r\n, =BFs=ED?\r\n".to_vec()),
        ("1.2", b"<p>no</p>".to_vec()),
        ("2", b"aGVs\r\nbG8=\r\n".to_vec()),
    ];
    let server = Server::start(vec![held]).await;
    let mail = mail(&scratch, &server, "");

    // Nothing else reads the inbox: the call is enough.
    let read = call(&mail, "read", vec![letter(1)]).await.unwrap();
    assert_eq!(field(&read, "text"), &text("Mañana a las 9, ¿sí?"));
    assert_eq!(field(&read, "subject"), &text("Bill"));
    assert_eq!(list(field(&read, "cc")), [text("Eva <eva@example.com>")]);
    let [file] = list(field(&read, "files")) else {
        panic!("{read:?}");
    };
    assert_eq!(field(file, "name"), &text("año.pdf"));
    assert_eq!(field(file, "id"), &text("2"));
    assert_eq!(server.asked("PEEK[1.2]"), 0, "the page was not needed");
    assert_eq!(server.asked("PEEK[2]"), 0, "nobody asked for the file");

    let saved = call(&mail, "save", vec![letter(1), text("2")]).await;
    let path = scratch.0.join("in/año.pdf");
    assert_eq!(saved.unwrap(), text(&path.to_string_lossy()));
    assert_eq!(std::fs::read(path).unwrap(), b"hello");
    let words = call(&mail, "save", vec![letter(1), text("1.1")]).await;
    assert_eq!(field(&words.unwrap_err(), "kind"), &text("gone"));

    let gone = call(&mail, "read", vec![letter(5)]).await.unwrap_err();
    assert_eq!(field(&gone, "kind"), &text("gone"));
    let other = call(&mail, "read", vec![text("Home/8/1")]).await;
    assert_eq!(field(&other.unwrap_err(), "kind"), &text("gone"));
    let nobody = call(&mail, "read", vec![text("Work/8/1")]).await;
    assert_eq!(field(&nobody.unwrap_err(), "kind"), &text("refused"));
}

#[tokio::test]
async fn a_letter_leaves_the_inbox_for_the_folder_the_server_names() {
    let scratch = Scratch::new("mail-move");
    let server = Server::start(some(3)).await;
    let mail = mail(&scratch, &server, "");
    let mut inbox = open(&mail, "inbox", vec![]);
    shows(&mut inbox, &["n3", "n2", "n1"]).await;
    call(&mail, "archive", vec![letter(2)]).await.unwrap();
    shows(&mut inbox, &["n3", "n1"]).await;
    call(&mail, "trash", vec![letter(3)]).await.unwrap();
    shows(&mut inbox, &["n1"]).await;
    let all = "\"[Gmail]/All Mail\"";
    assert_eq!(
        server.inbox().moved,
        [(2, all.into()), (3, "\"Bin\"".into())]
    );
    assert_eq!(server.asked("LIST"), 1, "the folders are asked for once");
}

#[tokio::test]
async fn a_server_that_can_do_less_is_enough() {
    let scratch = Scratch::new("mail-less");
    let server = Server::start(some(2)).await;
    server.inbox().can = "IMAP4rev1 IDLE UIDPLUS";
    let mail = mail(&scratch, &server, "oauth = true");
    let mut inbox = open(&mail, "inbox", vec![]);
    shows(&mut inbox, &["n2", "n1"]).await;
    call(&mail, "trash", vec![letter(1)]).await.unwrap();
    shows(&mut inbox, &["n2"]).await;
    assert_eq!(server.asked("UID EXPUNGE 1"), 1);
    assert_eq!(server.asked("SEARCH UNSEEN"), 2);
}

#[tokio::test]
async fn who_is_not_let_in_is_told_why_and_tries_again_when_asked() {
    let scratch = Scratch::new("mail-refused");
    let server = Server::start(some(1)).await;
    server.inbox().password = "another";
    let mail = mail(&scratch, &server, "");
    let mut accounts = open(&mail, "accounts", vec![]);
    let is = |now: &HostValue, state: &str| {
        list(now)
            .first()
            .is_some_and(|one| field(field(one, "status"), "state") == &text(state))
    };
    let now = accounts.until(|now| is(now, "denied")).await;
    let status = field(&list(&now)[0], "status");
    assert_eq!(field(status, "message"), &text("Wrong password"));
    let refused = call(&mail, "read", vec![letter(1)]).await.unwrap_err();
    assert_eq!(field(&refused, "message"), &text("Wrong password"));

    server.inbox().password = "secret";
    call(&mail, "retry", vec![]).await.unwrap();
    accounts.until(|now| is(now, "ready")).await;
    assert_eq!(server.asked("AUTHENTICATE"), 2);
}

#[tokio::test]
async fn the_accounts_are_followed_as_they_are_written() {
    let scratch = Scratch::new("mail-accounts");
    let file = scratch.0.join("byard/mail.toml");
    let mail = Mail::at(Ok(file), None);
    let mut status = open(&mail, "status", vec![]);
    let missing = status.next().await.unwrap().unwrap();
    assert_eq!(field(&missing, "state"), &text("missing"));
    scratch.file("byard/mail.toml", "[[account]]\nname = 3");
    let wrong = |now: &HostValue| field(now, "state") == &text("denied");
    status.until(wrong).await;
    scratch.file("byard/mail.toml", "");
    let ready = |now: &HostValue| field(now, "state") == &text("ready");
    status.until(ready).await;
}

#[test]
fn a_file_is_read_however_it_is_cut() {
    let whole = |coding, text: &[u8], cut: usize| {
        let (mut decoder, mut bytes) = (Decoder::new(coding), Vec::new());
        for some in text.chunks(cut) {
            decoder.take(some, &mut bytes);
        }
        decoder.end(&mut bytes);
        bytes
    };
    for size in 0..40_u8 {
        let bytes: Vec<u8> = (0..size).map(|byte| byte.wrapping_mul(37)).collect();
        let sent = letter::base64(&bytes);
        for cut in 1..6 {
            assert_eq!(whole(Coding::Base64, sent.as_bytes(), cut), bytes);
        }
    }
    for cut in 1..6 {
        let sent = b"a=3D=F1=\r\nb=c=zz=\n.";
        assert_eq!(
            whole(Coding::Quoted, sent, cut),
            b"a=\xf1b=c=zz.",
            "cut by {cut}"
        );
    }
}
