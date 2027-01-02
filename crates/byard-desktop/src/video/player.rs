//! The half of a video that is a task: it tells the player what the element
//! says, and draws its frames as large as they are shown.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use byard_core::Wake;
use byard_core::task::Handle;
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::Allowed;
use super::mpv::{Player, Told};
use crate::ServiceError;

/// How long a picture that does not move keeps the size it was drawn at while
/// its box changes.
const SETTLE: Duration = Duration::from_millis(80);

/// A frame as it is uploaded: 8-bit RGBA.
pub(super) struct Frame {
    pub size: (u32, u32),
    pub pixels: Vec<u8>,
}

/// What the task has for the view.
#[derive(Default)]
pub(super) struct News {
    pub frame: Option<Frame>,
    /// Whether a frame went by while nobody took the one before.
    pub missed: bool,
    /// How large the picture is by itself.
    pub size: (u32, u32),
    pub time: Option<f64>,
    pub duration: Option<f64>,
    pub ended: bool,
    pub failed: Option<String>,
}

/// What the view has the task do.
pub(super) enum Order {
    Play(String),
    /// Sets a property of the player.
    Set(&'static str, String),
    Seek(f64),
    /// Draws the frames this large.
    Size((u32, u32)),
    /// Draws the frame that is shown again.
    Again,
    Save(String),
}

/// A player, for the view. It ends when this is dropped.
pub(super) struct Live {
    news: Arc<Mutex<News>>,
    orders: mpsc::UnboundedSender<Order>,
}

impl Live {
    pub fn start(allowed: &Arc<Allowed>, pool: &Handle, wake: Wake) -> Self {
        let (orders, listen) = mpsc::unbounded_channel();
        let news = Arc::new(Mutex::new(News::default()));
        let attended = Attended {
            news: Arc::clone(&news),
            allowed: Arc::clone(allowed),
            wake,
            size: (0, 0),
            shown: false,
        };
        pool.spawn(attended.attend(listen));
        Self { news, orders }
    }

    pub fn tell(&self, order: Order) {
        // With no player there is nobody to tell, and it was said.
        let _ = self.orders.send(order);
    }

    pub fn news(&self) -> MutexGuard<'_, News> {
        self.news.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct Attended {
    news: Arc<Mutex<News>>,
    allowed: Arc<Allowed>,
    wake: Wake,
    /// How large the frames are drawn.
    size: (u32, u32),
    /// Whether there has been one to draw again.
    shown: bool,
}

impl Attended {
    async fn attend(mut self, mut orders: mpsc::UnboundedReceiver<Order>) {
        // Reading its libraries and ending its threads both wait.
        let player = match tokio::task::spawn_blocking(Player::new).await {
            Ok(Ok(player)) => player,
            Ok(Err(why)) => return self.fail(why),
            Err(_) => return,
        };
        let player = self.follow(player, &mut orders).await;
        let _ = tokio::task::spawn_blocking(move || drop(player)).await;
    }

    /// Goes on until the view is gone, and gives the player back.
    async fn follow(
        &mut self,
        mut player: Player,
        orders: &mut mpsc::UnboundedReceiver<Order>,
    ) -> Player {
        let (events, frames) = (Arc::clone(&player.events), Arc::clone(&player.frames));
        // When the frame that is shown is drawn again, if none comes before.
        let mut again: Option<Instant> = None;
        loop {
            tokio::select! {
                () = events.notified() => {
                    while let Some(told) = player.told() {
                        self.hear(told);
                    }
                }
                () = frames.notified() => {
                    if player.has_frame() {
                        (self.shown, again) = (true, None);
                        self.draw(&mut player, false);
                    }
                }
                () = until(again), if again.is_some() => {
                    again = None;
                    if self.shown {
                        self.draw(&mut player, true);
                    }
                }
                order = orders.recv() => match order {
                    None => return player,
                    Some(Order::Size(size)) => {
                        self.size = size;
                        again.get_or_insert_with(|| Instant::now() + SETTLE);
                    }
                    Some(Order::Again) => again = Some(Instant::now()),
                    Some(order) => {
                        self.shown &= !matches!(order, Order::Play(_));
                        self.obey(&player, order);
                    }
                },
            }
        }
    }

    fn obey(&self, player: &Player, order: Order) {
        match order {
            Order::Play(what) => match self.allowed.to_play(&what) {
                Ok(Source { at, live }) => {
                    *self.lock() = News::default();
                    if live {
                        player.command(&["apply-profile", "low-latency"]);
                    }
                    player.command(&["loadfile", &at]);
                }
                Err(error) => {
                    player.command(&["stop"]);
                    self.fail(error.to_string());
                }
            },
            Order::Set(name, value) => player.command(&["set", name, &value]),
            Order::Seek(seconds) => {
                player.command(&["seek", &seconds.to_string(), "absolute+exact"]);
            }
            Order::Save(path) => match self.allowed.to_save(&path) {
                Ok(path) => player.command(&["screenshot-to-file", &path, "video"]),
                Err(error) => self.fail(error.to_string()),
            },
            Order::Size(_) | Order::Again => {}
        }
    }

    fn hear(&self, told: Told) {
        let side = |side: i64| u32::try_from(side).unwrap_or(0);
        let mut news = self.lock();
        match told {
            Told::Time(at) => {
                // With a frame that shows it, which wakes the view.
                news.time = Some(at);
                return;
            }
            Told::Duration(seconds) => news.duration = Some(seconds),
            Told::Width(width) => news.size.0 = side(width),
            Told::Height(height) => news.size.1 = side(height),
            Told::Over(false) => return,
            Told::Over(true) => news.ended = true,
            Told::Failed(why) => news.failed = Some(why.to_string_lossy().into_owned()),
        }
        drop(news);
        self.wake.view();
    }

    /// Draws the frame the player has to show. When nobody took the last one
    /// the view is out of sight, and it goes by.
    fn draw(&self, player: &mut Player, whatever: bool) {
        let bytes = self.size.0 as usize * self.size.1 as usize * 4;
        let kept = {
            let mut news = self.lock();
            if bytes == 0 || news.frame.is_some() && !whatever {
                news.missed = true;
                drop(news);
                return player.skip();
            }
            news.frame.take()
        };
        let mut pixels = kept.map_or_else(Vec::new, |frame| frame.pixels);
        pixels.resize(bytes, 0);
        player.draw(self.size, &mut pixels);
        let mut news = self.lock();
        news.frame = Some(Frame {
            size: self.size,
            pixels,
        });
        news.missed = false;
        drop(news);
        self.wake.view();
    }

    fn fail(&self, why: String) {
        self.lock().failed = Some(why);
        self.wake.view();
    }

    fn lock(&self) -> MutexGuard<'_, News> {
        self.news.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

async fn until(at: Option<Instant>) {
    if let Some(at) = at {
        tokio::time::sleep_until(at).await;
    }
}

/// Whether `path` is a camera's.
pub(super) fn is_camera(path: &str) -> bool {
    cfg!(unix) && path.starts_with("/dev/video")
}

/// Something to play.
#[derive(Debug, PartialEq, Eq)]
struct Source {
    /// Where it is, as the player writes it.
    at: String,
    /// Whether it comes as it happens, as from a camera.
    live: bool,
}

impl Allowed {
    /// What `what` names, when the program may see it: an address of the web,
    /// or a file or a camera that `[desktop.files] read` allows.
    fn to_play(&self, what: &str) -> Result<Source, ServiceError> {
        if let Some((scheme, _)) = what.split_once("://") {
            return if matches!(scheme, "http" | "https") {
                Ok(Source {
                    at: String::from(what),
                    live: false,
                })
            } else {
                Err(ServiceError::denied(format!(
                    "a `Video` plays a file, a camera or an address of the web, and `{what}` is \
                     none"
                )))
            };
        }
        let path = text(self.read.check(what)?.path, what)?;
        // A word of its own is an option to the player, and no path is one.
        let live = is_camera(&path);
        let at = if live {
            format!("av://v4l2:{path}")
        } else {
            path
        };
        Ok(Source { at, live })
    }

    /// The path of a file to write, when `[desktop.files] write` allows it.
    fn to_save(&self, path: &str) -> Result<String, ServiceError> {
        text(self.write.check(path)?.path, path)
    }
}

/// `path` as the player takes it. All of them begin with a slash, so none is
/// taken for anything else.
fn text(path: PathBuf, asked: &str) -> Result<String, ServiceError> {
    path.into_os_string()
        .into_string()
        .map_err(|_| ServiceError::refused(format!("the name of `{asked}` is not text")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_may_be_read_is_played() {
        let scratch = crate::paths::tests::Scratch::new("played");
        let film = scratch.file("film.mkv", "");
        let film = film.to_str().unwrap();
        let allowed = Allowed::new(&[String::from(film)], &[], std::path::Path::new("/"));
        let played = allowed.to_play(film).unwrap();
        assert!(played.at.ends_with("film.mkv") && !played.live);
        assert!(allowed.to_play("https://example.org/a.webm").is_ok());
        for no in [
            "/etc/passwd",
            "file:///etc/passwd",
            "av://lavfi:testsrc",
            "/dev/video0",
        ] {
            let denied = allowed.to_play(no);
            assert!(
                matches!(denied, Err(ServiceError::Denied { .. })),
                "{no}: {denied:?}"
            );
        }
        assert!(allowed.to_save("/tmp/photo.png").is_err());

        let camera = Allowed::new(
            &[String::from("/dev/video*")],
            &[],
            std::path::Path::new("/"),
        );
        let played = camera.to_play("/dev/video7").unwrap();
        if cfg!(unix) {
            assert_eq!(played.at, "av://v4l2:/dev/video7");
            assert!(played.live);
        } else {
            assert_eq!(
                std::path::Path::new(&played.at),
                std::path::Path::new("/dev/video7")
            );
            assert!(!played.live);
        }
    }
}
