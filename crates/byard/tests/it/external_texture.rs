//! End-to-end `App::shot` test with external textures (`external-textures`
//! feature, RFC-0069 §10b).
//!
//! Runs a compute shader on a second GPU device writing a known 4-quadrant
//! pattern into shared GPU memory, renders it inside a `.byd` view via
//! `App::shot` (with zero CPU upload), and compares the saved PNG pixels.

use std::sync::{Mutex, OnceLock};

use byard::render::{
    ExternalSource, ExternalTexture, Layout, NativeView, RenderCtx, TextureFormat, TextureKey,
};
use byard::{App, Shot};

static SHARED_SOURCE: OnceLock<Mutex<Option<(ExternalSource, TextureFormat)>>> = OnceLock::new();
static SERIAL: Mutex<()> = Mutex::new(());

#[byard::native_view(name = "ExternalShotQuad")]
#[derive(Default)]
struct ExternalShotQuad {
    kept: Option<byard::render::PersistentTexture>,
}

impl NativeView for ExternalShotQuad {
    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        if self.kept.is_none() {
            if let Some(cell) = SHARED_SOURCE.get() {
                if let Some((source, format)) = cell
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
                {
                    let ext = ExternalTexture::new(TextureKey::new(1), source).with_format(format);
                    if let Ok(tex) = cx.import_texture(ext) {
                        self.kept = Some(tex);
                    }
                }
            }
        }
        if let Some(tex) = self.kept {
            cx.draw_texture(tex, layout, byard::render::ImageFit::Fill);
        }
    }
}

fn produce_pattern_on_second_device(
    width: u32,
    height: u32,
) -> Option<(ExternalSource, TextureFormat)> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .ok()?;
    let info = adapter.get_info();
    if info.device_type == wgpu::DeviceType::Cpu {
        return None;
    }
    let (device, queue) =
        pollster::block_on(byard_core::engine::request_device_with_external_textures(
            &adapter,
            &wgpu::DeviceDescriptor {
                label: Some("Shot External Producer"),
                required_features: wgpu::Features::empty(),
                required_limits: byard_core::engine::device_limits(&adapter),
                memory_hints: wgpu::MemoryHints::Performance,
                ..Default::default()
            },
        ))
        .ok()?;

    let (wgpu_tex, source) =
        byard_core::encoder::external_texture::allocate_shared_storage_texture(
            &device, width, height,
        )?;

    let wgsl = r"
@group(0) @binding(0) var out_tex: texture_storage_2d<rgba8unorm, write>;

@compute @workgroup_size(8, 8)
fn cs_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dims = textureDimensions(out_tex);
    if (gid.x >= dims.x || gid.y >= dims.y) { return; }
    let right = gid.x >= dims.x / 2u;
    let bottom = gid.y >= dims.y / 2u;
    var color = vec4<f32>(1.0, 0.0, 0.0, 1.0);
    if (right && !bottom) { color = vec4<f32>(0.0, 1.0, 0.0, 1.0); }
    else if (!right && bottom) { color = vec4<f32>(0.0, 0.0, 1.0, 1.0); }
    else if (right && bottom) { color = vec4<f32>(1.0, 1.0, 0.0, 1.0); }
    textureStore(out_tex, vec2<i32>(gid.xy), color);
}
";
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("shot producer compute"),
        source: wgpu::ShaderSource::Wgsl(wgsl.into()),
    });
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: wgpu::TextureFormat::Rgba8Unorm,
                view_dimension: wgpu::TextureViewDimension::D2,
            },
            count: None,
        }],
    });
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });
    let pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: Some(&pl),
        module: &shader,
        entry_point: Some("cs_main"),
        compilation_options: wgpu::PipelineCompilationOptions::default(),
        cache: None,
    });
    let view = wgpu_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(&view),
        }],
    });
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    {
        let mut cpass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
        cpass.set_pipeline(&pipe);
        cpass.set_bind_group(0, &bg, &[]);
        cpass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
    }
    queue.submit(std::iter::once(enc.finish()));
    let _ = device.poll(wgpu::PollType::wait_indefinitely());

    Some((source, TextureFormat::Rgba8Unorm))
}

#[test]
fn app_shot_draws_external_texture_and_matches_pixels_exactly() {
    let _guard = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(produced) = produce_pattern_on_second_device(200, 200) else {
        eprintln!("no second-device external producer on this platform, skipping shot test");
        return;
    };

    let cell = SHARED_SOURCE.get_or_init(|| Mutex::new(None));
    *cell
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(produced);

    let dir = std::env::temp_dir().join(format!("byard-ext-shot-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("byard.toml"),
        "[package]\nname = \"ext-shot\"\nversion = \"0.1.0\"\nedition = \"2027\"\n\n[native_views.ExternalShotQuad]\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.byd"),
        "View Main() {\n    ExternalShotQuad #[width: 200, height: 200]\n}\n",
    )
    .unwrap();
    let png = dir.join("shot.png");

    let res = App::new(&dir)
        .size(200, 200)
        .native_view::<ExternalShotQuad>()
        .shot(&png, &Shot::after(32));
    if let Err(byard::ByardError::Platform(msg)) = &res {
        if msg.starts_with("no GPU") {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
    }
    res.expect("App::shot with external texture succeeds");

    let img = image::open(&png).expect("open shot png").to_rgba8();
    let (w, h) = img.dimensions();
    assert_eq!((w, h), (400, 400));
    assert_eq!(
        img.get_pixel(w / 4, h / 4).0,
        [255, 0, 0, 255],
        "top-left red"
    );
    assert_eq!(
        img.get_pixel(w * 3 / 4, h / 4).0,
        [0, 255, 0, 255],
        "top-right green"
    );
    assert_eq!(
        img.get_pixel(w / 4, h * 3 / 4).0,
        [0, 0, 255, 255],
        "bottom-left blue"
    );
    assert_eq!(
        img.get_pixel(w * 3 / 4, h * 3 / 4).0,
        [255, 255, 0, 255],
        "bottom-right yellow"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
