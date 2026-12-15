//! Resource budget tests for external textures (`external-textures` feature,
//! RFC-0069 §10b, §12).
//!
//! Verifies `[external_texture]` in `ci/budgets.toml`:
//! - `steady_frame_allocations = 0`: a native view drawing an unchanged
//!   `ExternalChain` allocates zero bytes on the logic thread and no more than
//!   a plain `SolidBox` on the encode + submit path.
//! - `readback_bytes = 0`: a 4K external texture performs zero CPU readback or
//!   staging upload bytes.

#![allow(clippy::cast_precision_loss)]

use std::alloc::{GlobalAlloc, Layout as AllocLayout, System};
use std::cell::Cell;
use std::sync::Arc;

use byard_core::encoder::EncoderSubsystem;
use byard_core::frame::{BoxInstance, ImageFit, RenderFrame, Transform, Viewport};
use byard_core::render::{
    ExternalChain, ExternalSource, Layout, NativeProps, NativeView, NativeViewId, RenderCtx,
    TextureFormat,
};

#[allow(unsafe_code)]
struct CountingAllocator;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
    static COUNTING: Cell<bool> = const { Cell::new(false) };
}

fn note_allocation() {
    if COUNTING.try_with(Cell::get).unwrap_or(false) {
        let _ = ALLOCATIONS.try_with(|c| c.set(c.get() + 1));
    }
}

#[allow(unsafe_code)]
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: AllocLayout) -> *mut u8 {
        note_allocation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: AllocLayout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: AllocLayout, new_size: usize) -> *mut u8 {
        note_allocation();
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOC: CountingAllocator = CountingAllocator;

fn count_allocations<R>(f: impl FnOnce() -> R) -> (R, usize) {
    ALLOCATIONS.set(0);
    COUNTING.set(true);
    let out = f();
    COUNTING.set(false);
    (out, ALLOCATIONS.get())
}

fn read_budget(key: &str) -> usize {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ci/budgets.toml");
    let text = std::fs::read_to_string(&path).expect("read ci/budgets.toml");
    let mut in_section = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_section = trimmed == "[external_texture]";
            continue;
        }
        if in_section
            && let Some((k, v)) = trimmed.split_once('=')
            && k.trim() == key
        {
            return v
                .trim()
                .replace('_', "")
                .parse::<usize>()
                .expect("integer budget value");
        }
    }
    panic!("missing [external_texture].{key} in ci/budgets.toml");
}

#[cfg(target_os = "macos")]
fn make_test_source(
    _device: &wgpu::Device,
    width: u32,
    height: u32,
) -> Option<(ExternalSource, TextureFormat)> {
    let fourcc = u32::from_be_bytes(*b"BGRA");
    let surface = byard_core::render::IoSurfaceHandle::create(width, height, fourcc)?;
    Some((
        ExternalSource::IoSurface {
            surface,
            event: None,
            fence_value: 0,
            size: (width, height),
        },
        TextureFormat::Bgra8Unorm,
    ))
}

#[cfg(not(target_os = "macos"))]
fn make_test_source(
    _device: &wgpu::Device,
    _width: u32,
    _height: u32,
) -> Option<(ExternalSource, TextureFormat)> {
    None
}

struct Solid;
impl NativeProps for Solid {}
impl NativeView for Solid {
    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        let pipeline = cx.pipeline::<byard_core::encoder::SolidBoxPipeline>();
        cx.emit(
            pipeline,
            &[BoxInstance {
                rect: layout.rect,
                color: [0.2, 0.4, 0.8, 1.0],
                radii: [0.0; 4],
                transform: Transform::IDENTITY,
                smooth: 0.0,
            }],
        );
    }
}

struct ExternalView {
    chain: ExternalChain,
    sources: Vec<Option<(ExternalSource, TextureFormat)>>,
    imported: bool,
}

impl NativeProps for ExternalView {}

impl NativeView for ExternalView {
    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        if !self.imported {
            for (slot, item) in self.sources.iter_mut().enumerate() {
                if let Some((source, format)) = item.take() {
                    cx.import_chain_slot(&self.chain, slot, source, format)
                        .expect("import external slot");
                }
            }
            self.imported = true;
        }
        if let Some(frame) = cx.external(&self.chain) {
            cx.draw_texture(frame, layout, ImageFit::Fill);
        }
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn steady_frame_with_unchanged_external_chain_allocates_nothing() {
    let ceiling = read_budget("steady_frame_allocations");
    let readback_ceiling = read_budget("readback_bytes");

    let Some((adapter, turn)) = byard_test_gpu::adapter() else {
        eprintln!("no GPU adapter, skipping external texture budget test");
        return;
    };
    let Some((device, queue, _turn)) = byard_test_gpu::device(byard_core::engine::device_limits)
    else {
        drop(turn);
        eprintln!("no GPU device, skipping external texture budget test");
        return;
    };

    let Some((source0, fmt0)) = make_test_source(&device, 3840, 2160) else {
        eprintln!("external source helper not available on this host, skipping budget test");
        return;
    };
    let Some((source1, fmt1)) = make_test_source(&device, 3840, 2160) else {
        return;
    };

    let support =
        Arc::new(byard_core::render::ExternalSupport::from_adapter_and_device(adapter, &device));
    let mut enc = pollster::block_on(EncoderSubsystem::init(
        Arc::clone(&device),
        Arc::clone(&queue),
        wgpu::TextureFormat::Rgba8Unorm,
        1.0,
        128,
        128,
    ))
    .expect("encoder init");
    enc.update_viewport(Viewport::new(128.0, 128.0), 128, 128, 1.0);
    enc.set_external_support((*support).clone());

    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("external budget target"),
        size: wgpu::Extent3d {
            width: 128,
            height: 128,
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
    });

    let chain = ExternalChain::new(2, |_| {});
    let mut external = ExternalView {
        chain: chain.clone(),
        sources: vec![Some((source0, fmt0)), Some((source1, fmt1))],
        imported: false,
    };
    let mut solid = Solid;
    let solid_id = NativeViewId::new(1);
    let ext_id = NativeViewId::new(2);
    let layout = Layout::new([8.0, 8.0, 112.0, 112.0]);

    let mut frame = RenderFrame::new();
    frame.set_external_support(Some(Arc::clone(&support)));

    // Submit slot 0 once so the chain has a stable active frame.
    chain.submit(0, 1);

    // Warm both paths.
    for i in 0..4 {
        frame.clear();
        if i % 2 == 0 {
            frame.render_native(solid_id, &mut solid, layout);
        } else {
            frame.render_native(ext_id, &mut external, layout);
        }
        frame.request_full_redraw();
        let cmd = enc
            .encode_frame_from_relay(&target, &frame)
            .expect("encode");
        enc.submit(cmd);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }

    // Measure logic-side allocations of drawing an unchanged chain.
    let ((), logic_allocs) = count_allocations(|| {
        frame.clear();
        frame.render_native(ext_id, &mut external, layout);
    });
    assert!(
        logic_allocs <= ceiling,
        "steady external texture render_native allocated {logic_allocs} times \
         (budget [external_texture].steady_frame_allocations = {ceiling})"
    );

    // Measure encode + submit allocations relative to a plain SolidBox frame.
    let measure_encode = |enc: &mut EncoderSubsystem,
                          frame: &mut RenderFrame,
                          view: &mut dyn NativeView,
                          id: NativeViewId|
     -> usize {
        frame.clear();
        frame.render_native(id, view, layout);
        frame.request_full_redraw();
        count_allocations(|| {
            let cmd = enc.encode_frame_from_relay(&target, frame).expect("encode");
            enc.submit(cmd);
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        })
        .1
    };

    let plain_allocs = measure_encode(&mut enc, &mut frame, &mut solid, solid_id);
    let ext_allocs = measure_encode(&mut enc, &mut frame, &mut external, ext_id);
    let extra_allocs = ext_allocs.saturating_sub(plain_allocs);
    eprintln!(
        "external texture steady frame: logic_allocs={logic_allocs}, \
         encode_ext={ext_allocs}, encode_plain={plain_allocs}, ceiling={ceiling}"
    );
    assert!(
        extra_allocs <= ceiling,
        "steady frame drawing unchanged external chain performed {extra_allocs} extra \
         allocations (budget [external_texture].steady_frame_allocations = {ceiling})"
    );
    assert!(
        u64::try_from(readback_ceiling).is_ok_and(|c| enc.persistent_texture_uploads() <= c),
        "4K external texture uploaded {} bytes (budget readback_bytes = {readback_ceiling})",
        enc.persistent_texture_uploads()
    );
}
