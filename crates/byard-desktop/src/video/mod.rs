//! `Video`: a film or a camera in a view (RFC-0096).

use std::path::Path;
use std::sync::Arc;

use byard_core::Wake;
use byard_core::bridge::HostValue;
use byard_core::render::{
    AttachCtx, ImageFit, Layout, NativeView, PersistentTexture, RenderCtx, TextureDesc,
    TextureFormat, TextureKey,
};
use byard_core::task::Handle;
use byard_project::desktop::DesktopConfig;
use byard_project::extension::Setup;

use crate::paths::allow;

mod mpv;
mod player;
#[cfg(test)]
mod tests;

use player::{Live, Order};

/// The files a video may come from, and a picture of it may go to.
pub(crate) struct Allowed {
    read: allow::Allowed,
    write: allow::Allowed,
}

impl Allowed {
    fn new(read: &[String], write: &[String], project: &Path) -> Self {
        Self {
            read: allow::Allowed::new(read, "[desktop.files] read", project),
            write: allow::Allowed::new(write, "[desktop.files] write", project),
        }
    }
}

/// Has the app of `setup` play what its manifest lets `Files` read.
pub(crate) fn bring(config: &DesktopConfig, setup: &mut Setup<'_>) {
    byard_core::render::registry::register::<Video>();
    let allowed = Allowed::new(&config.read, &config.write, setup.project);
    setup.share(Arc::new(allowed));
}

/// The one texture a video has.
const FRAME: TextureKey = TextureKey::new(0);

/// How much later the time is told again, so that a label with it is not drawn
/// with every frame.
const TICK: f64 = 0.25;

/// A film or a camera, as large as its box.
///
/// ```byld
/// Video #[src: path, playing: going, time(t) => at = t, ended => going = false] as film
/// ```
#[byard_macro::native_view(name = "Video", role = "image")]
pub struct Video {
    /// A file, `/dev/video0` or an address of the web.
    #[prop]
    src: String,
    #[prop]
    playing: bool,
    /// How loud it is, from `0` to `1`.
    #[prop]
    volume: f64,
    #[prop]
    muted: bool,
    /// Whether it begins again when it ends.
    #[prop]
    looping: bool,
    /// How fast it goes: `1` is as it was filmed.
    #[prop]
    speed: f64,
    /// How it fills a box of another shape: `"contain"`, `"cover"` or
    /// `"fill"`.
    #[prop]
    fit: String,
    /// Where it is, in seconds, four times a second as it goes.
    #[event]
    #[expect(dead_code, reason = "declares the event for the catalog")]
    time: (),
    /// How long it is, in seconds, once it is known.
    #[event]
    #[expect(dead_code, reason = "declares the event for the catalog")]
    duration: (),
    /// It got to its end.
    #[event]
    #[expect(dead_code, reason = "declares the event for the catalog")]
    ended: (),
    /// It cannot be played, or saved, and why.
    #[event]
    #[expect(dead_code, reason = "declares the event for the catalog")]
    failed: (),

    allowed: Option<Arc<Allowed>>,
    pool: Option<Handle>,
    wake: Option<Wake>,
    live: Option<Live>,
    /// What the player was told last.
    told: Told,
    /// The time the element was told last.
    at: f64,
    /// How large the picture is by itself.
    size: (u32, u32),
    picture: Option<PersistentTexture>,
}

/// What a player was told, each as the element says it.
#[derive(Default)]
struct Told {
    src: String,
    playing: Option<bool>,
    volume: Option<f64>,
    muted: Option<bool>,
    looping: Option<bool>,
    speed: Option<f64>,
    size: (u32, u32),
}

impl Default for Video {
    fn default() -> Self {
        Self {
            src: String::new(),
            playing: true,
            volume: 1.0,
            muted: false,
            looping: false,
            speed: 1.0,
            fit: String::new(),
            time: (),
            duration: (),
            ended: (),
            failed: (),
            allowed: None,
            pool: None,
            wake: None,
            live: None,
            told: Told::default(),
            at: 0.0,
            size: (0, 0),
            picture: None,
        }
    }
}

#[byard_macro::commands]
impl NativeView for Video {
    fn attach(&mut self, cx: &AttachCtx<'_>) {
        self.allowed = cx.shared::<Allowed>();
        if let Some(pool) = cx.pool() {
            self.pool = Some(Handle::clone(pool));
        }
        self.wake = Some(cx.wake());
    }

    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        self.play();
        self.hear(cx);
        self.ask_for(layout, cx.scale());
        if let Some(picture) = self.picture {
            // Asked for in each frame, so that it is not let go of.
            let picture = cx.texture(FRAME, picture.desc());
            let fit = match self.fit.as_str() {
                "cover" => ImageFit::Cover,
                "fill" => ImageFit::Fill,
                _ => ImageFit::Contain,
            };
            cx.draw_texture(picture, layout, fit);
        }
    }

    fn on_texture_lost(&mut self, _: TextureKey) {
        self.picture = None;
        if let Some(live) = &self.live {
            live.tell(Order::Again);
        }
    }

    /// Goes to `seconds` from the beginning.
    #[command]
    fn seek(&mut self, seconds: f64) {
        if let Some(live) = self.live.as_ref().filter(|_| seconds.is_finite()) {
            live.tell(Order::Seek(seconds.max(0.0)));
        }
    }

    /// Writes the picture that is shown to the file at `path`, as large as it
    /// was filmed: a PNG or a JPEG, as its name says.
    #[command]
    fn save(&mut self, path: String) {
        if let Some(live) = &self.live {
            live.tell(Order::Save(path));
        }
    }
}

/// Takes `new` when it is another than what was told, to tell it.
fn another<T: PartialEq + Copy>(told: &mut Option<T>, new: T) -> Option<T> {
    (told.replace(new) != Some(new)).then_some(new)
}

impl Video {
    /// Has the player play what the element says, as it says it.
    fn play(&mut self) {
        let other = player::is_camera(&self.told.src) != player::is_camera(&self.src);
        if self.src.is_empty() || other && !self.told.src.is_empty() {
            // The player goes, with its decoders and its threads. One that was
            // set to show a camera at once is no good for a film.
            if self.live.take().is_some() {
                self.told = Told::default();
                self.picture = None;
            }
        }
        if self.src.is_empty() {
            return;
        }
        if self.live.is_none() {
            let (Some(allowed), Some(pool), Some(wake)) = (&self.allowed, &self.pool, &self.wake)
            else {
                return;
            };
            self.live = Some(Live::start(allowed, pool, Wake::clone(wake)));
        }
        let Some(live) = &self.live else {
            return;
        };
        let word = |yes: bool| String::from(if yes { "yes" } else { "no" });
        let set = |name, value| live.tell(Order::Set(name, value));
        if let Some(playing) = another(&mut self.told.playing, self.playing) {
            set("pause", word(!playing));
        }
        if let Some(volume) = another(&mut self.told.volume, self.volume) {
            // Its scale is the one of the ear.
            set("volume", (volume.clamp(0.0, 1.0) * 100.0).to_string());
        }
        if let Some(muted) = another(&mut self.told.muted, self.muted) {
            // Its sound is not even decoded.
            set("aid", String::from(if muted { "no" } else { "auto" }));
        }
        if let Some(looping) = another(&mut self.told.looping, self.looping) {
            set(
                "loop-file",
                String::from(if looping { "inf" } else { "no" }),
            );
        }
        if let Some(speed) = another(&mut self.told.speed, self.speed) {
            set("speed", speed.clamp(0.1, 10.0).to_string());
        }
        if self.told.src != self.src {
            self.told.src = String::from(self.src.as_str());
            self.at = f64::NEG_INFINITY;
            live.tell(Order::Play(String::from(self.src.as_str())));
        }
    }

    /// Takes what the player has to tell: a frame, and news.
    fn hear(&mut self, cx: &mut RenderCtx<'_>) {
        let Some(live) = &self.live else {
            return;
        };
        let mut news = live.news();
        let frame = news.frame.take();
        let missed = std::mem::take(&mut news.missed);
        let (time, duration) = (news.time.take(), news.duration.take());
        let ended = std::mem::take(&mut news.ended);
        let failed = news.failed.take();
        self.size = news.size;
        drop(news);
        if let Some(frame) = frame {
            let (width, height) = frame.size;
            let desc = TextureDesc::new(frame.size, TextureFormat::Rgba8Srgb);
            self.picture = Some(cx.texture(FRAME, desc));
            cx.write_texture(FRAME, (0, 0, width, height), frame.pixels);
        }
        if missed {
            live.tell(Order::Again);
        }
        if let Some(time) = time.filter(|time| (time - self.at).abs() >= TICK) {
            self.at = time;
            cx.raise("time", HostValue::Float(time));
        }
        if let Some(duration) = duration {
            cx.raise("duration", HostValue::Float(duration));
        }
        if ended {
            cx.raise("ended", HostValue::Unit);
        }
        if let Some(why) = failed {
            cx.raise("failed", HostValue::Str(why));
        }
    }

    /// Has the frames drawn as large as they are shown, and no larger than they
    /// are.
    fn ask_for(&mut self, layout: Layout, scale: f32) {
        let size = shown(
            (layout.width(), layout.height()),
            self.size,
            scale,
            &self.fit,
        );
        if let Some(live) = self.live.as_ref().filter(|_| size != self.told.size) {
            self.told.size = size;
            live.tell(Order::Size(size));
        }
    }
}

/// How many pixels a picture of `size` takes in a `room` of logical ones.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]
fn shown(room: (f32, f32), size: (u32, u32), scale: f32, fit: &str) -> (u32, u32) {
    let (width, height) = (size.0 as f32, size.1 as f32);
    let (across, down) = (room.0 * scale / width, room.1 * scale / height);
    if !(across.is_finite() && down.is_finite()) || across <= 0.0 || down <= 0.0 {
        return (0, 0);
    }
    let (across, down) = match fit {
        "fill" => (across, down),
        "cover" => (across.max(down), across.max(down)),
        _ => (across.min(down), across.min(down)),
    };
    let pixels = |length: f32, by: f32| (length * by.min(1.0)).round().max(1.0) as u32;
    (pixels(width, across), pixels(height, down))
}
