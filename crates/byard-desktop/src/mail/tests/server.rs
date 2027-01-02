//! A mail server of a test's own, which does of IMAP what the service asks.

use std::fmt::Write as _;
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;

/// A letter as the server keeps it.
pub(super) struct Held {
    pub uid: u32,
    pub flags: Vec<String>,
    pub head: String,
    pub structure: String,
    /// Its pieces, by number.
    pub pieces: Vec<(&'static str, Vec<u8>)>,
}

impl Held {
    pub fn plain(uid: u32, from: &str, subject: &str, text: &str) -> Self {
        let head = format!("From: {from}\r\nSubject: {subject}\r\nTo: ana@example.com\r\n\r\n");
        let structure = format!(
            "(\"TEXT\" \"PLAIN\" (\"CHARSET\" \"utf-8\") NIL NIL \"8BIT\" {} 1)",
            text.len()
        );
        Self {
            uid,
            flags: Vec::new(),
            head,
            structure,
            pieces: vec![("1", text.into())],
        }
    }
}

/// What the server can be told to do, and what it was asked.
pub(super) struct Inbox {
    pub letters: Vec<Held>,
    pub can: &'static str,
    pub password: &'static str,
    pub moved: Vec<(u32, String)>,
    pub orders: Vec<String>,
    /// What happened that a session that waits has to be told.
    news: Vec<String>,
}

pub(super) struct Server {
    pub port: u16,
    inbox: Arc<Mutex<Inbox>>,
    told: Arc<Notify>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Server {
    pub async fn start(letters: Vec<Held>) -> Self {
        let inbox = Arc::new(Mutex::new(Inbox {
            letters,
            can: "IMAP4rev1 SASL-IR IDLE MOVE UIDPLUS ESEARCH",
            password: "secret",
            moved: Vec::new(),
            orders: Vec::new(),
            news: Vec::new(),
        }));
        let told = Arc::new(Notify::new());
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (of, on) = (Arc::clone(&inbox), Arc::clone(&told));
        let task = tokio::spawn(async move {
            let mut all = tokio::task::JoinSet::new();
            while let Ok((stream, _)) = listener.accept().await {
                all.spawn(attend(stream, Arc::clone(&of), Arc::clone(&on)));
            }
        });
        Self {
            port,
            inbox,
            told,
            task,
        }
    }

    pub fn inbox(&self) -> MutexGuard<'_, Inbox> {
        self.inbox.lock().unwrap()
    }

    /// A letter arrives.
    pub fn deliver(&self, letter: Held) {
        let mut inbox = self.inbox();
        inbox.letters.push(letter);
        let count = inbox.letters.len();
        inbox.news.push(format!("* {count} EXISTS"));
        self.told.notify_waiters();
    }

    /// Another program takes a letter out.
    pub fn remove(&self, uid: u32) {
        let mut inbox = self.inbox();
        let news = inbox.take(uid);
        inbox.news.extend(news);
        self.told.notify_waiters();
    }

    pub fn asked(&self, what: &str) -> usize {
        let inbox = self.inbox();
        inbox.orders.iter().filter(|o| o.contains(what)).count()
    }
}

impl Inbox {
    fn take(&mut self, uid: u32) -> Option<String> {
        let at = self.letters.iter().position(|one| one.uid == uid)?;
        self.letters.remove(at);
        Some(format!("* {} EXPUNGE", at + 1))
    }

    /// What `FETCH` says of the letter at `at`.
    fn says(&self, at: usize, what: &str) -> Vec<u8> {
        let letter = &self.letters[at];
        let mut said = format!("* {} FETCH (UID {}", at + 1, letter.uid);
        if what.contains("FLAGS") {
            let _ = write!(said, " FLAGS ({})", letter.flags.join(" "));
        }
        if what.contains("INTERNALDATE") {
            let minute = letter.uid % 60;
            let _ = write!(
                said,
                " INTERNALDATE \" 1-Jan-2027 10:{minute:02}:00 +0000\""
            );
        }
        if what.contains("BODYSTRUCTURE") {
            let _ = write!(said, " BODYSTRUCTURE {}", letter.structure);
        }
        let mut said = said.into_bytes();
        let mut text = |name: &str, bytes: &[u8]| {
            said.extend_from_slice(format!(" {name} {{{}}}\r\n", bytes.len()).as_bytes());
            said.extend_from_slice(bytes);
        };
        if let Some(from) = what.find("BODY.PEEK[") {
            let asked = &what[from + 10..];
            let (section, rest) = asked.split_once(']').unwrap();
            if section.starts_with("HEADER") {
                text(&format!("BODY[{section}]"), letter.head.as_bytes());
            } else {
                let piece = letter.pieces.iter().find(|(number, _)| *number == section);
                let range = rest.trim_start_matches('<').split_once('>').unwrap().0;
                let (start, count) = range.split_once('.').unwrap();
                let bytes = &piece.unwrap().1;
                let start = start.parse::<usize>().unwrap().min(bytes.len());
                let end = (start + count.parse::<usize>().unwrap()).min(bytes.len());
                text(&format!("BODY[{section}]<{start}>"), &bytes[start..end]);
            }
        }
        said.extend_from_slice(b")\r\n");
        said
    }

    /// What is said to `order`, before its end.
    fn answer(&mut self, order: &str) -> Result<Vec<u8>, &'static str> {
        let mut said = Vec::new();
        let mut line = |line: String| {
            said.extend_from_slice(line.as_bytes());
            said.extend_from_slice(b"\r\n");
        };
        let words: Vec<&str> = order.split(' ').collect();
        match words.as_slice() {
            ["CAPABILITY"] => line(format!("* CAPABILITY {}", self.can)),
            ["SELECT", "INBOX"] => {
                line(format!("* {} EXISTS", self.letters.len()));
                line("* OK [UIDVALIDITY 9] good".into());
            }
            ["SEARCH", "RETURN", ..] => {
                let unread = self.letters.iter().filter(|l| l.flags.is_empty()).count();
                line(format!("* ESEARCH (TAG \"x\") COUNT {unread}"));
            }
            ["SEARCH", ..] => {
                let unread = self.letters.iter().zip(1..);
                let unread = unread.filter(|(l, _)| l.flags.is_empty());
                let all: Vec<_> = unread.map(|(_, n): (_, u32)| n.to_string()).collect();
                line(format!("* SEARCH {}", all.join(" ")));
            }
            ["FETCH", range, ..] => {
                let (from, to) = range.split_once(':').unwrap();
                let (from, to): (usize, usize) = (from.parse().unwrap(), to.parse().unwrap());
                for at in from..=to {
                    said.extend_from_slice(&self.says(at - 1, order));
                }
            }
            ["UID", what, uid, rest @ ..] => {
                let uid: u32 = uid.parse().unwrap();
                let Some(at) = self.letters.iter().position(|one| one.uid == uid) else {
                    return Ok(said);
                };
                match (*what, rest) {
                    ("FETCH", _) => said.extend_from_slice(&self.says(at, order)),
                    ("STORE", [how, flag]) => {
                        let flag = flag.trim_matches(['(', ')']);
                        let flags = &mut self.letters[at].flags;
                        flags.retain(|one| one != flag);
                        if how.starts_with('+') {
                            flags.push(flag.into());
                        }
                        let flags = flags.join(" ");
                        line(format!("* {} FETCH (FLAGS ({flags}))", at + 1));
                    }
                    ("COPY" | "MOVE", folder) => {
                        self.moved.push((uid, folder.join(" ")));
                        if *what == "MOVE" {
                            self.take(uid).into_iter().for_each(line);
                        }
                    }
                    ("EXPUNGE", _) => self.take(uid).into_iter().for_each(line),
                    _ => return Err("what?"),
                }
            }
            ["LIST", ..] => {
                line("* LIST (\\HasNoChildren) \"/\" INBOX".into());
                line("* LIST (\\HasNoChildren \\All) \"/\" \"[Gmail]/All Mail\"".into());
                line("* LIST (\\HasNoChildren \\Trash) \"/\" Bin".into());
            }
            ["NOOP"] => self.news.drain(..).for_each(line),
            _ => return Err("what?"),
        }
        Ok(said)
    }
}

async fn attend(stream: TcpStream, inbox: Arc<Mutex<Inbox>>, told: Arc<Notify>) {
    let (from, mut to) = stream.into_split();
    let mut lines = BufReader::new(from).lines();
    let _ = to.write_all(b"* OK ready\r\n").await;
    while let Ok(Some(line)) = lines.next_line().await {
        let (tag, order) = line.split_once(' ').unwrap();
        inbox.lock().unwrap().orders.push(order.into());
        if order == "IDLE" {
            let _ = to.write_all(b"+ idling\r\n").await;
            loop {
                let news = std::mem::take(&mut inbox.lock().unwrap().news);
                for news in news {
                    let _ = to.write_all(format!("{news}\r\n").as_bytes()).await;
                }
                tokio::select! {
                    () = told.notified() => {}
                    done = lines.next_line() => match done {
                        Ok(Some(done)) => {
                            assert_eq!(done, "DONE");
                            break;
                        }
                        _ => return,
                    },
                }
            }
            let _ = to.write_all(format!("{tag} OK done\r\n").as_bytes()).await;
            continue;
        }
        let said = match order.strip_prefix("AUTHENTICATE ") {
            Some(how) => {
                let mut words = how.split(' ').map(String::from);
                let way = words.next().unwrap();
                let secret = if let Some(secret) = words.next() {
                    secret
                } else {
                    let _ = to.write_all(b"+ \r\n").await;
                    lines.next_line().await.unwrap().unwrap()
                };
                let password = inbox.lock().unwrap().password;
                let right = match way.as_str() {
                    "PLAIN" => format!("\0ana@example.com\0{password}"),
                    _ => format!("user=ana@example.com\x01auth=Bearer {password}\x01\x01"),
                };
                if super::super::letter::base64(right.as_bytes()) == secret {
                    Ok(Vec::new())
                } else {
                    Err("[AUTHENTICATIONFAILED] Wrong password")
                }
            }
            None => inbox.lock().unwrap().answer(order),
        };
        let end = match said {
            Ok(said) => {
                let _ = to.write_all(&said).await;
                format!("{tag} OK done\r\n")
            }
            Err(why) => format!("{tag} NO {why}\r\n"),
        };
        let _ = to.write_all(end.as_bytes()).await;
    }
}
