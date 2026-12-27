//! `PreviewCanvas`, the element Iris's canvas draws a preview with
//! (RFC-0077 §7).
//!
//! It shows one cell of the preview thread: the frame the cell last drew,
//! drawn into a texture of its own by the engine (`RenderCtx::draw_frame`),
//! at the canvas's zoom. It is woken when the cell draws a new frame, and
//! hands the frame to the engine once; every frame after draws the texture
//! as it was left. While `live`, the pointer and the keys it is given go to
//! the preview; otherwise a click selects the element under it (Shift or
//! the platform's Mod key adds it to the selection), and the element the
//! pointer is over is noted, for the canvas to outline (RFC-0078 §2).

use std::sync::Arc;

use byard::render::{
    AttachCtx, Event, EventCtx, FrameSize, Handled, Layout, NativeView, RenderCtx, TextureKey,
};
use byard_core::platform::{EventKind, InputEvent};

use super::host::PreviewHost;
use super::pick;
use super::selection::{Aim, Request, Selection};

/// How far a press moves, in window pixels, before it is a drag.
const SLOP: f32 = 4.0;

/// The one texture a canvas draws into.
const TEXTURE: TextureKey = TextureKey::new(1);

/// One preview on the canvas.
#[byard::native_view(name = "PreviewCanvas")]
#[derive(Default)]
pub struct PreviewCanvas {
    /// The cell it shows, by its id.
    #[prop]
    cell: String,
    /// Window pixels per pixel of the preview.
    #[prop]
    zoom: f32,
    /// Whether the pointer and the keys go to the preview.
    #[prop]
    live: bool,
    /// Whether it takes the keyboard: while live.
    #[prop]
    focusable: bool,
    host: Option<Arc<PreviewHost>>,
    selection: Option<Arc<Selection>>,
    wake: Option<Arc<byard::Wake>>,
    /// The cell it asked to be woken for.
    watching: String,
    /// The version of the frame the texture holds, 0 for none.
    shown: u64,
    /// The zoom the texture was drawn at.
    drawn_zoom: f32,
    /// The size of the frame in the texture.
    size: (f32, f32),
    /// A press on an element that may become a move: where it began, in
    /// window pixels, and whether it has moved past the slop.
    press: Option<((f32, f32), bool)>,
}

impl PreviewCanvas {
    /// The zoom, or 1 when none was given.
    fn zoom(&self) -> f32 {
        if self.zoom.is_finite() && self.zoom > 0.0 {
            self.zoom
        } else {
            1.0
        }
    }

    /// What a pointer event does on a preview that is not live. A press
    /// selects (Shift or Mod adds to the selection), or with a palette entry
    /// picked, writes it there. A press that moves past the slop drags what
    /// it selected, wherever the pointer goes from there: the drop target is
    /// aimed as it moves and the release moves it there. A move with nothing
    /// pressed notes what is under the pointer.
    fn select(&mut self, event: &Event, cx: &mut EventCtx) -> Handled {
        let (Some(host), Some(selection)) = (self.host.as_ref(), self.selection.as_ref()) else {
            return Handled::No;
        };
        let zoom = self.zoom();
        let at = (event.local.0 / zoom, event.local.1 / zoom);
        let under = || {
            host.read_record(&self.cell, |record| {
                pick::element_at(record, at).map(|e| e.key)
            })
            .flatten()
        };
        let primary = event
            .button
            .is_none_or(|b| b == byard_core::platform::PointerButton::Left);
        match event.kind {
            EventKind::PointerDown if primary => {
                let now = selection.get();
                if let Some(placing) = now.placing {
                    selection.request(Request::Place {
                        cell: self.cell.clone(),
                        at,
                        source: placing.source,
                    });
                    // Shift keeps the entry for the next drop.
                    if !event.modifiers.shift {
                        selection.set_placing(None);
                    }
                    return Handled::Yes;
                }
                selection.press(&self.cell);
                let extend = event.modifiers.shift || event.modifiers.mod_held();
                let key = under();
                // A second click on the element selected enters the view it
                // is drawn in (RFC-0078 §3).
                if event.clicks >= 2 && !extend {
                    selection.select(&self.cell, key, false);
                    selection.enter();
                    return Handled::Yes;
                }
                let on_selection =
                    now.cell == self.cell && key.is_some_and(|k| now.keys.contains(&k));
                if !on_selection || extend {
                    selection.select(&self.cell, key, extend);
                }
                if key.is_some() && !extend {
                    self.press = Some((event.local, false));
                    cx.capture_pointer();
                }
                Handled::Yes
            }
            EventKind::PointerMove | EventKind::Hover => {
                if let Some((from, moved)) = self.press.as_mut() {
                    let far = (event.local.0 - from.0).hypot(event.local.1 - from.1) > SLOP;
                    if *moved || far {
                        *moved = true;
                        selection.aim(Some(Aim {
                            cell: self.cell.clone(),
                            at,
                            moving: true,
                        }));
                        return Handled::Yes;
                    }
                }
                if selection.get().placing.is_some() {
                    selection.aim(Some(Aim {
                        cell: self.cell.clone(),
                        at,
                        moving: false,
                    }));
                }
                selection.hover(&self.cell, under());
                Handled::No
            }
            EventKind::PointerUp => match self.press.take() {
                Some((_, true)) => {
                    selection.aim(None);
                    selection.request(Request::Move { at });
                    Handled::Yes
                }
                Some((_, false)) => {
                    // A click on one of many selects that one alone.
                    selection.select(&self.cell, under(), false);
                    Handled::Yes
                }
                None => Handled::No,
            },
            EventKind::PointerExit => {
                selection.hover(&self.cell, None);
                if selection
                    .get()
                    .aim
                    .as_ref()
                    .is_some_and(|a| a.cell == self.cell && !a.moving)
                {
                    selection.aim(None);
                }
                Handled::No
            }
            _ => Handled::No,
        }
    }
}

impl NativeView for PreviewCanvas {
    fn attach(&mut self, cx: &AttachCtx<'_>) {
        self.host = cx.shared::<PreviewHost>();
        self.selection = cx.shared::<Selection>();
        self.wake = Some(Arc::new(cx.wake()));
    }

    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        let Some(host) = self.host.as_ref() else {
            return;
        };
        if self.watching != self.cell {
            self.watching.clone_from(&self.cell);
            self.shown = 0;
        }
        let zoom = self.zoom();
        if zoom.to_bits() != self.drawn_zoom.to_bits() {
            // A new zoom is a texture of another size: the frame is drawn
            // into it again.
            self.shown = 0;
        }
        match host.frame_for_view(&self.cell, self.shown, self.wake.as_ref()) {
            Some(shown) => {
                self.shown = shown.version;
                self.size = shown.size;
                self.drawn_zoom = zoom;
                let size = FrameSize::new(shown.size, zoom);
                cx.draw_frame(
                    TEXTURE,
                    Some(&shown.frame),
                    size,
                    frame_rect(layout, shown.size, zoom),
                );
            }
            None if self.shown > 0 => {
                let size = FrameSize::new(self.size, zoom);
                cx.draw_frame(TEXTURE, None, size, frame_rect(layout, self.size, zoom));
            }
            None => {}
        }
    }

    fn on_event(&mut self, event: &Event, _layout: Layout, cx: &mut EventCtx) -> Handled {
        if !self.live {
            return self.select(event, cx);
        }
        let Some(host) = self.host.as_ref() else {
            return Handled::No;
        };
        let zoom = self.zoom();
        let input = InputEvent {
            surface: byard_core::SurfaceId::MAIN,
            kind: event.kind,
            pos: (event.local.0 / zoom, event.local.1 / zoom),
            delta: event.delta,
            payload: event.payload.clone(),
            mods: event.modifiers,
            button: event.button,
            pointer: event.pointer,
            clicks: event.clicks,
            physical: event.physical,
            repeat: event.repeat,
            ..InputEvent::default()
        };
        if matches!(event.kind, EventKind::PointerMove | EventKind::PointerDown) {
            cx.set_cursor(byard::render::CursorIcon::Default);
        }
        host.input(&self.cell, vec![input]);
        Handled::Yes
    }

    fn on_texture_lost(&mut self, _key: TextureKey) {
        self.shown = 0;
    }
}

/// Where a frame of `size` logical pixels goes at `zoom`, from the top left
/// of the element's box.
fn frame_rect(layout: Layout, size: (f32, f32), zoom: f32) -> Layout {
    Layout::new([layout.rect[0], layout.rect[1], size.0 * zoom, size.1 * zoom])
}
