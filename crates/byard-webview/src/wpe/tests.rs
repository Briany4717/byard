use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use byard::MemoryPressure;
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

// All WPE tests in this binary share the process-global Worker and
// WebKitPlatform, so tests that touch WPE or inspect child processes serialize.
static WPE_TEST_LOCK: Mutex<()> = Mutex::new(());

fn wpe_lock() -> std::sync::MutexGuard<'static, ()> {
    WPE_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn eval_js(view: &WebView, script: &str) -> String {
    let page = view.page.as_ref().expect("live page");
    let (tx, rx) = crossbeam_channel::bounded(1);
    page.worker
        .send(Request::EvalJs(page.id, script.to_string(), tx));
    rx.recv_timeout(Duration::from_secs(5))
        .expect("JS reply")
        .expect("JS succeeded")
}

fn is_wpe_visible(view: &WebView) -> Option<bool> {
    let page = view.page.as_ref()?;
    let (tx, rx) = crossbeam_channel::bounded(1);
    page.worker.send(Request::IsVisible(page.id, tx));
    rx.recv_timeout(Duration::from_secs(5)).ok().flatten()
}

fn webkit_context_ptr(view: &WebView) -> usize {
    let page = view.page.as_ref().expect("live page");
    let (tx, rx) = crossbeam_channel::bounded(1);
    page.worker.send(Request::Inspect(
        page.id,
        Box::new(move |live| {
            // SAFETY: `live.web` is live on the WPE thread.
            let ctx = unsafe { (live.api.webkit_web_view_get_context)(live.web.ptr()) };
            let _ = tx.send(ctx as usize);
        }),
    ));
    rx.recv_timeout(Duration::from_secs(5))
        .expect("webkit context ptr")
}

fn pending_popups(view: &WebView) -> usize {
    let page = view.page.as_ref().expect("live page");
    let (tx, rx) = crossbeam_channel::bounded(1);
    page.worker.send(Request::PendingPopups(tx));
    rx.recv_timeout(Duration::from_secs(5))
        .expect("pending popup count")
}

fn descendant_pids(root: u32) -> Vec<u32> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    let mut seen = HashSet::new();
    seen.insert(root);
    while let Some(pid) = stack.pop() {
        let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
            continue;
        };
        for task in tasks.flatten() {
            let Ok(text) = std::fs::read_to_string(task.path().join("children")) else {
                continue;
            };
            for tok in text.split_whitespace() {
                if let Ok(child) = tok.parse::<u32>()
                    && seen.insert(child)
                {
                    out.push(child);
                    stack.push(child);
                }
            }
        }
    }
    out
}

fn process_comm(pid: u32) -> String {
    std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn wpe_processes(name: &str) -> Vec<u32> {
    let expected = &name[..name.len().min(15)];
    descendant_pids(std::process::id())
        .into_iter()
        .filter(|&pid| process_comm(pid) == expected)
        .collect()
}

fn wait_for_web_process_count(target: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if wpe_processes("WPEWebProcess").len() == target {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!(
        "wanted {target} WPEWebProcess processes, still have {:?}",
        wpe_processes("WPEWebProcess")
    );
}

fn drain_events(events: &Receiver<byard_core::InputEvent>) -> Vec<(String, HostValue)> {
    events
        .try_iter()
        .filter_map(|event| match event.payload {
            Some(InputPayload::Platform { event, value, .. }) => Some((event, value)),
            _ => None,
        })
        .collect()
}

fn wait_for_event(
    events: &Receiver<byard_core::InputEvent>,
    target_event: &str,
    timeout: Duration,
) -> Option<HostValue> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        for (name, val) in drain_events(events) {
            if name == target_event {
                return Some(val);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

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
            let (extra_headers, body) = match path.as_str() {
                "/child" => (
                    "",
                    "<script>document.title=window.opener ? window.opener.document.title : 'Unrelated'</script>",
                ),
                "/browser" => ("", include_str!("../../tests/fixtures/browser.html")),
                "/form" => ("", include_str!("../../tests/fixtures/form.html")),
                "/next.html" => ("", include_str!("../../tests/fixtures/next.html")),
                "/scroll_form.html" => ("", include_str!("../../tests/fixtures/scroll_form.html")),
                "/popup.html" => ("", include_str!("../../tests/fixtures/popup.html")),
                "/popup_child.html" => ("", include_str!("../../tests/fixtures/popup_child.html")),
                "/set-cookie" => (
                    "Set-Cookie: byard_test=shared; Path=/\r\n",
                    include_str!("../../tests/fixtures/index.html"),
                ),
                _ => ("", include_str!("../../tests/fixtures/index.html")),
            };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nCache-Control: no-store\r\n{extra_headers}Connection: close\r\n\r\n{body}",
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
    ) -> Vec<(String, HostValue)> {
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
                return observed;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("wanted {title} at {url}, pixel {color:?}; got {observed:?}, pixel {pixel:?}");
    }
}

fn exercise_form_ime(
    view: &mut WebView,
    host: &mut Host<'_>,
    presenter: &mut Presenter,
    events: &Receiver<byard_core::InputEvent>,
) {
    view.focus(byard::render::FocusFrom::Start, host);
    for kind in [
        byard_core::EventKind::PointerDown,
        byard_core::EventKind::PointerUp,
    ] {
        view.input(
            &byard_core::InputEvent {
                kind,
                pos: (18., 16.),
                ..Default::default()
            },
            host,
        );
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while !presenter
        .texture
        .text_input()
        .is_some_and(|(caret, _)| caret.height > 0.)
    {
        assert!(
            Instant::now() < deadline,
            "missing input caret: {:?}",
            presenter.texture.text_input()
        );
        presenter.draw();
        std::thread::sleep(Duration::from_millis(10));
    }
    for event in [
        byard_core::ImeEvent::Preedit {
            text: "に".into(),
            cursor: Some((3, 3)),
        },
        byard_core::ImeEvent::Commit("日本".into()),
    ] {
        view.input(&event.into_input(100).unwrap(), host);
    }
    await_title(presenter, events, "日本");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !presenter.texture.text_input().is_some_and(|(_, ctx)| {
        ctx.is_some_and(|t| t.text == "日本" && t.cursor == 6 && t.anchor == 6)
    }) {
        assert!(
            Instant::now() < deadline,
            "wrong context: {:?}",
            presenter.texture.text_input()
        );
        presenter.draw();
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn exercise_form(
    view: &mut WebView,
    host: &mut Host<'_>,
    presenter: &mut Presenter,
    events: &Receiver<byard_core::InputEvent>,
    server: SocketAddr,
    blue: [u8; 4],
) {
    view.url = format!("http://{server}/form");
    view.prop_changed("url", host);
    presenter.await_page(events, &view.url, "Form", blue);
    exercise_form_ime(view, host, presenter, events);
    exercise_keys_and_mouse(view, host, presenter, events);
}

fn await_title(
    presenter: &mut Presenter,
    events: &Receiver<byard_core::InputEvent>,
    expected: &str,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut seen = Vec::new();
    loop {
        assert!(Instant::now() < deadline, "wanted {expected}, saw {seen:?}");
        presenter.draw();
        for e in events.try_iter() {
            if let Some(InputPayload::Platform {
                event,
                value: HostValue::Str(text),
                ..
            }) = e.payload
                && event == "title"
            {
                if text == expected {
                    return;
                }
                seen.push(text);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn exercise_keys_and_mouse(
    view: &mut WebView,
    host: &mut Host<'_>,
    presenter: &mut Presenter,
    events: &Receiver<byard_core::InputEvent>,
) {
    use byard_core::{EventKind as Kind, InputEvent};
    for key in ["ArrowLeft", "x"] {
        for kind in [Kind::KeyDown, Kind::KeyUp] {
            view.input(
                &InputEvent {
                    kind,
                    payload: Some(InputPayload::Key(key.into())),
                    ..Default::default()
                },
                host,
            );
        }
    }
    await_title(presenter, events, "日x本");
    let mut mouse = |kind, pos| {
        view.input(
            &InputEvent {
                kind,
                pos,
                delta: if kind == Kind::Wheel {
                    (0., -3.)
                } else {
                    (0., 0.)
                },
                ..Default::default()
            },
            host,
        );
    };
    mouse(Kind::PointerDown, (9., 52.));
    mouse(Kind::PointerMove, (110., 52.));
    mouse(Kind::PointerUp, (110., 52.));
    await_title(presenter, events, "Selected");
    mouse(Kind::Wheel, (120., 72.));
    await_title(presenter, events, "Scrolled");
    mouse(Kind::PointerDown, (18., 92.));
    mouse(Kind::PointerUp, (18., 92.));
    await_title(presenter, events, "Second fixture");
}

#[test]
fn wpe_loads_and_navigates_local_pages_with_zero_frame_uploads() {
    let _lock = wpe_lock();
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
    exercise_form(&mut view, &mut host, &mut presenter, &events, server, blue);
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
    wait_for_web_process_count(0);
}

#[test]
fn base64_round_trips_and_rejects_invalid_input() {
    for sample in [
        b"".as_slice(),
        b"a".as_slice(),
        b"ab".as_slice(),
        b"abc".as_slice(),
        b"\x00\xff\x7f\x80\x12\x34\x56".as_slice(),
    ] {
        let encoded = session::encode_base64(sample);
        if sample.is_empty() {
            assert_eq!(encoded, "");
            assert!(session::decode_base64(&encoded).is_none());
        } else {
            assert_eq!(session::decode_base64(&encoded).as_deref(), Some(sample));
        }
    }
    assert!(session::decode_base64("not-valid!").is_none());
    assert!(session::decode_base64("abc").is_none());

    let packed = session::pack(
        b"wk-state",
        Some(r#"{"u":"https://a/","x":0,"y":50,"f":[]}"#),
    );
    let (wk, snap) = session::unpack(&packed).expect("unpack envelope");
    assert_eq!(wk, b"wk-state");
    assert_eq!(
        snap.as_deref(),
        Some(r#"{"u":"https://a/","x":0,"y":50,"f":[]}"#)
    );
    let legacy = session::encode_base64(b"raw-wk");
    assert_eq!(session::unpack(&legacy), Some((b"raw-wk".to_vec(), None)));
}

#[test]
fn memory_pressure_settings_have_no_kill_threshold() {
    let Ok(api) = api() else {
        return;
    };
    let settings = pressure::MemoryPressureSettings::new(api).expect("pressure settings");
    assert_eq!(settings.kill_threshold(), 0.0);
    assert!(settings.memory_limit() >= 64);
}

#[test]
fn hiding_a_page_keeps_its_last_frame_and_moderate_pressure_drops_it() {
    let _lock = wpe_lock();
    if let Err(error) = api() {
        eprintln!("skipping WPE test: {error}");
        return;
    }
    let Some((adapter, _turn)) = byard_test_gpu::adapter() else {
        return;
    };
    let Some(mut presenter) = Presenter::new(adapter) else {
        return;
    };
    let (server, _requests) = serve();
    let (mut host, events, _relay, _slot) = host(&presenter.texture);
    let url = format!("http://{server}/");
    let mut view = WebView::default();
    view.url.clone_from(&url);
    view.create(&mut host).expect("mount WPE");
    view.visibility(true, &mut host);

    let blue = [0x27, 0x5b, 0x9b, 0xff];
    let observed = presenter.await_page(&events, &url, "WebView fixture", blue);

    // Load finished emitted `session` (either before or right after `await_page`).
    let loaded_session = observed
        .into_iter()
        .find_map(|(name, val)| (name == "session").then_some(val))
        .or_else(|| wait_for_event(&events, "session", Duration::from_secs(3)))
        .expect("session emitted on load finished");
    assert!(matches!(loaded_session, HostValue::Str(ref s) if !s.is_empty()));
    assert!(
        view.engine
            .session(view.page.as_ref().expect("live page"))
            .is_some()
    );

    // Hiding via `awake: false` calls wpe_view_set_visible(false), emits
    // `session`, and keeps the last frame drawable with 0 uploads.
    let _ = drain_events(&events);
    view.awake = false;
    view.prop_changed("awake", &mut host);
    let hidden_session =
        wait_for_event(&events, "session", Duration::from_secs(3)).expect("session on hide");
    assert!(matches!(hidden_session, HostValue::Str(ref s) if !s.is_empty()));
    assert_eq!(is_wpe_visible(&view), Some(false));
    assert!(presenter.draw(), "last frame stays drawable while hidden");
    assert_eq!(presenter.pixel(), blue);
    assert_eq!(presenter.encoder.persistent_texture_uploads(), 0);

    // Moderate pressure drops the hidden page's last frame.
    view.on_memory_pressure(MemoryPressure::Moderate, &mut host);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && presenter.draw() {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        !presenter.draw(),
        "Moderate pressure must drop a hidden page's last frame"
    );

    view.destroy(&mut host);
    wait_for_web_process_count(0);
}

#[test]
fn sleeping_and_waking_restores_scroll_form_and_history() {
    let _lock = wpe_lock();
    if let Err(error) = api() {
        eprintln!("skipping WPE test: {error}");
        return;
    }
    let Some((adapter, _turn)) = byard_test_gpu::adapter() else {
        return;
    };
    let Some(mut presenter) = Presenter::new(adapter) else {
        return;
    };
    let (server, _requests) = serve();
    let (mut host1, events, _relay, _slot) = host(&presenter.texture);
    let first = format!("http://{server}/");
    let second = format!("http://{server}/scroll_form.html");

    let mut view = WebView::default();
    view.url.clone_from(&first);
    view.create(&mut host1).expect("mount WPE");
    view.visibility(true, &mut host1);
    let blue = [0x27, 0x5b, 0x9b, 0xff];
    presenter.await_page(&events, &first, "WebView fixture", blue);

    view.url.clone_from(&second);
    view.prop_changed("url", &mut host1);
    let purple = [0x4b, 0x2d, 0x73, 0xff];
    presenter.await_page(&events, &second, "Scroll and Form fixture", purple);

    // Fill form input and scroll down.
    let _ = eval_js(
        &view,
        "document.getElementById('note').value = 'saved note'; window.scrollTo(0, 600); String(window.scrollY);",
    );
    let scroll_before: f64 = eval_js(&view, "String(window.scrollY)")
        .parse()
        .expect("numeric scrollY");
    assert!(
        scroll_before > 100.0,
        "expected scroll > 100, got {scroll_before}"
    );

    // Sleep (destroy) captures the session blob.
    let _ = drain_events(&events);
    view.destroy(&mut host1);
    let blob = match wait_for_event(&events, "session", Duration::from_secs(3))
        .expect("session emitted on destroy")
    {
        HostValue::Str(s) => s,
        other => panic!("expected Str session, got {other:?}"),
    };
    wait_for_web_process_count(0);

    // Wake into a brand-new WebView initialized with `session`.
    let Some(mut presenter2) = Presenter::new(adapter) else {
        return;
    };
    let (mut host2, events2, _relay2, _slot2) = host(&presenter2.texture);
    let mut restored = WebView {
        session: blob,
        url: second.clone(),
        ..Default::default()
    };
    restored.create(&mut host2).expect("mount restored WPE");
    restored.visibility(true, &mut host2);
    presenter2.await_page(&events2, &second, "Scroll and Form fixture", purple);

    // Wait briefly for WebKit to apply scroll & form state after load finishes.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut got_note = String::new();
    let mut got_scroll = 0.0_f64;
    while Instant::now() < deadline {
        got_note = eval_js(&restored, "document.getElementById('note').value");
        got_scroll = eval_js(&restored, "String(window.scrollY)")
            .parse()
            .unwrap_or(0.0);
        if got_note == "saved note" && got_scroll > 100.0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(
        got_note, "saved note",
        "form input should survive sleep (got_scroll={got_scroll})"
    );
    assert!(
        got_scroll > 100.0,
        "scroll position should survive sleep, got {got_scroll}"
    );

    // Back-forward history should survive sleep and return to `first`.
    restored.back();
    presenter2.await_page(&events2, &first, "WebView fixture", blue);

    restored.destroy(&mut host2);
    wait_for_web_process_count(0);
}

#[test]
fn tabs_share_network_session_isolate_web_processes_and_share_related_view() {
    let _lock = wpe_lock();
    if let Err(error) = api() {
        eprintln!("skipping WPE test: {error}");
        return;
    }
    let Some((adapter, _turn)) = byard_test_gpu::adapter() else {
        return;
    };
    let Some(mut p1) = Presenter::new(adapter) else {
        return;
    };
    let Some(mut p2) = Presenter::new(adapter) else {
        return;
    };
    let Some(mut p3) = Presenter::new(adapter) else {
        return;
    };
    let (server, _requests) = serve();
    let (mut host1, events1, _r1, _s1) = host(&p1.texture);
    let (mut host2, events2, _r2, _s2) = host(&p2.texture);
    let (mut host3, events3, _r3, _s3) = host(&p3.texture);

    let blue = [0x27, 0x5b, 0x9b, 0xff];
    let teal = [0x1f, 0x4d, 0x4f, 0xff];
    let terracotta = [0x6b, 0x3b, 0x2b, 0xff];
    let cookie_url = format!("http://{server}/set-cookie");
    let popup_url = format!("http://{server}/popup.html");

    let mut tab1 = WebView::default();
    tab1.url.clone_from(&cookie_url);
    tab1.create(&mut host1).expect("mount tab1");
    tab1.visibility(true, &mut host1);
    p1.await_page(&events1, &cookie_url, "WebView fixture", blue);

    let mut tab2 = WebView::default();
    tab2.url.clone_from(&popup_url);
    tab2.create(&mut host2).expect("mount tab2");
    tab2.visibility(true, &mut host2);
    p2.await_page(&events2, &popup_url, "Popup Opener", teal);

    // One shared WPENetworkProcess, and two separate WPEWebProcesses.
    assert_eq!(wpe_processes("WPENetworkProcess").len(), 1);
    wait_for_web_process_count(2);

    // Cookie set on tab1 is visible on tab2 via the shared WebKitNetworkSession.
    assert!(
        eval_js(&tab2, "document.cookie").contains("byard_test=shared"),
        "expected shared cookie on tab2, got {:?}",
        eval_js(&tab2, "document.cookie")
    );

    // Opening a popup via window.open emits open_tab and is adopted by tab3,
    // sharing tab2's WebKitWebContext and web process so the child scripts
    // window.opener without spawning a 3rd process.
    let child_url = format!("http://{server}/popup_child.html");
    let _ = eval_js(&tab2, &format!("window.open('{child_url}'); 'opened'"));
    let opened = wait_for_event(&events2, "open_tab", Duration::from_secs(5))
        .expect("open_tab emitted for popup");
    assert_eq!(opened, HostValue::Str(child_url.clone()));

    let mut tab3 = WebView::default();
    tab3.url.clone_from(&child_url);
    tab3.create(&mut host3).expect("mount adopted tab3");
    tab3.visibility(true, &mut host3);
    p3.await_page(&events3, &child_url, "Popup Child", terracotta);

    assert_eq!(eval_js(&tab3, "String(window.__childRan)"), "true");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut msg = String::new();
    while Instant::now() < deadline {
        msg = eval_js(&tab2, "document.getElementById('msg').textContent");
        if msg == "from-child" {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(msg, "from-child");
    assert_eq!(wpe_processes("WPEWebProcess").len(), 2);
    assert_eq!(webkit_context_ptr(&tab3), webkit_context_ptr(&tab2));
    assert_ne!(webkit_context_ptr(&tab3), webkit_context_ptr(&tab1));

    tab1.destroy(&mut host1);
    tab2.destroy(&mut host2);
    tab3.destroy(&mut host3);
    wait_for_web_process_count(0);
}

#[test]
fn adopted_tab_supports_sleep_wake_session_pressure_and_input() {
    let _lock = wpe_lock();
    if let Err(error) = api() {
        eprintln!("skipping WPE test: {error}");
        return;
    }
    let Some((adapter, _turn)) = byard_test_gpu::adapter() else {
        return;
    };
    let Some(mut p1) = Presenter::new(adapter) else {
        return;
    };
    let Some(mut p2) = Presenter::new(adapter) else {
        return;
    };
    let (server, _requests) = serve();
    let (mut host1, events1, _r1, _s1) = host(&p1.texture);
    let (mut host2, events2, _r2, _s2) = host(&p2.texture);

    let teal = [0x1f, 0x4d, 0x4f, 0xff];
    let blue = [0x27, 0x5b, 0x9b, 0xff];
    let purple = [0x4b, 0x2d, 0x73, 0xff];
    let popup_url = format!("http://{server}/popup.html");
    let form_url = format!("http://{server}/form");
    let scroll_url = format!("http://{server}/scroll_form.html");

    let mut opener = WebView::default();
    opener.url.clone_from(&popup_url);
    opener.create(&mut host1).expect("mount opener");
    opener.visibility(true, &mut host1);
    p1.await_page(&events1, &popup_url, "Popup Opener", teal);

    let _ = eval_js(&opener, &format!("window.open('{form_url}'); 'opened'"));
    assert_eq!(
        wait_for_event(&events1, "open_tab", Duration::from_secs(5)),
        Some(HostValue::Str(form_url.clone()))
    );

    let mut adopted = WebView::default();
    adopted.url.clone_from(&form_url);
    adopted.create(&mut host2).expect("mount adopted");
    adopted.visibility(true, &mut host2);
    p2.await_page(&events2, &form_url, "Form", blue);
    wait_for_web_process_count(1);

    // Input and IME work on the adopted page.
    exercise_form_ime(&mut adopted, &mut host2, &mut p2, &events2);

    // Navigate the adopted page, fill form and scroll, then hide and sleep under Critical pressure.
    adopted.url.clone_from(&scroll_url);
    adopted.prop_changed("url", &mut host2);
    p2.await_page(&events2, &scroll_url, "Scroll and Form fixture", purple);
    let _ = eval_js(
        &adopted,
        "document.getElementById('note').value = 'adopted note'; window.scrollTo(0, 600); 'ok'",
    );

    let _ = drain_events(&events2);
    adopted.awake = false;
    adopted.prop_changed("awake", &mut host2);
    let _ = wait_for_event(&events2, "session", Duration::from_secs(3)).expect("session on hide");

    adopted.on_memory_pressure(MemoryPressure::Critical, &mut host2);
    assert!(
        wait_for_event(&events2, "slept", Duration::from_secs(3)).is_some(),
        "adopted tab must sleep under Critical pressure when hidden"
    );
    // Opener stays awake in the shared process.
    assert_eq!(wpe_processes("WPEWebProcess").len(), 1);
    assert!(
        drain_events(&events1)
            .iter()
            .all(|(name, _)| name != "slept")
    );

    // Waking the slept adopted tab restores its session, form input, scroll, and history.
    adopted.awake = true;
    adopted.prop_changed("awake", &mut host2);
    p2.await_page(&events2, &scroll_url, "Scroll and Form fixture", purple);

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut got_note = String::new();
    let mut got_scroll = 0.0_f64;
    while Instant::now() < deadline {
        got_note = eval_js(&adopted, "document.getElementById('note').value");
        got_scroll = eval_js(&adopted, "String(window.scrollY)")
            .parse()
            .unwrap_or(0.0);
        if got_note == "adopted note" && got_scroll > 100.0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(got_note, "adopted note");
    assert!(got_scroll > 100.0);

    adopted.back();
    p2.await_page(&events2, &form_url, "Form", blue);

    adopted.destroy(&mut host2);
    opener.destroy(&mut host1);
    wait_for_web_process_count(0);
}

#[test]
fn unadopted_popup_is_released_on_close_and_expiry_without_leaking() {
    struct ResetExpiry;
    impl Drop for ResetExpiry {
        fn drop(&mut self) {
            browser::set_expiry_ms_for_test(10_000);
        }
    }

    let _lock = wpe_lock();
    if let Err(error) = api() {
        eprintln!("skipping WPE test: {error}");
        return;
    }
    let Some((adapter, _turn)) = byard_test_gpu::adapter() else {
        return;
    };
    let Some(mut presenter) = Presenter::new(adapter) else {
        return;
    };
    let (server, _requests) = serve();
    let (mut host, events, _relay, _slot) = host(&presenter.texture);
    let teal = [0x1f, 0x4d, 0x4f, 0xff];
    let popup_url = format!("http://{server}/popup.html");

    let mut opener = WebView::default();
    opener.url.clone_from(&popup_url);
    opener.create(&mut host).expect("mount opener");
    opener.visibility(true, &mut host);
    presenter.await_page(&events, &popup_url, "Popup Opener", teal);
    assert_eq!(pending_popups(&opener), 0);

    // Closing an unadopted popup releases it immediately.
    let _ = eval_js(
        &opener,
        "window.__unadopted = window.open('about:blank'); 'opened'",
    );
    assert_eq!(
        wait_for_event(&events, "open_tab", Duration::from_secs(5)),
        Some(HostValue::Str("about:blank".into()))
    );
    assert_eq!(pending_popups(&opener), 1);
    let _ = eval_js(&opener, "window.__unadopted.close(); 'closed'");
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && pending_popups(&opener) != 0 {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        pending_popups(&opener),
        0,
        "close signal should release unadopted popup"
    );

    // Expiring an unadopted popup releases it when no WebView adopts it.
    let _reset = ResetExpiry;
    browser::set_expiry_ms_for_test(200);
    let _ = eval_js(&opener, "window.open('about:blank'); 'opened'");
    assert_eq!(
        wait_for_event(&events, "open_tab", Duration::from_secs(5)),
        Some(HostValue::Str("about:blank".into()))
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && pending_popups(&opener) != 0 {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        pending_popups(&opener),
        0,
        "expiry timer should release unadopted popup"
    );

    opener.destroy(&mut host);
    wait_for_web_process_count(0);
}

#[test]
fn critical_pressure_sleeps_hidden_tabs_and_ends_their_web_processes() {
    let _lock = wpe_lock();
    if let Err(error) = api() {
        eprintln!("skipping WPE test: {error}");
        return;
    }
    let Some((adapter, _turn)) = byard_test_gpu::adapter() else {
        return;
    };
    let Some(mut p1) = Presenter::new(adapter) else {
        return;
    };
    let Some(mut p2) = Presenter::new(adapter) else {
        return;
    };
    let (server, _requests) = serve();
    let (mut host1, events1, _r1, _s1) = host(&p1.texture);
    let (mut host2, events2, _r2, _s2) = host(&p2.texture);

    let blue = [0x27, 0x5b, 0x9b, 0xff];
    let green = [0x37, 0x60, 0x27, 0xff];
    let first = format!("http://{server}/");
    let second = format!("http://{server}/next.html");

    let mut awake_tab = WebView::default();
    awake_tab.url.clone_from(&first);
    awake_tab.create(&mut host1).expect("mount awake");
    awake_tab.visibility(true, &mut host1);
    p1.await_page(&events1, &first, "WebView fixture", blue);

    let mut hidden_tab = WebView::default();
    hidden_tab.url.clone_from(&second);
    hidden_tab.create(&mut host2).expect("mount hidden");
    hidden_tab.visibility(true, &mut host2);
    p2.await_page(&events2, &second, "Second fixture", green);

    wait_for_web_process_count(2);

    // Hide the second tab, keep the first awake.
    hidden_tab.awake = false;
    hidden_tab.prop_changed("awake", &mut host2);
    let _ = wait_for_event(&events2, "session", Duration::from_secs(3)).expect("session on hide");
    let _ = drain_events(&events1);
    let _ = drain_events(&events2);

    // Inject Critical memory pressure.
    awake_tab.on_memory_pressure(MemoryPressure::Critical, &mut host1);

    // Hidden tab emits `session` and `slept`, and its web process exits.
    assert!(wait_for_event(&events2, "slept", Duration::from_secs(3)).is_some());
    wait_for_web_process_count(1);
    assert!(
        drain_events(&events1)
            .iter()
            .all(|(name, _)| name != "slept"),
        "awake tab must not sleep under Critical pressure"
    );

    // Waking the slept tab restores the page and spawns a fresh web process.
    hidden_tab.awake = true;
    hidden_tab.prop_changed("awake", &mut host2);
    p2.await_page(&events2, &second, "Second fixture", green);
    wait_for_web_process_count(2);

    awake_tab.destroy(&mut host1);
    hidden_tab.destroy(&mut host2);
    wait_for_web_process_count(0);
}

#[test]
fn killing_a_web_process_sleeps_its_tab_and_waking_restores_it() {
    let _lock = wpe_lock();
    if let Err(error) = api() {
        eprintln!("skipping WPE test: {error}");
        return;
    }
    let Some((adapter, _turn)) = byard_test_gpu::adapter() else {
        return;
    };
    let Some(mut presenter) = Presenter::new(adapter) else {
        return;
    };
    let (server, _requests) = serve();
    let (mut host, events, _relay, _slot) = host(&presenter.texture);
    let url = format!("http://{server}/next.html");
    let green = [0x37, 0x60, 0x27, 0xff];

    let mut view = WebView::default();
    view.url.clone_from(&url);
    view.create(&mut host).expect("mount WPE");
    view.visibility(true, &mut host);
    presenter.await_page(&events, &url, "Second fixture", green);

    let procs = wpe_processes("WPEWebProcess");
    assert_eq!(procs.len(), 1);
    let _ = drain_events(&events);

    // Kill the WPEWebProcess externally.
    // SAFETY: `procs[0]` is a child WPEWebProcess owned by this test process.
    unsafe { libc::kill(libc::pid_t::try_from(procs[0]).expect("pid"), libc::SIGKILL) };

    assert!(
        wait_for_event(&events, "slept", Duration::from_secs(5)).is_some(),
        "killing web process must emit slept"
    );
    wait_for_web_process_count(0);

    // Resetting `awake` -> false then true wakes it back up.
    view.awake = false;
    view.prop_changed("awake", &mut host);
    view.awake = true;
    view.prop_changed("awake", &mut host);
    presenter.await_page(&events, &url, "Second fixture", green);
    wait_for_web_process_count(1);

    view.destroy(&mut host);
    wait_for_web_process_count(0);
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
    let _lock = wpe_lock();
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
                for kind in [1_u32, 2] {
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

struct TestSubsurface {
    feedback: byard_core::render::CompositorDmaBufFeedback,
    callbacks: std::sync::OnceLock<Arc<dyn byard_core::render::SubsurfaceCallbacks>>,
    frames: crossbeam_channel::Sender<u64>,
    committed_formats: std::sync::Mutex<Vec<(u32, u64)>>,
}

impl byard_core::render::SubsurfaceBackend for TestSubsurface {
    fn feedback(&self) -> &byard_core::render::CompositorDmaBufFeedback {
        &self.feedback
    }
    fn set_callbacks(&self, callbacks: Arc<dyn byard_core::render::SubsurfaceCallbacks>) {
        assert!(self.callbacks.set(callbacks).is_ok());
    }
    fn commit_buffer(
        &self,
        _generation: u64,
        _slot: usize,
        id: u64,
        source: &byard_core::render::ExternalSource,
    ) -> Result<byard_core::render::SubsurfaceCommit, String> {
        let byard_core::render::ExternalSource::DmaBuf {
            fourcc, modifier, ..
        } = source
        else {
            panic!("expected DMA-BUF source");
        };
        self.committed_formats
            .lock()
            .unwrap()
            .push((*fourcc, *modifier));
        self.frames.send(id).map_err(|e| e.to_string())?;
        Ok(byard_core::render::SubsurfaceCommit::Committed)
    }
    fn is_active(&self) -> bool {
        true
    }
    fn drop_buffer(&self, _: u64) {}
}

#[test]
fn animated_page_recycles_subsurface_buffers_without_waking_byard() {
    use byard_core::render::{CompositorDmaBufFeedback, PlatformPresentation, PlatformSubsurface};
    use std::sync::{Mutex, OnceLock};
    let _lock = wpe_lock();
    if api().is_err() {
        return;
    }
    let Some((adapter, _turn)) = byard_test_gpu::adapter() else {
        return;
    };
    let Some(mut presenter) = Presenter::new(adapter) else {
        return;
    };
    let (frames, receive) = unbounded();
    let surface = Arc::new(TestSubsurface {
        feedback: CompositorDmaBufFeedback {
            formats: presenter
                .support
                .dma_buf_support
                .as_ref()
                .unwrap()
                .formats
                .clone(),
        },
        frames,
        callbacks: OnceLock::new(),
        committed_formats: Mutex::new(Vec::new()),
    });
    let (host, _events, relay, _slot) = host(&presenter.texture);
    let mut host = host.with_subsurface(Some(PlatformSubsurface::new(surface.clone())));
    let mut view = WebView{url:"data:text/html,<style>body{background:rgb(39,91,155)}div{animation:move 1s infinite;width:5px;height:5px;background:red}@keyframes move{to{transform:translateX(20px)}}</style><div></div>".into(),..WebView::default()};
    view.create(&mut host).unwrap();
    view.visibility(true, &mut host);
    let mut last = None;
    for n in 0..20 {
        let id = receive.recv_timeout(Duration::from_secs(8)).unwrap();
        let callbacks = surface.callbacks.get().unwrap();
        if n > 10 {
            assert!(!relay.has_pending_wake(), "page frame {n} woke Byard");
        }
        let _ = relay.take_wakes();
        if let Some(previous) = last.replace(id) {
            assert_ne!(id, previous);
            callbacks.released(previous);
        }
        if n != 19 {
            callbacks.rendered(id);
        }
    }
    presenter
        .texture
        .set_presentation(PlatformPresentation::ExternalTexture);
    assert!(presenter.draw());
    assert_eq!(presenter.pixel(), [39, 91, 155, 255]);
    presenter
        .texture
        .set_presentation(PlatformPresentation::Subsurface);
    presenter.frame.clear();
    presenter
        .frame
        .retire_platform_texture(ID, &presenter.texture);
    let (generation, id, index, _) = presenter.texture.take_subsurface_handoff().unwrap();
    assert_eq!(Some(id), last);
    presenter
        .texture
        .complete_subsurface_handoff(generation, index, true);
    let committed = surface.committed_formats.lock().unwrap();
    assert_ne!(*committed, []);
    assert!(
        committed
            .iter()
            .all(|pair| surface.feedback.formats.contains(pair))
    );
    drop(committed);
    view.destroy(&mut host);
    wait_for_web_process_count(0);
}

#[test]
fn moving_a_box_over_the_page_switches_the_same_view_both_ways() {
    use byard_compiler::interp::{env::Value, eval::Interpreter};
    use byard_compiler::symbol::Symbol;
    use byard_core::render::{PlatformPresentation as Mode, PlatformViewChange};
    byard_core::render::platform::register::<WebView>();
    let parsed = byard_compiler::parser::parse(
        r#"
        View Main() {
            var covered = false
            Column #[grow: 1] {
                WebView #[grow: 1, url: "about:blank"] as page
                Box #[height: 42, width: 142, bg: 0xFF4488, translate.y: covered ? -96 : 0] {}
            }
        }
    "#,
    );
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    let changes = byard_core::relay::PlatformChangeSender::new();
    let (tx, _rx) = unbounded();
    interp.set_platform_channels(changes.clone(), InputSender::new(tx));
    interp.load_views(&parsed.views);
    let tree = interp.lower_view(&parsed.views[0], &["Main"]);
    let covered = interp.var_signal(&Symbol::intern("covered")).unwrap();
    let mut frame = RenderFrame::new();
    interp.tick();
    interp.render(&tree, &mut frame, 440., 300.);
    let (view, texture) = changes
        .drain()
        .into_iter()
        .find_map(|change| match change {
            PlatformViewChange::Create { view, emitter, .. } => {
                Some((view, emitter.texture()?.clone()))
            }
            _ => None,
        })
        .unwrap();
    texture.set_subsurface_caps(true, false);
    for (over, mode) in [
        (false, Mode::Subsurface),
        (true, Mode::ExternalTexture),
        (false, Mode::Subsurface),
    ] {
        interp.write_var(covered, Value::Bool(over));
        interp.tick();
        frame.clear();
        interp.render(&tree, &mut frame, 440., 300.);
        assert_eq!(frame.placements().len(), 1);
        assert_eq!(frame.placements()[0].view, view);
        assert_eq!(frame.placements()[0].presentation, mode);
        assert_eq!(texture.presentation(), mode);
    }
}

#[test]
fn promoted_overlay_keeps_webview_on_subsurface() {
    use byard_compiler::interp::eval::Interpreter;
    use byard_core::render::{PlatformPresentation as Mode, PlatformViewChange};
    byard_core::render::platform::register::<WebView>();
    let parsed = byard_compiler::parser::parse(
        r#"
        View Main() {
            Column #[grow: 1] {
                WebView #[grow: 1, url: "about:blank"] as page
            }
            Overlay #[open: true, anchor: .center] {
                Box #[width: 120, height: 60, bg: 0x223344] {}
            }
        }
    "#,
    );
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    let changes = byard_core::relay::PlatformChangeSender::new();
    let (tx, _rx) = unbounded();
    interp.set_platform_channels(changes.clone(), InputSender::new(tx));
    interp.load_views(&parsed.views);
    let tree = interp.lower_view(&parsed.views[0], &["Main"]);
    let mut frame = RenderFrame::new();
    interp.tick();
    interp.render(&tree, &mut frame, 440.0, 300.0);
    let texture = changes
        .drain()
        .into_iter()
        .find_map(|change| match change {
            PlatformViewChange::Create { emitter, .. } => emitter.texture().cloned(),
            _ => None,
        })
        .unwrap();
    texture.set_subsurface_caps(true, false);
    interp.tick();
    frame.clear();
    interp.render(&tree, &mut frame, 440.0, 300.0);
    assert_eq!(frame.placements().len(), 1);
    assert_eq!(frame.placements()[0].presentation, Mode::Subsurface);
    assert_ne!(frame.promoted().len(), 0);
}

#[test]
fn compositor_feedback_capabilities_drive_subsurface_caps() {
    use byard_core::render::{
        CompositorDmaBufFeedback, ExternalSource, PlatformSubsurface, SubsurfaceBackend,
        SubsurfaceCallbacks, SubsurfaceCommit, drm_fourcc,
    };
    struct FeedbackSurface {
        formats: CompositorDmaBufFeedback,
        alpha: bool,
    }
    impl SubsurfaceBackend for FeedbackSurface {
        fn feedback(&self) -> &CompositorDmaBufFeedback {
            &self.formats
        }
        fn supports_alpha(&self) -> bool {
            self.alpha
        }
        fn set_callbacks(&self, _: Arc<dyn SubsurfaceCallbacks>) {}
        fn commit_buffer(
            &self,
            _: u64,
            _: usize,
            _: u64,
            _: &ExternalSource,
        ) -> Result<SubsurfaceCommit, String> {
            Ok(SubsurfaceCommit::UseTexture)
        }
        fn drop_buffer(&self, _: u64) {}
        fn is_active(&self) -> bool {
            false
        }
    }
    let _lock = wpe_lock();
    if api().is_err() {
        return;
    }
    let Some((adapter, _turn)) = byard_test_gpu::adapter() else {
        return;
    };
    let Some(presenter) = Presenter::new(adapter) else {
        return;
    };
    // Non-alpha feedback only cannot host a transparent WebView subsurface.
    let no_alpha_surface = Arc::new(FeedbackSurface {
        formats: CompositorDmaBufFeedback {
            formats: vec![(drm_fourcc::XRGB8888, drm_fourcc::MOD_LINEAR)],
        },
        alpha: true,
    });
    let (base_host, _, _, _) = host(&presenter.texture);
    let mut no_alpha_host =
        base_host.with_subsurface(Some(PlatformSubsurface::new(no_alpha_surface)));
    let mut view = WebView::default();
    view.create(&mut no_alpha_host).unwrap();
    assert!(!presenter.texture.subsurface_capable());
    view.destroy(&mut no_alpha_host);

    // Alpha-capable feedback turns on subsurface caps and forwards alpha modifier support.
    let alpha_formats = presenter
        .support
        .dma_buf_support
        .as_ref()
        .unwrap()
        .formats
        .iter()
        .copied()
        .filter(|&(code, _)| matches!(code, drm_fourcc::ARGB8888 | drm_fourcc::ABGR8888))
        .collect();
    let alpha_surface = Arc::new(FeedbackSurface {
        formats: CompositorDmaBufFeedback {
            formats: alpha_formats,
        },
        alpha: true,
    });
    let (base_host, _, _, _) = host(&presenter.texture);
    let mut alpha_host = base_host.with_subsurface(Some(PlatformSubsurface::new(alpha_surface)));
    let mut view = WebView::default();
    view.create(&mut alpha_host).unwrap();
    assert!(presenter.texture.subsurface_capable());
    assert!(presenter.texture.subsurface_supports_alpha());
    view.destroy(&mut alpha_host);
    wait_for_web_process_count(0);
}

struct LifecycleSubsurface {
    feedback: byard_core::render::CompositorDmaBufFeedback,
    callbacks: Mutex<Option<Arc<dyn byard_core::render::SubsurfaceCallbacks>>>,
    frames: crossbeam_channel::Sender<u64>,
    clears: std::sync::atomic::AtomicUsize,
}

impl LifecycleSubsurface {
    fn new(
        formats: Vec<(u32, u64)>,
    ) -> (
        Arc<Self>,
        crossbeam_channel::Receiver<u64>,
        byard_core::render::PlatformSubsurface,
    ) {
        let (frames, receive) = unbounded();
        let surface = Arc::new(Self {
            feedback: byard_core::render::CompositorDmaBufFeedback { formats },
            callbacks: Mutex::new(None),
            frames,
            clears: std::sync::atomic::AtomicUsize::new(0),
        });
        let handle = byard_core::render::PlatformSubsurface::new(surface.clone());
        (surface, receive, handle)
    }

    fn complete(&self, id: u64) {
        if let Some(cb) = self.callbacks.lock().unwrap().as_ref() {
            cb.rendered(id);
            cb.released(id);
        }
    }
}

impl byard_core::render::SubsurfaceBackend for LifecycleSubsurface {
    fn feedback(&self) -> &byard_core::render::CompositorDmaBufFeedback {
        &self.feedback
    }
    fn set_callbacks(&self, callbacks: Arc<dyn byard_core::render::SubsurfaceCallbacks>) {
        *self.callbacks.lock().unwrap() = Some(callbacks);
    }
    fn commit_buffer(
        &self,
        _generation: u64,
        _slot: usize,
        id: u64,
        _source: &byard_core::render::ExternalSource,
    ) -> Result<byard_core::render::SubsurfaceCommit, String> {
        let _ = self.frames.send(id);
        Ok(byard_core::render::SubsurfaceCommit::Committed)
    }
    fn drop_buffer(&self, _: u64) {}
    fn clear(&self) {
        self.clears
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    fn is_active(&self) -> bool {
        true
    }
}

fn assert_adopted_popup_subsurface(
    opener: &WebView,
    opener_events: &crossbeam_channel::Receiver<byard_core::InputEvent>,
    popup_presenter: &mut Presenter,
    formats: Vec<(u32, u64)>,
    form_url: &str,
    min_chain: u64,
) {
    use byard_core::render::PlatformPresentation;

    let (popup_surface, popup_rx, popup_sub) = LifecycleSubsurface::new(formats);
    let _ = eval_js(opener, &format!("window.open('{form_url}'); 'opened'"));
    assert_eq!(
        wait_for_event(opener_events, "open_tab", Duration::from_secs(5)),
        Some(HostValue::Str(form_url.to_string()))
    );

    let (popup_base_host, popup_events, _popup_relay, _popup_slot) = host(&popup_presenter.texture);
    let mut popup_host = popup_base_host.with_subsurface(Some(popup_sub));
    let mut adopted = WebView {
        url: form_url.to_string(),
        ..WebView::default()
    };
    adopted
        .create(&mut popup_host)
        .expect("mount adopted subsurface view");
    adopted.visibility(true, &mut popup_host);

    let adopted_id = popup_rx
        .recv_timeout(Duration::from_secs(8))
        .expect("adopted popup subsurface frame");
    assert!(adopted_id / 8 > min_chain);
    popup_surface.complete(adopted_id);
    let _ = wait_for_event(&popup_events, "session", Duration::from_secs(5));
    popup_presenter
        .texture
        .set_presentation(PlatformPresentation::ExternalTexture);
    assert!(popup_presenter.draw());
    adopted.destroy(&mut popup_host);
}

#[test]
fn subsurface_pressure_sleep_wake_and_popup_adoption_keep_unique_chains() {
    use byard_core::render::PlatformPresentation;
    use std::sync::atomic::Ordering;

    let _lock = wpe_lock();
    if let Err(error) = api() {
        eprintln!("skipping WPE test: {error}");
        return;
    }
    let Some((adapter, _turn)) = byard_test_gpu::adapter() else {
        return;
    };
    let Some(mut presenter) = Presenter::new(adapter) else {
        return;
    };
    let Some(mut popup_presenter) = Presenter::new(adapter) else {
        return;
    };

    let (server, _requests) = serve();
    let popup_url = format!("http://{server}/popup.html");
    let form_url = format!("http://{server}/form");
    let formats = presenter
        .support
        .dma_buf_support
        .as_ref()
        .unwrap()
        .formats
        .clone();

    let (surface, frames_rx, subsurface) = LifecycleSubsurface::new(formats.clone());
    let (base_host, events, _relay, _slot) = host(&presenter.texture);
    let mut sub_host = base_host.with_subsurface(Some(subsurface));
    let mut view = WebView::default();
    view.url.clone_from(&popup_url);
    view.create(&mut sub_host).expect("mount subsurface view");
    view.visibility(true, &mut sub_host);

    let first_id = frames_rx
        .recv_timeout(Duration::from_secs(8))
        .expect("initial subsurface frame");
    surface.complete(first_id);
    while let Ok(id) = frames_rx.try_recv() {
        surface.complete(id);
    }
    let _ = wait_for_event(&events, "session", Duration::from_secs(5)).expect("session on load");
    while let Ok(id) = frames_rx.try_recv() {
        surface.complete(id);
    }
    assert!(presenter.texture.has_subsurface_frame());

    // Hiding keeps the last frame available until Moderate pressure clears both.
    view.awake = false;
    view.prop_changed("awake", &mut sub_host);
    let _ = wait_for_event(&events, "session", Duration::from_secs(3)).expect("session on hide");

    let clears_before = surface.clears.load(Ordering::Relaxed);
    view.on_memory_pressure(MemoryPressure::Moderate, &mut sub_host);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline
        && (surface.clears.load(Ordering::Relaxed) == clears_before
            || presenter.texture.has_subsurface_frame())
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(surface.clears.load(Ordering::Relaxed) > clears_before);
    assert!(!presenter.texture.has_subsurface_frame());
    assert!(!presenter.draw());

    // Critical pressure sleeps the hidden subsurface page, and waking restores it
    // with a fresh, strictly higher chain id.
    let _ = drain_events(&events);
    view.on_memory_pressure(MemoryPressure::Critical, &mut sub_host);
    assert!(wait_for_event(&events, "slept", Duration::from_secs(3)).is_some());
    while frames_rx.try_recv().is_ok() {}

    view.awake = true;
    view.prop_changed("awake", &mut sub_host);
    let woken_id = frames_rx
        .recv_timeout(Duration::from_secs(8))
        .expect("woken subsurface frame");
    assert!(woken_id / 8 > first_id / 8);
    surface.complete(woken_id);
    presenter
        .texture
        .set_presentation(PlatformPresentation::ExternalTexture);
    assert!(presenter.draw());
    presenter
        .texture
        .set_presentation(PlatformPresentation::Subsurface);
    let _ = wait_for_event(&events, "session", Duration::from_secs(5));

    assert_adopted_popup_subsurface(
        &view,
        &events,
        &mut popup_presenter,
        formats,
        &form_url,
        woken_id / 8,
    );

    view.destroy(&mut sub_host);
    wait_for_web_process_count(0);
}
