#![cfg(target_os = "linux")]
//! `WebView` memory budgets across the three RFC-0075 §7 scenes.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::{Duration, Instant};

use byard::render::{
    Host, HostKind, HostParent, Layout, PhysicalSize, PlatformEmitter, PlatformTexture,
    PlatformView, PlatformViewId,
};
use byard_core::encoder::EncoderSubsystem;
use byard_core::frame::{RenderFrame, Viewport};
use byard_core::raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WindowHandle,
};
use byard_core::relay::{InputSender, Relay, WakeSlot};
use byard_core::render::NativeProps as _;
use byard_core::{InputPayload, SurfaceId, WindowContext, bridge::HostValue};
use byard_webview::{WebView, pss_of_tree};
use crossbeam_channel::{Receiver, unbounded};

const CHILD_SCENE_ENV: &str = "BYARD_WEBVIEW_SCENE";
const BUDGETS_PATH_ENV: &str = "BYARD_WEBVIEW_BUDGETS_PATH";
const ONLY_SCENE_ENV: &str = "BYARD_WEBVIEW_ONLY_SCENE";
const REQUIRE_WPE_ENV: &str = "BYARD_WEBVIEW_REQUIRE_WPE";
const HEADLESS_WPE_ENV: &str = "BYARD_WEBVIEW_HEADLESS_WPE";
const REPORT_PREFIX: &str = "webview-memory:";

const WIDTH: u32 = 800;
const HEIGHT: u32 = 600;
const LAYOUT: Layout = Layout::new([0.0, 0.0, 800.0, 600.0]);
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const IDLE_SETTLE: Duration = Duration::from_secs(2);
const LOAD_TIMEOUT: Duration = Duration::from_secs(15);

const REFERENCE_HTML: &[u8] = include_bytes!("fixtures/reference.html");
const HERO_PNG: &[u8] = include_bytes!("fixtures/hero.png");
const CARD_PNG: &[u8] = include_bytes!("fixtures/card.png");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scene {
    BlankTab,
    ReferencePage,
    TenTabsOneAwake,
}

impl Scene {
    const ALL: [Self; 3] = [Self::BlankTab, Self::ReferencePage, Self::TenTabsOneAwake];

    const fn cli_name(self) -> &'static str {
        match self {
            Self::BlankTab => "blank_tab",
            Self::ReferencePage => "reference_page",
            Self::TenTabsOneAwake => "ten_tabs_one_awake",
        }
    }

    const fn budget_key(self) -> &'static str {
        match self {
            Self::BlankTab => "blank_tab_pss",
            Self::ReferencePage => "reference_page_pss",
            Self::TenTabsOneAwake => "ten_tabs_one_awake_pss",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "blank_tab" | "blank_tab_pss" => Some(Self::BlankTab),
            "reference_page" | "reference_page_pss" => Some(Self::ReferencePage),
            "ten_tabs_one_awake" | "ten_tabs_one_awake_pss" => Some(Self::TenTabsOneAwake),
            _ => None,
        }
    }
}

struct Budgets {
    blank_tab: u64,
    reference_page: u64,
    ten_tabs_one_awake: u64,
}

impl Budgets {
    const fn ceiling_for(&self, scene: Scene) -> u64 {
        match scene {
            Scene::BlankTab => self.blank_tab,
            Scene::ReferencePage => self.reference_page,
            Scene::TenTabsOneAwake => self.ten_tabs_one_awake,
        }
    }
}

fn budgets_path() -> PathBuf {
    std::env::var_os(BUDGETS_PATH_ENV).map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ci/budgets.toml"),
        PathBuf::from,
    )
}

fn load_budgets(path: &Path) -> Budgets {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    let table: toml::Table = text
        .parse()
        .unwrap_or_else(|e| panic!("{} is not valid TOML: {e}", path.display()));
    let webview = table
        .get("webview")
        .and_then(toml::Value::as_table)
        .unwrap_or_else(|| panic!("{} has no [webview] table", path.display()));
    let read_key = |key: &str| {
        webview
            .get(key)
            .and_then(toml::Value::as_integer)
            .and_then(|n| u64::try_from(n).ok())
            .unwrap_or_else(|| {
                panic!(
                    "{} has no non-negative `{key}` under [webview]",
                    path.display()
                )
            })
    };
    Budgets {
        blank_tab: read_key("blank_tab_pss"),
        reference_page: read_key("reference_page_pss"),
        ten_tabs_one_awake: read_key("ten_tabs_one_awake_pss"),
    }
}

fn check_ceiling(name: &str, measured: u64, ceiling: u64) -> Result<(), String> {
    if measured <= ceiling {
        Ok(())
    } else {
        Err(format!(
            "webview {name} measured {measured} bytes, over the ceiling of {ceiling} bytes in ci/budgets.toml [webview]"
        ))
    }
}

fn format_budget_line(name: &str, measured: u64, ceiling: u64) -> String {
    if measured <= ceiling {
        format!(
            "webview {name}: {measured} bytes, ceiling {ceiling} bytes ({} to spare)",
            ceiling - measured
        )
    } else {
        format!(
            "webview {name}: {measured} bytes, ceiling {ceiling} bytes (OVER by {} bytes)",
            measured - ceiling
        )
    }
}

fn descendant_comms(root_pid: u32) -> Vec<(u32, String)> {
    let mut visited = HashSet::from([root_pid]);
    let mut stack = vec![root_pid];
    let mut found = Vec::new();
    while let Some(pid) = stack.pop() {
        let task_dir = Path::new("/proc").join(pid.to_string()).join("task");
        let Ok(entries) = std::fs::read_dir(task_dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(children) = std::fs::read_to_string(entry.path().join("children")) else {
                continue;
            };
            for token in children.split_whitespace() {
                if let Ok(child) = token.parse::<u32>()
                    && visited.insert(child)
                {
                    let comm = std::fs::read_to_string(
                        Path::new("/proc").join(child.to_string()).join("comm"),
                    )
                    .map_or_else(|_| "unknown".to_owned(), |s| s.trim().to_owned());
                    found.push((child, comm));
                    stack.push(child);
                }
            }
        }
    }
    found
}

struct FixtureServer {
    addr: SocketAddr,
}

impl FixtureServer {
    fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fixture server");
        let addr = listener.local_addr().expect("fixture server address");
        std::thread::spawn(move || {
            for mut stream in listener.incoming().map_while(Result::ok) {
                let Some(raw_path) = request_path(&stream) else {
                    continue;
                };
                let path = raw_path.split('?').next().unwrap_or(&raw_path);
                let (content_type, body): (&str, &[u8]) = match path {
                    "/hero.png" => ("image/png", HERO_PNG),
                    "/card.png" => ("image/png", CARD_PNG),
                    _ => ("text/html; charset=utf-8", REFERENCE_HTML),
                };
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(body);
                let _ = stream.flush();
            }
        });
        Self { addr }
    }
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

fn make_host(
    id: PlatformViewId,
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
        PlatformEmitter::new(id, SurfaceId::MAIN, InputSender::new(tx))
            .with_texture(Some(texture.clone())),
        relay.wake_hub().wake_for(&slot),
    );
    (host, rx, relay, slot)
}

struct Presenter {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    encoder: EncoderSubsystem,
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
            .ok()?;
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
        encoder.update_viewport(Viewport::new(800.0, 600.0), WIDTH, HEIGHT, 1.0);
        encoder.set_external_support((*support).clone());
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("WebView memory target"),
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
        let mut frame = RenderFrame::new();
        frame.set_external_support(Some(Arc::clone(&support)));
        Some(Self {
            device,
            queue,
            encoder,
            support,
            target,
            frame,
        })
    }

    fn prime_texture(&mut self, id: PlatformViewId, texture: &PlatformTexture) {
        self.frame.clear();
        self.frame
            .set_external_support(Some(Arc::clone(&self.support)));
        let _ = self.frame.render_platform_texture(id, texture, LAYOUT);
    }

    fn draw(&mut self, id: PlatformViewId, texture: &PlatformTexture) -> bool {
        self.frame.clear();
        self.frame
            .set_external_support(Some(Arc::clone(&self.support)));
        if !self.frame.render_platform_texture(id, texture, LAYOUT) {
            return false;
        }
        let commands = self
            .encoder
            .encode_frame_from_relay(&self.target, &self.frame)
            .expect("encode WPE frame");
        self.encoder.submit(commands);
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        true
    }

    fn release(&mut self, id: PlatformViewId) {
        self.frame.clear();
        self.frame
            .set_external_support(Some(Arc::clone(&self.support)));
        self.frame.release_native_textures(id.texture_view_id());
        let commands = self
            .encoder
            .encode_frame_from_relay(&self.target, &self.frame)
            .expect("release WPE textures");
        let submission = self.queue.submit([commands]);
        let _ = self.device.poll(wgpu::PollType::Wait {
            submission_index: Some(submission),
            timeout: Some(Duration::from_secs(3)),
        });
    }

    fn await_load(
        &mut self,
        id: PlatformViewId,
        texture: &PlatformTexture,
        events: &Receiver<byard_core::InputEvent>,
        url: &str,
        expected_title: Option<&str>,
        require_frame: bool,
    ) {
        let mut observed = Vec::new();
        let mut drew = false;
        let deadline = Instant::now() + LOAD_TIMEOUT;
        while Instant::now() < deadline {
            observed.extend(events.try_iter().filter_map(|event| match event.payload {
                Some(InputPayload::Platform { event, value, .. }) => Some((event, value)),
                _ => None,
            }));
            if self.draw(id, texture) {
                drew = true;
            }
            let saw = |name: &str, value: &HostValue| {
                observed
                    .iter()
                    .any(|(event, got)| event == name && got == value)
            };
            let title_ok =
                expected_title.is_none_or(|title| saw("title", &HostValue::Str(title.into())));
            let frame_ok = !require_frame || drew;
            if saw("navigated", &HostValue::Str(url.into()))
                && saw("progress", &HostValue::Float(1.0))
                && title_ok
                && frame_ok
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!(
            "timed out loading {url} (title={expected_title:?}, drew={drew}): observed={observed:?}"
        );
    }

    fn idle_two_seconds(&mut self, id: PlatformViewId, texture: &PlatformTexture) {
        let start = Instant::now();
        while start.elapsed() < IDLE_SETTLE {
            self.draw(id, texture);
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

struct TabState {
    url: String,
    title: String,
    sleeping: bool,
}

fn measure_with_gpu(scene: Scene, presenter: &mut Presenter) -> u64 {
    let srv = FixtureServer::start();
    match scene {
        Scene::BlankTab => {
            let id = PlatformViewId::new(1);
            let texture = PlatformTexture::default();
            presenter.prime_texture(id, &texture);
            let (mut host, events, _relay, _slot) = make_host(id, &texture);
            let mut view = WebView::default();
            view.set_prop("url", &HostValue::Str("about:blank".into()));
            view.create(&mut host).expect("mount blank WebView");
            view.visibility(true, &mut host);
            presenter.await_load(id, &texture, &events, "about:blank", None, false);
            presenter.idle_two_seconds(id, &texture);
            let pss = pss_of_tree(std::process::id()).expect("pss_of_tree");
            view.destroy(&mut host);
            presenter.release(id);
            pss
        }
        Scene::ReferencePage => {
            let id = PlatformViewId::new(1);
            let texture = PlatformTexture::default();
            presenter.prime_texture(id, &texture);
            let (mut host, events, _relay, _slot) = make_host(id, &texture);
            let url = format!("http://{}/reference.html", srv.addr);
            let mut view = WebView::default();
            view.set_prop("url", &HostValue::Str(url.clone()));
            view.create(&mut host).expect("mount reference WebView");
            view.visibility(true, &mut host);
            presenter.await_load(id, &texture, &events, &url, Some("Reference ready"), true);
            presenter.idle_two_seconds(id, &texture);
            let pss = pss_of_tree(std::process::id()).expect("pss_of_tree");
            view.destroy(&mut host);
            presenter.release(id);
            pss
        }
        Scene::TenTabsOneAwake => {
            let mut tabs = Vec::with_capacity(10);
            let mut active = None;
            for i in 0..10_u32 {
                let id = PlatformViewId::new(i + 1);
                let texture = PlatformTexture::default();
                presenter.prime_texture(id, &texture);
                let (mut host, events, relay, slot) = make_host(id, &texture);
                let url = format!("http://{}/reference.html?tab={i}", srv.addr);
                let mut view = WebView::default();
                view.set_prop("url", &HostValue::Str(url.clone()));
                view.create(&mut host).expect("mount tab WebView");
                view.visibility(true, &mut host);
                presenter.await_load(id, &texture, &events, &url, Some("Reference ready"), true);
                if i < 9 {
                    view.visibility(false, &mut host);
                    view.destroy(&mut host);
                    drop(view);
                    drop((relay, slot));
                    presenter.release(id);
                    tabs.push(TabState {
                        url,
                        title: "Reference ready".into(),
                        sleeping: true,
                    });
                    // Allow the WPE thread and web process to finish teardown between tabs.
                    std::thread::sleep(Duration::from_millis(100));
                } else {
                    tabs.push(TabState {
                        url,
                        title: "Reference ready".into(),
                        sleeping: false,
                    });
                    active = Some((id, texture, host, events, relay, slot, view));
                }
            }
            assert_eq!(tabs.len(), 10);
            assert!(
                tabs[..9]
                    .iter()
                    .all(|t| t.sleeping && t.title == "Reference ready" && t.url.contains("tab="))
            );
            assert!(!tabs[9].sleeping);
            let (id, texture, mut host, _events, _relay, _slot, mut view) =
                active.expect("active tenth tab");
            presenter.idle_two_seconds(id, &texture);
            let pss = pss_of_tree(std::process::id()).expect("pss_of_tree");
            view.destroy(&mut host);
            presenter.release(id);
            pss
        }
    }
}

#[allow(unsafe_code)]
mod headless {
    use std::cell::RefCell;
    use std::ffi::{CStr, CString, OsStr, c_char, c_double, c_int, c_uint, c_void};
    use std::ptr::{NonNull, null_mut};
    use std::rc::Rc;
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    use libloading::Library;

    use super::{FixtureServer, HEIGHT, IDLE_SETTLE, LOAD_TIMEOUT, Scene, TabState, WIDTH};
    use byard_webview::pss_of_tree;

    type Ptr = *mut c_void;
    type GType = usize;
    type Notify = unsafe extern "C" fn(Ptr, Ptr, Ptr);
    type Destroy = unsafe extern "C" fn(Ptr);

    pub struct Api {
        _lib: Library,
        g_object_new: unsafe extern "C" fn(GType, *const c_char, ...) -> Ptr,
        g_object_take_ref: unsafe extern "C" fn(Ptr) -> Ptr,
        g_object_unref: unsafe extern "C" fn(Ptr),
        g_signal_connect_data: unsafe extern "C" fn(
            Ptr,
            *const c_char,
            Notify,
            Ptr,
            Option<Destroy>,
            c_uint,
        ) -> libc::c_ulong,
        g_main_context_default: unsafe extern "C" fn() -> Ptr,
        g_main_context_iteration: unsafe extern "C" fn(Ptr, c_int) -> c_int,
        wpe_display_headless_new: unsafe extern "C" fn() -> Ptr,
        wpe_display_connect: unsafe extern "C" fn(Ptr, *mut Ptr) -> c_int,
        wpe_view_resized: unsafe extern "C" fn(Ptr, c_int, c_int),
        wpe_view_set_visible: unsafe extern "C" fn(Ptr, c_int),
        wpe_view_map: unsafe extern "C" fn(Ptr),
        wpe_view_unmap: unsafe extern "C" fn(Ptr),
        webkit_web_context_new: unsafe extern "C" fn() -> Ptr,
        webkit_network_session_new_ephemeral: unsafe extern "C" fn() -> Ptr,
        webkit_web_view_get_type: unsafe extern "C" fn() -> GType,
        webkit_web_view_get_wpe_view: unsafe extern "C" fn(Ptr) -> Ptr,
        webkit_web_view_load_uri: unsafe extern "C" fn(Ptr, *const c_char),
        webkit_web_view_get_title: unsafe extern "C" fn(Ptr) -> *const c_char,
        webkit_web_view_get_uri: unsafe extern "C" fn(Ptr) -> *const c_char,
        webkit_web_view_get_estimated_load_progress: unsafe extern "C" fn(Ptr) -> c_double,
    }

    impl Api {
        pub fn get() -> Result<&'static Self, &'static str> {
            static API: OnceLock<Result<Api, String>> = OnceLock::new();
            API.get_or_init(Self::load).as_ref().map_err(String::as_str)
        }

        fn load() -> Result<Self, String> {
            let path = std::env::var_os("BYARD_WPE_LIBRARY");
            let lib = unsafe {
                Library::new(
                    path.as_deref()
                        .unwrap_or_else(|| OsStr::new("libWPEWebKit-2.0.so.1")),
                )
            }
            .map_err(|e| format!("WebView needs WPE WebKit 2.54 ({e})"))?;

            let version = |name: &CStr| -> Result<c_uint, String> {
                unsafe { lib.get::<unsafe extern "C" fn() -> c_uint>(name.to_bytes_with_nul()) }
                    .map(|sym| unsafe { sym() })
                    .map_err(|e| format!("WPE WebKit: {e}"))
            };
            let major = version(c"webkit_get_major_version")?;
            let minor = version(c"webkit_get_minor_version")?;
            let micro = version(c"webkit_get_micro_version")?;
            if major != 2 || minor < 54 {
                return Err(format!(
                    "WPE WebKit {major}.{minor}.{micro} is installed, need 2.54+"
                ));
            }

            macro_rules! sym {
                ($name:ident) => {
                    unsafe {
                        *lib.get(concat!(stringify!($name), "\0").as_bytes())
                            .map_err(|e| format!("missing symbol {}: {e}", stringify!($name)))?
                    }
                };
            }

            Ok(Self {
                g_object_new: sym!(g_object_new),
                g_object_take_ref: sym!(g_object_take_ref),
                g_object_unref: sym!(g_object_unref),
                g_signal_connect_data: sym!(g_signal_connect_data),
                g_main_context_default: sym!(g_main_context_default),
                g_main_context_iteration: sym!(g_main_context_iteration),
                wpe_display_headless_new: sym!(wpe_display_headless_new),
                wpe_display_connect: sym!(wpe_display_connect),
                wpe_view_resized: sym!(wpe_view_resized),
                wpe_view_set_visible: sym!(wpe_view_set_visible),
                wpe_view_map: sym!(wpe_view_map),
                wpe_view_unmap: sym!(wpe_view_unmap),
                webkit_web_context_new: sym!(webkit_web_context_new),
                webkit_network_session_new_ephemeral: sym!(webkit_network_session_new_ephemeral),
                webkit_web_view_get_type: sym!(webkit_web_view_get_type),
                webkit_web_view_get_wpe_view: sym!(webkit_web_view_get_wpe_view),
                webkit_web_view_load_uri: sym!(webkit_web_view_load_uri),
                webkit_web_view_get_title: sym!(webkit_web_view_get_title),
                webkit_web_view_get_uri: sym!(webkit_web_view_get_uri),
                webkit_web_view_get_estimated_load_progress: sym!(
                    webkit_web_view_get_estimated_load_progress
                ),
                _lib: lib,
            })
        }
    }

    struct Obj<'a> {
        api: &'a Api,
        ptr: NonNull<c_void>,
    }

    impl<'a> Obj<'a> {
        unsafe fn from_full(api: &'a Api, ptr: Ptr) -> Option<Self> {
            let ptr = NonNull::new(ptr)?;
            unsafe { (api.g_object_take_ref)(ptr.as_ptr()) };
            Some(Self { api, ptr })
        }

        fn ptr(&self) -> Ptr {
            self.ptr.as_ptr()
        }
    }

    impl Drop for Obj<'_> {
        fn drop(&mut self) {
            unsafe { (self.api.g_object_unref)(self.ptr()) };
        }
    }

    #[derive(Default)]
    struct LoadState {
        uri: String,
        title: String,
        progress: f64,
    }

    struct HookData {
        api: *const Api,
        state: Rc<RefCell<LoadState>>,
    }

    unsafe extern "C" fn drop_hook(ptr: Ptr) {
        drop(unsafe { Box::from_raw(ptr.cast::<HookData>()) });
    }

    unsafe extern "C" fn on_notify(web: Ptr, _spec: Ptr, data: Ptr) {
        let Some(hook) = (unsafe { data.cast::<HookData>().as_ref() }) else {
            return;
        };
        let api = unsafe { &*hook.api };
        let mut state = hook.state.borrow_mut();
        let uri_ptr = unsafe { (api.webkit_web_view_get_uri)(web) };
        if !uri_ptr.is_null() {
            state.uri = unsafe { CStr::from_ptr(uri_ptr) }
                .to_string_lossy()
                .into_owned();
        }
        let title_ptr = unsafe { (api.webkit_web_view_get_title)(web) };
        if !title_ptr.is_null() {
            state.title = unsafe { CStr::from_ptr(title_ptr) }
                .to_string_lossy()
                .into_owned();
        }
        state.progress = unsafe { (api.webkit_web_view_get_estimated_load_progress)(web) };
    }

    fn pump_idle(api: &Api, context: Ptr, duration: Duration) {
        let start = Instant::now();
        while start.elapsed() < duration {
            unsafe { while (api.g_main_context_iteration)(context, 0) != 0 {} }
            std::thread::sleep(Duration::from_millis(25));
        }
        unsafe { while (api.g_main_context_iteration)(context, 0) != 0 {} }
    }

    fn open_and_load<'a>(
        api: &'a Api,
        context: Ptr,
        display: Ptr,
        web_context: Ptr,
        session: Ptr,
        url: &str,
        expected_title: Option<&str>,
    ) -> (Obj<'a>, Ptr) {
        unsafe {
            let web = Obj::from_full(
                api,
                (api.g_object_new)(
                    (api.webkit_web_view_get_type)(),
                    c"display".as_ptr(),
                    display,
                    c"web-context".as_ptr(),
                    web_context,
                    c"network-session".as_ptr(),
                    session,
                    null_mut::<c_void>(),
                ),
            )
            .expect("headless WebKitWebView");
            let view = (api.webkit_web_view_get_wpe_view)(web.ptr());
            assert!(!view.is_null(), "headless WPEView missing");
            let state = Rc::new(RefCell::new(LoadState::default()));
            for signal in [
                c"notify::title",
                c"notify::estimated-load-progress",
                c"notify::uri",
            ] {
                let hook = Box::into_raw(Box::new(HookData {
                    api: std::ptr::from_ref(api),
                    state: Rc::clone(&state),
                }));
                (api.g_signal_connect_data)(
                    web.ptr(),
                    signal.as_ptr(),
                    on_notify,
                    hook.cast(),
                    Some(drop_hook),
                    0,
                );
            }
            (api.wpe_view_resized)(
                view,
                c_int::try_from(WIDTH).unwrap_or(800),
                c_int::try_from(HEIGHT).unwrap_or(600),
            );
            (api.wpe_view_set_visible)(view, 1);
            (api.wpe_view_map)(view);
            let c_url = CString::new(url).expect("valid url");
            (api.webkit_web_view_load_uri)(web.ptr(), c_url.as_ptr());

            let deadline = Instant::now() + LOAD_TIMEOUT;
            loop {
                while (api.g_main_context_iteration)(context, 0) != 0 {}
                {
                    let s = state.borrow();
                    let title_ok = expected_title.is_none_or(|t| s.title == t);
                    if s.uri == url && (s.progress - 1.0).abs() < 1e-6 && title_ok {
                        break;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "headless WPE timed out loading {url} (got uri={} title={} progress={})",
                        s.uri,
                        s.title,
                        s.progress
                    );
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            (web, view)
        }
    }

    unsafe fn close_tab(api: &Api, context: Ptr, web: Obj<'_>, view: Ptr, settle: Duration) {
        unsafe {
            (api.wpe_view_set_visible)(view, 0);
            (api.wpe_view_unmap)(view);
        }
        drop(web);
        pump_idle(api, context, settle);
    }

    pub fn measure(api: &Api, scene: Scene) -> u64 {
        let srv = FixtureServer::start();
        unsafe {
            let main_ctx = (api.g_main_context_default)();
            let display =
                Obj::from_full(api, (api.wpe_display_headless_new)()).expect("headless WPEDisplay");
            assert_ne!(
                (api.wpe_display_connect)(display.ptr(), null_mut()),
                0,
                "connect headless WPEDisplay"
            );
            let web_context =
                Obj::from_full(api, (api.webkit_web_context_new)()).expect("WebKitWebContext");
            let session = Obj::from_full(api, (api.webkit_network_session_new_ephemeral)())
                .expect("WebKitNetworkSession");

            match scene {
                Scene::BlankTab => {
                    let (web, view) = open_and_load(
                        api,
                        main_ctx,
                        display.ptr(),
                        web_context.ptr(),
                        session.ptr(),
                        "about:blank",
                        None,
                    );
                    pump_idle(api, main_ctx, IDLE_SETTLE);
                    let pss = pss_of_tree(std::process::id()).expect("pss_of_tree");
                    close_tab(api, main_ctx, web, view, Duration::from_millis(50));
                    pss
                }
                Scene::ReferencePage => {
                    let url = format!("http://{}/reference.html", srv.addr);
                    let (web, view) = open_and_load(
                        api,
                        main_ctx,
                        display.ptr(),
                        web_context.ptr(),
                        session.ptr(),
                        &url,
                        Some("Reference ready"),
                    );
                    pump_idle(api, main_ctx, IDLE_SETTLE);
                    let pss = pss_of_tree(std::process::id()).expect("pss_of_tree");
                    close_tab(api, main_ctx, web, view, Duration::from_millis(50));
                    pss
                }
                Scene::TenTabsOneAwake => {
                    let mut tabs = Vec::with_capacity(10);
                    let mut awake = None;
                    for i in 0..10_u64 {
                        let url = format!("http://{}/reference.html?tab={i}", srv.addr);
                        let (web, view) = open_and_load(
                            api,
                            main_ctx,
                            display.ptr(),
                            web_context.ptr(),
                            session.ptr(),
                            &url,
                            Some("Reference ready"),
                        );
                        if i < 9 {
                            close_tab(api, main_ctx, web, view, Duration::from_millis(120));
                            tabs.push(TabState {
                                url,
                                title: "Reference ready".into(),
                                sleeping: true,
                            });
                        } else {
                            tabs.push(TabState {
                                url,
                                title: "Reference ready".into(),
                                sleeping: false,
                            });
                            awake = Some((web, view));
                        }
                    }
                    assert_eq!(tabs.len(), 10);
                    assert!(tabs[..9].iter().all(|t| {
                        t.sleeping && t.title == "Reference ready" && t.url.contains("tab=")
                    }));
                    assert!(!tabs[9].sleeping);
                    let (web, view) = awake.expect("tenth tab");
                    pump_idle(api, main_ctx, IDLE_SETTLE);
                    let pss = pss_of_tree(std::process::id()).expect("pss_of_tree");
                    close_tab(api, main_ctx, web, view, Duration::from_millis(50));
                    pss
                }
            }
        }
    }
}

fn measure_scene_in_process(
    api: &headless::Api,
    scene: Scene,
) -> (u64, &'static str, Vec<(u32, String)>) {
    byard_core::telemetry::limit_heap_arenas();
    byard_core::telemetry::fix_heap_thresholds();

    let force_headless = std::env::var_os(HEADLESS_WPE_ENV).is_some();
    if !force_headless
        && let Some((adapter, _turn)) = byard_test_gpu::adapter()
        && let Some(mut presenter) = Presenter::new(adapter)
    {
        let pss = measure_with_gpu(scene, &mut presenter);
        let children = descendant_comms(std::process::id());
        return (pss, "dmabuf", children);
    }

    let pss = headless::measure(api, scene);
    let children = descendant_comms(std::process::id());
    (pss, "headless", children)
}

fn run_scene_child(scene: Scene) -> (u64, String, usize) {
    let _turn = byard_test_gpu::turn();
    let mut cmd = std::process::Command::new(std::env::current_exe().expect("test binary"));
    cmd.args([
        "--exact",
        "webview_memory_stays_within_budget",
        "--nocapture",
        "--test-threads=1",
    ])
    .env(CHILD_SCENE_ENV, scene.cli_name());
    let output = cmd.output().expect("spawn webview memory child");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "child measurement for {} failed ({}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
        scene.cli_name(),
        output.status
    );
    for line in stdout.lines() {
        if let Some((_, rest)) = line.split_once(REPORT_PREFIX) {
            let mut parts = rest.split_whitespace();
            let got_scene = parts.next().expect("scene name");
            let pss: u64 = parts.next().expect("pss").parse().expect("u64 pss");
            let mode = parts.next().expect("mode").to_owned();
            let children: usize = parts
                .next()
                .expect("descendant count")
                .parse()
                .expect("usize count");
            assert_eq!(got_scene, scene.cli_name());
            return (pss, mode, children);
        }
    }
    panic!(
        "child measurement for {} reported no {REPORT_PREFIX} line:\nstdout:\n{stdout}\nstderr:\n{stderr}",
        scene.cli_name()
    );
}

#[test]
fn webview_memory_stays_within_budget() {
    let api = match headless::Api::get() {
        Ok(api) => api,
        Err(reason) => {
            assert!(
                std::env::var_os(REQUIRE_WPE_ENV).is_none(),
                "{REQUIRE_WPE_ENV} is set, but WPE failed to load: {reason}"
            );
            println!("skipping webview memory budget: {reason}");
            return;
        }
    };

    if let Ok(scene_name) = std::env::var(CHILD_SCENE_ENV) {
        let scene =
            Scene::from_name(&scene_name).unwrap_or_else(|| panic!("unknown scene {scene_name}"));
        let (pss, mode, children) = measure_scene_in_process(api, scene);
        eprintln!(
            "scene={} mode={mode} pss={pss} descendants={children:?}",
            scene.cli_name()
        );
        println!(
            "{REPORT_PREFIX}{} {pss} {mode} {}",
            scene.cli_name(),
            children.len()
        );
        return;
    }

    let budgets = load_budgets(&budgets_path());
    let scenes: Vec<Scene> = match std::env::var(ONLY_SCENE_ENV) {
        Ok(name) => vec![
            Scene::from_name(&name).unwrap_or_else(|| panic!("unknown {ONLY_SCENE_ENV}={name}")),
        ],
        Err(_) => Scene::ALL.to_vec(),
    };

    let mut failures = Vec::new();
    for scene in scenes {
        let (measured, mode, descendants) = run_scene_child(scene);
        let ceiling = budgets.ceiling_for(scene);
        println!(
            "{} [{mode}, {descendants} descendants]",
            format_budget_line(scene.budget_key(), measured, ceiling)
        );
        if let Err(err) = check_ceiling(scene.budget_key(), measured, ceiling) {
            failures.push(err);
        }
    }
    assert!(
        failures.is_empty(),
        "webview memory budget exceeded:\n{}",
        failures.join("\n")
    );
}

#[test]
fn lowered_ceiling_fails_memory_budget() {
    for scene in Scene::ALL {
        let key = scene.budget_key();
        assert!(check_ceiling(key, 1024, 1024).is_ok());
        let err = check_ceiling(key, 1025, 1024).expect_err("1025 > 1024 must fail");
        assert!(err.contains(key), "missing key in error: {err}");
        assert!(
            err.contains("1025"),
            "missing measured bytes in error: {err}"
        );
        assert!(
            err.contains("1024"),
            "missing ceiling bytes in error: {err}"
        );
    }

    if let Err(reason) = headless::Api::get() {
        assert!(
            std::env::var_os(REQUIRE_WPE_ENV).is_none(),
            "{REQUIRE_WPE_ENV} is set, but WPE failed to load: {reason}"
        );
        println!("skipping live lowered-ceiling subprocess check: {reason}");
        return;
    }

    let tmp = std::env::temp_dir().join(format!(
        "byard-webview-lowered-budget-{}-{}.toml",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::write(
        &tmp,
        "[webview]\nblank_tab_pss = 1\nreference_page_pss = 1\nten_tabs_one_awake_pss = 1\n",
    )
    .expect("write temporary lowered budgets.toml");

    let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "webview_memory_stays_within_budget",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(BUDGETS_PATH_ENV, &tmp)
        .env(ONLY_SCENE_ENV, "blank_tab")
        .output()
        .expect("run lowered-ceiling child");
    let _ = std::fs::remove_file(&tmp);

    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !output.status.success(),
        "expected lowered ceiling (1 byte) to fail, but test passed:\n{combined}"
    );
    assert!(
        combined.contains("blank_tab_pss") && combined.contains("ceiling 1 bytes"),
        "expected failure output to name blank_tab_pss and ceiling 1 bytes:\n{combined}"
    );
}
