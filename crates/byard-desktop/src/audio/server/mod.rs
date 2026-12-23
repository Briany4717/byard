//! The connection with the audio server, and what happens without one.

use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use pulseaudio::protocol::ProtocolError;
use tokio::net::UnixStream;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::{Instant, sleep, sleep_until};

use super::{Ask, Heard, Shared};
use crate::paths::Real;
use crate::shared::Say;
use crate::watch::{Watch, Watcher};
use crate::{ServiceError, ServiceState, ServiceStatus};

mod mixer;
mod place;
mod things;
mod wire;
mod wish;

use mixer::Mixer;
pub(super) use place::Place;
use wire::Incoming;
#[cfg(test)]
pub(super) use wish::SETTLE;

/// How long a server that was reached has to say what there is, before it is
/// said to be missing. It is waited for all the same.
const LATE: Duration = Duration::from_secs(2);
/// When it is tried again after it went, besides when its socket is made again.
const RETRIES: [Duration; 3] = [
    Duration::from_millis(250),
    Duration::from_secs(1),
    Duration::from_secs(4),
];
/// How long a connection has to last for its end to be news. One that ends
/// sooner is a server that cannot start, and is tried less and less.
const STEADY: Duration = Duration::from_secs(5);

const SILENT: &str = "the audio server does not answer";

/// Why there is no connection.
#[derive(Debug)]
enum Lost {
    /// It is not running, or it went.
    Ended(String),
    /// It lets nobody in, and will not until it is another.
    Denied(String),
}

impl Lost {
    fn heard(&self) -> Heard {
        match self {
            Self::Ended(why) => Heard::silent(ServiceState::Missing, why),
            Self::Denied(why) => Heard::silent(ServiceState::Denied, why),
        }
    }
}

impl From<ProtocolError> for Lost {
    fn from(error: ProtocolError) -> Self {
        Self::Ended(match error {
            ProtocolError::UnsupportedVersion(_) => "the audio server is too old".into(),
            error => format!("the audio server is not understood: {error}"),
        })
    }
}

impl From<std::io::Error> for Lost {
    fn from(error: std::io::Error) -> Self {
        match error.kind() {
            ErrorKind::PermissionDenied => {
                Self::Denied("the audio server's socket cannot be opened: not allowed".into())
            }
            ErrorKind::NotFound
            | ErrorKind::NotADirectory
            | ErrorKind::ConnectionRefused
            | ErrorKind::ConnectionReset
            | ErrorKind::BrokenPipe
            | ErrorKind::UnexpectedEof => Self::Ended("the audio server is not running".into()),
            _ => Self::Ended(format!("the audio server is not reached: {error}")),
        }
    }
}

/// Follows the server for as long as somebody reads: from when it is there to
/// when it goes, and again.
pub(super) async fn serve(shared: &Shared, say: &Say<Heard>) {
    let mut asks = shared.asked.lock().await;
    say.tell(Heard {
        status: Arc::new(ServiceStatus::plain(ServiceState::Starting)),
        now: None,
    });
    let socket = match &shared.place {
        Place::Socket(socket) => socket,
        Place::Unknown(why) => {
            say.tell(Heard::silent(ServiceState::Unsupported, why));
            while let Some(ask) = asks.recv().await {
                let _ = ask.answer.send(Err(ServiceError::unsupported(*why)));
            }
            return;
        }
    };
    let mut watch = None;
    let mut tries = Tries::default();
    loop {
        let mut watched = false;
        if tries.0 > 0 {
            // Before it is tried, so one that starts in between is not missed.
            // It looks at a few names of a directory that is in memory.
            let watch = watch.get_or_insert_with(Watcher::watch);
            watched = watch.settle(|| names_of(socket)).is_ok();
        }
        let mut known = None;
        let lost = match UnixStream::connect(socket).await {
            Ok(server) => talk(server, &mut asks, say, &mut known, &mut watch).await,
            Err(e) => e.into(),
        };
        say.tell(lost.heard());
        let lasted = known.map(|known| known.elapsed());
        let again = tries.failed(&lost, lasted, watched && watch.is_some());
        if again != Again::Now && wait(watch.as_ref(), again, &mut asks).await {
            tries.told();
        }
    }
}

/// When the server is tried again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Again {
    Now,
    After(Duration),
    /// Something has to change where it listens.
    Told,
}

/// How many times in a row there was no server.
#[derive(Default)]
struct Tries(usize);

impl Tries {
    /// It was `lost`, once it had `lasted` so long, or before it said anything.
    /// Whether it is `watched` where it listens.
    fn failed(&mut self, lost: &Lost, lasted: Option<Duration>, watched: bool) -> Again {
        if lasted.is_some_and(|lasted| lasted >= STEADY) {
            self.0 = 0;
        }
        self.0 += 1;
        match (self.0, lost) {
            // What is left is to watch, and it may be there by then.
            (1, _) => Again::Now,
            (_, Lost::Denied(_)) if watched => Again::Told,
            (n, _) => match RETRIES.get(n - 2) {
                Some(wait) => Again::After(*wait),
                None if watched => Again::Told,
                // With nobody to tell there is only the time.
                None => Again::After(RETRIES[RETRIES.len() - 1]),
            },
        }
    }

    /// Something changed, so what was tried before says nothing.
    fn told(&mut self) {
        self.0 = 1;
    }
}

/// Every name that decides what `socket` is, and nothing of what it is now: it
/// may be another user's, whose changes are not told.
fn names_of(socket: &Path) -> Result<Real, ServiceError> {
    let real = crate::paths::resolve(socket);
    let real = real.map_err(|e| ServiceError::refused(e.to_string()))?;
    Ok(Real {
        exists: false,
        ..real
    })
}

/// Waits until it is worth trying `again`, and says whether that is because
/// something changed where the server listens.
async fn wait(watch: Option<&Watch>, again: Again, asks: &mut UnboundedReceiver<Ask>) -> bool {
    let changed = async {
        match watch {
            Some(watch) => watch.changed().await,
            None => std::future::pending().await,
        }
    };
    let time = async {
        match again {
            Again::Now => {}
            Again::After(wait) => sleep(wait).await,
            Again::Told => std::future::pending().await,
        }
    };
    let (mut changed, mut time) = (std::pin::pin!(changed), std::pin::pin!(time));
    loop {
        tokio::select! {
            () = &mut changed => return true,
            () = &mut time => return false,
            Some(ask) = asks.recv() => refuse(ask),
        }
    }
}

/// There is nobody to do what is asked.
fn refuse(ask: Ask) {
    let _ = ask.answer.send(Err(ServiceError::Unavailable {
        service: "the audio server".into(),
    }));
}

/// Speaks with `server` until it goes, and says why it did. `known` is when it
/// had said what there is, and from then on there is nothing to `watch` for.
async fn talk(
    mut server: UnixStream,
    asks: &mut UnboundedReceiver<Ask>,
    say: &Say<Heard>,
    known: &mut Option<Instant>,
    watch: &mut Option<Watch>,
) -> Lost {
    match converse(&mut server, asks, say, known, watch).await {
        Ok(never) => match never {},
        Err(lost) => lost,
    }
}

async fn converse(
    server: &mut UnixStream,
    asks: &mut UnboundedReceiver<Ask>,
    say: &Say<Heard>,
    known: &mut Option<Instant>,
    watch: &mut Option<Watch>,
) -> Result<std::convert::Infallible, Lost> {
    let mut mixer = Mixer::new(Instant::now())?;
    let mut incoming = Incoming::default();
    let mut late = Some(Instant::now() + LATE);
    let (mut from, to) = server.split();
    loop {
        while !mixer.unsent().is_empty() {
            match to.try_write(mixer.unsent()) {
                Ok(count) => mixer.sent(count),
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) => return Err(e.into()),
            }
        }
        let next = if mixer.is_known() { mixer.next() } else { late };
        let time = async {
            match next {
                Some(next) => sleep_until(next).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            read = incoming.fill(&mut from) => {
                if read? == 0 {
                    return Err(std::io::Error::from(ErrorKind::UnexpectedEof).into());
                }
                let now = Instant::now();
                incoming.each(|message| mixer.hear(message, now))?;
            }
            ready = to.writable(), if !mixer.unsent().is_empty() => ready?,
            // Before it is known what there is they wait, but not for a server
            // that says nothing.
            Some(ask) = asks.recv(), if mixer.is_known() || late.is_none() => {
                let now = Instant::now();
                let mut next = Some(ask);
                while let Some(ask) = next {
                    if mixer.is_known() {
                        mixer.take(ask, now);
                    } else {
                        refuse(ask);
                    }
                    next = asks.try_recv().ok();
                }
            }
            () = time => {
                if mixer.is_known() {
                    mixer.expire(Instant::now())?;
                } else {
                    late = None;
                    say.tell(Heard::silent(ServiceState::Missing, SILENT));
                }
            }
        }
        let now = Instant::now();
        if let Some(heard) = mixer.heard(now) {
            known.get_or_insert(now);
            *watch = None;
            say.tell(heard);
        }
        mixer.speak(now)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_tried_less_and_less_and_then_when_something_changes() {
        let ended = || Lost::Ended("gone".into());
        let after = |ms| Again::After(Duration::from_millis(ms));
        let mut tries = Tries::default();
        let mut all = Vec::new();
        for _ in 0..6 {
            all.push(tries.failed(&ended(), None, true));
        }
        let less = [Again::Now, after(250), after(1_000), after(4_000)];
        assert_eq!(all[..4], less);
        assert_eq!(all[4..], [Again::Told; 2]);
        tries.told();
        assert_eq!(tries.failed(&ended(), None, true), after(250));

        // One that was there a while is looked for as at first, and one that
        // was not goes on as it was.
        assert_eq!(tries.failed(&ended(), Some(STEADY), true), Again::Now);
        let short = Some(STEADY / 2);
        assert_eq!(tries.failed(&ended(), short, true), after(250));
        assert_eq!(tries.failed(&ended(), short, true), after(1_000));
    }

    #[test]
    fn one_that_lets_nobody_in_is_not_tried_by_the_time_unless_there_is_only_that() {
        let denied = Lost::Denied("no".into());
        let mut tries = Tries::default();
        assert_eq!(tries.failed(&denied, None, false), Again::Now);
        assert_eq!(tries.failed(&denied, None, true), Again::Told);
        for _ in 0..9 {
            assert!(matches!(
                tries.failed(&denied, None, false),
                Again::After(_)
            ));
        }
    }
}
