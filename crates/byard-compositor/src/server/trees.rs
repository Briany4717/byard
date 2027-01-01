//! What surfaces show, as the views draw it.

use smithay::backend::allocator::Buffer as _;
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::renderer::utils::{
    Buffer, RendererSurfaceState, RendererSurfaceStateUserData,
};
use smithay::backend::renderer::{BufferType, buffer_type};
use smithay::reexports::wayland_server::protocol::wl_shm;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point};
use smithay::wayland::compositor::{
    SurfaceData, TraversalAction, send_surface_state, with_states, with_surface_tree_upward,
};
use smithay::wayland::dmabuf::get_dmabuf;
use smithay::wayland::fractional_scale::with_fractional_scale;
use smithay::wayland::shm::with_buffer_contents;
use smithay::wayland::single_pixel_buffer::get_single_pixel_buffer;

use byard::render::TextureAlpha;

use super::State;
use crate::scene::{Layer, Picture, SurfaceId, Tree};

/// The number a surface is known by, kept with it.
struct Number(SurfaceId);

impl State {
    /// The number of a surface, given to it the first time.
    pub(super) fn number(&mut self, surface: &WlSurface) -> SurfaceId {
        let next = self.next_surface;
        let number = with_states(surface, |states| {
            states
                .data_map
                .insert_if_missing_threadsafe(|| Number(next));
            states.data_map.get::<Number>().map_or(next, |n| n.0)
        });
        if number == next {
            self.next_surface += 1;
        }
        number
    }

    /// The tree at `surface`, with its corner at `origin` and made for `size`.
    pub(super) fn tree(
        &mut self,
        surface: &WlSurface,
        origin: Point<i32, Logical>,
        size: (i32, i32),
    ) -> Tree {
        // Numbers first: giving one needs the whole server, which a walk of the
        // tree cannot have.
        let mut inside = Vec::new();
        with_surface_tree_upward(
            surface,
            (),
            |_, _, ()| TraversalAction::DoChildren(()),
            |surface, _, ()| inside.push(WlSurface::clone(surface)),
            |_, _, ()| true,
        );
        for surface in &inside {
            self.number(surface);
        }

        let mut layers = Vec::new();
        with_surface_tree_upward(
            surface,
            Point::<i32, Logical>::from((-origin.x, -origin.y)),
            |_, states, at| match shown(
                states,
                smithay::backend::renderer::utils::RendererSurfaceState::view,
            ) {
                Some(view) => TraversalAction::DoChildren(*at + view.offset),
                // Not shown, so nothing inside of it is.
                None => TraversalAction::SkipChildren,
            },
            |_, states, at| layers.extend(layer(states, *at)),
            |_, _, _| true,
        );
        #[allow(clippy::cast_precision_loss)]
        let size = (size.0 as f32, size.1 as f32);
        Tree { size, layers }
    }

    /// Tells a tree the screen it is on and its scale, so that it draws for it.
    pub(super) fn tell_scale(&self, id: SurfaceId, surface: &WlSurface) {
        let on = self
            .monitor_of(id)
            .or_else(|| self.monitor_of_panel(surface))
            .or_else(|| self.front_monitor());
        let Some(on) = on else { return };
        let scale = on.output.current_scale();
        let transform = on.output.current_transform();
        with_surface_tree_upward(
            surface,
            (),
            |_, _, ()| TraversalAction::DoChildren(()),
            |surface, states, ()| {
                for monitor in &self.monitors {
                    if monitor.id == on.id {
                        monitor.output.enter(surface);
                    } else {
                        monitor.output.leave(surface);
                    }
                }
                send_surface_state(surface, states, scale.integer_scale(), transform);
                with_fractional_scale(states, |f| {
                    f.set_preferred_scale(scale.fractional_scale());
                });
            },
            |_, _, ()| true,
        );
    }
}

/// Reads what was committed of a surface, if it ever was.
fn shown<T>(
    states: &SurfaceData,
    read: impl FnOnce(&RendererSurfaceState) -> Option<T>,
) -> Option<T> {
    let shown = states.data_map.get::<RendererSurfaceStateUserData>()?;
    // A panic in Smithay while it held this is not one of ours to pass on.
    let shown = shown
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    read(&shown)
}

/// One surface at `at` from the corner of its tree.
fn layer(states: &SurfaceData, at: Point<i32, Logical>) -> Option<Layer> {
    let number = states.data_map.get::<Number>()?.0;
    shown(states, |shown| {
        let view = shown.view()?;
        let whole = shown.buffer_size()?.to_f64();
        let at = at + view.offset;
        #[allow(clippy::cast_precision_loss)]
        let rect = [
            at.x as f32,
            at.y as f32,
            view.dst.w as f32,
            view.dst.h as f32,
        ];
        #[allow(clippy::cast_possible_truncation)]
        let source = [
            (view.src.loc.x / whole.w) as f32,
            (view.src.loc.y / whole.h) as f32,
            (view.src.size.w / whole.w) as f32,
            (view.src.size.h / whole.h) as f32,
        ];
        Some(Layer {
            surface: number,
            rect,
            source,
            picture: picture(shown)?,
        })
    })
}

/// Where the pixels of a surface are. None for a kind this cannot draw, which is
/// not one that programs are offered.
fn picture(shown: &RendererSurfaceState) -> Option<Picture> {
    let buffer = shown.buffer()?;
    match buffer_type(buffer)? {
        BufferType::Shm => {
            let data = with_buffer_contents(buffer, |_, _, data| data).ok()?;
            let alpha = match data.format {
                wl_shm::Format::Argb8888 => TextureAlpha::Premultiplied,
                wl_shm::Format::Xrgb8888 => TextureAlpha::Opaque,
                _ => return None,
            };
            Some(Picture::Memory {
                buffer: Buffer::clone(buffer),
                size: (
                    u32::try_from(data.width).ok()?,
                    u32::try_from(data.height).ok()?,
                ),
                alpha,
                damage: shown.damage(),
            })
        }
        BufferType::Dma => {
            let dmabuf = get_dmabuf(buffer).ok()?;
            let (_, has_alpha) = crate::gpu::format(dmabuf.format().code)?;
            Some(Picture::Gpu {
                buffer: Buffer::clone(buffer),
                dmabuf: Dmabuf::clone(dmabuf),
                alpha: if has_alpha {
                    TextureAlpha::Premultiplied
                } else {
                    TextureAlpha::Opaque
                },
            })
        }
        BufferType::SinglePixel => {
            let colour = get_single_pixel_buffer(buffer).ok()?.rgba8888();
            colour_of(colour).map(Picture::Colour)
        }
        _ => None,
    }
}

/// A colour multiplied by its alpha, `[r, g, b, a]`, as one that is not. None when
/// there is nothing to see.
fn colour_of([r, g, b, a]: [u8; 4]) -> Option<u32> {
    if a == 0 {
        return None;
    }
    let whole = |c: u8| (u32::from(c) * 255 / u32::from(a)).min(255);
    Some(u32::from(a) << 24 | whole(r) << 16 | whole(g) << 8 | whole(b))
}

#[cfg(test)]
mod tests {
    use super::colour_of;

    #[test]
    fn a_colour_is_told_without_its_alpha_in_it() {
        assert_eq!(colour_of([255, 0, 0, 255]), Some(0xFFFF_0000));
        assert_eq!(colour_of([64, 0, 128, 128]), Some(0x807F_00FF));
        assert_eq!(colour_of([0, 0, 0, 0]), None);
    }
}
