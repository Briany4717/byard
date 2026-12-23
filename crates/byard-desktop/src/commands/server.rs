//! The end of the program that is called.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::task::JoinSet;

use super::system::{self, Claim, Instance};
use super::wire::{self, Answer, Request, WAIT};
use super::{Listeners, Shared};
use crate::shared::Say;
use crate::{ServiceState, ServiceStatus};

/// The most callers at once. The next ones wait to be let in.
const CALLERS: usize = 64;

/// That this process is the only instance of its app, once it is. It stays so
/// until it ends: what another one is told does not depend on what a view of
/// this one shows.
#[derive(Default)]
pub(super) struct Held(Mutex<Option<Instance>>);

impl Held {
    pub fn with(instance: Instance) -> Self {
        Self(Mutex::new(Some(instance)))
    }

    /// Whether it is, or the process that is.
    fn claim(&self, app: &str) -> std::io::Result<Option<u32>> {
        let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if held.is_none() {
            match system::claim(app)? {
                Claim::Ours(instance) => *held = Some(instance),
                Claim::Theirs(pid) => return Ok(Some(pid)),
            }
        }
        Ok(None)
    }
}

/// Lets callers in, and says how that goes.
pub(super) async fn serve(shared: &Shared, say: &Say<ServiceStatus>) {
    let failed = |e: &std::io::Error| {
        let message = format!("the commands of `{}` cannot be called: {e}", shared.app);
        eprintln!("byard: Commands: {message}");
        say.tell(ServiceStatus {
            state: ServiceState::Denied,
            message,
            owner: None,
        });
    };
    let mut told = None;
    loop {
        match shared.instance.claim(&shared.app) {
            Ok(None) => break,
            Ok(Some(pid)) => {
                if told != Some(pid) {
                    told = Some(pid);
                    let message = format!(
                        "another instance of `{}`, process {pid}, takes its commands",
                        shared.app
                    );
                    eprintln!("byard: Commands: {message}");
                    say.tell(ServiceStatus {
                        state: ServiceState::Taken,
                        message,
                        owner: Some(format!("{} ({pid})", shared.app)),
                    });
                }
                if let Err(e) = system::ended(&shared.app, pid).await {
                    failed(&e);
                    return;
                }
            }
            Err(e) => {
                failed(&e);
                return;
            }
        }
    }
    let mut door = match system::Door::open(&shared.app) {
        Ok(door) => door,
        Err(e) => {
            failed(&e);
            return;
        }
    };
    say.tell(ServiceStatus::plain(ServiceState::Ready));
    let mut callers = JoinSet::new();
    loop {
        tokio::select! {
            caller = door.next(), if callers.len() < CALLERS => match caller {
                Ok(caller) => {
                    let listeners = std::sync::Arc::clone(&shared.listeners);
                    callers.spawn(async move {
                        // A caller that went away is nobody's trouble.
                        let _ = attend(caller, &listeners).await;
                    });
                }
                // Out of descriptors, or it was gone or another user before it
                // was let in. The next one may do better, a little later.
                Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
            },
            Some(_) = callers.join_next() => {}
        }
    }
}

/// Reads what one caller asks and answers it.
async fn attend(
    mut caller: impl AsyncRead + AsyncWrite + Unpin,
    listeners: &Listeners,
) -> std::io::Result<()> {
    let mut asked = Vec::new();
    // One that says nothing does not keep its place.
    tokio::time::timeout(WAIT, async {
        while asked.last() != Some(&b'\n') && asked.len() <= wire::LINE {
            if caller.read_buf(&mut asked).await? == 0 {
                break;
            }
        }
        std::io::Result::Ok(())
    })
    .await??;
    let answer = match serde_json::from_slice(&asked)? {
        Request::List => Answer::Names(listeners.names()),
        Request::Call { name, args } => listeners.call(&name, args).await,
    };
    caller.write_all(&wire::line(&answer)?).await?;
    system::let_go(caller).await
}
