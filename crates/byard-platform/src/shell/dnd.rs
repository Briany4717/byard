//! Wayland `wl_data_device` drag-and-drop destination and source (RFC-0073 §2).
//!
//! Binds `wl_data_device_manager` on the Wayland connection, creates a
//! `wl_data_device` per seat, delivers files (`text/uri-list`), URLs, text and
//! images on drop, and starts `wl_data_device.start_drag` when a `drag_out`
//! gesture leaves a surface.

use std::io::{Read, Write};

use byard_core::{DragOutKind, DragOutRequest, SurfaceId};
use smithay_client_toolkit::data_device_manager::WritePipe;
use smithay_client_toolkit::data_device_manager::data_device::{
    DataDevice, DataDeviceData, DataDeviceHandler,
};
use smithay_client_toolkit::data_device_manager::data_offer::{DataOfferHandler, DragOffer};
use smithay_client_toolkit::data_device_manager::data_source::{DataSourceHandler, DragSource};
use smithay_client_toolkit::reexports::client::protocol::wl_data_device::WlDataDevice;
use smithay_client_toolkit::reexports::client::protocol::wl_data_device_manager::DndAction;
use smithay_client_toolkit::reexports::client::protocol::wl_data_source::WlDataSource;
use smithay_client_toolkit::reexports::client::protocol::wl_seat::WlSeat;
use smithay_client_toolkit::reexports::client::protocol::wl_surface::WlSurface;
use smithay_client_toolkit::reexports::client::{Connection, Proxy, QueueHandle};

use super::Shell;
use crate::wayland_dnd;

/// Active `wl_data_device`s and in-flight drag offer / source state.
#[derive(Default)]
pub(crate) struct DndState {
    devices: Vec<(WlSeat, DataDevice)>,
    active_offer: Option<ActiveOffer>,
    active_source: Option<ActiveSource>,
}

struct ActiveOffer {
    surface: SurfaceId,
    offer: DragOffer,
    mime: Option<String>,
    at: (f32, f32),
}

struct ActiveSource {
    source: DragSource,
    kind: DragOutKind,
    value: String,
}

impl DndState {
    /// Ensures a `wl_data_device` exists for `seat`.
    pub(crate) fn ensure_seat(
        &mut self,
        shell_qh: &QueueHandle<Shell>,
        mgr: &smithay_client_toolkit::data_device_manager::DataDeviceManagerState,
        seat: &WlSeat,
    ) {
        if self.devices.iter().any(|(s, _)| s == seat) {
            return;
        }
        let dev = mgr.get_data_device(shell_qh, seat);
        self.devices.push((seat.clone(), dev));
    }

    /// Removes any active offer targeting a surface that was destroyed.
    pub(crate) fn surface_gone(&mut self, id: SurfaceId) {
        if self.active_offer.as_ref().is_some_and(|o| o.surface == id) {
            self.active_offer = None;
        }
    }

    fn device_for_seat(&self, seat: &WlSeat) -> Option<&DataDevice> {
        self.devices.iter().find(|(s, _)| s == seat).map(|(_, d)| d)
    }
}

impl Shell {
    /// Starts an outgoing `wl_data_device.start_drag` for `req` if a
    /// `wl_data_device_manager`, a press serial, and the origin surface exist.
    pub(crate) fn start_drag_out(&mut self, req: DragOutRequest) {
        let Some(mgr) = self.data_device_manager.as_ref() else {
            return;
        };
        let Some((seat, serial)) = self.seat.last_press() else {
            return;
        };
        let seat = seat.clone();
        self.dnd.ensure_seat(&self.qh, mgr, &seat);
        let Some(device) = self.dnd.device_for_seat(&seat) else {
            return;
        };
        let Some(surf) = self.surfs.get(req.surface) else {
            return;
        };
        let mimes = wayland_dnd::source_mimes(req.kind);
        let source = mgr.create_drag_and_drop_source(
            &self.qh,
            mimes.iter().copied(),
            DndAction::Copy | DndAction::Move,
        );
        source.start_drag(device, &surf.wl, None, serial);
        self.dnd.active_source = Some(ActiveSource {
            source,
            kind: req.kind,
            value: req.value,
        });
    }
}

impl DataDeviceHandler for Shell {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        data_device: &WlDataDevice,
        x: f64,
        y: f64,
        wl_surface: &WlSurface,
    ) {
        let Some(surface) = self.find(wl_surface) else {
            return;
        };
        let Some(offer) = data_device
            .data::<DataDeviceData>()
            .and_then(DataDeviceData::drag_offer)
        else {
            return;
        };
        offer.set_actions(DndAction::Copy | DndAction::Move, DndAction::Copy);
        #[allow(clippy::cast_possible_truncation)]
        let at = (x as f32, y as f32);
        let (mime, preview) = offer.with_mime_types(|mimes| {
            (
                wayland_dnd::pick_dnd_mime(mimes).map(String::from),
                wayland_dnd::offer_preview_data(mimes, at),
            )
        });
        offer.accept_mime_type(offer.serial, mime.clone());
        if !preview.is_empty() {
            self.host.on_drag_entered(surface, preview);
        }
        self.dnd.active_offer = Some(ActiveOffer {
            surface,
            offer,
            mime,
            at,
        });
    }

    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        if let Some(active) = self.dnd.active_offer.take() {
            self.host.on_drag_left(active.surface);
        }
    }

    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, x: f64, y: f64) {
        let Some(active) = self.dnd.active_offer.as_mut() else {
            return;
        };
        #[allow(clippy::cast_possible_truncation)]
        let at = (x as f32, y as f32);
        active.at = at;
        let preview = active
            .offer
            .with_mime_types(|mimes| wayland_dnd::offer_preview_data(mimes, at));
        if !preview.is_empty() {
            self.host.on_drag_entered(active.surface, preview);
        }
    }

    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}

    fn drop_performed(&mut self, conn: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        let Some(active) = self.dnd.active_offer.take() else {
            return;
        };
        let Some(mime) = active.mime else {
            active.offer.destroy();
            return;
        };
        if let Some(active_source) = self.dnd.active_source.as_ref() {
            // Same-process drag: `send_request` runs on this same event loop
            // thread, so reading `offer.receive` synchronously would deadlock.
            let bytes =
                wayland_dnd::format_source_payload(active_source.kind, &active_source.value, &mime);
            let data = wayland_dnd::drop_data_from_bytes(&mime, bytes, active.at);
            if !data.is_empty() {
                self.host.on_drop(active.surface, data);
            }
        } else if let Ok(mut pipe) = active.offer.receive(mime.clone()) {
            let _ = conn.flush();
            let mut bytes = Vec::new();
            let _ = pipe.read_to_end(&mut bytes);
            let data = wayland_dnd::drop_data_from_bytes(&mime, bytes, active.at);
            if !data.is_empty() {
                self.host.on_drop(active.surface, data);
            }
        }
        active.offer.finish();
        active.offer.destroy();
    }
}

impl DataOfferHandler for Shell {
    fn source_actions(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &mut DragOffer,
        _: DndAction,
    ) {
    }

    fn selected_action(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &mut DragOffer,
        _: DndAction,
    ) {
    }
}

impl DataSourceHandler for Shell {
    fn accept_mime(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlDataSource,
        _: Option<String>,
    ) {
    }

    fn send_request(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        source: &WlDataSource,
        mime: String,
        mut fd: WritePipe,
    ) {
        let Some(active) = self
            .dnd
            .active_source
            .as_ref()
            .filter(|s| s.source.inner() == source)
        else {
            return;
        };
        let bytes = wayland_dnd::format_source_payload(active.kind, &active.value, &mime);
        let _ = fd.write_all(&bytes);
    }

    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource) {
        if self
            .dnd
            .active_source
            .as_ref()
            .is_some_and(|s| s.source.inner() == source)
        {
            self.dnd.active_source = None;
        }
        source.destroy();
    }

    fn dnd_dropped(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}

    fn dnd_finished(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource) {
        if self
            .dnd
            .active_source
            .as_ref()
            .is_some_and(|s| s.source.inner() == source)
        {
            self.dnd.active_source = None;
        }
        source.destroy();
    }

    fn action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: DndAction) {}
}
