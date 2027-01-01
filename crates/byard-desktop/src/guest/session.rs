//! The task between an app in a panel and the view that shows it.

use std::io;
use std::os::unix::net::UnixStream as Ends;
use std::os::unix::process::CommandExt as _;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use byard_core::platform::{CursorIcon, EventKind, InputEvent};
use byard_core::scene::VERSION;
use byard_core::scene::talk::{ToGuest, ToHost, length};
use byard_core::task::Handle;
use byard_core::{Wake, scene};
use byard_project::extension::INSIDE;
use rustix::fd::OwnedFd;
use rustix::process::{Signal, kill_process_group};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::mpsc;

use super::{Allowed, find, is_project};
use crate::ServiceError;
use crate::processes::program::{GRACE, Leader, code};

/// How long an app has to say its first word. A large one reads its project,
/// its fonts and its pictures before it.
const PATIENCE: Duration = Duration::from_secs(20);

/// How much an app may leave unheard before the pointer's way there is not
/// worth telling.
const BEHIND: usize = 32 << 10;

/// What an app said that the view has not taken.
#[derive(Debug, Default)]
pub(super) struct News {
    pub scene: Option<Vec<u8>>,
    /// How the pointer looks over it, and its caret.
    pub state: Option<(CursorIcon, Option<[f32; 4]>)>,
    pub title: Option<String>,
    pub copied: Option<String>,
    /// Whether it asked for what is on the clipboard.
    pub pastes: bool,
    pub ended: Option<i64>,
    pub failed: Option<String>,
}

/// An app that runs, for the view. It ends when this is dropped.
pub(super) struct Live {
    news: Arc<Mutex<News>>,
    words: mpsc::UnboundedSender<Vec<u8>>,
    /// How many bytes it has not heard.
    pub(super) unheard: Arc<AtomicUsize>,
}

impl Live {
    /// Starts the app `src` names, on the pool.
    pub fn start(src: String, allowed: &Arc<Allowed>, pool: &Handle, wake: Wake) -> Self {
        let (live, attended, words) = Self::pair(wake);
        let allowed = Arc::clone(allowed);
        pool.spawn(async move {
            match run(&src, &allowed) {
                Ok((program, stream)) => attended.attend(Some(program), stream, words).await,
                Err(error) => attended.say(|news| news.failed = Some(error.to_string())),
            }
        });
        live
    }

    pub(super) fn pair(wake: Wake) -> (Self, Attended, mpsc::UnboundedReceiver<Vec<u8>>) {
        let news = Arc::new(Mutex::new(News::default()));
        let unheard = Arc::new(AtomicUsize::new(0));
        let (words, listen) = mpsc::unbounded_channel();
        let attended = Attended {
            news: Arc::clone(&news),
            unheard: Arc::clone(&unheard),
            wake,
        };
        let live = Self {
            news,
            words,
            unheard,
        };
        (live, attended, listen)
    }

    pub fn news(&self) -> MutexGuard<'_, News> {
        self.news.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn tell(&self, said: &ToGuest) {
        let mut bytes = Vec::new();
        said.write(&mut bytes);
        self.unheard.fetch_add(bytes.len(), Ordering::Relaxed);
        // One that ended hears nothing.
        let _ = self.words.send(bytes);
    }

    /// Passes an event on. Where the pointer went is left out for an app that
    /// does not listen, which would hear of it all at once later.
    pub fn pass(&self, event: InputEvent) {
        let way = matches!(
            event.kind,
            EventKind::PointerMove | EventKind::Wheel | EventKind::Scroll
        );
        if !way || self.unheard.load(Ordering::Relaxed) < BEHIND {
            self.tell(&ToGuest::Input(event));
        }
    }
}

/// Starts the app, and gives our end of what leads to it. Called on the pool.
fn run(src: &str, allowed: &Allowed) -> Result<(Leader, UnixStream), ServiceError> {
    let path = find(src, allowed)?;
    let started = || -> io::Result<(Leader, UnixStream)> {
        let (ours, theirs) = Ends::pair()?;
        ours.set_nonblocking(true)?;
        let mut command = if is_project(&path) {
            let mut command = Command::new(std::env::current_exe()?);
            command.args([INSIDE.as_ref(), path.as_os_str()]);
            command
        } else {
            let mut command = Command::new(&path);
            command.arg(INSIDE);
            command
        };
        let child = command
            .stdin(Stdio::from(OwnedFd::from(theirs)))
            .stdout(Stdio::null())
            .process_group(0)
            .spawn()?;
        // It has our copy of its end, and its end is how it is known to be over.
        drop(command);
        Ok((Leader::new(child)?, UnixStream::from_std(ours)?))
    };
    started().map_err(|e| ServiceError::refused(format!("`{src}` was not started: {e}")))
}

/// The half of a session that is a task.
pub(super) struct Attended {
    news: Arc<Mutex<News>>,
    unheard: Arc<AtomicUsize>,
    wake: Wake,
}

impl Attended {
    fn say(&self, what: impl FnOnce(&mut News)) {
        what(&mut self.news.lock().unwrap_or_else(PoisonError::into_inner));
        self.wake.view();
    }

    /// Goes on until the app is over, or nobody shows it.
    pub(super) async fn attend(
        self,
        mut program: Option<Leader>,
        stream: UnixStream,
        mut words: mpsc::UnboundedReceiver<Vec<u8>>,
    ) {
        let (mut from, mut to) = stream.into_split();
        let over = tokio::select! {
            over = self.listen(&mut from) => Some(over),
            () = self.speak(&mut to, &mut words) => None,
        };
        // With our end closed it knows that it is over.
        drop((from, to));
        let code = match &mut program {
            Some(program) => end(program).await,
            None => 0,
        };
        match over {
            // The view went, and takes no news.
            None => {}
            Some(Ok(())) => self.say(|news| news.ended = Some(code)),
            Some(Err(why)) => self.say(|news| news.failed = Some(why)),
        }
    }

    /// Says to the app what the view has for it.
    async fn speak(&self, to: &mut OwnedWriteHalf, words: &mut mpsc::UnboundedReceiver<Vec<u8>>) {
        while let Some(bytes) = words.recv().await {
            if to.write_all(&bytes).await.is_err() {
                // It is over, which who listens hears too, with what it said
                // last.
                std::future::pending::<()>().await;
            }
            self.unheard.fetch_sub(bytes.len(), Ordering::Relaxed);
        }
    }

    /// Hears the app out. `Err` is why it is not listened to any more.
    async fn listen(&self, from: &mut OwnedReadHalf) -> Result<(), String> {
        let first = tokio::time::timeout(PATIENCE, self.hear(from));
        match first.await {
            Err(_) => return Err(String::from("it did not say that it is an app to show")),
            // Its own words are with the log.
            Ok(Ok(None)) => return Ok(()),
            Ok(Ok(Some(ToHost::Hello(VERSION)))) => {}
            Ok(Ok(Some(ToHost::Hello(_)))) => {
                return Err(String::from(
                    "it was built with another version of Byard, which this one cannot show",
                ));
            }
            Ok(Ok(Some(_))) => return Err(String::from("it is no app to show")),
            Ok(Err(why)) => return Err(why),
        }
        while let Some(said) = self.hear(from).await? {
            let mut twice = false;
            self.say(|news| match said {
                // The one before was not taken, and it was told to wait.
                ToHost::Scene(scene) => twice = news.scene.replace(scene).is_some(),
                ToHost::State { cursor, typing } => {
                    let caret = typing.map(|(at, _)| [at.x, at.y, at.width, at.height]);
                    news.state = Some((cursor, caret));
                }
                ToHost::Title(title) => news.title = Some(title),
                ToHost::Copy(text) => news.copied = Some(text),
                ToHost::Paste => news.pastes = true,
                ToHost::Hello(_) => {}
            });
            if twice {
                return Err(String::from("the app does not wait for its turn"));
            }
        }
        Ok(())
    }

    /// The next thing it says, or `None` when it says no more.
    async fn hear(&self, from: &mut OwnedReadHalf) -> Result<Option<ToHost>, String> {
        let mut head = [0; 4];
        if from.read_exact(&mut head).await.is_err() {
            return Ok(None);
        }
        let wrong = |why: scene::Refused| format!("the app said what no app does: {why}");
        let length = length(head).map_err(wrong)?;
        // No more room is taken than what comes.
        let mut message = Vec::with_capacity(length.min(64 << 10));
        let all = from.take(length as u64).read_to_end(&mut message).await;
        if all.is_err() || message.len() < length {
            return Ok(None);
        }
        ToHost::read(message).map(Some).map_err(wrong)
    }
}

/// Waits for an app whose end was closed, makes one that stays, and gives its
/// exit code.
async fn end(program: &mut Leader) -> i64 {
    if let Ok(ended) = tokio::time::timeout(GRACE, program.wait()).await {
        return ended.map_or(-1, code);
    }
    if let Ok(group) = program.group() {
        let _ = kill_process_group(group, Signal::KILL);
    }
    program.wait().await.map_or(-1, code)
}
