use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::{Duration, Instant};

use byard::render::{
    HostKind, HostParent, Layout, OwnedTextureSource, PlatformView, PlatformViewId,
};
use byard_core::encoder::EncoderSubsystem;
use byard_core::frame::RenderFrame;
use byard_core::frame::Viewport;
use byard_core::raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WindowHandle,
};
use byard_core::relay::{InputSender, Relay, WakeSlot};
use byard_core::{InputPayload, SurfaceId, WindowContext};
use crossbeam_channel::unbounded;
use image::ImageEncoder as _;

use super::*;
use crate::WebView;

const ID: PlatformViewId = PlatformViewId::new(1);
const WIDTH: u32 = 256;
const HEIGHT: u32 = 128;
const LAYOUT: Layout = Layout::new([0.0, 0.0, 256.0, 128.0]);
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

struct Offscreen;

impl HasWindowHandle for Offscreen {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        Err(HandleError::Unavailable)
    }
}

impl HasDisplayHandle for Offscreen {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Err(HandleError::Unavailable)
    }
}

fn host(
    texture: &PlatformTexture,
) -> (
    Host<'static>,
    Receiver<byard_core::InputEvent>,
    Relay,
    Arc<WakeSlot>,
) {
    let relay = Relay::new().expect("relay");
    let slot = Arc::new(WakeSlot::new());
    let (tx, rx) = unbounded();
    let host = Host::new(
        HostParent::new(NonNull::dangling(), HostKind::ExternalTexture),
        WindowContext::new(&Offscreen, SurfaceId::MAIN, 1.0),
        PhysicalSize {
            width: WIDTH,
            height: HEIGHT,
        },
        PlatformEmitter::new(ID, SurfaceId::MAIN, InputSender::new(tx))
            .with_texture(Some(texture.clone())),
        relay.wake_hub().wake_for(&slot),
    );
    (host, rx, relay, slot)
}

fn serve() -> (SocketAddr, Receiver<String>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fixture server");
    let addr = listener.local_addr().expect("fixture server address");
    let (sent, received) = unbounded();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().map_while(Result::ok) {
            let Some(path) = request_path(&stream) else {
                continue;
            };
            if path == "/icon.png" || path == "/favicon.ico" {
                let mut rgba = Vec::with_capacity(16 * 16 * 4);
                for _ in 0..16 * 16 {
                    rgba.extend_from_slice(&[0x10, 0x80, 0xf0, 0xff]);
                }
                let mut png = Vec::new();
                image::codecs::png::PngEncoder::new(&mut png)
                    .write_image(&rgba, 16, 16, image::ExtendedColorType::Rgba8)
                    .expect("fixture image");
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    png.len()
                );
                let _ = stream.write_all(&png);
                continue;
            }
            if path == "/file" || path == "/slow" {
                let len = if path == "/file" { 5 } else { 1_000_000 };
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=sample.txt\r\nContent-Length: {len}\r\nConnection: close\r\n\r\nhello"
                );
                if path == "/slow" {
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_secs(5));
                        drop(stream);
                    });
                }
                continue;
            }
            let body = if path == "/child" {
                "<script>document.title=window.opener ? window.opener.document.title : 'Unrelated'</script>"
            } else if path == "/browser" {
                include_str!("../../tests/fixtures/browser.html")
            } else if path == "/next.html" {
                include_str!("../../tests/fixtures/next.html")
            } else {
                include_str!("../../tests/fixtures/index.html")
            };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
                body.len(),
            );
            if sent.send(path).is_err() {
                break;
            }
        }
    });
    (addr, received)
}

fn request_path(stream: &TcpStream) -> Option<String> {
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let path = line.split_whitespace().nth(1)?.to_owned();
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 || line == "\r\n" {
            return Some(path);
        }
    }
}

struct Presenter {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    encoder: EncoderSubsystem,
    texture: PlatformTexture,
    support: Arc<byard::render::ExternalSupport>,
    target: wgpu::Texture,
    frame: RenderFrame,
}

impl Presenter {
    fn new(adapter: &wgpu::Adapter) -> Option<Self> {
        let (device, queue) =
            pollster::block_on(byard_core::engine::request_device_with_external_textures(
                adapter,
                &wgpu::DeviceDescriptor {
                    required_limits: byard_core::engine::device_limits(adapter),
                    ..Default::default()
                },
            ))
            .expect("Vulkan device");
        let support = Arc::new(byard::render::ExternalSupport::from_adapter_and_device(
            adapter, &device,
        ));
        support.dma_buf_support.as_ref()?;
        let (device, queue) = (Arc::new(device), Arc::new(queue));
        let mut encoder = pollster::block_on(EncoderSubsystem::init(
            Arc::clone(&device),
            Arc::clone(&queue),
            FORMAT,
            1.0,
            WIDTH,
            HEIGHT,
        ))
        .expect("encoder");
        encoder.update_viewport(Viewport::new(256.0, 128.0), WIDTH, HEIGHT, 1.0);
        encoder.set_external_support((*support).clone());
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("WebView fixture target"),
            size: wgpu::Extent3d {
                width: WIDTH,
                height: HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let texture = PlatformTexture::default();
        let mut frame = RenderFrame::new();
        frame.set_external_support(Some(Arc::clone(&support)));
        assert!(!frame.render_platform_texture(ID, &texture, LAYOUT));
        Some(Self {
            device,
            queue,
            encoder,
            texture,
            support,
            target,
            frame,
        })
    }

    fn draw(&mut self) -> bool {
        self.frame.clear();
        self.frame
            .set_external_support(Some(Arc::clone(&self.support)));
        if !self
            .frame
            .render_platform_texture(ID, &self.texture, LAYOUT)
        {
            return false;
        }
        assert!(self.frame.native_textures().iter().all(|request| matches!(
            request.source,
            OwnedTextureSource::ImportChainSlot { .. }
                | OwnedTextureSource::ResolveChain { .. }
                | OwnedTextureSource::Touch { .. }
                | OwnedTextureSource::Release { .. }
        )));
        let commands = self
            .encoder
            .encode_frame_from_relay(&self.target, &self.frame)
            .expect("encode WPE frame");
        self.encoder.submit(commands);
        true
    }

    fn pixel(&self) -> [u8; 4] {
        // Read one pixel of the test target to check that it contains the
        // HTML background. The WebView itself never reads back its buffers.
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("WebView fixture pixel"),
            size: 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut commands = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        commands.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.target,
                mip_level: 0,
                origin: wgpu::Origin3d { x: 4, y: 4, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout::default(),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let submission = self.queue.submit([commands.finish()]);
        let (send, receive) = unbounded();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = send.send(result);
            });
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: Some(Duration::from_secs(3)),
            })
            .expect("fixture pixel completed");
        receive
            .recv_timeout(Duration::from_secs(1))
            .expect("map completed")
            .expect("map succeeded");
        buffer
            .slice(..)
            .get_mapped_range()
            .as_ref()
            .try_into()
            .expect("one pixel")
    }

    fn await_page(
        &mut self,
        events: &Receiver<byard_core::InputEvent>,
        url: &str,
        title: &str,
        color: [u8; 4],
    ) {
        let mut observed = Vec::new();
        let mut pixel = None;
        let end = Instant::now() + Duration::from_secs(8);
        while Instant::now() < end {
            observed.extend(events.try_iter().filter_map(|event| match event.payload {
                Some(InputPayload::Platform { event, value, .. }) => Some((event, value)),
                _ => None,
            }));
            if self.draw() {
                pixel = Some(self.pixel());
            }
            let saw = |name: &str, value: &HostValue| {
                observed
                    .iter()
                    .any(|(event, got)| event == name && got == value)
            };
            if saw("navigated", &HostValue::Str(url.into()))
                && saw("title", &HostValue::Str(title.into()))
                && saw("progress", &HostValue::Float(1.0))
                && pixel == Some(color)
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("wanted {title} at {url}, pixel {color:?}; got {observed:?}, pixel {pixel:?}");
    }
}

#[test]
fn wpe_loads_and_navigates_local_pages_with_zero_frame_uploads() {
    if let Err(error) = api() {
        eprintln!("skipping the WPE fixture: {error}");
        return;
    }
    let Some((adapter, _turn)) = byard_test_gpu::adapter() else {
        eprintln!("skipping the WPE fixture: no GPU");
        return;
    };
    let Some(mut presenter) = Presenter::new(adapter) else {
        eprintln!("skipping the WPE fixture: no GPU DMA-BUF import");
        return;
    };
    let (server, requests) = serve();
    let (mut host, events, _relay, _slot) = host(&presenter.texture);
    let first = format!("http://{server}/");
    let second = format!("http://{server}/next.html");
    let mut view = WebView::default();
    view.url.clone_from(&first);
    view.create(&mut host).expect("mount WPE");
    view.visibility(true, &mut host);
    let blue = [0x27, 0x5b, 0x9b, 0xff];
    let green = [0x37, 0x60, 0x27, 0xff];
    presenter.await_page(&events, &first, "WebView fixture", blue);
    view.url.clone_from(&second);
    view.prop_changed("url", &mut host);
    presenter.await_page(&events, &second, "Second fixture", green);
    view.back();
    presenter.await_page(&events, &first, "WebView fixture", blue);
    view.forward();
    presenter.await_page(&events, &second, "Second fixture", green);
    let _ = requests.try_iter().count();
    view.reload();
    assert_eq!(
        requests
            .recv_timeout(Duration::from_secs(5))
            .expect("reload request"),
        "/next.html"
    );
    view.destroy(&mut host);
    assert!(presenter.encoder.external_texture_count() > 0);
    presenter.frame.clear();
    presenter
        .frame
        .release_native_textures(ID.texture_view_id());
    let commands = presenter
        .encoder
        .encode_frame_from_relay(&presenter.target, &presenter.frame)
        .expect("release command buffer");
    presenter.encoder.submit(commands);
    assert_eq!(presenter.encoder.external_texture_count(), 0);
    let budgets: toml::Table = include_str!("../../../../ci/budgets.toml")
        .parse()
        .expect("budgets");
    let ceiling = budgets["external_texture"]["readback_bytes"]
        .as_integer()
        .expect("readback ceiling");
    assert_eq!(ceiling, 0);
    assert_eq!(presenter.encoder.persistent_texture_uploads(), 0);
    drop(requests);
    if let Ok(mut connection) = TcpStream::connect(server) {
        let _ = connection.write_all(b"GET / HTTP/1.0\r\n\r\n");
    }
}

#[test]
fn absent_wpe_leaves_a_live_placeholder() {
    use byard::render::PlatformPresenter as _;
    use byard_core::WindowView as _;

    if std::env::var_os("BYARD_WEBVIEW_ABSENT_TEST").is_none() {
        let output = std::process::Command::new(std::env::current_exe().expect("this test binary"))
            .args([
                "--exact",
                "wpe::tests::absent_wpe_leaves_a_live_placeholder",
                "--nocapture",
            ])
            .env("BYARD_WEBVIEW_ABSENT_TEST", "1")
            .env("BYARD_WPE_LIBRARY", "/dev/null/libWPEWebKit-2.0.so.1")
            .output()
            .expect("run without WPE");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            stderr
                .lines()
                .filter(|line| line.contains("WebView needs WPE WebKit"))
                .count(),
            1,
            "{stderr}"
        );
        return;
    }

    assert!(byard_core::render::platform::register::<WebView>());
    assert!(!ffi::has_opened(), "registering must leave WPE unopened");
    let parsed = byard_compiler::parser::parse(
        r#"
        View Main() {
            Column #[grow: 1] {
                Text("Web Shell")
                WebView #[url: "https://example.com/a", grow: 1] as first
                WebView #[url: "https://example.com/b", grow: 1] as second
            }
        }
    "#,
    );
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = byard_compiler::interp::eval::Interpreter::new();
    let changes = byard_core::relay::PlatformChangeSender::new();
    let (input, _events) = unbounded();
    interp.set_platform_channels(changes.clone(), InputSender::new(input));
    interp.load_views(&parsed.views);
    let tree = interp.lower_view(&parsed.views[0], &["Main"]);
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());

    // A live presenter with no native child, as for an external texture.
    // The test does not need a compositor or a graphics adapter.
    let mut presenter = byard_platform::PlatformViewsShared::new();
    let mut views = byard_platform::PlatformViews::new(presenter.clone());
    let context = WindowContext::new(&Offscreen, SurfaceId::MAIN, 1.0);
    views.window_attached(&context);
    let mut frame = RenderFrame::new();
    let mut presents = 0;
    for _ in 0..2 {
        frame.clear();
        interp.tick();
        interp.render(&tree, &mut frame, 400.0, 300.0);
        presenter.present(
            SurfaceId::MAIN,
            &changes.drain(),
            frame.placements(),
            &[],
            None,
            &mut || presents += 1,
        );
    }
    assert_eq!(presents, 2);
    assert!(
        ffi::has_opened(),
        "mounting must try the configured WPE library"
    );
    for text in ["Web Shell", "WebView \"first\"", "WebView \"second\""] {
        assert!(
            frame.texts().iter().any(|line| line.text == text),
            "missing {text}"
        );
    }
    assert!(frame.native_textures().is_empty());
    views.window_destroyed(&context);
}

#[test]
fn browser_events_on_loopback() {
    if std::env::var_os("BYARD_BROWSER_FIXTURE").is_none() {
        isolated_browser_fixture();
        return;
    }
    if let Err(error) = api() {
        eprintln!("skipping WPE fixture: {error}");
        return;
    }
    let Some((adapter, _turn)) = byard_test_gpu::adapter() else {
        return;
    };
    let Some(presenter) = Presenter::new(adapter) else {
        return;
    };
    let (server, _requests) = serve();
    let (mut host, events, _relay, _slot) = host(&presenter.texture);
    let mut view = WebView {
        url: format!("http://{server}/browser"),
        ..WebView::default()
    };
    view.create(&mut host).expect("mount WPE");
    view.visibility(true, &mut host);
    let mut pending = Vec::new();
    // `wait("?name")` checks that `name` does not come within two seconds:
    // it answers `Bool(true)` if it does.
    let mut wait = |name: &str| {
        let pending: &mut Vec<(String, HostValue)> = &mut pending;
        if let Some(name) = name.strip_prefix('?') {
            if pending.iter().any(|(event, _)| event == name) {
                return HostValue::Bool(true);
            }
            let deadline = Instant::now() + Duration::from_secs(2);
            while let Ok(input) = events.recv_deadline(deadline) {
                if let Some(InputPayload::Platform { event, value, .. }) = input.payload {
                    eprintln!("{event}: {value:?}");
                    if event == name {
                        return HostValue::Bool(true);
                    }
                    pending.push((event, value));
                }
            }
            return HostValue::Bool(false);
        }
        if let Some(i) = pending.iter().position(|(event, _)| event == name) {
            return pending.remove(i).1;
        }
        let deadline = Instant::now() + Duration::from_secs(8);
        while let Ok(input) = events.recv_deadline(deadline) {
            if let Some(InputPayload::Platform { event, value, .. }) = input.payload {
                eprintln!("{event}: {value:?}");
                if event == name {
                    return value;
                }
                pending.push((event, value));
            }
        }
        panic!("missing {name}");
    };
    assert_eq!(wait("security"), HostValue::Bool(false));
    assert_eq!(wait("title"), HostValue::Str("Browser".into()));
    view.find("needle".into(), false);
    assert_eq!(wait("found"), HostValue::Int(2));
    view.find("needle".into(), false);
    assert_eq!(wait("found"), HostValue::Int(2));
    view.find("needle".into(), true);
    assert_eq!(wait("found"), HostValue::Int(2));
    view.find("absent".into(), true);
    assert_eq!(wait("found"), HostValue::Int(0));
    view.find_clear();
    assert_eq!(wait("found"), HostValue::Int(0));
    check_favicon(&view, &mut wait);
    view.select_all();
    view.copy();
    assert_eq!(wait("title"), HostValue::Str("Copied".into()));
    view.paste();
    assert_eq!(wait("title"), HostValue::Str("Pasted".into()));
    check_zoom_and_popup(&mut view, &mut host, &presenter, server, &mut wait);
    check_downloads_and_load_failure(&mut view, &mut host, server, &mut wait);
}

fn check_favicon(view: &WebView, wait: &mut impl FnMut(&str) -> HostValue) {
    let HostValue::Str(icon) = wait("favicon") else {
        panic!("icon path")
    };
    let cache_root = std::env::var_os("XDG_CACHE_HOME").expect("XDG_CACHE_HOME");
    assert!(
        std::path::Path::new(&icon).starts_with(&cache_root),
        "{icon} not under {cache_root:?}"
    );
    assert_eq!(
        image::image_dimensions(&icon).expect("cached PNG"),
        (16, 16)
    );
    let decoded = image::open(&icon).expect("open cached PNG").to_rgba8();
    assert_eq!(decoded.get_pixel(0, 0).0, [0x10, 0x80, 0xf0, 0xff]);
    let icon_mtime = std::fs::metadata(&icon)
        .expect("stat icon")
        .modified()
        .expect("mtime");
    if let Some(page) = view.page.as_ref() {
        page.worker.send(Request::Inspect(
            page.id,
            Box::new(|page| unsafe {
                icons::changed(page.web.ptr(), NULL, NULL);
            }),
        ));
    }
    assert_eq!(wait("favicon"), HostValue::Str(icon.clone()));
    assert_eq!(
        std::fs::metadata(&icon)
            .expect("stat icon")
            .modified()
            .expect("mtime"),
        icon_mtime
    );
}

fn check_downloads_and_load_failure(
    view: &mut WebView,
    host: &mut Host<'_>,
    server: SocketAddr,
    wait: &mut impl FnMut(&str) -> HostValue,
) {
    let load = |view: &mut WebView, host: &mut Host<'_>, url: String| {
        view.url = url;
        view.prop_changed("url", host);
    };
    let file_url = format!("http://{server}/file");
    load(view, host, file_url.clone());
    let started = wait("download_started");
    let HostValue::Record(ref start_fields) = started else {
        panic!("download_started record")
    };
    assert_eq!(start_fields[1].1, HostValue::Str(file_url));
    assert_eq!(start_fields[2].1, HostValue::Str("sample.txt".into()));
    let id = download_id(started);
    assert_eq!(download_id(wait("download_progress")), id);
    let HostValue::Record(done) = wait("download_finished") else {
        panic!("download")
    };
    let HostValue::Str(path) = &done[1].1 else {
        panic!("path")
    };
    let download_dir =
        std::path::PathBuf::from(std::env::var_os("HOME").expect("HOME")).join("Downloads");
    assert!(
        std::path::Path::new(path).starts_with(&download_dir),
        "{path} not under {}",
        download_dir.display()
    );
    assert_eq!(std::fs::read(path).expect("download"), b"hello");
    load(view, host, format!("http://{server}/slow"));
    let id = download_id(wait("download_started"));
    view.cancel_download(id);
    let failed_dl = wait("download_failed");
    let HostValue::Record(ref failed_fields) = failed_dl else {
        panic!("download_failed record")
    };
    assert_eq!(failed_fields[0].1, HostValue::Int(id));
    assert!(
        matches!(&failed_fields[1].1, HostValue::Str(reason) if !reason.is_empty()),
        "empty download_failed reason: {failed_dl:?}"
    );
    load(view, host, "http://missing.invalid/missing".into());
    let load_err = wait("load_failed");
    assert!(
        matches!(
            &load_err,
            HostValue::Record(fields)
                if fields[0].1 == HostValue::Str(view.url.clone())
                    && matches!(&fields[1].1, HostValue::Str(reason) if !reason.is_empty())
        ),
        "unexpected load_failed: {load_err:?}"
    ); // WebKit then commits its own error page, which reports its security.
    assert_eq!(wait("security"), HostValue::Bool(false));

    // An app that draws its own error page gets the failure and nothing more.
    view.error_page = false;
    view.prop_changed("error_page", host);
    load(view, host, "http://missing.invalid/other".into());
    assert!(matches!(wait("load_failed"), HostValue::Record(_)));
    assert_eq!(
        wait("?security"),
        HostValue::Bool(false),
        "WebKit drew its page"
    );
    view.error_page = true;
    view.prop_changed("error_page", host);

    // `download(url)` goes through the session like a link WebKit downloads.
    let file_url = format!("http://{server}/file");
    view.download(file_url.clone());
    let started = wait("download_started");
    let HostValue::Record(ref fields) = started else {
        panic!("download_started record")
    };
    assert_eq!(fields[1].1, HostValue::Str(file_url));
    let HostValue::Record(done) = wait("download_finished") else {
        panic!("download")
    };
    let HostValue::Str(path) = &done[1].1 else {
        panic!("path")
    };
    assert_eq!(std::fs::read(path).expect("download"), b"hello");
}

fn download_id(value: HostValue) -> i64 {
    let HostValue::Record(fields) = value else {
        panic!("download record")
    };
    let HostValue::Int(id) = fields[0].1 else {
        panic!("download ID")
    };
    id
}

fn isolated_browser_fixture() {
    struct TempDir(std::path::PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root = TempDir(std::env::temp_dir().join(format!("byard-browser-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&root.0);
    std::fs::create_dir(&root.0).expect("fixture directory");
    std::fs::write(
        root.0.join("user-dirs.dirs"),
        format!("XDG_DOWNLOAD_DIR=\"{}/Downloads\"\n", root.0.display()),
    )
    .expect("XDG directories");
    let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "wpe::tests::browser_events_on_loopback",
            "--nocapture",
        ])
        .env("BYARD_BROWSER_FIXTURE", "1")
        .env("XDG_CONFIG_HOME", &root.0)
        .env("XDG_CACHE_HOME", &root.0)
        .env("HOME", &root.0)
        .status()
        .expect("run fixture");
    assert!(status.success(), "{status}");
}

fn check_zoom_and_popup(
    view: &mut WebView,
    host: &mut Host<'_>,
    presenter: &Presenter,
    server: SocketAddr,
    wait: &mut impl FnMut(&str) -> HostValue,
) {
    let inspect = |view: &WebView, f: Box<dyn FnOnce(&WebKitPage) + Send>| {
        let page = view.page.as_ref().expect("live page");
        page.worker.send(Request::Inspect(page.id, f));
    };
    view.zoom = 1.25;
    view.prop_changed("zoom", host);
    let (send, recv) = unbounded();
    inspect(
        view,
        Box::new(move |page| {
            let _ = send.send(unsafe { (page.api.webkit_web_view_get_zoom_level)(page.web.ptr()) });
        }),
    );
    assert!((recv.recv_timeout(Duration::from_secs(2)).expect("zoom") - 1.25).abs() < f64::EPSILON);
    let click = |button| {
        inspect(
            view,
            Box::new(move |page| unsafe {
                let api = page.api;
                for kind in [1, 2] {
                    let event = (api.wpe_event_pointer_button_new)(
                        kind,
                        page.view,
                        0,
                        1,
                        0,
                        button,
                        20.0,
                        20.0,
                        u32::from(kind == 1),
                    );
                    (api.wpe_view_event)(page.view, event);
                    (api.wpe_event_unref)(event);
                }
            }),
        );
    };
    click(3);
    assert_eq!(
        wait("context"),
        browser::record([
            ("x", HostValue::Int(20)),
            ("y", HostValue::Int(20)),
            ("link", HostValue::Str(format!("http://{server}/child"))),
            ("image", HostValue::Str(format!("http://{server}/icon.png"))),
            ("selection", HostValue::Bool(false))
        ])
    );
    click(1);
    assert_eq!(
        wait("open_tab"),
        HostValue::Str(format!("http://{server}/child"))
    );
    let (mut child_host, child_events, _child_relay, _child_slot) = self::host(&presenter.texture);
    let mut child = WebView::default();
    child.create(&mut child_host).expect("mount child");
    child.url = format!("http://{server}/child");
    child.prop_changed("url", &mut child_host);
    child.visibility(true, &mut child_host);
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut saw_title = false;
    let mut saw_security = false;
    while !(saw_title && saw_security) {
        let input = child_events
            .recv_deadline(deadline)
            .expect("related page event");
        if let Some(InputPayload::Platform { event, value, .. }) = input.payload {
            if event == "title"
                && let HostValue::Str(ref title) = value
                && !title.is_empty()
            {
                assert_eq!(title, "Pasted");
                saw_title = true;
            } else if event == "security" {
                assert_eq!(value, HostValue::Bool(false));
                saw_security = true;
            }
        }
    }
    child.destroy(&mut child_host);
}
