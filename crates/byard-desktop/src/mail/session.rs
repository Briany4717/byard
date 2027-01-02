//! One account: a session with its server that stays, and the newest letters of
//! its inbox as they are there.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};

use super::accounts::Account;
use super::letter::{self, Decoder, Piece, TEXT};
use super::reply::{End, Reply, Value};
use super::seat::Seat;
use super::wire::{Lost, Wire};
use super::{Letter, LetterFile, MailItem};
use crate::ServiceError;

/// How many letters of the inbox are kept, the newest.
const KEPT: u32 = 100;

/// A server may hang up on who says nothing for half an hour.
const QUIET: Duration = Duration::from_secs(25 * 60);

/// How often a server that does not tell by itself is asked.
const ROUND: Duration = Duration::from_secs(2 * 60);

/// How much of a file is asked for at a time.
const PIECE: u32 = 512 << 10;

/// What is read of every letter for a list.
const HEAD: &str = "BODY.PEEK[HEADER.FIELDS (FROM SUBJECT CONTENT-TYPE)]";

/// And what of one that is read.
const WHOLE_HEAD: &str = "INTERNALDATE BODY.PEEK[HEADER.FIELDS (FROM TO CC SUBJECT)]";

/// What a view asks of a letter, and where the answer goes.
#[derive(Debug)]
pub(super) struct Ask {
    /// The inbox the letter is of: a server that begins anew says another.
    pub validity: u32,
    pub uid: u32,
    pub what: What,
}

type Answer<T> = oneshot::Sender<Result<T, ServiceError>>;

#[derive(Debug)]
pub(super) enum What {
    Read(Answer<Letter>),
    /// Puts a flag on it, or takes it off.
    Mark {
        flag: &'static str,
        on: bool,
        done: Answer<()>,
    },
    /// Moves it out of the inbox.
    Move(Place, Answer<()>),
    /// Writes the piece with this number to a file.
    Save(String, Answer<PathBuf>),
}

/// Where a letter goes that leaves the inbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Place {
    Archive,
    Trash,
}

/// A letter of the inbox.
struct Kept {
    uid: u32,
    item: Arc<MailItem>,
}

/// The newest letters, by the numbers the server calls them by.
#[derive(Default)]
struct Window {
    validity: u32,
    /// How many letters the inbox has.
    total: u32,
    /// The number of the last one kept. The others are those just before it.
    last: u32,
    kept: Vec<Kept>,
    unread: u32,
    /// Whether how many are not read has to be asked again.
    stale: bool,
    /// Whether something changed since it was told.
    changed: bool,
}

impl Window {
    /// Takes what the server tells by itself.
    fn hear(&mut self, said: &Reply<'_>) {
        match said {
            Reply::Of(total, what, _) if what.eq_ignore_ascii_case(b"EXISTS") => {
                self.stale |= self.total != *total;
                self.total = *total;
            }
            Reply::Of(number, what, _) if what.eq_ignore_ascii_case(b"EXPUNGE") => {
                self.total = self.total.saturating_sub(1);
                self.stale = true;
                if *number <= self.last {
                    if let Some(at) = self.at(*number) {
                        self.kept.remove(at);
                        self.changed = true;
                    }
                    self.last -= 1;
                }
            }
            Reply::Of(number, what, Value::List(of)) if what.eq_ignore_ascii_case(b"FETCH") => {
                let Some(flags) = part(of, "FLAGS").and_then(Value::list) else {
                    return;
                };
                let Some(at) = self.at(*number) else {
                    self.stale = true;
                    return;
                };
                let (unread, starred) = marks(flags);
                let item = &self.kept[at].item;
                if (item.unread, item.starred) != (unread, starred) {
                    self.stale |= item.unread != unread;
                    self.changed = true;
                    self.kept[at].item = Arc::new(MailItem {
                        unread,
                        starred,
                        ..item.again()
                    });
                }
            }
            Reply::Says { code, .. } => {
                if let Some(validity) = code.strip_prefix(b"UIDVALIDITY ") {
                    self.validity = super::reply::number(validity).unwrap_or(0);
                }
            }
            _ => {}
        }
    }

    /// Where the letter `number` is kept.
    fn at(&self, number: u32) -> Option<usize> {
        let first = self.last + 1 - u32::try_from(self.kept.len()).ok()?;
        let at = number.checked_sub(first)?;
        (number <= self.last).then_some(at as usize)
    }

    /// Which letters are to be read next, the newest first.
    fn missing(&self) -> Option<(u32, u32)> {
        let have = u32::try_from(self.kept.len()).unwrap_or(KEPT);
        if self.total > self.last {
            let from = (self.last + 1).max(self.total.saturating_sub(KEPT - 1));
            return Some((from, self.total));
        }
        let first = self.last + 1 - have;
        let to = first.checked_sub(1).filter(|to| *to > 0)?;
        (have < KEPT).then(|| (to.saturating_sub(KEPT - have - 1).max(1), to))
    }

    /// Takes the letters from `from` to `to`, which were missing.
    fn add(&mut self, from: u32, to: u32, mut read: BTreeMap<u32, Kept>) {
        if u32::try_from(read.len()).ok() != Some(to - from + 1) {
            // One that the server does not tell of: what is kept is by number,
            // so none may be left out.
            read.retain(|number, _| (from..=to).contains(number));
        }
        let read = read.into_values();
        if to <= self.last {
            self.kept.splice(0..0, read);
        } else {
            if from > self.last + 1 {
                self.kept.clear();
            }
            self.kept.extend(read);
            self.last = to;
            let more = self.kept.len().saturating_sub(KEPT as usize);
            self.kept.drain(..more);
        }
        self.changed = true;
    }
}

/// What comes after `name` in what the server says of a letter.
fn part<'v, 'a>(of: &'v [Value<'a>], name: &str) -> Option<&'v Value<'a>> {
    of.chunks_exact(2)
        .find(|pair| pair[0].is(name))
        .map(|pair| &pair[1])
}

/// The text that was asked for, whatever the server calls it: some write the
/// name of what was asked another way.
fn body<'v>(of: &'v [Value<'_>]) -> Option<&'v [u8]> {
    of.chunks_exact(2)
        .find(|pair| {
            pair[0].bytes().is_some_and(|name| {
                name.get(..5)
                    .is_some_and(|start| start.eq_ignore_ascii_case(b"BODY["))
            })
        })
        .and_then(|pair| pair[1].bytes())
}

fn marks(flags: &[Value<'_>]) -> (bool, bool) {
    let has = |flag: &str| flags.iter().any(|one| one.is(flag));
    (!has("\\Seen"), has("\\Flagged"))
}

/// `17-Jul-1996 02:44:25 -0700`, in the local time and as `now()` writes it.
fn local(date: &str) -> String {
    chrono::DateTime::parse_from_str(date.trim(), "%d-%b-%Y %H:%M:%S %z").map_or_else(
        |_| String::new(),
        |date| {
            let date = date.with_timezone(&chrono::Local);
            date.format("%Y-%m-%dT%H:%M:%S").to_string()
        },
    )
}

/// What a server can do that not every one can.
#[derive(Default)]
struct Can {
    told: bool,
    words: Vec<String>,
}

impl Can {
    fn hear(&mut self, said: &Reply<'_>) {
        match said {
            Reply::Tells(name, values) if name.eq_ignore_ascii_case(b"CAPABILITY") => {
                self.are(values.iter().filter_map(Value::bytes));
            }
            Reply::Says { code, .. } => self.in_code(code),
            _ => {}
        }
    }

    fn in_code(&mut self, code: &[u8]) {
        if let Some(words) = code.strip_prefix(b"CAPABILITY ") {
            self.are(words.split(|b| *b == b' '));
        }
    }

    fn are<'a>(&mut self, words: impl Iterator<Item = &'a [u8]>) {
        self.told = true;
        let upper = |word: &[u8]| String::from_utf8_lossy(word).to_ascii_uppercase();
        self.words = words.map(upper).collect();
    }

    fn has(&self, word: &str) -> bool {
        self.words.iter().any(|one| one == word)
    }
}

/// A session with the server of an account.
pub(super) struct Session<'a> {
    account: &'a Account,
    seat: &'a Seat,
    wire: Wire,
    can: Can,
    window: Window,
    /// The folders letters go to from the inbox, once somebody asked.
    places: Option<Places>,
}

#[derive(Default)]
struct Places {
    archive: Option<String>,
    trash: Option<String>,
}

/// Goes on until the session is over, and says why.
pub(super) async fn attend(
    account: &Account,
    seat: &Seat,
    password: &str,
    asks: &mut mpsc::Receiver<Ask>,
) -> Lost {
    let opening = async {
        let mut session = Session {
            account,
            seat,
            wire: Wire::open(account).await?,
            can: Can::default(),
            window: Window::default(),
            places: None,
        };
        session.enter(password).await?;
        session.select().await?;
        session.fill().await?;
        Ok(session)
    };
    let mut session = match opening.await {
        Ok(session) => session,
        Err(lost) => return lost,
    };
    loop {
        session.seat.ready();
        if let Err(lost) = session.turn(asks).await {
            return lost;
        }
    }
}

impl Session<'_> {
    /// Has the server let this person in.
    async fn enter(&mut self, password: &str) -> Result<(), Lost> {
        match self.wire.owed().await? {
            Reply::Says { what, code, .. } if what.eq_ignore_ascii_case(b"OK") => {
                self.can.in_code(code);
            }
            Reply::Says { text, .. } => {
                return Err(Lost::broken(String::from_utf8_lossy(text)));
            }
            _ => return Err(Lost::broken("that is no mail server")),
        }
        self.know().await?;
        let user = self.account.user();
        let (way, secret) = if self.account.oauth {
            let token = format!("user={user}\x01auth=Bearer {password}\x01\x01");
            ("XOAUTH2", token)
        } else {
            ("PLAIN", format!("\0{user}\0{password}"))
        };
        let secret = letter::base64(secret.as_bytes());
        let ended = if self.can.has("SASL-IR") {
            let order = format!("AUTHENTICATE {way} {secret}");
            let tag = self.wire.order(&order).await?;
            self.answered(&tag).await?
        } else {
            let tag = self.wire.order(&format!("AUTHENTICATE {way}")).await?;
            // The server asks for it, or says at once that it will not do.
            loop {
                match self.wire.owed().await? {
                    Reply::Go(_) => break,
                    Reply::Done { text, .. } => {
                        return Err(Lost::Refused(String::from_utf8_lossy(text).into_owned()));
                    }
                    _ => {}
                }
            }
            self.wire.write(secret.as_bytes()).await?;
            self.wire.write(b"\r\n").await?;
            self.answered(&tag).await?
        };
        if ended.end != End::Ok {
            return Err(match ended.code.as_str() {
                "UNAVAILABLE" | "INUSE" | "LIMIT" | "SERVERBUG" => Lost::broken(ended.text),
                _ => Lost::Refused(ended.text),
            });
        }
        // It may do more for who is in, and says so now or when asked.
        self.can.told = false;
        self.can.in_code(ended.code.as_bytes());
        self.know().await
    }

    /// The end of the order that lets in. A server with more to say of why not
    /// waits for an empty line.
    async fn answered(&mut self, tag: &str) -> Result<super::wire::Ended, Lost> {
        let can = &mut self.can;
        let mut asked = false;
        loop {
            match self.wire.owed().await? {
                Reply::Go(_) if !asked => asked = true,
                Reply::Done {
                    tag: of,
                    end,
                    code,
                    text,
                } if of == tag.as_bytes() => {
                    return Ok(super::wire::Ended {
                        end,
                        code: String::from_utf8_lossy(code).into_owned(),
                        text: String::from_utf8_lossy(text).into_owned(),
                    });
                }
                said => {
                    can.hear(&said);
                    continue;
                }
            }
            self.wire.write(b"\r\n").await?;
        }
    }

    /// Learns what the server can do, unless it said so.
    async fn know(&mut self) -> Result<(), Lost> {
        if !self.can.told {
            let can = &mut self.can;
            let ended = self.wire.ask("CAPABILITY", |said| can.hear(said)).await?;
            ended.well()?;
        }
        Ok(())
    }

    async fn select(&mut self) -> Result<(), Lost> {
        let window = &mut self.window;
        let ended = self.wire.ask("SELECT INBOX", |said| window.hear(said));
        ended.await?.well()
    }

    /// Reads the letters that should be kept and are not, counts those not
    /// read, and tells.
    async fn fill(&mut self) -> Result<(), Lost> {
        while let Some((from, to)) = self.window.missing() {
            let order = format!("FETCH {from}:{to} (UID FLAGS INTERNALDATE {HEAD})");
            let (window, account) = (&mut self.window, self.account);
            let validity = window.validity;
            let mut read = BTreeMap::new();
            let ended = self.wire.ask(&order, |said| match said {
                Reply::Of(number, what, Value::List(of))
                    if what.eq_ignore_ascii_case(b"FETCH") && body(of).is_some() =>
                {
                    read.insert(*number, item(account, validity, of));
                }
                said => window.hear(said),
            });
            ended.await?.well()?;
            for number in from..=to {
                // By number, so one that the server left out has a place too.
                read.entry(number).or_insert_with(|| Kept {
                    uid: 0,
                    item: Arc::new(MailItem::nothing(account)),
                });
            }
            window.add(from, to, read);
        }
        if std::mem::take(&mut self.window.stale) {
            self.window.unread = self.unread().await?;
            self.window.changed = true;
        }
        if std::mem::take(&mut self.window.changed) {
            let kept = self.window.kept.iter().filter(|kept| kept.uid != 0);
            let items = kept.rev().map(|kept| (kept.uid, Arc::clone(&kept.item)));
            self.seat
                .tell(self.window.validity, self.window.unread, items);
        }
        Ok(())
    }

    /// How many letters of the whole inbox are not read.
    async fn unread(&mut self) -> Result<u32, Lost> {
        let counts = self.can.has("ESEARCH");
        let order = if counts {
            "SEARCH RETURN (COUNT) UNSEEN"
        } else {
            "SEARCH UNSEEN"
        };
        let (window, mut unread) = (&mut self.window, 0);
        let ended = self.wire.ask(order, |said| match said {
            Reply::Tells(name, values) if name.eq_ignore_ascii_case(b"SEARCH") => {
                unread += u32::try_from(values.len()).unwrap_or(u32::MAX);
            }
            Reply::Tells(name, values) if name.eq_ignore_ascii_case(b"ESEARCH") => {
                let count = values.iter().position(|value| value.is("COUNT"));
                let count = count.and_then(|at| values.get(at + 1)?.number());
                unread = count.unwrap_or(0);
            }
            said => window.hear(said),
        });
        ended.await?.well()?;
        // What came meanwhile is counted in the next round.
        Ok(unread)
    }

    /// Waits for the next thing that the server tells or a view asks, and does
    /// what it takes.
    async fn turn(&mut self, asks: &mut mpsc::Receiver<Ask>) -> Result<(), Lost> {
        let ask = if self.can.has("IDLE") {
            self.idle(asks).await?
        } else {
            tokio::select! {
                ask = asks.recv() => ask,
                () = tokio::time::sleep(ROUND) => {
                    let window = &mut self.window;
                    self.wire.ask("NOOP", |said| window.hear(said)).await?.well()?;
                    None
                }
            }
        };
        if let Some(ask) = ask {
            self.answer(ask).await?;
            // Those that came together are answered together.
            while let Ok(ask) = asks.try_recv() {
                self.answer(ask).await?;
            }
        }
        self.fill().await
    }

    /// Has the server tell what happens, until something did or a view asks.
    async fn idle(&mut self, asks: &mut mpsc::Receiver<Ask>) -> Result<Option<Ask>, Lost> {
        let tag = self.wire.order("IDLE").await?;
        loop {
            match self.wire.owed().await? {
                Reply::Go(_) => break,
                Reply::Done { text, .. } => {
                    return Err(Lost::broken(String::from_utf8_lossy(text)));
                }
                said => self.window.hear(&said),
            }
        }
        let quiet = tokio::time::sleep(QUIET);
        let mut quiet = std::pin::pin!(quiet);
        let mut ask = None;
        while ask.is_none() && !self.window.stale && !self.window.changed {
            tokio::select! {
                said = self.wire.next() => match said? {
                    Reply::Says { what, text, .. } if what.eq_ignore_ascii_case(b"BYE") => {
                        return Err(Lost::broken(String::from_utf8_lossy(text)));
                    }
                    said => self.window.hear(&said),
                },
                asked = asks.recv() => match asked {
                    Some(asked) => ask = Some(asked),
                    // Nobody is there any more, and this is about to end too.
                    None => std::future::pending().await,
                },
                () = &mut quiet => break,
            }
        }
        self.wire.write(b"DONE\r\n").await?;
        let window = &mut self.window;
        let ended = self.wire.end(&tag, |said| window.hear(said));
        ended.await?.well()?;
        Ok(ask)
    }

    async fn answer(&mut self, ask: Ask) -> Result<(), Lost> {
        let Ask {
            validity,
            uid,
            what,
        } = ask;
        let there = validity == self.window.validity;
        // One that stopped waiting needs no answer.
        match what {
            What::Read(done) => {
                let read = self.read(uid, there).await?;
                let _ = done.send(read);
            }
            What::Mark { flag, on, done } => {
                let sign = if on { '+' } else { '-' };
                let order = format!("UID STORE {uid} {sign}FLAGS ({flag})");
                let _ = done.send(self.change(there, uid, &order).await?);
            }
            What::Move(place, done) => {
                let moved = self.leave(there, uid, place).await?;
                let _ = done.send(moved);
            }
            What::Save(at, done) => {
                let saved = self.save(there, uid, &at).await?;
                let _ = done.send(saved);
            }
        }
        Ok(())
    }

    /// An order that changes a letter. The server tells what came of it.
    async fn change(
        &mut self,
        there: bool,
        uid: u32,
        order: &str,
    ) -> Result<Result<(), ServiceError>, Lost> {
        if !there {
            return Ok(Err(gone(uid)));
        }
        let window = &mut self.window;
        let ended = self.wire.ask(order, |said| window.hear(said)).await?;
        Ok(match ended.end {
            End::Ok => Ok(()),
            End::No | End::Bad => Err(ServiceError::refused(ended.text)),
        })
    }

    async fn leave(
        &mut self,
        there: bool,
        uid: u32,
        place: Place,
    ) -> Result<Result<(), ServiceError>, Lost> {
        if self.places.is_none() {
            self.places = Some(self.find_places().await?);
        }
        let (folder, what) = match (&self.places, place) {
            (Some(places), Place::Archive) => (places.archive.as_deref(), "archive"),
            (Some(places), Place::Trash) => (places.trash.as_deref(), "trash"),
            (None, _) => (None, "place"),
        };
        let Some(folder) = folder else {
            return Ok(Err(ServiceError::unsupported(format!(
                "`{}` does not say which folder is its {what}",
                self.account.name
            ))));
        };
        if self.can.has("MOVE") {
            let order = format!("UID MOVE {uid} {folder}");
            return self.change(there, uid, &order).await;
        }
        if !self.can.has("UIDPLUS") {
            return Ok(Err(ServiceError::unsupported(format!(
                "the server of `{}` cannot move one letter alone",
                self.account.name
            ))));
        }
        for order in [
            format!("UID COPY {uid} {folder}"),
            format!("UID STORE {uid} +FLAGS (\\Deleted)"),
            format!("UID EXPUNGE {uid}"),
        ] {
            if let Err(why) = self.change(there, uid, &order).await? {
                return Ok(Err(why));
            }
        }
        Ok(Ok(()))
    }

    /// The folders the server says are for what leaves the inbox.
    async fn find_places(&mut self) -> Result<Places, Lost> {
        let (window, mut places) = (&mut self.window, Places::default());
        let mut all = None;
        let order = "LIST \"\" \"*\"";
        let ended = self.wire.ask(order, |said| match said {
            Reply::Tells(name, values) if name.eq_ignore_ascii_case(b"LIST") => {
                let [Value::List(flags), _, folder, ..] = values.as_slice() else {
                    return;
                };
                let Some(folder) = folder.bytes().and_then(quoted) else {
                    return;
                };
                let is = |flag: &str| flags.iter().any(|one| one.is(flag));
                if is("\\Archive") {
                    places.archive = Some(folder);
                } else if is("\\Trash") {
                    places.trash = Some(folder);
                } else if is("\\All") {
                    all = Some(folder);
                }
            }
            said => window.hear(said),
        });
        ended.await?.well()?;
        // Where every letter is in one folder, leaving the inbox is archiving.
        places.archive = places.archive.or(all);
        Ok(places)
    }

    /// What the server says of one letter, with `take` reading it. `None` when
    /// it is not there any more.
    async fn fetch<T>(
        &mut self,
        uid: u32,
        what: &str,
        mut take: impl FnMut(&[Value<'_>]) -> Option<T>,
    ) -> Result<Option<T>, Lost> {
        let (window, mut found) = (&mut self.window, None);
        let order = format!("UID FETCH {uid} ({what})");
        let ended = self.wire.ask(&order, |said| match said {
            Reply::Of(_, name, Value::List(of))
                if name.eq_ignore_ascii_case(b"FETCH")
                    && part(of, "UID").and_then(Value::number) == Some(uid) =>
            {
                found = take(of).or_else(|| found.take());
            }
            said => window.hear(said),
        });
        ended.await?.well()?;
        Ok(found)
    }

    async fn pieces(&mut self, uid: u32, there: bool) -> Result<Option<Vec<Piece>>, Lost> {
        if !there {
            return Ok(None);
        }
        let take = |of: &[Value<'_>]| part(of, "BODYSTRUCTURE").map(letter::pieces);
        self.fetch(uid, "BODYSTRUCTURE", take).await
    }

    /// The letter as a person reads it. Of what it has only its words are
    /// asked for.
    async fn read(&mut self, uid: u32, there: bool) -> Result<Result<Letter, ServiceError>, Lost> {
        let Some(pieces) = self.pieces(uid, there).await? else {
            return Ok(Err(gone(uid)));
        };
        let read = self.fetch(uid, WHOLE_HEAD, |of| {
            let head = letter::head(body(of)?)?;
            let (from, address) = letter::sender(&head);
            Some(Letter {
                id: String::new(),
                from,
                address,
                to: letter::people(head.to()),
                cc: letter::people(head.cc()),
                subject: letter::subject(&head),
                date: local(&part(of, "INTERNALDATE")?.text()?),
                text: String::new(),
                files: Vec::new(),
            })
        });
        let Some(mut read) = read.await? else {
            return Ok(Err(gone(uid)));
        };
        read.id = super::id(&self.account.name, self.window.validity, uid);
        // The page when the plain words are none.
        for piece in letter::words(&pieces).into_iter().flatten() {
            let what = format!("BODY.PEEK[{}]<0.{TEXT}>", piece.at);
            let words = self.fetch(uid, &what, |of| body(of).map(|body| piece.words(body)));
            read.text = words.await?.unwrap_or_default();
            if !read.text.is_empty() {
                break;
            }
        }
        let files = pieces.iter().filter_map(|piece| {
            Some(LetterFile {
                name: piece.file()?,
                id: String::from(piece.at.as_str()),
                kind: String::from(piece.kind.as_str()),
                size: i64::from(piece.whole()),
            })
        });
        read.files = files.collect();
        Ok(Ok(read))
    }

    /// Writes a file of the letter among what the person downloaded, a piece at
    /// a time.
    async fn save(
        &mut self,
        there: bool,
        uid: u32,
        at: &str,
    ) -> Result<Result<PathBuf, ServiceError>, Lost> {
        let pieces = self.pieces(uid, there).await?.unwrap_or_default();
        let found = pieces.iter().find(|piece| piece.at == at);
        let Some((piece, name)) = found.and_then(|piece| Some((piece, piece.file()?))) else {
            return Ok(Err(gone(uid)));
        };
        let mut file = match self.seat.save(&name) {
            Ok(file) => file,
            Err(e) => return Ok(Err(super::save::failed(&name, &e))),
        };
        let mut decoder = Decoder::new(piece.coding);
        let mut bytes = Vec::new();
        let mut from = 0;
        loop {
            let what = format!("BODY.PEEK[{at}]<{from}.{PIECE}>");
            let count = self.fetch(uid, &what, |of| {
                let some = body(of)?;
                decoder.take(some, &mut bytes);
                u32::try_from(some.len()).ok()
            });
            let Some(count) = count.await? else {
                return Ok(Err(gone(uid)));
            };
            if let Err(e) = file.write(&mut bytes) {
                return Ok(Err(super::save::failed(&name, &e)));
            }
            from += count;
            if count < PIECE {
                break;
            }
        }
        decoder.end(&mut bytes);
        Ok(match file.write(&mut bytes) {
            Ok(()) => Ok(file.keep()),
            Err(e) => Err(super::save::failed(&name, &e)),
        })
    }
}

fn gone(uid: u32) -> ServiceError {
    ServiceError::Gone {
        id: uid.to_string(),
    }
}

/// The name of a folder as an order writes it.
fn quoted(name: &[u8]) -> Option<String> {
    let name = std::str::from_utf8(name).ok()?;
    if name.contains(char::is_control) {
        return None;
    }
    let name = name.replace('\\', "\\\\").replace('"', "\\\"");
    Some(format!("\"{name}\""))
}

/// The letter a list shows, from what the server says of it.
fn item(account: &Account, validity: u32, of: &[Value<'_>]) -> Kept {
    let uid = part(of, "UID").and_then(Value::number).unwrap_or(0);
    let flags = part(of, "FLAGS").and_then(Value::list).unwrap_or_default();
    let (unread, starred) = marks(flags);
    let date = part(of, "INTERNALDATE").and_then(Value::text);
    let head = body(of).and_then(letter::head);
    let (from, address) = head.as_ref().map(letter::sender).unwrap_or_default();
    let item = MailItem {
        id: super::id(&account.name, validity, uid).into(),
        account: Arc::clone(&account.name),
        from: from.into(),
        address: address.into(),
        subject: head
            .as_ref()
            .map(letter::subject)
            .unwrap_or_default()
            .into(),
        date: local(&date.unwrap_or_default()).into(),
        unread,
        starred,
        files: head.as_ref().is_some_and(letter::has_files),
    };
    Kept {
        uid,
        item: Arc::new(item),
    }
}
