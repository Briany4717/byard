//! Pointer shapes are independent of action areas. A label can change the
//! cursor without taking a tap away from the element that contains it.

use byard_core::CursorIcon;
use byard_core::controls::Spot;
use byard_core::frame::Rect;

use super::area::{Kept, Target};
use super::scene::{Item, Kind};

#[derive(Clone, Copy)]
pub(super) struct Capture {
    target: Option<Target>,
    icon: CursorIcon,
}

struct Region {
    spot: Spot,
    seen: Option<Rect>,
    capture: Capture,
}

#[derive(Default)]
pub(super) struct Cursors(Vec<Region>);

impl Cursors {
    /// Start a frame, or discard everything below a modal layer.
    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn register(
        &mut self,
        item: &Item,
        area: Option<&Kept>,
        declared: Option<CursorIcon>,
        spot: &Spot,
        seen: Option<Rect>,
    ) {
        let (target, enabled) = match item.kind {
            Kind::TextField {
                control, enabled, ..
            }
            | Kind::Toggle {
                control, enabled, ..
            }
            | Kind::Checkbox {
                control, enabled, ..
            }
            | Kind::Radio {
                control, enabled, ..
            }
            | Kind::Slider {
                control, enabled, ..
            } => (Some(Target::Control(control)), enabled),
            Kind::Button { action, enabled } => (Some(Target::Action(action)), enabled),
            _ => (
                area.and_then(|area| area.id).map(Target::Action),
                area.is_none_or(|area| area.enabled),
            ),
        };
        if spot.rect[2] <= 0.0
            || spot.rect[3] <= 0.0
            || seen.is_some_and(|rect| rect.width <= 0.0 || rect.height <= 0.0)
        {
            return;
        }
        let icon = match declared {
            Some(icon) => icon,
            None if !enabled => CursorIcon::Default,
            None if matches!(item.kind, Kind::TextField { .. }) => CursorIcon::Text,
            None => return,
        };
        self.0.push(Region {
            spot: *spot,
            seen,
            capture: Capture { target, icon },
        });
    }

    /// A modal scrim covers the whole window. A non-modal layer only
    /// covers the rectangles of its direct children.
    pub fn layer(&mut self, rect: [f32; 4], icon: CursorIcon) {
        if rect[2] <= 0.0 || rect[3] <= 0.0 {
            return;
        }
        self.0.push(Region {
            spot: Spot {
                rect,
                transform: byard_core::frame::Transform::IDENTITY,
                opacity: 1.0,
            },
            seen: None,
            capture: Capture { target: None, icon },
        });
    }

    pub fn hit(&self, (x, y): (f32, f32)) -> Option<Capture> {
        self.0
            .iter()
            .rev()
            .find(|region| {
                region.seen.is_none_or(|rect| rect.contains(x, y))
                    && super::touch::holds(
                        region.spot.rect,
                        region.spot.transform.undo_point([x, y]).into(),
                    )
            })
            .map(|region| region.capture)
    }

    /// A narrow control may receive presses outside its visual rectangle.
    pub fn press(&self, at: (f32, f32), on: Option<Target>) -> Option<Capture> {
        self.hit(at).or_else(|| {
            let target = on?;
            self.0
                .iter()
                .rev()
                .find(|r| r.capture.target == Some(target))
                .map(|r| r.capture)
        })
    }
    pub fn resolve(&self, pointer: Option<(f32, f32)>, captured: Option<Capture>) -> CursorIcon {
        if let Some(press) = captured {
            // Prefer the current pressed style. Keep the original icon if
            // the element vanished or the region has no action identity.
            if let Some(target) = press.target
                && let Some(region) = self
                    .0
                    .iter()
                    .rev()
                    .find(|r| r.capture.target == Some(target))
            {
                return region.capture.icon;
            }
            return press.icon;
        }
        pointer
            .and_then(|pos| self.hit(pos))
            .map_or(CursorIcon::Default, |hit| hit.icon)
    }
}
