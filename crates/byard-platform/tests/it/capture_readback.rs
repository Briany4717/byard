//! What a native view gets when it asks for a copy of its window.
//!
//! The copy is of the frame that was asked in: all of the window, with what is over the
//! view too. Who asks is called once, and a frame nobody asks in is not copied.
//!
//! Skips cleanly when no GPU adapter is available.
#![allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]

use std::sync::{Arc, Mutex, PoisonError};

use byard_core::encoder::EncoderSubsystem;
use byard_core::frame::{DecoratedBox, RenderFrame, Viewport};
use byard_core::render::{CaptureWhen, Layout, NativeProps, NativeView, NativeViewId, RenderCtx};

/// Not a multiple of what rows are aligned to, so that they have something after them.
const SIZE: u32 = 100;

/// The pixels that were asked about, one for each copy there was.
type Seen = Arc<Mutex<Vec<[[u8; 4]; 2]>>>;

/// A view that draws nothing, and asks for a copy when it is told to.
struct Looks {
    asks: Option<CaptureWhen>,
    seen: Seen,
}

impl NativeProps for Looks {}

impl NativeView for Looks {
    fn render(&mut self, _: Layout, cx: &mut RenderCtx<'_>) {
        let Some(when) = self.asks.take() else { return };
        let seen = Arc::clone(&self.seen);
        cx.capture(when, move |captured| {
            assert_eq!(captured.size, (SIZE, SIZE));
            assert!(!captured.blue_first, "the target here is not");
            let pixel = |x: usize, y: usize| {
                let at = y * captured.stride + x * 4;
                let pixel = &captured.pixels[at..at + 4];
                [pixel[0], pixel[1], pixel[2], pixel[3]]
            };
            let mut seen = seen.lock().unwrap_or_else(PoisonError::into_inner);
            seen.push([pixel(5, 5), pixel(60, 70)]);
        });
    }
}

fn filled(frame: &mut RenderFrame, rect: [f32; 4], color: [f32; 4], dirty: bool) {
    frame.push_decorated(DecoratedBox {
        base: byard_core::BoxInstance {
            rect,
            color,
            radii: [0.0; 4],
            transform: byard_core::frame::Transform::IDENTITY,
            smooth: 0.0,
        },
        opacity: 1.0,
        dirty,
        ..Default::default()
    });
}

#[test]
fn a_view_gets_a_copy_of_the_window_in_the_frame_it_asks_in() {
    let Some((device, queue, _turn)) = byard_test_gpu::device(byard_core::engine::device_limits)
    else {
        eprintln!("no GPU adapter, skipping the copy of a window");
        return;
    };
    let mut encoder = pollster::block_on(EncoderSubsystem::init(
        Arc::clone(&device),
        Arc::clone(&queue),
        wgpu::TextureFormat::Rgba8Unorm,
        1.0,
        SIZE,
        SIZE,
    ))
    .expect("an encoder");
    encoder.update_viewport(
        Viewport {
            width: SIZE as f32,
            height: SIZE as f32,
        },
        SIZE,
        SIZE,
        1.0,
    );
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("window"),
        size: wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let seen = Seen::default();
    let mut view = Looks {
        asks: None,
        seen: Arc::clone(&seen),
    };
    let mut draw = |view: &mut Looks, over: [f32; 4], anew: bool| {
        let mut frame = RenderFrame::new();
        if anew {
            frame.request_full_redraw();
        }
        filled(
            &mut frame,
            [0.0, 0.0, 100.0, 100.0],
            [1.0, 0.0, 0.0, 1.0],
            anew,
        );
        let whole = Layout::new([0.0, 0.0, 20.0, 20.0]);
        frame.render_native(NativeViewId::new(1), view, whole);
        filled(&mut frame, [50.0, 50.0, 50.0, 50.0], over, anew);
        let cmd = encoder
            .encode_frame_from_relay(&target, &frame)
            .expect("a frame");
        encoder.submit(cmd);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    };

    let all = || {
        let seen = seen.lock().unwrap_or_else(PoisonError::into_inner);
        seen.clone()
    };
    let (red, blue, white) = ([255, 0, 0, 255], [0, 0, 255, 255], [255; 4]);
    draw(&mut view, [0.0, 1.0, 0.0, 1.0], true);
    view.asks = Some(CaptureWhen::Now);
    draw(&mut view, [0.0, 0.0, 1.0, 1.0], true);
    draw(&mut view, [0.0, 0.0, 1.0, 1.0], true);
    assert_eq!(all(), [[red, blue]], "once");

    // Nothing is new in the next two, and only who wants it at once gets one.
    view.asks = Some(CaptureWhen::Changed);
    draw(&mut view, [0.0, 0.0, 1.0, 1.0], false);
    assert_eq!(all().len(), 1);
    view.asks = Some(CaptureWhen::Now);
    draw(&mut view, [0.0, 0.0, 1.0, 1.0], false);
    assert_eq!(all(), [[red, blue]; 2]);
    draw(&mut view, [1.0, 1.0, 1.0, 1.0], true);
    assert_eq!(all()[2..], [[red, white]]);
}
