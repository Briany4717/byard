//! `Sockets`: the small daemons a shell talks to (RFC-0083 §5).
//!
//! A socket is opened just before something is written to it, and closed as
//! soon as the answer ends. A server that serves one caller at a time, as a
//! compositor's request socket may, is never held up by one that says nothing.

use std::sync::Arc;

use byard_core::bridge::{Stream, feed};
use byard_macro::byard_controller;
use byard_project::desktop::DesktopConfig;

use crate::ServiceError;
use crate::paths::Allowed;

/// Sockets, inside what `[desktop.sockets]` allows.
#[byard_controller]
#[derive(Clone)]
pub struct Sockets {
    allowed: Arc<Allowed>,
}

#[byard_controller(needs("processes"))]
impl Sockets {
    /// Sends a text and gives everything that is answered.
    #[byard(deadline = "2s")]
    async fn ask(&self, path: String, text: String) -> Result<String, ServiceError> {
        system::ask(Arc::clone(&self.allowed), path, text).await
    }

    /// Every line a socket sends, after it was sent `hello`.
    fn lines(
        &self,
        path: String,
        hello: Option<String>,
    ) -> impl Stream<Item = Result<String, ServiceError>> {
        let allowed = Arc::clone(&self.allowed);
        feed(move |tx| async move {
            let mut lines = match system::lines(allowed, path, hello).await {
                Ok(lines) => lines,
                Err(e) => {
                    let _ = tx.send(Err(e)).await;
                    return;
                }
            };
            while let Some(line) = lines.next().await {
                if tx.send(Ok(line)).await.is_err() {
                    return;
                }
            }
        })
    }
}

impl Sockets {
    /// The service with what `config` allows. Paths with no place of their own
    /// start from `project`.
    #[must_use]
    pub fn new(config: &DesktopConfig, project: &std::path::Path) -> Self {
        Self {
            allowed: Arc::new(Allowed::new(
                &config.sockets,
                "[desktop.sockets] allow",
                project,
            )),
        }
    }
}

#[cfg(unix)]
mod system {
    use std::io;
    use std::path::Path;
    use std::sync::Arc;

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::UnixStream;

    use crate::ServiceError;
    use crate::lines::Lines;
    use crate::paths::{Allowed, Real};

    /// The most an answer can have: the 16 MiB a message to a view can, less
    /// what is around it.
    const ANSWER: u64 = 16 * 1024 * 1024 - 1024;

    pub async fn ask(
        allowed: Arc<Allowed>,
        path: String,
        text: String,
    ) -> Result<String, ServiceError> {
        let mut socket = open(allowed, &path).await?;
        let broken = |e: io::Error| ServiceError::refused(format!("`{path}`: {e}"));
        socket.write_all(text.as_bytes()).await.map_err(broken)?;
        // So one that reads to the end of the text knows where it is. One that
        // answered already may be gone, with its answer still to be read.
        let _ = socket.shutdown().await;
        let mut answer = Vec::new();
        socket
            .take(ANSWER + 1)
            .read_to_end(&mut answer)
            .await
            .map_err(broken)?;
        let answer = crate::lines::text(answer);
        if answer.len() as u64 > ANSWER {
            return Err(ServiceError::refused(format!(
                "`{path}` answered with more than the 16 MiB a view can be given"
            )));
        }
        Ok(answer)
    }

    pub async fn lines(
        allowed: Arc<Allowed>,
        path: String,
        hello: Option<String>,
    ) -> Result<Lines<UnixStream>, ServiceError> {
        let mut socket = open(allowed, &path).await?;
        if let Some(hello) = hello {
            // One that is gone already ends the lines at once.
            let _ = socket.write_all(hello.as_bytes()).await;
        }
        Ok(Lines::new(socket))
    }

    async fn open(allowed: Arc<Allowed>, path: &str) -> Result<UnixStream, ServiceError> {
        let asked = String::from(path);
        let real = tokio::task::spawn_blocking(move || allowed.check(&asked))
            .await
            .unwrap_or_else(|e| Err(ServiceError::refused(e.to_string())))?;
        connect(&real).await.map_err(|e| match e.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
                ServiceError::Unavailable {
                    service: path.into(),
                }
            }
            _ => ServiceError::refused(format!("`{path}` was not opened: {e}")),
        })
    }

    /// Connects to the socket that was checked: held first, by a descriptor
    /// that refuses a link, and then reached through that.
    #[cfg(target_os = "linux")]
    async fn connect(real: &Real) -> io::Result<UnixStream> {
        use rustix::fd::AsRawFd as _;

        let held = crate::paths::open::hold(&real.path)?;
        UnixStream::connect(Path::new(&format!("/proc/self/fd/{}", held.as_raw_fd()))).await
    }

    /// There is no reaching a socket through a descriptor here, so a link put
    /// on its path since it was checked would be followed.
    #[cfg(not(target_os = "linux"))]
    async fn connect(real: &Real) -> io::Result<UnixStream> {
        UnixStream::connect(Path::new(&real.path)).await
    }
}

#[cfg(windows)]
mod system {
    use std::future::{Ready, ready};
    use std::sync::Arc;

    use tokio::io::Empty;

    use crate::ServiceError;
    use crate::lines::Lines;
    use crate::paths::Allowed;

    pub fn ask(_: Arc<Allowed>, _: String, _: String) -> None<String> {
        none()
    }

    pub fn lines(_: Arc<Allowed>, _: String, _: Option<String>) -> None<Lines<Empty>> {
        none()
    }

    type None<T> = Ready<Result<T, ServiceError>>;

    fn none<T>() -> None<T> {
        ready(Err(ServiceError::unsupported(
            "`Sockets` is not on Windows",
        )))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use byard_core::bridge::HostValue;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::UnixListener;

    use super::*;
    use crate::paths::tests::Scratch;
    use crate::testing::{call, kind, open, soon, text};

    fn sockets(scratch: &Scratch) -> Sockets {
        let config = DesktopConfig {
            sockets: vec!["*.sock".into()],
            ..DesktopConfig::default()
        };
        Sockets::new(&config, &scratch.0)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_daemon_is_asked_and_the_socket_closed_when_it_has_answered() {
        let scratch = Scratch::new("ask");
        let daemon = UnixListener::bind(scratch.0.join("d.sock")).unwrap();
        let serving = tokio::spawn(async move {
            let (mut caller, _) = daemon.accept().await.unwrap();
            let mut asked = String::new();
            // The end of the text is told, for one that reads to it.
            caller.read_to_string(&mut asked).await.unwrap();
            caller.write_all(b"you said ").await.unwrap();
            caller.write_all(asked.as_bytes()).await.unwrap();
        });
        let args = vec![text("d.sock"), text("hello")];
        let answer = call(&sockets(&scratch), "ask", args).await;
        assert_eq!(answer, Ok(text("you said hello")));
        soon("the daemon", serving).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_socket_is_opened_when_there_is_something_to_write() {
        let scratch = Scratch::new("order");
        let daemon = UnixListener::bind(scratch.0.join("d.sock")).unwrap();
        let sockets = sockets(&scratch);
        let mut events = open(&sockets, "lines", vec![text("d.sock"), text("subscribe\n")]);
        let serving = async {
            let (mut caller, _) = daemon.accept().await.unwrap();
            // What it says is there as soon as it is.
            let mut hello = [0; 10];
            caller.read_exact(&mut hello).await.unwrap();
            assert_eq!(&hello, b"subscribe\n");
            caller.write_all(b"one\ntwo\n").await.unwrap();
            caller
        };
        let (caller, first) = tokio::join!(serving, events.next());
        assert_eq!(first, Some(Ok(text("one"))));
        assert_eq!(events.next().await, Some(Ok(text("two"))));
        drop(caller);
        assert_eq!(events.next().await, None, "the daemon ended: `done`");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_view_going_closes_the_socket() {
        let scratch = Scratch::new("close");
        let daemon = UnixListener::bind(scratch.0.join("d.sock")).unwrap();
        let sockets = sockets(&scratch);
        let mut events = open(&sockets, "lines", vec![text("d.sock"), HostValue::Unit]);
        let serving = async {
            let (mut caller, _) = daemon.accept().await.unwrap();
            caller.write_all(b"one\n").await.unwrap();
            caller
        };
        let (mut caller, _) = tokio::join!(serving, events.next());
        drop(events);
        let read = soon("the end", caller.read(&mut [0; 8])).await;
        assert_eq!(read.unwrap(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_is_not_allowed_or_not_there_is_an_error() {
        let scratch = Scratch::new("none");
        let secret = UnixListener::bind(scratch.0.join("secret")).unwrap();
        scratch.link("way.sock", "secret");
        let sockets = sockets(&scratch);
        for (path, expected) in [
            ("secret", "denied"),
            ("way.sock", "denied"),
            ("nobody.sock", "unavailable"),
        ] {
            let error = call(&sockets, "ask", vec![text(path), text("x")]).await;
            assert_eq!(kind(&error.unwrap_err()), expected, "{path}");
            let mut lines = open(&sockets, "lines", vec![text(path), HostValue::Unit]);
            let error = lines.next().await.unwrap().unwrap_err();
            assert_eq!(kind(&error), expected, "{path}");
        }
        let nobody = std::time::Duration::from_millis(1);
        assert!(tokio::time::timeout(nobody, secret.accept()).await.is_err());
    }
}
