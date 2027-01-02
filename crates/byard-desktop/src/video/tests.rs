use std::time::Duration;

use byard_core::frame::RenderFrame;
use byard_core::relay::{WakeHub, WakeSlot};
use byard_core::render::{NativeViewId, OwnedTextureSource, Shared};

use super::*;
use crate::testing::LIMIT;

#[test]
fn a_frame_is_as_large_as_it_is_shown() {
    let film = (1920, 1080);
    let room = (320.0, 320.0);
    assert_eq!(shown(room, film, 1.0, ""), (320, 180));
    assert_eq!(shown(room, film, 2.0, "contain"), (640, 360));
    assert_eq!(shown(room, film, 1.0, "cover"), (569, 320));
    assert_eq!(shown(room, film, 1.0, "fill"), (320, 320));
    assert_eq!(
        shown(room, (160, 90), 1.0, ""),
        (160, 90),
        "the card makes it larger"
    );
    assert_eq!(shown(room, (0, 0), 1.0, ""), (0, 0));
    assert_eq!(shown((0.0, 0.0), film, 1.0, ""), (0, 0));
}

/// A film of two seconds of a colour that changes, written by a player of its
/// own, or `None` where there is none to write it.
fn film(scratch: &crate::paths::tests::Scratch) -> Option<String> {
    let path = scratch.file("film.mkv", "");
    let path = String::from(path.to_str()?);
    let made = std::process::Command::new("ffmpeg")
        .args(["-y", "-v", "error", "-f", "lavfi", "-i"])
        .arg("color=red:s=320x180:r=25:d=1,format=yuv420p")
        .args(["-c:v", "mpeg4", "-q:v", "2"])
        .arg(&path)
        .status();
    made.is_ok_and(|status| status.success()).then_some(path)
}

/// A video in a box of 160 by 160, drawn by hand.
struct Shown {
    view: Video,
    frame: RenderFrame,
    /// The last frame that was uploaded: its size and its middle pixel.
    picture: Option<((u32, u32), [u8; 4])>,
    frames: usize,
    raised: Vec<(&'static str, HostValue)>,
    _slot: Arc<WakeSlot>,
}

impl Shown {
    fn new(src: &str, scratch: &crate::paths::tests::Scratch) -> Self {
        let hub = Arc::new(WakeHub::standalone());
        let slot = Arc::new(WakeSlot::new());
        let wake = hub.wake_for(&slot);
        let all = [format!("{}/**", scratch.0.display())];
        let mut shared = Shared::new();
        shared.insert(Arc::new(Allowed::new(&all, &all, Path::new("/"))));
        let pool = Handle::current();
        let clipboard = byard_core::SharedClipboard::default();
        let mut view = Video {
            src: String::from(src),
            muted: true,
            ..Video::default()
        };
        view.attach(&AttachCtx::with_shared(&wake, &shared).on(&clipboard, Some(&pool)));
        Self {
            view,
            frame: RenderFrame::new(),
            picture: None,
            frames: 0,
            raised: Vec::new(),
            _slot: slot,
        }
    }

    fn draw(&mut self) {
        self.frame.clear();
        let layout = Layout::new([0.0, 0.0, 160.0, 160.0]);
        let id = NativeViewId::new(0);
        let drawn = self.frame.render_native(id, &mut self.view, layout);
        self.raised
            .extend(drawn.raised.into_iter().map(|r| (r.event, r.value)));
        for asked in self.frame.native_textures() {
            if let OwnedTextureSource::Write { rect, pixels, .. } = &asked.source {
                let size = (rect.2, rect.3);
                assert_eq!(pixels.len(), (size.0 * size.1 * 4) as usize);
                let middle = ((size.1 / 2 * size.0 + size.0 / 2) * 4) as usize;
                let middle = pixels[middle..middle + 4].try_into().unwrap();
                self.picture = Some((size, middle));
                self.frames += 1;
            }
        }
    }

    async fn until(&mut self, what: &str, test: impl Fn(&Self) -> bool) {
        let end = tokio::time::Instant::now() + LIMIT;
        loop {
            self.draw();
            if test(self) {
                return;
            }
            let late = tokio::time::Instant::now() >= end;
            assert!(!late, "{what}: {:?} {:?}", self.raised, self.picture);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn was_told(&self, event: &str) -> bool {
        self.raised.iter().any(|(name, _)| *name == event)
    }
}

/// Whether the test can run: the library and something to write a film with are
/// not everywhere, and then it says so.
fn has_mpv() -> bool {
    let has = mpv::Player::new().is_ok();
    if !has {
        eprintln!("skipped: there is no libmpv here");
    }
    has
}

#[tokio::test(flavor = "multi_thread")]
async fn a_film_is_played_to_its_end() {
    let scratch = crate::paths::tests::Scratch::new("film");
    let Some(path) = film(&scratch).filter(|_| has_mpv()) else {
        return;
    };
    let mut shown = Shown::new(&path, &scratch);
    shown.until("a picture", |s| s.picture.is_some()).await;
    let ((width, height), [r, g, b, a]) = shown.picture.unwrap();
    assert_eq!((width, height), (160, 90), "as large as its box lets it");
    assert!(
        r > 200 && g < 60 && b < 60 && a == 255,
        "{:?}",
        [r, g, b, a]
    );
    shown.until("its end", |s| s.was_told("ended")).await;
    assert!(shown.was_told("duration") && shown.was_told("time"));
    assert!(shown.frames > 10, "{} frames of 25", shown.frames);

    // Nothing else is drawn for a film that is over.
    let frames = shown.frames;
    for _ in 0..40 {
        shown.draw();
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        shown.frames <= frames + 1,
        "{} after {frames}",
        shown.frames
    );

    shown.raised.clear();
    shown.view.seek(0.0);
    shown.until("its end again", |s| s.was_told("ended")).await;

    // It can be gone back to, and saved as it was filmed.
    shown.raised.clear();
    shown.view.playing = false;
    shown.view.seek(0.2);
    shown
        .until("the time it went to", |s| s.was_told("time"))
        .await;
    let photo = scratch.0.join("photo.png");
    shown.view.save(String::from(photo.to_str().unwrap()));
    shown
        .until("the photo", |_| {
            std::fs::metadata(&photo).is_ok_and(|m| m.len() > 100)
        })
        .await;
    shown.view.save(String::from("/etc/photo.png"));
    shown.until("a refusal", |s| s.was_told("failed")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_cannot_be_played_says_so() {
    if !has_mpv() {
        return;
    }
    let scratch = crate::paths::tests::Scratch::new("no-film");
    let text = scratch.file("notes.txt", "not a film at all");
    let mut shown = Shown::new(text.to_str().unwrap(), &scratch);
    shown.until("why", |s| s.was_told("failed")).await;
    shown.raised.clear();
    shown.view.src = String::from("/etc/hostname");
    shown.until("why not", |s| s.was_told("failed")).await;
    let Some((_, HostValue::Str(why))) = shown.raised.first() else {
        panic!("{:?}", shown.raised);
    };
    assert!(why.contains("[desktop.files] read"), "{why}");
}
