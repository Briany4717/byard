//! The buses a program speaks to, one connection to each.

use std::sync::{Arc, Weak};

use tokio::sync::Mutex;

use crate::address;
use crate::connection::Connection;
use crate::error::Error;

/// The connection everybody in this program shares, while somebody has it.
type Slot = Mutex<Weak<Connection>>;

static SESSION: Slot = Slot::const_new(Weak::new());
static SYSTEM: Slot = Slot::const_new(Weak::new());

async fn shared(slot: &Slot, address: &str) -> Result<Arc<Connection>, Error> {
    // Held while connecting, so that two who ask at once get the same one.
    let mut slot = slot.lock().await;
    if let Some(open) = slot.upgrade().filter(|bus| bus.is_open()) {
        return Ok(open);
    }
    let bus = Connection::open(address).await?;
    *slot = Arc::downgrade(&bus);
    Ok(bus)
}

/// The session's bus, where the programs of a person's desktop are.
///
/// Everybody in the program who asks gets the same connection. It closes when
/// the last of them lets go, and one that has ended is replaced by the next
/// call of this. Its task is on the runtime of who asked first and ends with
/// it, so a program asks from the one that lives as long as it does.
///
/// # Errors
///
/// As [`Connection::open`]. [`Error::NoBus`] also when nothing says where the
/// bus is.
pub async fn session() -> Result<Arc<Connection>, Error> {
    shared(&SESSION, &address::session().map_err(Error::NoBus)?).await
}

/// The computer's bus, where its services are (`UPower`, `NetworkManager`).
/// Shared as [`session`]'s is.
///
/// # Errors
///
/// As [`Connection::open`].
pub async fn system() -> Result<Arc<Connection>, Error> {
    shared(&SYSTEM, &address::system()).await
}
