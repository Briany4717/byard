//! `Mail`: the inbox of the person's accounts (RFC-0098).
//!
//! Each account has one session with its server, which tells by itself what
//! happens there, so nothing is asked again and again. There is one while
//! something reads the inbox, and none while nothing does.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use byard_core::bridge::{Stream, feed};
use byard_macro::{IntoHostValue, byard_controller};
use byard_project::desktop::DesktopConfig;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use crate::paths::resolve;
use crate::shared::{Reader, Say, Sources, spawn};
use crate::watch::Watcher;
use crate::{Processes, ServiceError, ServiceState, ServiceStatus};

mod accounts;
mod letter;
mod page;
mod reply;
mod save;
mod seat;
mod session;
#[cfg(test)]
pub(crate) mod tests;
mod wire;

use accounts::Account;
use seat::{Desk, Seat};
use session::{Ask, Place, What};
use wire::Lost;

/// How long a call waits for an account that is not there yet.
const WAITS: Duration = Duration::from_secs(20);

/// How long until a server that was lost is tried again, at first and at most.
const SOON: Duration = Duration::from_secs(5);
const LATE: Duration = Duration::from_secs(5 * 60);

/// How long until one that did not let the person in is. Many lock who insists.
const REFUSED: Duration = Duration::from_secs(30 * 60);

/// Changes of the file of accounts that come this close together are one.
const TOGETHER: Duration = Duration::from_millis(50);

/// An account of the person.
#[derive(Clone, Debug, PartialEq, Eq, IntoHostValue)]
pub struct MailAccount {
    /// What they call it.
    pub name: Arc<str>,
    /// Where its mail is sent.
    pub address: Arc<str>,
    /// How many letters of its inbox are not read.
    pub unread: i64,
    /// Whether its server is there, and if not, why.
    pub status: ServiceStatus,
}

/// A letter of an inbox, as a list shows it.
#[derive(Clone, Debug, PartialEq, Eq, IntoHostValue)]
pub struct MailItem {
    /// Made for `key`, and what the calls take.
    pub id: Arc<str>,
    /// The name of its account.
    pub account: Arc<str>,
    /// Who it is from: a name, or the address when it has none. Anyone can
    /// write any name.
    pub from: Arc<str>,
    /// Their address.
    pub address: Arc<str>,
    /// What it is about.
    pub subject: Arc<str>,
    /// When it arrived, in the local time, as `now()` writes it.
    pub date: Arc<str>,
    /// Whether nobody has read it.
    pub unread: bool,
    /// Whether it has a star.
    pub starred: bool,
    /// Whether it seems to have files.
    pub files: bool,
}

impl MailItem {
    /// The same letter once more. Its words are shared.
    fn again(&self) -> Self {
        Self::clone(self)
    }

    /// In place of one that the server does not tell of.
    fn nothing(account: &Account) -> Self {
        let none: Arc<str> = Arc::from("");
        Self {
            id: Arc::clone(&none),
            account: Arc::clone(&account.name),
            from: Arc::clone(&none),
            address: Arc::clone(&none),
            subject: Arc::clone(&none),
            date: none,
            unread: false,
            starred: false,
            files: false,
        }
    }
}

/// A letter, to read.
#[derive(Debug, PartialEq, Eq, IntoHostValue)]
pub struct Letter {
    /// What the calls take.
    pub id: String,
    /// Who it is from: a name, or the address when it has none.
    pub from: String,
    /// Their address.
    pub address: String,
    /// Who it is to, each as `name <address>`.
    pub to: Vec<String>,
    /// Who else has it.
    pub cc: Vec<String>,
    /// What it is about.
    pub subject: String,
    /// When it arrived, in the local time, as `now()` writes it.
    pub date: String,
    /// Its words, with no pictures and no colours. Of a page, the text.
    pub text: String,
    /// Its files.
    pub files: Vec<LetterFile>,
}

/// A file of a letter.
#[derive(Debug, PartialEq, Eq, IntoHostValue)]
pub struct LetterFile {
    /// What `save` takes, with the letter's.
    pub id: String,
    /// What it is called.
    pub name: String,
    /// Its kind, such as `application/pdf`.
    pub kind: String,
    /// How many bytes it has, near enough.
    pub size: i64,
}

/// What all the accounts tell.
#[derive(Debug, PartialEq)]
struct Snapshot {
    status: ServiceStatus,
    accounts: Arc<Vec<MailAccount>>,
    inbox: Arc<Vec<Arc<MailItem>>>,
}

/// The mail of the person.
#[byard_controller]
#[derive(Clone)]
pub struct Mail {
    shared: Arc<Shared>,
}

struct Shared {
    /// Where the accounts are written, or why nobody knows.
    place: Result<PathBuf, ServiceError>,
    /// What runs the programs that write the passwords.
    programs: Processes,
    sources: Sources<(), Snapshot>,
    desk: Arc<Desk>,
}

#[byard_controller(needs("network", "processes", "files"))]
impl Mail {
    /// Whether it can be used, and if not, why.
    #[byard(state)]
    fn status(&self) -> impl Stream<Item = ServiceStatus> {
        self.follow().each(|now| ServiceStatus::clone(&now.status))
    }

    /// The accounts, in the order they are written.
    #[byard(state)]
    fn accounts(&self) -> impl Stream<Item = Vec<MailAccount>> {
        self.follow().part(|now| Some(&now.accounts), Vec::clone)
    }

    /// The newest letters of every inbox, the newest first: a hundred of each.
    #[byard(state)]
    fn inbox(&self) -> impl Stream<Item = Vec<MailItem>> {
        let all = |inbox: &Vec<Arc<MailItem>>| inbox.iter().map(|item| item.again()).collect();
        self.follow().part(|now| Some(&now.inbox), all)
    }

    /// Each letter that arrives from now on and nobody has read.
    fn arrivals(&self) -> impl Stream<Item = MailItem> {
        let (reader, mut arrived) = (self.follow(), self.shared.desk.arrived.subscribe());
        feed(move |tx| async move {
            // What tells of them goes on while somebody listens.
            let _reader = reader;
            loop {
                match arrived.recv().await {
                    Ok(item) => {
                        if tx.send(item.again()).await.is_err() {
                            return;
                        }
                    }
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => return,
                }
            }
        })
    }

    /// A letter's words and the names of its files. It is still not read for
    /// the server: `mark_read` says so.
    #[byard(deadline = "90s")]
    async fn read(&self, id: String) -> Result<Letter, ServiceError> {
        self.ask(&id, What::Read).await
    }

    /// Says that a letter was read, or was not.
    async fn mark_read(&self, id: String, on: bool) -> Result<(), ServiceError> {
        self.mark(&id, "\\Seen", on).await
    }

    /// Puts a star on a letter, or takes it off.
    async fn star(&self, id: String, on: bool) -> Result<(), ServiceError> {
        self.mark(&id, "\\Flagged", on).await
    }

    /// Takes a letter out of the inbox, to where old ones are.
    async fn archive(&self, id: String) -> Result<(), ServiceError> {
        self.ask(&id, |done| What::Move(Place::Archive, done)).await
    }

    /// Moves a letter to the trash.
    async fn trash(&self, id: String) -> Result<(), ServiceError> {
        self.ask(&id, |done| What::Move(Place::Trash, done)).await
    }

    /// Saves a file of a letter with what the person downloaded, and gives its
    /// path.
    #[byard(deadline = "10m")]
    async fn save(&self, id: String, file: String) -> Result<String, ServiceError> {
        let saved = self.ask(&id, |done| What::Save(file, done)).await?;
        Ok(saved.to_string_lossy().into_owned())
    }

    /// Tries the accounts that are not there, now.
    #[allow(clippy::unused_async, reason = "a method is async")]
    async fn retry(&self) -> Result<(), ServiceError> {
        self.shared.desk.again.notify_waiters();
        Ok(())
    }
}

/// What the calls know a letter by.
fn id(account: &str, validity: u32, uid: u32) -> String {
    format!("{account}/{validity}/{uid}")
}

impl Default for Mail {
    fn default() -> Self {
        Self::at(accounts::place(), None)
    }
}

impl Mail {
    /// With the accounts written at `place`, and saving files in `downloads`
    /// when it is not where a person's go.
    fn at(place: Result<PathBuf, ServiceError>, downloads: Option<PathBuf>) -> Self {
        // Those of the person's own file, which is not the project's to limit.
        let any = DesktopConfig {
            programs: vec![String::from("*")],
            ..DesktopConfig::default()
        };
        Self {
            shared: Arc::new(Shared {
                place,
                programs: Processes::new(&any, Path::new("/")),
                sources: Sources::default(),
                desk: Arc::new(Desk::new(downloads)),
            }),
        }
    }

    fn follow(&self) -> Reader<Snapshot> {
        let shared = Arc::clone(&self.shared);
        self.shared
            .sources
            .follow((), |say| async move { shared.run(&say).await })
    }

    async fn mark(&self, id: &str, flag: &'static str, on: bool) -> Result<(), ServiceError> {
        self.ask(id, |done| What::Mark { flag, on, done }).await
    }

    /// Asks the account of the letter `id`, once it is there.
    async fn ask<T>(
        &self,
        id: &str,
        what: impl FnOnce(oneshot::Sender<Result<T, ServiceError>>) -> What,
    ) -> Result<T, ServiceError> {
        let gone = || ServiceError::Gone {
            id: String::from(id),
        };
        let mut parts = id.rsplitn(3, '/');
        let mut number = || parts.next().and_then(|digits| digits.parse().ok());
        let (Some(uid), Some(validity)) = (number(), number()) else {
            return Err(gone());
        };
        let account = parts.next().ok_or_else(gone)?;
        // The session goes on at least until this is answered.
        let mut now = self.follow();
        let asks = self.shared.there(&mut now, account).await?;
        let (done, answer) = oneshot::channel();
        let ask = Ask {
            validity,
            uid,
            what: what(done),
        };
        let lost = || ServiceError::Unavailable {
            service: String::from(account),
        };
        asks.send(ask).await.map_err(|_| lost())?;
        match answer.await {
            Ok(Err(ServiceError::Gone { .. })) => Err(gone()),
            Ok(answer) => answer,
            Err(_) => Err(lost()),
        }
    }
}

/// A task that ends with this.
struct Task(JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Shared {
    /// Where to ask `account`, once its server is there.
    async fn there(
        &self,
        now: &mut Reader<Snapshot>,
        account: &str,
    ) -> Result<mpsc::Sender<Ask>, ServiceError> {
        let found = now.until(|now| {
            let of = now.accounts.iter().find(|one| *one.name == *account);
            match of.map(|one| one.status.state) {
                // The accounts are not read yet, or there is none like it.
                None => (now.status.state != ServiceState::Starting).then_some(()),
                Some(ServiceState::Starting) => None,
                Some(_) => Some(()),
            }
        });
        let _ = tokio::time::timeout(WAITS, found).await;
        match self.desk.asks(account) {
            None => Err(ServiceError::refused(format!(
                "there is no account called `{account}`"
            ))),
            Some((asks, ServiceState::Ready, _)) => Ok(asks),
            Some((_, _, why)) if why.is_empty() => Err(ServiceError::Unavailable {
                service: String::from(account),
            }),
            Some((_, _, why)) => Err(ServiceError::refused(why)),
        }
    }

    /// Tells what the accounts have, for as long as somebody reads it.
    async fn run(self: Arc<Self>, say: &Say<Snapshot>) {
        let place = match &self.place {
            Ok(place) => place.as_path(),
            Err(why) => {
                let status = ServiceStatus {
                    message: why.to_string(),
                    ..ServiceStatus::plain(ServiceState::Unsupported)
                };
                say.tell(self.desk.snapshot(status));
                return;
            }
        };
        let mut watch = Watcher::watch();
        let mut active = Vec::new();
        let mut sessions = Vec::new();
        loop {
            // The file is small, and read only when it is another.
            let read = watch
                .settle(|| resolve(place).map_err(|e| ServiceError::refused(e.to_string())))
                .map_err(|e| e.to_string())
                .and_then(|_| accounts::read(place));
            let shown = crate::paths::shown(place);
            let (accounts, status) = match read {
                Ok(Some(accounts)) => (accounts, ServiceStatus::plain(ServiceState::Ready)),
                Ok(None) => {
                    let status = ServiceStatus {
                        message: format!("write your accounts in `{shown}`"),
                        ..ServiceStatus::plain(ServiceState::Missing)
                    };
                    (Vec::new(), status)
                }
                Err(why) => {
                    let status = ServiceStatus {
                        message: format!("`{shown}`: {why}"),
                        ..ServiceStatus::plain(ServiceState::Denied)
                    };
                    (Vec::new(), status)
                }
            };
            // Directory watchers can report the same write more than once.
            // Keep the connection and any outstanding requests in that case.
            if active != accounts {
                sessions.clear();
                let seats = self.desk.seat(&accounts);
                active = accounts;
                for (account, (seat, asks)) in active.iter().zip(seats) {
                    let account = Account::clone(account);
                    let shared = Arc::clone(&self);
                    sessions.push(Task(spawn(async move {
                        shared.keep(&account, &seat, asks).await;
                    })));
                }
            }
            loop {
                say.tell(self.desk.snapshot(ServiceStatus::clone(&status)));
                tokio::select! {
                    () = self.desk.changed.notified() => {}
                    () = watch.changed() => break,
                }
            }
            tokio::time::sleep(TOGETHER).await;
        }
    }

    /// Keeps a session with the server of `account`, and begins another when
    /// one ends.
    async fn keep(&self, account: &Account, seat: &Seat, mut asks: mpsc::Receiver<Ask>) {
        let mut wait = SOON;
        loop {
            seat.starting();
            let began = tokio::time::Instant::now();
            let lost = match self.password(account).await {
                Ok(password) => session::attend(account, seat, &password, &mut asks).await,
                Err(why) => Lost::Refused(why.to_string()),
            };
            // One that went well for a while begins anew.
            if began.elapsed() > LATE {
                wait = SOON;
            }
            let pause = match lost {
                Lost::Refused(why) => {
                    seat.lost(ServiceState::Denied, why);
                    REFUSED
                }
                Lost::Broken(why) => {
                    seat.lost(ServiceState::Missing, why);
                    let pause = wait;
                    wait = (wait * 2).min(LATE);
                    pause
                }
            };
            tokio::select! {
                () = tokio::time::sleep(pause) => {}
                () = seat.again() => {}
            }
        }
    }

    /// What lets the person in, from the program that knows it.
    async fn password(&self, account: &Account) -> Result<Zeroizing<String>, ServiceError> {
        let words = account
            .password
            .iter()
            .map(|word| String::from(word.as_str()));
        let output = self.programs.run(words.collect(), None).await?;
        let said = Zeroizing::new(output.stdout);
        let password = said.lines().next().unwrap_or_default();
        if output.code != 0 || password.is_empty() {
            let why = output.stderr.trim();
            return Err(ServiceError::refused(format!(
                "`{}` gave no password (code {}){}{why}",
                account.password[0],
                output.code,
                if why.is_empty() { "" } else { ": " },
            )));
        }
        Ok(Zeroizing::new(String::from(password)))
    }
}
