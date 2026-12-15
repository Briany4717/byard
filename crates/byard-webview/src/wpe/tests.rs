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

fn related_count(view: &WebView) -> usize {
    let page = view.page.as_ref().expect("live page");
    let (tx, rx) = crossbeam_channel::bounded(1);
    page.worker.send(Request::RelatedCount(page.id, tx));
    rx.recv_timeout(Duration::from_secs(5))
        .expect("related count")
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
            let (extra_headers, body) = match path.as_str() {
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
    let (server, _requests) = serve();
    let (mut host1, events1, _r1, _s1) = host(&p1.texture);
    let (mut host2, events2, _r2, _s2) = host(&p2.texture);

    let blue = [0x27, 0x5b, 0x9b, 0xff];
    let teal = [0x1f, 0x4d, 0x4f, 0xff];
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

    // Opening a popup via window.open creates a related-view sharing tab2's
    // web process so the child scripts window.opener without spawning a 3rd process.
    let child_url = format!("http://{server}/popup_child.html");
    let _ = eval_js(&tab2, &format!("window.open('{child_url}'); 'opened'"));
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut msg = String::new();
    while Instant::now() < deadline {
        if related_count(&tab2) == 1 {
            msg = eval_js(&tab2, "document.getElementById('msg').textContent");
            if msg == "from-child" {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(related_count(&tab2), 1);
    assert_eq!(msg, "from-child");
    assert_eq!(wpe_processes("WPEWebProcess").len(), 2);

    tab1.destroy(&mut host1);
    tab2.destroy(&mut host2);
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

    // Resetting `awake` -> false then true (or toggling awake) wakes it back up.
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
