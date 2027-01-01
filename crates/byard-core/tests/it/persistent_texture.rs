//! RFC-0069 §10a: persistent textures, the ones a native view keeps across
//! frames.
//!
//! What the ABI promises is a texture that survives a frame without being
//! uploaded again, a write that moves only its rectangle, and memory that comes
//! back when the view goes. All three are counts of bytes the engine actually
//! moved or holds, so they are asserted as counts here, and the picture one
//! draws is asserted in pixels.
//!
//! GPU-dependent, and skips gracefully with no adapter (headless CI), the same
//! pattern the other readback tests use.
#![allow(clippy::cast_precision_loss)]

use std::sync::Arc;

use byard_core::encoder::EncoderSubsystem;
use byard_core::frame::{ImageFit, RenderFrame, Viewport};
use byard_core::render::{
    Layout, NativeProps, NativeView, NativeViewId, PersistentTexture, RenderCtx, TextureAlpha,
    TextureDesc, TextureDraw, TextureFormat, TextureKey,
};

const SIZE: u32 = 128;
const RECT: [f32; 4] = [16.0, 16.0, 96.0, 96.0];

fn try_device() -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>, byard_test_gpu::Turn)> {
    byard_test_gpu::device(byard_core::engine::device_limits)
}

/// One integer of `ci/budgets.toml`, the resource budgets (RFC-0046). A
/// missing file, section or key fails the test that reads it, so a ceiling
/// cannot quietly stop applying.
fn budget(section: &str, key: &str) -> u64 {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ci/budgets.toml");
    let text = std::fs::read_to_string(&path).expect("ci/budgets.toml is in the repository root");
    let budgets: toml::Table = text.parse().expect("ci/budgets.toml is TOML");
    budgets
        .get(section)
        .and_then(|value| value.get(key))
        .and_then(toml::Value::as_integer)
        .and_then(|value| u64::try_from(value).ok())
        .unwrap_or_else(|| panic!("ci/budgets.toml has no non-negative integer [{section}] {key}"))
}

fn encoder(device: &Arc<wgpu::Device>, queue: &Arc<wgpu::Queue>) -> EncoderSubsystem {
    let mut enc = pollster::block_on(EncoderSubsystem::init(
        Arc::clone(device),
        Arc::clone(queue),
        wgpu::TextureFormat::Rgba8Unorm,
        1.0,
        SIZE,
        SIZE,
    ))
    .expect("encoder init");
    enc.update_viewport(
        Viewport {
            width: SIZE as f32,
            height: SIZE as f32,
        },
        SIZE,
        SIZE,
        1.0,
    );
    enc
}

fn target(device: &wgpu::Device) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("persistent texture readback target"),
        size: wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn submit(
    enc: &mut EncoderSubsystem,
    queue: &wgpu::Queue,
    target: &wgpu::Texture,
    frame: &mut RenderFrame,
) {
    let cmd = enc.encode_frame_from_relay(target, frame).expect("encode");
    queue.submit(std::iter::once(cmd));
}

fn draw(
    enc: &mut EncoderSubsystem,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target: &wgpu::Texture,
    frame: &mut RenderFrame,
) -> Vec<u8> {
    submit(enc, queue, target, frame);

    let bpr = 256u32 * SIZE.div_ceil(64);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("persistent texture readback"),
        size: u64::from(bpr) * u64::from(SIZE),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut ce = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    ce.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bpr),
                rows_per_image: Some(SIZE),
            },
        },
        wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(std::iter::once(ce.finish()));

    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let data = slice.get_mapped_range();
    let mut image = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        let row = (y * bpr) as usize;
        image.extend_from_slice(&data[row..row + (SIZE * 4) as usize]);
    }
    image
}

fn pixel(image: &[u8], x: u32, y: u32) -> [u8; 4] {
    let i = ((y * SIZE + x) * 4) as usize;
    [image[i], image[i + 1], image[i + 2], image[i + 3]]
}

/// A pending write: the rectangle and its tightly packed pixels.
type PendingWrite = ((u32, u32, u32, u32), Vec<u8>);

/// A view that keeps one persistent texture, writes it when it has pixels, and
/// draws it every frame.
struct Image {
    key: TextureKey,
    desc: TextureDesc,
    /// The pixels to write next frame, if any.
    write: Option<PendingWrite>,
    /// The key to drop next frame, if any.
    drop: Option<TextureKey>,
    /// The handle kept across frames, which is what a persistent texture is
    /// for. Never read by the test, only held, as a view would.
    kept: Option<PersistentTexture>,
}

impl Image {
    fn new(key: TextureKey, desc: TextureDesc) -> Self {
        Self {
            key,
            desc,
            write: None,
            drop: None,
            kept: None,
        }
    }
}

impl NativeProps for Image {}

impl NativeView for Image {
    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        let handle = cx.texture(self.key, self.desc);
        if let Some((rect, pixels)) = self.write.take() {
            cx.write_texture(self.key, rect, pixels);
        }
        if let Some(key) = self.drop.take() {
            cx.drop_texture(key);
        }
        self.kept = Some(handle);
        cx.draw_texture(handle, layout, ImageFit::Fill);
    }
}

fn whole(desc: TextureDesc, value: u8) -> Vec<u8> {
    let (w, h) = desc.size;
    vec![value; (w * h * 4) as usize]
}

#[test]
fn an_unchanged_persistent_texture_uploads_nothing_after_the_first_frame() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping persistent texture upload test");
        return;
    };
    let mut enc = encoder(&device, &queue);
    let target = target(&device);
    let desc = TextureDesc::new((1024, 1024), TextureFormat::Rgba8Srgb);
    let mut view = Image::new(TextureKey::new(1), desc);
    view.write = Some(((0, 0, 1024, 1024), whole(desc, 0x40)));
    let id = NativeViewId::new(1);

    let mut first_uploads = None;
    let mut first_image = None;
    let mut last_image = None;
    for frame_index in 0..60 {
        let mut frame = RenderFrame::new();
        frame.render_native(id, &mut view, Layout::new(RECT));
        frame.request_full_redraw();
        if frame_index == 0 || frame_index == 59 {
            let image = draw(&mut enc, &device, &queue, &target, &mut frame);
            if frame_index == 0 {
                first_uploads = Some(enc.persistent_texture_uploads());
                first_image = Some(image);
            } else {
                last_image = Some(image);
            }
        } else {
            submit(&mut enc, &queue, &target, &mut frame);
        }
    }

    let first_uploads = first_uploads.expect("sixty frames ran");
    assert_eq!(
        first_uploads,
        1024 * 1024 * 4,
        "the first frame uploads the whole texture once"
    );
    let allowed = budget("texture", "persistent_reupload_bytes");
    let again = enc.persistent_texture_uploads() - first_uploads;
    assert!(
        again <= allowed,
        "sixty frames of an unchanged texture uploaded {again} bytes again, over \\
         the {allowed} of ci/budgets.toml [texture] persistent_reupload_bytes"
    );
    let first_image = first_image.expect("the first frame was read back");
    let last_image = last_image.expect("the sixtieth frame was read back");
    assert_eq!(
        pixel(&last_image, 64, 64),
        pixel(&first_image, 64, 64),
        "the sixtieth frame draws the pixels the first one uploaded, not a blank texture"
    );
}

#[test]
fn a_partial_write_uploads_only_its_rectangle() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping persistent texture write test");
        return;
    };
    let mut enc = encoder(&device, &queue);
    let target = target(&device);
    let desc = TextureDesc::new((1024, 1024), TextureFormat::Rgba8Srgb);
    let mut view = Image::new(TextureKey::new(2), desc);
    view.write = Some(((0, 0, 1024, 1024), whole(desc, 0x20)));
    let id = NativeViewId::new(2);

    let mut frame = RenderFrame::new();
    frame.render_native(id, &mut view, Layout::new(RECT));
    frame.request_full_redraw();
    let _ = draw(&mut enc, &device, &queue, &target, &mut frame);
    let after_whole = enc.persistent_texture_uploads();

    view.write = Some(((100, 100, 16, 16), vec![0x7F; 16 * 16 * 4]));
    let mut frame = RenderFrame::new();
    frame.render_native(id, &mut view, Layout::new(RECT));
    let _ = draw(&mut enc, &device, &queue, &target, &mut frame);

    assert_eq!(
        enc.persistent_texture_uploads() - after_whole,
        16 * 16 * 4,
        "a 16x16 update to a 1024x1024 texture moves exactly 1,024 bytes"
    );
    assert!(
        enc.last_frame_was_full_redraw(),
        "a write changes pixels the instance digest cannot see, so it repaints"
    );
}

#[test]
fn a_persistent_texture_draws_its_pixels_and_only_where_it_is_drawn() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping persistent texture readback");
        return;
    };
    let mut enc = encoder(&device, &queue);
    let target = target(&device);
    let desc = TextureDesc::new((8, 8), TextureFormat::Rgba8Srgb);
    let mut view = Image::new(TextureKey::new(3), desc);
    // sRGB red, four bytes a pixel.
    let mut pixels = Vec::new();
    for _ in 0..64 {
        pixels.extend_from_slice(&[255, 0, 0, 255]);
    }
    view.write = Some(((0, 0, 8, 8), pixels));
    let id = NativeViewId::new(3);

    let mut frame = RenderFrame::new();
    frame.render_native(id, &mut view, Layout::new(RECT));
    frame.request_full_redraw();
    let image = draw(&mut enc, &device, &queue, &target, &mut frame);

    let inside = pixel(&image, 64, 64);
    assert!(
        inside[0] > 240 && inside[1] < 15 && inside[2] < 15 && inside[3] > 240,
        "the texture's red is what the quad drew, got {inside:?}"
    );
    let outside = pixel(&image, 4, 4);
    assert_eq!(
        outside,
        [0, 0, 0, 0],
        "the quad covers its rect and nothing else, got {outside:?}"
    );
}

#[test]
fn a_thousand_mount_and_unmount_cycles_leave_no_tracked_gpu_bytes() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping persistent texture leak test");
        return;
    };
    let mut enc = encoder(&device, &queue);
    let target = target(&device);
    let desc = TextureDesc::new((8, 8), TextureFormat::Rgba8Srgb);
    let mut peak = 0;

    for i in 0..1_000u64 {
        let id = NativeViewId::new(i);
        let mut view = Image::new(TextureKey::new(0), desc);
        view.write = Some(((0, 0, 8, 8), whole(desc, 0x10)));
        let mut frame = RenderFrame::new();
        frame.render_native(id, &mut view, Layout::new(RECT));
        frame.request_full_redraw();
        let _ = draw(&mut enc, &device, &queue, &target, &mut frame);
        peak = peak.max(enc.persistent_texture_bytes());

        let mut gone = RenderFrame::new();
        gone.release_native_textures(id);
        let _ = draw(&mut enc, &device, &queue, &target, &mut gone);
    }

    let left = enc.persistent_texture_bytes();
    assert!(peak > 0, "the cycles did make textures");
    assert!(
        left <= peak / 100,
        "after a thousand mount and unmount cycles {left} tracked bytes are left of a {peak} peak, more than 1%"
    );
    assert_eq!(enc.persistent_texture_count(), 0);
}

#[test]
fn two_views_may_use_the_same_key_and_one_release_leaves_the_other() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping persistent texture scoping test");
        return;
    };
    let mut enc = encoder(&device, &queue);
    let target = target(&device);
    let desc = TextureDesc::new((8, 8), TextureFormat::Rgba8Srgb);
    let key = TextureKey::new(1);
    let first_id = NativeViewId::new(20);
    let second_id = NativeViewId::new(21);
    let mut first = Image::new(key, desc);
    let mut second = Image::new(key, desc);
    first.write = Some(((0, 0, 8, 8), whole(desc, 0x11)));
    second.write = Some(((0, 0, 8, 8), whole(desc, 0x22)));

    let mut frame = RenderFrame::new();
    frame.render_native(first_id, &mut first, Layout::new(RECT));
    frame.render_native(second_id, &mut second, Layout::new(RECT));
    frame.request_full_redraw();
    let _ = draw(&mut enc, &device, &queue, &target, &mut frame);
    assert_eq!(
        enc.persistent_texture_bytes(),
        2 * desc.bytes(),
        "the same key in two views is two textures"
    );

    let mut frame = RenderFrame::new();
    frame.release_native_textures(first_id);
    let _ = draw(&mut enc, &device, &queue, &target, &mut frame);
    assert_eq!(enc.persistent_texture_view_bytes(first_id), 0);
    assert_eq!(
        enc.persistent_texture_view_bytes(second_id),
        desc.bytes(),
        "releasing one view leaves the other's texture"
    );
}

#[test]
fn the_same_key_with_a_new_description_replaces_the_texture() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping persistent texture replacement test");
        return;
    };
    let mut enc = encoder(&device, &queue);
    let target = target(&device);
    let id = NativeViewId::new(40);
    let mut view = Image::new(
        TextureKey::new(1),
        TextureDesc::new((8, 8), TextureFormat::Rgba8Srgb),
    );

    let mut frame = RenderFrame::new();
    frame.render_native(id, &mut view, Layout::new(RECT));
    frame.request_full_redraw();
    let _ = draw(&mut enc, &device, &queue, &target, &mut frame);
    assert_eq!(enc.persistent_texture_bytes(), 8 * 8 * 4);

    view.desc = TextureDesc::new((16, 16), TextureFormat::Rgba8Srgb);
    let mut frame = RenderFrame::new();
    frame.render_native(id, &mut view, Layout::new(RECT));
    let _ = draw(&mut enc, &device, &queue, &target, &mut frame);
    assert_eq!(
        enc.persistent_texture_bytes(),
        16 * 16 * 4,
        "the new description replaced the old texture rather than adding one"
    );
    assert_eq!(enc.persistent_texture_count(), 1);
    assert_eq!(enc.persistent_texture_view_bytes(id), 16 * 16 * 4);
}

#[test]
fn a_texture_the_device_cannot_make_is_refused_and_takes_nothing_down() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping persistent texture limit test");
        return;
    };
    let mut enc = encoder(&device, &queue);
    let target = target(&device);
    let max = device.limits().max_texture_dimension_2d;
    // One pixel past the device's largest texture: `create_texture` would
    // raise a validation error, which is a panic by default, so the store
    // has to refuse it before that.
    let desc = TextureDesc::new((max.saturating_add(1), 1), TextureFormat::Rgba8Srgb);
    let mut view = Image::new(TextureKey::new(1), desc);
    let id = NativeViewId::new(50);

    let mut frame = RenderFrame::new();
    frame.render_native(id, &mut view, Layout::new(RECT));
    frame.request_full_redraw();
    let _ = draw(&mut enc, &device, &queue, &target, &mut frame);

    assert_eq!(enc.persistent_texture_bytes(), 0);
    assert_eq!(enc.persistent_texture_count(), 0);
    assert_eq!(enc.persistent_texture_view_bytes(id), 0);
}

#[test]
fn a_views_own_budget_evicts_its_hidden_textures() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping per-view budget test");
        return;
    };
    let mut enc = encoder(&device, &queue);
    let target = target(&device);
    let desc = TextureDesc::new((8, 8), TextureFormat::Rgba8Srgb);
    let bytes = desc.bytes();
    // A total budget with room to spare, so only the per-view ceiling can
    // trigger the eviction this checks.
    enc.set_persistent_texture_budget(1024 * 1024);
    enc.set_persistent_texture_per_view_budget(bytes);
    let (tx, rx) = crossbeam_channel::unbounded();
    enc.set_texture_lost_sender(tx);

    let id = NativeViewId::new(30);
    let mut view = Image::new(TextureKey::new(1), desc);
    let mut frame = RenderFrame::new();
    frame.render_native(id, &mut view, Layout::new(RECT));
    frame.request_full_redraw();
    let _ = draw(&mut enc, &device, &queue, &target, &mut frame);
    assert_eq!(enc.persistent_texture_view_bytes(id), bytes);

    // The same view now shows a second texture and stopped asking for the
    // first, which is hidden and over the view's share.
    view.key = TextureKey::new(2);
    let mut frame = RenderFrame::new();
    frame.render_native(id, &mut view, Layout::new(RECT));
    let _ = draw(&mut enc, &device, &queue, &target, &mut frame);

    let lost = rx.try_recv().expect("the per-view eviction was reported");
    assert_eq!(lost.view, id);
    assert_eq!(lost.key, TextureKey::new(1));
    assert_eq!(
        enc.persistent_texture_view_bytes(id),
        bytes,
        "the hidden texture went and the drawn one stayed"
    );

    // Dropping the key frees what is left while the view stays mounted.
    view.drop = Some(TextureKey::new(2));
    let mut frame = RenderFrame::new();
    frame.render_native(id, &mut view, Layout::new(RECT));
    let _ = draw(&mut enc, &device, &queue, &target, &mut frame);
    assert_eq!(enc.persistent_texture_view_bytes(id), 0);
    assert_eq!(enc.persistent_texture_count(), 0);
}

#[test]
fn a_hidden_views_texture_is_evicted_under_pressure_and_reported() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping persistent texture eviction test");
        return;
    };
    let mut enc = encoder(&device, &queue);
    let target = target(&device);
    let desc = TextureDesc::new((64, 64), TextureFormat::Rgba8Srgb);
    let bytes = desc.bytes();
    enc.set_persistent_texture_budget(bytes);
    let (tx, rx) = crossbeam_channel::unbounded();
    enc.set_texture_lost_sender(tx);

    let first_id = NativeViewId::new(10);
    let first_key = TextureKey::new(4);
    let mut first = Image::new(first_key, desc);
    let mut frame = RenderFrame::new();
    frame.render_native(first_id, &mut first, Layout::new(RECT));
    frame.request_full_redraw();
    let _ = draw(&mut enc, &device, &queue, &target, &mut frame);
    assert_eq!(enc.persistent_texture_bytes(), bytes);
    assert!(rx.try_recv().is_err(), "nothing was over budget yet");

    // The second view draws while the first is hidden this frame, so the total
    // is over the one-texture budget and the first is what goes.
    let second_id = NativeViewId::new(11);
    let mut second = Image::new(TextureKey::new(5), desc);
    let mut frame = RenderFrame::new();
    frame.render_native(second_id, &mut second, Layout::new(RECT));
    frame.request_full_redraw();
    let _ = draw(&mut enc, &device, &queue, &target, &mut frame);

    let lost = rx.try_recv().expect("the eviction was reported");
    assert_eq!(lost.view, first_id);
    assert_eq!(lost.key, first_key);
    assert_eq!(enc.persistent_texture_bytes(), bytes);
    assert_eq!(enc.persistent_texture_view_bytes(first_id), 0);
    assert_eq!(enc.persistent_texture_view_bytes(second_id), bytes);
}

/// A view that fills a texture with one colour and draws a part of it over
/// white, as `draw` says.
struct Part {
    pixel: [u8; 4],
    draw: TextureDraw,
}

impl NativeProps for Part {}

impl NativeView for Part {
    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        let white = cx.texture(
            TextureKey::new(1),
            TextureDesc::new((1, 1), TextureFormat::Rgba8Srgb),
        );
        cx.write_texture(white.key(), (0, 0, 1, 1), vec![255; 4]);
        cx.draw_texture(white, layout, ImageFit::Fill);
        // The right half is another colour, so a wrong part shows.
        let texture = cx.texture(
            TextureKey::new(2),
            TextureDesc::new((8, 8), TextureFormat::Rgba8Srgb),
        );
        let row: Vec<u8> = [self.pixel; 4]
            .into_iter()
            .chain([[0, 255, 0, 255]; 4])
            .flatten()
            .collect();
        cx.write_texture(texture.key(), (0, 0, 8, 8), row.repeat(8));
        cx.draw_texture_part(texture, layout, &self.draw);
    }
}

/// The pixel in the middle of the left half drawn over white, and the one at
/// the very corner.
fn part_over_white(pixel_in: [u8; 4], draw_as: TextureDraw) -> Option<([u8; 4], [u8; 4])> {
    let (device, queue, _turn) = try_device()?;
    let mut enc = encoder(&device, &queue);
    let target = target(&device);
    let mut view = Part {
        pixel: pixel_in,
        draw: TextureDraw {
            source: [0.0, 0.0, 0.25, 1.0],
            ..draw_as
        },
    };
    let mut frame = RenderFrame::new();
    frame.render_native(NativeViewId::new(9), &mut view, Layout::new(RECT));
    frame.request_full_redraw();
    let image = draw(&mut enc, &device, &queue, &target, &mut frame);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let (x, y) = (RECT[0] as u32, RECT[1] as u32);
    Some((pixel(&image, 64, 64), pixel(&image, x, y)))
}

fn close(got: [u8; 4], want: [u8; 4]) -> bool {
    got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 2)
}

#[test]
fn premultiplied_pixels_are_not_multiplied_again() {
    // Half transparent black, as a shadow in another program's window is kept,
    // and half transparent red: 128 is the red times the alpha.
    for (kept, want) in [
        ([0, 0, 0, 128], [127, 127, 127, 255]),
        ([128, 0, 0, 128], [255, 127, 127, 255]),
    ] {
        let Some((middle, _)) = part_over_white(
            kept,
            TextureDraw {
                alpha: TextureAlpha::Premultiplied,
                ..TextureDraw::default()
            },
        ) else {
            eprintln!("no GPU adapter, skipping premultiplied readback");
            return;
        };
        assert!(
            close(middle, want),
            "{kept:?} drew {middle:?}, not {want:?}"
        );
    }
}

#[test]
fn an_opaque_texture_ignores_its_fourth_byte() {
    let Some((middle, _)) = part_over_white(
        [200, 10, 10, 0],
        TextureDraw {
            alpha: TextureAlpha::Opaque,
            ..TextureDraw::default()
        },
    ) else {
        eprintln!("no GPU adapter, skipping opaque readback");
        return;
    };
    assert!(close(middle, [200, 10, 10, 255]), "drew {middle:?}");
}

#[test]
fn a_cut_texture_keeps_its_middle_and_loses_its_corner() {
    let Some((middle, corner)) = part_over_white(
        [10, 10, 200, 255],
        TextureDraw {
            cut: Some((RECT, [24.0; 4])),
            ..TextureDraw::default()
        },
    ) else {
        eprintln!("no GPU adapter, skipping cut readback");
        return;
    };
    assert!(close(middle, [10, 10, 200, 255]), "drew {middle:?}");
    assert!(close(corner, [255; 4]), "the corner drew {corner:?}");
}

#[test]
fn a_faded_texture_lets_what_is_under_it_through() {
    let Some((middle, _)) = part_over_white(
        [0, 0, 0, 255],
        TextureDraw {
            opacity: 0.5,
            ..TextureDraw::default()
        },
    ) else {
        eprintln!("no GPU adapter, skipping faded readback");
        return;
    };
    assert!(close(middle, [127, 127, 127, 255]), "drew {middle:?}");
}
