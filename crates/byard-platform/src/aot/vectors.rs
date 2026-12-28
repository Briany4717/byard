//! Native views use permanent cells. Keep offering a field until the render
//! thread acknowledges it, since the relay can drop any intermediate frame.
use byard_core::encoder::vector_msdf::{ATLAS_LAYERS, ATLAS_SIZE, GRID_SIZE, PX_RANGE};
use byard_core::frame::{AtlasUpload, Rect, RenderFrame, VectorInstance};

/// Outside the range of every slot ID. Ordered with upload acknowledgements.
pub(super) const INVALIDATE: u64 = u64::MAX;

type Field = (u32, &'static [u8]);
const SIDE: u32 = ATLAS_SIZE / GRID_SIZE;
const PLANE: u32 = SIDE * SIDE;
const BYTES: usize = (GRID_SIZE * GRID_SIZE * 4) as usize;

fn cell(slot: u32) -> (u32, u32, u32) {
    (
        (slot % SIDE) * GRID_SIZE,
        (slot / SIDE % SIDE) * GRID_SIZE,
        slot / PLANE,
    )
}

#[derive(Default)]
pub(super) struct Uploads {
    pub acks: Option<crossbeam_channel::Receiver<u64>>,
    ready: Vec<bool>,
}

impl Uploads {
    pub fn send(&mut self, frame: &mut RenderFrame, fields: &[Field]) {
        if fields.is_empty() {
            return;
        }
        if let Some(rx) = &self.acks {
            for id in rx.try_iter() {
                if id == INVALIDATE {
                    self.ready.clear();
                } else if let Ok(slot) = usize::try_from(id)
                    && let Some(ready) = self.ready.get_mut(slot)
                {
                    *ready = true;
                }
            }
        }
        // Temporarily mark cells queued in this frame so repeated icons
        // cost a single lookup, even while the first upload is in flight.
        let start = frame.atlas_uploads().len();
        for &(slot, bytes) in fields {
            let (x, y, layer) = cell(slot);
            if layer >= ATLAS_LAYERS || bytes.len() != BYTES {
                continue;
            }
            let index = slot as usize;
            if self.ready.len() <= index {
                self.ready.resize(index + 1, false);
            }
            let id = u64::from(slot);
            if std::mem::replace(&mut self.ready[index], true) {
                continue;
            }
            frame.push_atlas_upload(AtlasUpload {
                id,
                layer,
                x,
                y,
                width: GRID_SIZE,
                height: GRID_SIZE,
                bytes: bytes.to_vec(),
            });
        }
        for upload in &frame.atlas_uploads()[start..] {
            if let Ok(slot) = usize::try_from(upload.id) {
                self.ready[slot] = false;
            }
        }
    }
}

#[allow(clippy::cast_precision_loss)]
pub(super) fn draw(frame: &mut RenderFrame, (slot, bytes): Field, rect: Rect, mut tint: [f32; 4]) {
    let (x, y, layer) = cell(slot);
    if bytes.len() != BYTES || layer >= ATLAS_LAYERS {
        tint[3] = 0.0;
    }
    let unit = 1.0 / ATLAS_SIZE as f32;
    let side = GRID_SIZE as f32 * unit;
    let uv = Rect::new(x as f32 * unit, y as f32 * unit, side, side);
    frame.push_vector(VectorInstance::new(
        rect,
        uv,
        tint,
        PX_RANGE,
        layer.min(ATLAS_LAYERS - 1),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aot::{Column, Details, Runtime, Style, View};
    static FIELD: [u8; BYTES] = [123; BYTES];

    struct Icons;
    impl View for Icons {
        fn draw(&self, column: &mut Column<'_>) {
            column.open(&Style::default());
            let mut style = Style::default();
            style.text.size = 26.0;
            style.text.color = Some([0.5, 0.25, 0.0, 1.0]);
            column.vector(PLANE + 1, &FIELD, &style);
            column.vector(PLANE + 1, &FIELD, &style);
            column.close();
        }
        fn activate(&mut self, _: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
            None
        }
    }

    #[test]
    fn duplicated_icons_share_a_cell_across_retries_and_pressure() {
        let mut runtime = Runtime::new(Icons, (128.0, 128.0));
        let (tx, rx) = crossbeam_channel::unbounded();
        runtime.vectors.acks = Some(rx);
        let mut paint = || {
            let mut frame = RenderFrame::new();
            runtime.visit(Some(&mut frame));
            frame
        };
        let dropped = paint();
        assert_eq!(dropped.atlas_uploads().len(), 1);
        let next = paint();
        assert_eq!(next.atlas_uploads().len(), 1);
        let upload = &next.atlas_uploads()[0];
        assert_eq!((upload.layer, upload.x, upload.y), (1, GRID_SIZE, 0));
        assert_eq!(upload.bytes, FIELD);
        assert_eq!(next.vector_count(), 2);
        let first = &next.vector_instances()[0];
        assert_eq!(first.atlas_layer, 1);
        assert_eq!(first.atlas_uv_rect, [0.015_625, 0.0, 0.03125, 0.015_625]);
        assert_eq!(first.color, [0.5, 0.25, 0.0, 1.0]);
        assert_eq!(first.screen_rect[2..], [26.0, 26.0]);
        tx.send(upload.id).unwrap();
        assert_eq!(paint().atlas_uploads().len(), 0);
        tx.send(INVALIDATE).unwrap();
        assert_eq!(paint().atlas_uploads().len(), 1);
    }

    #[test]
    fn canvas_vector_uploads_and_paints_without_colliding_with_icons() {
        static PATH_FIELD: [u8; BYTES] = [42; BYTES];
        struct Mixed;
        impl View for Mixed {
            fn draw(&self, column: &mut Column<'_>) {
                column.open(&Style::default());
                let mut icon_style = Style::default();
                icon_style.text.size = 24.0;
                icon_style.text.color = Some([1.0, 0.0, 0.0, 1.0]);
                column.vector(0, &FIELD, &icon_style);
                column.canvas_vector(1, &PATH_FIELD, [0.0, 1.0, 0.0, 0.8], 0.5);
                let canvas_style = Style {
                    width: Some(100.0),
                    height: Some(92.0),
                    ..Style::default()
                };
                column.canvas(&canvas_style);
                column.close();
            }
            fn activate(&mut self, _: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
                None
            }
        }
        let mut runtime = Runtime::new(Mixed, (128.0, 128.0));
        let mut frame = RenderFrame::new();
        runtime.visit(Some(&mut frame));
        assert_eq!(frame.atlas_uploads().len(), 2);
        assert_eq!(frame.atlas_uploads()[0].id, 0);
        assert_eq!(frame.atlas_uploads()[1].id, 1);
        assert_eq!(frame.atlas_uploads()[1].bytes, PATH_FIELD);
        assert_eq!(frame.vector_count(), 2);
        let path = &frame.vector_instances()[1];
        assert_eq!(path.color, [0.0, 1.0, 0.0, 0.4]);
        assert_eq!(path.screen_rect[2..], [100.0, 92.0]);
        assert_eq!(path.px_range, PX_RANGE);
        assert_ne!(
            frame.vector_instances()[0].atlas_uv_rect,
            path.atlas_uv_rect
        );
    }
}
