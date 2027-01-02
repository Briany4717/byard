//! `PluginPanel`, the element Iris's side shows a plugin's panel with.
//!
//! It shows the frames the panel's own thread draws, in a texture of its own,
//! and gives the panel the pointer and the keys. The keys the panel has no use
//! for stay Iris's.

use std::sync::Arc;

use byard::Wake;
use byard::render::{
    AttachCtx, Event, EventCtx, FrameSize, Handled, Layout, NativeView, RenderCtx, TextureKey,
};
use byard_core::access::{AccessRole, NativeAccessible};
use byard_core::frame::Rect;
use byard_core::platform::{EventKind, InputEvent, InputPayload};

use super::panel::{PanelHost, Running, Wanted};
use crate::words::{self, Arg};

/// The one texture a panel is drawn into.
const TEXTURE: TextureKey = TextureKey::new(1);
/// The chords a field of a panel's edits with. Any other is Iris's.
const EDITS: [&str; 9] = [
    "a",
    "c",
    "v",
    "x",
    "z",
    "backspace",
    "delete",
    "left",
    "right",
];

/// A plugin's panel.
#[byard::native_view(name = "PluginPanel")]
#[derive(Default)]
pub struct PluginPanel {
    /// Which one: `json-tools/notes`.
    #[prop]
    panel: String,
    /// The project's folder.
    #[prop]
    root: String,
    /// The key the file in front is open under.
    #[prop]
    file: String,
    /// Where its caret is.
    #[prop]
    line: i64,
    #[prop]
    column: i64,
    /// Whether Iris is dark, the names of the themes it wears, and how many
    /// times it has put one on.
    #[prop]
    dark: bool,
    #[prop]
    light_look: String,
    #[prop]
    dark_look: String,
    #[prop]
    worn: i64,
    /// Whether it has the keyboard.
    #[prop]
    focused: bool,
    #[prop]
    focusable: bool,
    host: Option<Arc<PanelHost>>,
    wake: Option<Wake>,
    /// The panel that runs, and which it is.
    running: Option<Running>,
    runs: String,
    /// The version of the frame in the texture, and the size it was drawn at.
    drawn: Option<(u64, (f32, f32))>,
}

impl PluginPanel {
    /// Runs the panel, when it is not the one that runs already.
    fn follow(&mut self, size: (f32, f32)) {
        let Some(host) = &self.host else { return };
        host.in_front(&self.root, &self.file, self.line, self.column);
        let same = self.runs == self.panel;
        if let Some(running) = self.running.as_ref().filter(|r| same && !r.is_stale()) {
            let themes = [&self.light_look, &self.dark_look];
            running.want(
                |now| {
                    (now.size, now.dark, now.worn, now.focused)
                        != (size, self.dark, self.worn, self.focused)
                        || now.themes.iter().ne(themes)
                },
                |now| {
                    now.size = size;
                    (now.dark, now.worn, now.focused) = (self.dark, self.worn, self.focused);
                    for (into, name) in now.themes.iter_mut().zip(themes) {
                        name.clone_into(into);
                    }
                },
            );
            return;
        }
        // One that could not run is tried again when it is another.
        let tried = same && self.running.is_none() && !self.runs.is_empty();
        if tried {
            return;
        }
        self.panel.clone_into(&mut self.runs);
        self.drawn = None;
        let mut wanted = Wanted::default();
        wanted.size = size;
        wanted.themes = [&self.light_look, &self.dark_look].map(|name| name.as_str().to_owned());
        (wanted.dark, wanted.worn, wanted.focused) = (self.dark, self.worn, self.focused);
        let Some(wake) = &self.wake else { return };
        self.running = match host.run(&self.panel, wanted, Wake::clone(wake)) {
            Ok(running) => running,
            Err(why) => {
                host.say(words::say(
                    host.language(),
                    "The panel cannot run: {error}",
                    &[("error", Arg::from(why.as_str()))],
                ));
                None
            }
        };
    }
}

impl NativeView for PluginPanel {
    fn attach(&mut self, cx: &AttachCtx<'_>) {
        self.host = cx.shared::<PanelHost>();
        self.wake = Some(cx.wake());
    }

    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        let size = (layout.width(), layout.height());
        if size.0 < 1.0 || size.1 < 1.0 {
            return;
        }
        self.follow(size);
        let frame = self.running.as_ref().and_then(Running::frame);
        let (Some(running), Some(frame)) = (&self.running, frame) else {
            return;
        };
        let now = Some((frame.version(), size));
        let new = (self.drawn != now).then_some(&frame);
        cx.draw_frame(TEXTURE, new, FrameSize::new(size, 1.0), layout);
        running.drew(frame.version());
        self.drawn = now;
    }

    fn on_event(&mut self, event: &Event, _layout: Layout, cx: &mut EventCtx) -> Handled {
        let Some(running) = &self.running else {
            return Handled::No;
        };
        if let (EventKind::KeyDown, Some(InputPayload::Key(key))) = (event.kind, &event.payload) {
            let past = key == "Tab" && running.leaves_by_tab(event.modifiers.shift);
            let of_iris = event.modifiers.mod_held()
                && !EDITS.iter().any(|edit| key.eq_ignore_ascii_case(edit));
            if past || of_iris {
                return Handled::No;
            }
        }
        running.input(InputEvent {
            surface: byard_core::SurfaceId::MAIN,
            kind: event.kind,
            pos: event.local,
            delta: event.delta,
            payload: event.payload.clone(),
            mods: event.modifiers,
            button: event.button,
            pointer: event.pointer,
            clicks: event.clicks,
            physical: event.physical,
            repeat: event.repeat,
            ..InputEvent::default()
        });
        if let Some(frame) = running.frame() {
            cx.set_cursor(frame.pointer_cursor());
        }
        Handled::Yes
    }

    fn on_texture_lost(&mut self, _key: TextureKey) {
        self.drawn = None;
    }

    fn accessibility(&self, layout: Layout) -> Option<NativeAccessible> {
        let running = self.running.as_ref()?;
        running.is_read();
        let frame = running.frame()?;
        let [x, y, ..] = layout.rect;
        let said = frame.access().into_iter().flat_map(|tree| &tree.nodes);
        Some(
            said.fold(NativeAccessible::new(AccessRole::Group), |all, node| {
                let mut one = NativeAccessible::new(node.role).with_flag(node.flags);
                if let Some(name) = &node.name {
                    one = one.with_label(name.as_str());
                }
                if let Some(more) = &node.description {
                    one = one.with_description(more.as_str());
                }
                let at = node.bounds;
                let bounds = Rect {
                    x: at.x + x,
                    y: at.y + y,
                    ..at
                };
                all.with_child(bounds, one)
            }),
        )
    }
}
