//! `AppView`: an app in a process of its own, drawn where the element is
//! (RFC-0097).

#[cfg(unix)]
use std::path::Path;
#[cfg(unix)]
use std::sync::Arc;

use byard_core::Wake;
#[cfg(unix)]
use byard_core::access::{AccessRole, NativeAccessible};
use byard_core::bridge::HostValue;
#[cfg(unix)]
use byard_core::frame::{Rect, RenderFrame};
#[cfg(unix)]
use byard_core::platform::{EventKind, InputEvent, InputPayload};
use byard_core::render::{AttachCtx, Layout, NativeView, RenderCtx};
#[cfg(unix)]
use byard_core::render::{Event, EventCtx, Handled, NativeViewId, TextureKey};
#[cfg(unix)]
use byard_core::scene::Guest;
#[cfg(unix)]
use byard_core::scene::talk::{ToGuest, carries};
#[cfg(unix)]
use byard_core::task::Handle;
#[cfg(unix)]
use byard_core::{CursorIcon, SharedClipboard};
use byard_project::desktop::DesktopConfig;
use byard_project::extension::Setup;

#[cfg(unix)]
use crate::processes::allow::Programs;

#[cfg(unix)]
mod session;
#[cfg(all(test, unix))]
mod tests;

#[cfg(unix)]
use session::{Live, News};

#[cfg(unix)]
/// Which apps may be shown.
pub(crate) struct Allowed(Programs);

/// Has the app of `setup` show the apps of its own project, and those its
/// manifest lets `Processes` start.
pub(crate) fn bring(config: &DesktopConfig, setup: &mut Setup<'_>) {
    byard_core::render::registry::register::<AppView>();
    #[cfg(not(unix))]
    let _ = (config, setup);
    #[cfg(unix)]
    {
        let programs = Programs::new(&config.programs, setup.project);
        setup.share(Arc::new(Allowed(programs)));
    }
}

/// An app in a process of its own, as large as its box.
///
/// ```byld
/// AppView #[grow: 1, src: "apps/notes", ended(code) => open = false] as notes
/// ```
///
/// One that fails or hangs takes nothing with it. It ends when the element
/// goes. On systems without Unix guest transport it reports a failed
/// launch for each requested source.
#[byard_macro::native_view(name = "AppView")]
pub struct AppView {
    /// The directory of a project, or the program of an app.
    #[prop]
    src: String,
    /// Whether it takes the keyboard.
    #[prop]
    focusable: bool,
    /// The title of its window.
    #[event]
    #[expect(dead_code, reason = "declares the event for the catalog")]
    title: (),
    /// It ended, with this exit code: `0` when it closed its window.
    #[event]
    #[expect(dead_code, reason = "declares the event for the catalog")]
    ended: (),
    /// It cannot be shown, and why.
    #[event]
    #[expect(dead_code, reason = "declares the event for the catalog")]
    failed: (),

    #[cfg(unix)]
    allowed: Option<Arc<Allowed>>,
    #[cfg(unix)]
    pool: Option<Handle>,
    wake: Option<Wake>,
    #[cfg(unix)]
    clipboard: SharedClipboard,
    #[cfg(unix)]
    live: Option<Live>,
    /// What `live` was started with.
    running: String,
    #[cfg(unix)]
    guest: Guest,
    #[cfg(unix)]
    told: Told,
    #[cfg(unix)]
    name: String,
    #[cfg(unix)]
    cursor: CursorIcon,
    /// Where what is typed goes, when it goes somewhere.
    #[cfg(unix)]
    caret: Option<[f32; 4]>,
    #[cfg(unix)]
    why: Option<String>,
}

impl Default for AppView {
    fn default() -> Self {
        Self {
            src: String::new(),
            focusable: true,
            title: (),
            ended: (),
            failed: (),
            #[cfg(unix)]
            allowed: None,
            #[cfg(unix)]
            pool: None,
            wake: None,
            #[cfg(unix)]
            clipboard: SharedClipboard::default(),
            #[cfg(unix)]
            live: None,
            running: String::new(),
            #[cfg(unix)]
            guest: Guest::new(),
            #[cfg(unix)]
            told: Told::default(),
            #[cfg(unix)]
            name: String::new(),
            #[cfg(unix)]
            cursor: CursorIcon::Default,
            #[cfg(unix)]
            caret: None,
            #[cfg(unix)]
            why: None,
        }
    }
}

#[cfg(unix)]
/// What the app was told last.
#[derive(Default)]
struct Told {
    size: Option<(f32, f32, f32)>,
    look: Option<(bool, bool)>,
    focused: bool,
    hidden: bool,
}

#[cfg(unix)]
#[byard_macro::commands]
impl NativeView for AppView {
    fn attach(&mut self, cx: &AttachCtx<'_>) {
        self.allowed = cx.shared::<Allowed>();
        if let Some(pool) = cx.pool() {
            self.pool = Some(Handle::clone(pool));
        }
        self.wake = Some(cx.wake());
        self.clipboard = cx.clipboard();
    }

    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        self.run();
        self.hear(cx);
        self.tell(layout, cx);
        if let Some(caret) = self.caret.filter(|_| cx.focused()) {
            cx.set_ime_area(caret);
        }
    }

    fn draw_over(&mut self, id: NativeViewId, layout: Layout, frame: &mut RenderFrame) {
        let [x, y, width, height] = layout.rect;
        if let Err(why) = self.guest.draw(id, Rect::new(x, y, width, height), frame) {
            self.part(format!("the app drew what nobody can: {why}"));
        }
    }

    fn on_event(&mut self, event: &Event, _: Layout, cx: &mut EventCtx) -> Handled {
        let key = matches!(event.kind, EventKind::KeyDown | EventKind::KeyUp);
        if key && event.modifiers.meta && !byard_core::keyboard::is_mac() {
            // Those are of who is around it.
            return Handled::No;
        }
        let Some(live) = self.live.as_ref().filter(|_| carries(event.kind)) else {
            return Handled::No;
        };
        cx.set_cursor(self.cursor);
        live.pass(InputEvent {
            kind: event.kind,
            pos: event.local,
            delta: event.delta,
            payload: Option::clone(&event.payload),
            time_ms: now_ms(),
            mods: event.modifiers,
            button: event.button,
            pointer: event.pointer,
            clicks: event.clicks,
            physical: event.physical,
            repeat: event.repeat,
            ..InputEvent::default()
        });
        Handled::Yes
    }

    fn on_visibility(&mut self, visible: bool) {
        if self.told.hidden == visible {
            self.told.hidden = !visible;
            if let Some(live) = &self.live {
                live.tell(&ToGuest::Shown(visible));
            }
        }
    }

    fn on_texture_lost(&mut self, key: TextureKey) {
        if let (Some(live), Some(there)) = (&self.live, self.guest.lost(key)) {
            live.tell(&ToGuest::Lost(there));
        }
    }

    fn accessibility(&self, _: Layout) -> Option<NativeAccessible> {
        let group = NativeAccessible::new(AccessRole::Group);
        Some(group.with_label(self.name.as_str()))
    }

    /// Ends the app and starts it anew.
    #[command]
    fn restart(&mut self) {
        self.let_go();
        if let Some(wake) = &self.wake {
            wake.view();
        }
    }
}

#[cfg(unix)]
impl AppView {
    /// Ends the app that runs, if one does. The next frame starts another.
    fn let_go(&mut self) {
        self.live = None;
        self.running.clear();
        self.guest = Guest::new();
        self.told = Told {
            hidden: self.told.hidden,
            ..Told::default()
        };
        self.cursor = CursorIcon::Default;
        self.caret = None;
    }

    /// Stops listening to an app that says what no app does. It is not started
    /// again until somebody asks.
    fn part(&mut self, why: String) {
        self.let_go();
        self.running = String::from(self.src.as_str());
        self.why = Some(why);
    }

    /// Has the app run that the element says.
    fn run(&mut self) {
        if self.running == self.src {
            return;
        }
        self.let_go();
        self.running = String::from(self.src.as_str());
        if self.src.is_empty() {
            return;
        }
        if let (Some(allowed), Some(pool), Some(wake)) = (&self.allowed, &self.pool, &self.wake) {
            let src = String::from(self.src.as_str());
            self.live = Some(Live::start(src, allowed, pool, Wake::clone(wake)));
        }
    }

    /// Takes what the app said since the last frame.
    fn hear(&mut self, cx: &mut RenderCtx<'_>) {
        if let Some(why) = self.why.take() {
            cx.raise("failed", HostValue::Str(why));
        }
        let Some(live) = &self.live else {
            return;
        };
        let news = std::mem::take(&mut *live.news());
        let News {
            scene,
            state,
            title,
            copied,
            pastes,
            ended,
            failed,
        } = news;
        if let Some((cursor, caret)) = state {
            self.cursor = cursor;
            self.caret = caret;
        }
        if let Some(text) = copied {
            self.clipboard.borrow_mut().write_text(&text);
        }
        if pastes {
            let text = self.clipboard.borrow_mut().read_text();
            live.tell(&ToGuest::Pasted(text));
        }
        let mut wrong = failed;
        if let Some(scene) = scene {
            match self.guest.take(scene) {
                Ok(()) => live.tell(&ToGuest::Taken),
                Err(why) => wrong = Some(format!("the app said what no app does: {why}")),
            }
        }
        if let Some(title) = title {
            self.name = String::from(title.as_str());
            cx.raise("title", HostValue::Str(title));
        }
        if let Some(code) = ended {
            // What it drew last stays, as long as the element does.
            self.live = None;
            self.caret = None;
            cx.raise("ended", HostValue::Int(code));
        }
        if let Some(why) = wrong {
            self.part(String::new());
            self.why = None;
            cx.raise("failed", HostValue::Str(why));
        }
    }

    /// Tells the app what is not as it was.
    fn tell(&mut self, layout: Layout, cx: &RenderCtx<'_>) {
        let (width, height) = (layout.width(), layout.height());
        let Some(live) = self.live.as_ref().filter(|_| width > 0.0 && height > 0.0) else {
            return;
        };
        let look = (cx.is_dark(), cx.reduced_motion());
        let size = (width, height, cx.scale());
        // It starts with the size, and then it is good to know how it looks.
        if self.told.size.replace(size) != Some(size) {
            live.tell(&ToGuest::Size(size.0, size.1, size.2));
        }
        if self.told.look.replace(look) != Some(look) {
            let (dark, still) = look;
            live.tell(&ToGuest::Look { dark, still });
        }
        if self.told.focused != cx.focused() {
            self.told.focused = cx.focused();
            live.tell(&ToGuest::Input(InputEvent {
                kind: EventKind::WindowFocus,
                payload: Some(InputPayload::Bool(cx.focused())),
                ..InputEvent::default()
            }));
        }
    }
}

#[cfg(unix)]
/// The directory or the file `src` names, when it may be shown.
fn find(src: &str, allowed: &Allowed) -> Result<std::path::PathBuf, crate::ServiceError> {
    allowed.0.check_app(src)
}

#[cfg(unix)]
/// Whether `path` is a project, which the program that runs this one runs too,
/// and not a program of its own.
fn is_project(path: &Path) -> bool {
    path.is_dir() || path.extension().is_some_and(|extension| extension == "byd")
}

#[cfg(unix)]
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            since.as_secs() * 1000 + u64::from(since.subsec_millis())
        })
}

// Keep the same catalog on every host so portable projects can be checked
// and built even where the guest transport is unavailable.
#[cfg(not(unix))]
#[byard_macro::commands]
impl NativeView for AppView {
    fn attach(&mut self, cx: &AttachCtx<'_>) {
        self.wake = Some(cx.wake());
    }

    fn render(&mut self, _: Layout, cx: &mut RenderCtx<'_>) {
        if self.running != self.src {
            self.running.clone_from(&self.src);
            if !self.src.is_empty() {
                cx.raise(
                    "failed",
                    HostValue::Str(String::from("AppView requires Unix guest transport")),
                );
            }
        }
    }

    /// Retry the launch on the next frame.
    #[command]
    fn restart(&mut self) {
        self.running.clear();
        if let Some(wake) = &self.wake {
            wake.view();
        }
    }
}
