//! Waiting for a GPU to finish a picture before the commit that brings it counts.

use smithay::reexports::calloop::{EventSource, Interest, LoopHandle};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, Resource as _};
use smithay::wayland::compositor::{
    Blocker, BufferAssignment, CompositorHandler, SurfaceAttributes, add_blocker,
    add_pre_commit_hook, with_states,
};
use smithay::wayland::dmabuf::get_dmabuf;
use smithay::wayland::drm_syncobj::DrmSyncobjCachedState;

/// Who has commits that wait.
pub(crate) trait Waits: CompositorHandler + Sized + 'static {
    /// The loop that hears when a picture is finished.
    fn events(&self) -> &LoopHandle<'static, Self>;

    /// One that `client` waited for is.
    fn finished(&mut self, client: &Client);
}

/// Has the commits of a surface wait until the GPU has finished the picture they bring,
/// so nobody shows one that is half made.
pub(crate) fn wait_for_pictures<D: Waits>(surface: &WlSurface) {
    add_pre_commit_hook::<D, _>(surface, |state, _, surface| {
        let (dmabuf, acquire) = with_states(surface, |states| {
            let acquire = Option::clone(
                &states
                    .cached_state
                    .get::<DrmSyncobjCachedState>()
                    .pending()
                    .acquire_point,
            );
            let dmabuf = match &states
                .cached_state
                .get::<SurfaceAttributes>()
                .pending()
                .buffer
            {
                Some(BufferAssignment::NewBuffer(buffer)) => get_dmabuf(buffer).cloned().ok(),
                _ => None,
            };
            (dmabuf, acquire)
        });
        let Some(dmabuf) = dmabuf else { return };
        if let Some(Ok((blocker, source))) = acquire.map(|point| point.generate_blocker()) {
            hold_until(state, surface, blocker, source);
        } else if let Ok((blocker, source)) = dmabuf.generate_blocker(Interest::READ) {
            hold_until(state, surface, blocker, source);
        }
    });
}

/// Holds the commit of `surface` until `source` speaks.
fn hold_until<D: Waits, S, M>(
    state: &D,
    surface: &WlSurface,
    blocker: impl Blocker + Send + 'static,
    source: S,
) where
    S: EventSource<Event = (), Metadata = M, Ret = Result<(), std::io::Error>> + 'static,
{
    let Some(client) = surface.client() else {
        return;
    };
    let waits = state.events().insert_source(source, move |(), _, state| {
        state.finished(&client);
        Ok(())
    });
    // A commit that waits for what will never speak would be lost.
    if waits.is_ok() {
        add_blocker(surface, blocker);
    }
}
