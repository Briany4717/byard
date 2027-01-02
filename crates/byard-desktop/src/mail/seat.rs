//! What each account has to tell, side by side, and who asks it something.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::{Notify, broadcast, mpsc};

use super::accounts::Account;
use super::save::{New, downloads};
use super::session::Ask;
use super::{MailAccount, MailItem, Snapshot};
use crate::{ServiceState, ServiceStatus};

/// How many letters may arrive before whoever listens has to keep up.
const ARRIVALS: usize = 64;

/// How many questions wait for an account.
pub(super) const ASKS: usize = 32;

/// All the accounts.
pub(super) struct Desk {
    places: Mutex<Vec<Place>>,
    /// Where files are saved, when it is not where a person's downloads go.
    downloads: Option<PathBuf>,
    /// Told when any of them has something to tell.
    pub changed: Notify,
    pub arrived: broadcast::Sender<Arc<MailItem>>,
    /// Told when somebody wants what failed to be tried now.
    pub again: Notify,
}

struct Place {
    name: Arc<str>,
    address: Arc<str>,
    status: ServiceStatus,
    unread: u32,
    mail: Vec<Arc<MailItem>>,
    asks: mpsc::Sender<Ask>,
}

/// The place of one account.
pub(super) struct Seat {
    desk: Arc<Desk>,
    at: usize,
    /// The newest letter that was told, and the inbox it is of.
    newest: Mutex<Option<(u32, u32)>>,
}

impl Desk {
    pub fn new(downloads: Option<PathBuf>) -> Self {
        Self {
            downloads,
            places: Mutex::default(),
            changed: Notify::new(),
            arrived: broadcast::Sender::new(ARRIVALS),
            again: Notify::new(),
        }
    }

    fn places(&self) -> MutexGuard<'_, Vec<Place>> {
        self.places.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Gives each account a place, in the order they are written, and takes it
    /// from those that were there.
    pub fn seat(self: &Arc<Self>, accounts: &[Account]) -> Vec<(Seat, mpsc::Receiver<Ask>)> {
        let mut places = self.places();
        places.clear();
        let seats = accounts.iter().enumerate().map(|(at, account)| {
            let (asks, asked) = mpsc::channel(ASKS);
            places.push(Place {
                name: Arc::clone(&account.name),
                address: Arc::clone(&account.address),
                status: ServiceStatus::plain(ServiceState::Starting),
                unread: 0,
                mail: Vec::new(),
                asks,
            });
            let seat = Seat {
                desk: Arc::clone(self),
                at,
                newest: Mutex::default(),
            };
            (seat, asked)
        });
        seats.collect()
    }

    /// What all of them tell, the newest letter first.
    pub fn snapshot(&self, status: ServiceStatus) -> Snapshot {
        let places = self.places();
        let accounts = places.iter().map(|place| MailAccount {
            name: Arc::clone(&place.name),
            address: Arc::clone(&place.address),
            unread: i64::from(place.unread),
            status: ServiceStatus {
                state: place.status.state,
                message: String::from(place.status.message.as_str()),
                owner: None,
            },
        });
        let mut inbox: Vec<_> = places
            .iter()
            .flat_map(|place| place.mail.iter().map(Arc::clone))
            .collect();
        if places.len() > 1 {
            // Each is in order, which is what this is quick with.
            inbox.sort_by(|a, b| b.date.cmp(&a.date));
        }
        Snapshot {
            status,
            accounts: Arc::new(accounts.collect()),
            inbox: Arc::new(inbox),
        }
    }

    /// Where to ask the account `name`, and how it is. `None` when there is no
    /// such account.
    pub fn asks(&self, name: &str) -> Option<(mpsc::Sender<Ask>, ServiceState, String)> {
        let places = self.places();
        let place = places.iter().find(|place| *place.name == *name)?;
        Some((
            mpsc::Sender::clone(&place.asks),
            place.status.state,
            String::from(place.status.message.as_str()),
        ))
    }
}

impl Seat {
    fn change(&self, change: impl FnOnce(&mut Place)) {
        if let Some(place) = self.desk.places().get_mut(self.at) {
            change(place);
        }
        self.desk.changed.notify_one();
    }

    /// It tries to reach its server.
    pub fn starting(&self) {
        self.change(|place| {
            // What was wrong is still what is wrong until it is there.
            if place.status.state == ServiceState::Ready {
                place.status = ServiceStatus::plain(ServiceState::Starting);
            }
        });
    }

    /// It is there.
    pub fn ready(&self) {
        let ready = self
            .desk
            .places()
            .get(self.at)
            .is_some_and(|place| place.status.state == ServiceState::Ready);
        if !ready {
            self.change(|place| place.status = ServiceStatus::plain(ServiceState::Ready));
        }
    }

    /// It is not, and why. What it told is still there to see.
    pub fn lost(&self, state: ServiceState, why: String) {
        self.change(|place| {
            place.status = ServiceStatus {
                message: why,
                ..ServiceStatus::plain(state)
            };
        });
    }

    /// A file called `name` where files are saved, or nearly.
    pub fn save(&self, name: &str) -> std::io::Result<New> {
        match &self.desk.downloads {
            Some(dir) => New::within(dir, name),
            None => New::within(&downloads()?, name),
        }
    }

    /// Returns when somebody wants it tried again.
    pub async fn again(&self) {
        self.desk.again.notified().await;
    }

    /// Takes the letters that are in the inbox `validity`, the newest first,
    /// and how many of all are not read.
    pub fn tell(
        &self,
        validity: u32,
        unread: u32,
        letters: impl Iterator<Item = (u32, Arc<MailItem>)>,
    ) {
        let (uids, mail): (Vec<_>, Vec<_>) = letters.unzip();
        let mut newest = self.newest.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, last)) = newest.filter(|(of, _)| *of == validity) {
            let new = uids.iter().zip(&mail).take_while(|(uid, _)| **uid > last);
            let new: Vec<_> = new.map(|(_, item)| item).collect();
            for item in new.into_iter().rev().filter(|item| item.unread) {
                // With nobody listening it is in the list all the same.
                let _ = self.desk.arrived.send(Arc::clone(item));
            }
        }
        let last = newest
            .filter(|(of, _)| *of == validity)
            .map_or(0, |(_, uid)| uid);
        *newest = Some((validity, uids.first().map_or(last, |uid| last.max(*uid))));
        drop(newest);
        self.change(|place| {
            place.unread = unread;
            place.mail = mail;
        });
    }
}
