//! WPE's `GLib` main loop and all its objects live on a dedicated thread.

mod browser;
mod downloads;
mod ffi;
mod frames;
mod icons;
mod platform;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use byard::render::{
    Host, PhysicalSize, PlatformEmitter, PlatformTexture, PlatformViewError, Wake,
};
use byard_core::bridge::HostValue;
use byard_core::render::external::DmaBufSupport;
use crossbeam_channel::{Receiver, Sender};

use crate::engine::{Engine, PageCommand, PageInit};
use ffi::{Api, NULL, Object, Ptr, api};
use frames::{FrameEvent, Frames, VIEW_DATA};

#[derive(Default)]
pub(crate) struct Platform;

impl Engine for Platform {
    type Page = Page;

    fn create(
        &mut self,
        host: &mut Host<'_>,
        init: PageInit<'_>,
    ) -> Result<Page, PlatformViewError> {
        let api = api()?;
        let emitter = host.emitter();
        let texture = emitter.texture().cloned().ok_or_else(|| {
            PlatformViewError::Unsupported("WebView requires a texture presenter".into())
        })?;
        let gpu = texture
            .support()
            .and_then(|support| support.dma_buf_support.clone())
            .ok_or_else(|| {
                PlatformViewError::Unsupported("WebView requires Vulkan DMA-BUF import".into())
            })?;
        Worker::start(api)?.create(NewPage {
            gpu,
            texture,
            emitter,
            wake: host.wake(),
            url: init.url.into(),
            size: host.size(),
            scale: host.scale(),
        })
    }

    fn load(&mut self, page: &mut Page, url: &str) {
        page.worker.send(Request::Load(page.id, url.into()));
    }

    fn command(&mut self, page: &mut Page, command: PageCommand) {
        page.worker.send(Request::Command(page.id, command));
    }

    fn resize(&mut self, page: &mut Page, size: PhysicalSize, scale: f64) {
        page.worker.send(Request::Resize(page.id, size, scale));
    }

    fn set_awake(&mut self, page: &mut Page, awake: bool) {
        page.worker.send(Request::Visible(page.id, awake));
    }
}

pub(crate) struct Page {
    id: u64,
    worker: Worker,
}

impl Drop for Page {
    fn drop(&mut self) {
        self.worker.send(Request::Destroy(self.id));
    }
}

struct NewPage {
    gpu: Arc<DmaBufSupport>,
    texture: PlatformTexture,
    emitter: PlatformEmitter,
    wake: Wake,
    url: String,
    size: PhysicalSize,
    scale: f64,
}

enum Request {
    #[cfg(test)]
    Inspect(u64, Box<dyn FnOnce(&WebKitPage) + Send>),
    Create(u64, NewPage),
    Load(u64, String),
    Command(u64, PageCommand),
    Resize(u64, PhysicalSize, f64),
    Visible(u64, bool),
    Frame(u64, u64, usize, FrameEvent),
    Destroy(u64),
}

#[derive(Clone)]
struct Worker {
    requests: Sender<Request>,
    event: Arc<File>,
}

impl Worker {
    fn start(api: &'static Api) -> Result<&'static Self, PlatformViewError> {
        static WORKER: OnceLock<Result<Worker, PlatformViewError>> = OnceLock::new();
        WORKER
            .get_or_init(|| {
                // SAFETY: eventfd returns a new descriptor when successful.
                let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
                if fd < 0 {
                    return Err(PlatformViewError::Failed(
                        std::io::Error::last_os_error().to_string(),
                    ));
                }
                let event = Arc::new(unsafe { File::from_raw_fd(fd) });
                let (requests, receive) = crossbeam_channel::unbounded();
                let worker = Self { requests, event };
                let handle = worker.clone();
                std::thread::Builder::new()
                    .name("byard-webview".into())
                    .spawn(move || RunLoop::run(api, handle, receive))
                    .map_err(|error| PlatformViewError::Failed(error.to_string()))?;
                Ok(worker)
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    fn create(&self, init: NewPage) -> Result<Page, PlatformViewError> {
        static NEXT_PAGE: AtomicU64 = AtomicU64::new(0);
        let id = NEXT_PAGE.fetch_add(1, Ordering::Relaxed);
        self.requests
            .send(Request::Create(id, init))
            .map_err(|_| PlatformViewError::Failed("the WPE WebKit thread stopped".into()))?;
        self.signal();
        Ok(Page {
            id,
            worker: self.clone(),
        })
    }

    fn send(&self, request: Request) {
        if self.requests.send(request).is_ok() {
            self.signal();
        }
    }

    fn signal(&self) {
        // If the counter is full, GLib already has a pending wakeup.
        let _ = (&*self.event).write_all(&1_u64.to_ne_bytes());
    }
}

struct RunLoop {
    api: &'static Api,
    worker: Worker,
    receive: Receiver<Request>,
    platform: Option<WebKitPlatform>,
    pages: HashMap<u64, WebKitPage>,
    reported: HashSet<String>,
}

impl RunLoop {
    fn run(api: &'static Api, worker: Worker, receive: Receiver<Request>) {
        let mut run = Self {
            api,
            worker,
            receive,
            platform: None,
            pages: HashMap::new(),
            reported: HashSet::new(),
        };
        // SAFETY: the process-wide GLib context is driven on this thread.
        // Keeping it as thread default also services WebKit's thread-default sources.
        // The source's data points to the stationary run loop for its whole lifetime.
        unsafe {
            let context = (api.g_main_context_default)();
            (api.g_main_context_push_thread_default)(context);
            (api.g_unix_fd_add_full)(
                0,
                run.worker.event.as_raw_fd(),
                1,
                requests_ready,
                (&raw mut run).cast(),
                None,
            );
            loop {
                (api.g_main_context_iteration)(context, 1);
            }
        }
    }

    fn dispatch(&mut self, request: Request) {
        match request {
            #[cfg(test)]
            Request::Inspect(id, inspect) => {
                if let Some(page) = self.pages.get(&id) {
                    inspect(page);
                }
            }
            Request::Create(id, init) => match self.make_page(id, init) {
                Ok(page) => {
                    self.pages.insert(id, page);
                }
                Err(error) => {
                    if self.reported.insert(error.to_string()) {
                        eprintln!("byard: {error}");
                    }
                }
            },
            Request::Destroy(id) => {
                self.pages.remove(&id);
            }
            Request::Load(id, url) => {
                if !url.is_empty()
                    && let Some((child, opener)) = browser::take_child(self.api, &url)
                    && let Some(platform) = &self.platform
                    && let Some(existing) = self.pages.get(&id)
                {
                    match WebKitPage::adopt(self.api, platform, existing, child, opener, &url) {
                        Ok(adopted) => {
                            self.pages.insert(id, adopted);
                        }
                        Err(error) => eprintln!("byard: {error}"),
                    }
                } else if let Some(page) = self.pages.get(&id) {
                    page.load(&url);
                }
            }
            Request::Command(id, command) => {
                if let Some(page) = self.pages.get_mut(&id) {
                    if let PageCommand::Zoom(level) = command
                        && level.is_finite()
                        && level > 0.0
                    {
                        page.zoom = level;
                    }
                    page.command(command);
                }
            }
            Request::Resize(id, size, scale) => {
                if let Some(page) = self.pages.get_mut(&id) {
                    page.size = size;
                    page.scale = scale;
                    page.resize(size, scale);
                }
            }
            Request::Visible(id, visible) => {
                if let Some(page) = self.pages.get_mut(&id) {
                    page.visible = visible;
                    page.visible(visible);
                }
            }
            Request::Frame(id, chain, slot, event) => {
                if let Some(page) = self.pages.get(&id) {
                    page.frames
                        .complete(self.api, page.view, chain, slot, event);
                }
            }
        }
    }

    fn make_page(&mut self, id: u64, init: NewPage) -> Result<WebKitPage, PlatformViewError> {
        if self.platform.is_none() {
            self.platform = Some(WebKitPlatform::new(self.api, Arc::clone(&init.gpu))?);
        }
        let Some(platform) = &self.platform else {
            return Err(PlatformViewError::Failed("ByardDisplay unavailable".into()));
        };
        if *platform.gpu != *init.gpu {
            return Err(PlatformViewError::Unsupported(
                "WebView requires the same Vulkan device for every page".into(),
            ));
        }
        WebKitPage::new(self.api, platform, id, self.worker.clone(), init)
    }
}

unsafe extern "C" fn requests_ready(
    _fd: libc::c_int,
    _condition: libc::c_uint,
    data: Ptr,
) -> libc::c_int {
    // SAFETY: this source is dispatched only on the WPE thread and is
    // non-recursive. Its data remains valid while the main loop runs.
    let run = unsafe { &mut *data.cast::<RunLoop>() };
    let _ = (&*run.worker.event).read(&mut [0u8; 8]);
    while let Ok(request) = run.receive.try_recv() {
        run.dispatch(request);
    }
    1
}

struct WebKitPlatform {
    gpu: Arc<DmaBufSupport>,
    display: Object,
    context: Object,
    session: Object,
}

impl WebKitPlatform {
    fn new(api: &'static Api, gpu: Arc<DmaBufSupport>) -> Result<Self, PlatformViewError> {
        let display = platform::make_display(api, &gpu)?;
        // WebKit's default context and network session are C++ statics. Their
        // destructors run on the process main thread, so these pages use objects
        // owned by the WPE thread and share them for its lifetime.
        // SAFETY: both constructors return full GObject references on this thread.
        let context = unsafe { Object::from_full(api, (api.webkit_web_context_new)()) }
            .ok_or_else(|| {
                PlatformViewError::Failed("WPE WebKit could not create a context".into())
            })?;
        let session =
            unsafe { Object::from_full(api, (api.webkit_network_session_new_ephemeral)()) }
                .ok_or_else(|| {
                    PlatformViewError::Failed(
                        "WPE WebKit could not create a network session".into(),
                    )
                })?;
        downloads::install(api, session.ptr());
        unsafe {
            let manager = (api.webkit_network_session_get_website_data_manager)(session.ptr());
            if !manager.is_null() {
                (api.webkit_website_data_manager_set_favicons_enabled)(manager, 1);
            }
        }
        Ok(Self {
            gpu,
            display,
            context,
            session,
        })
    }
}

struct WebKitPage {
    api: &'static Api,
    id: u64,
    worker: Worker,
    texture: PlatformTexture,
    emitter: PlatformEmitter,
    wake: Wake,
    size: PhysicalSize,
    scale: f64,
    visible: bool,
    zoom: f64,
    web: Object,
    _opener: Option<Object>,
    view: Ptr,
    frames: Box<Frames>,
}

struct PageAttach {
    id: u64,
    worker: Worker,
    texture: PlatformTexture,
    emitter: PlatformEmitter,
    wake: Wake,
    size: PhysicalSize,
    scale: f64,
    visible: bool,
    zoom: f64,
}

impl WebKitPage {
    fn new(
        api: &'static Api,
        platform: &WebKitPlatform,
        id: u64,
        worker: Worker,
        init: NewPage,
    ) -> Result<Self, PlatformViewError> {
        let child = if init.url.is_empty() {
            None
        } else {
            browser::take_child(api, &init.url)
        };
        let (child, opener) = child.unzip();
        let adopted = child.is_some();
        let web = child
            .or_else(|| {
                // SAFETY: constructs the WebKitWebView with our display, context, and session.
                unsafe {
                    Object::from_full(
                        api,
                        (api.g_object_new)(
                            (api.webkit_web_view_get_type)(),
                            c"display".as_ptr(),
                            platform.display.ptr(),
                            c"web-context".as_ptr(),
                            platform.context.ptr(),
                            c"network-session".as_ptr(),
                            platform.session.ptr(),
                            NULL,
                        ),
                    )
                }
            })
            .ok_or_else(|| {
                PlatformViewError::Failed("WPE WebKit could not create a page".into())
            })?;
        Self::attach(
            api,
            platform,
            PageAttach {
                id,
                worker,
                texture: init.texture,
                emitter: init.emitter,
                wake: init.wake,
                size: init.size,
                scale: init.scale,
                visible: false,
                zoom: 1.0,
            },
            web,
            opener,
            adopted,
            &init.url,
        )
    }

    fn adopt(
        api: &'static Api,
        platform: &WebKitPlatform,
        existing: &Self,
        web: Object,
        opener: Object,
        url: &str,
    ) -> Result<Self, PlatformViewError> {
        Self::attach(
            api,
            platform,
            PageAttach {
                id: existing.id,
                worker: existing.worker.clone(),
                texture: existing.texture.clone(),
                emitter: existing.emitter.clone(),
                wake: existing.wake.clone(),
                size: existing.size,
                scale: existing.scale,
                visible: existing.visible,
                zoom: existing.zoom,
            },
            web,
            Some(opener),
            true,
            url,
        )
    }

    fn attach(
        api: &'static Api,
        platform: &WebKitPlatform,
        config: PageAttach,
        web: Object,
        opener: Option<Object>,
        adopted: bool,
        url: &str,
    ) -> Result<Self, PlatformViewError> {
        let mut frames = Box::new(Frames::new(
            config.id,
            config.worker.clone(),
            config.texture.clone(),
            config.wake.clone(),
        ));
        // SAFETY: this wires the WebKit view with our live WPEDisplay,
        // and all GObjects and signal callbacks are confined to the WPE thread.
        unsafe {
            let view = (api.webkit_web_view_get_wpe_view)(web.ptr());
            if view.is_null() {
                return Err(PlatformViewError::Failed(
                    "WPE WebKit did not create a ByardView".into(),
                ));
            }
            (api.g_object_set_data_full)(view, VIEW_DATA.as_ptr(), (&raw mut *frames).cast(), None);
            (api.g_object_set_data_full)(
                web.ptr(),
                c"byard-page-events".as_ptr(),
                Box::into_raw(Box::new(PageEvents {
                    emitter: config.emitter.clone(),
                    wake: config.wake.clone(),
                }))
                .cast(),
                Some(drop_emitter),
            );
            for (signal, notify) in [
                (
                    c"notify::title",
                    title as unsafe extern "C" fn(Ptr, Ptr, Ptr),
                ),
                (c"notify::estimated-load-progress", progress),
                (c"notify::uri", navigated),
            ] {
                (api.g_signal_connect_data)(web.ptr(), signal.as_ptr(), notify as _, NULL, NULL, 0);
            }
            browser::install(api, web.ptr());
            let page = Self {
                api,
                id: config.id,
                worker: config.worker,
                texture: config.texture,
                emitter: config.emitter,
                wake: config.wake,
                size: config.size,
                scale: config.scale,
                visible: config.visible,
                zoom: config.zoom,
                web,
                _opener: opener,
                view,
                frames,
            };
            if (api.wpe_view_get_toplevel)(view).is_null() {
                let toplevel = Object::from_full(
                    api,
                    (api.wpe_display_create_toplevel)(platform.display.ptr(), 1),
                )
                .ok_or_else(|| {
                    PlatformViewError::Failed("WPE WebKit could not create a toplevel".into())
                })?;
                (api.wpe_view_set_toplevel)(view, toplevel.ptr());
                // Keep the toplevel active without creating an OS window.
                (api.wpe_toplevel_state_changed)(toplevel.ptr(), 1 << 2);
            }
            page.resize(page.size, page.scale);
            page.visible(page.visible);
            if (page.zoom - 1.0).abs() > f64::EPSILON {
                page.command(PageCommand::Zoom(page.zoom));
            }
            if adopted {
                navigated(page.web.ptr(), NULL, NULL);
                title(page.web.ptr(), NULL, NULL);
                progress(page.web.ptr(), NULL, NULL);
                icons::changed(page.web.ptr(), NULL, NULL);
                browser::emit_security(page.web.ptr());
            } else {
                page.load(url);
            }
            Ok(page)
        }
    }

    fn load(&self, url: &str) {
        if url.is_empty() {
            return;
        }
        let Ok(uri) = CString::new(url) else { return };
        // SAFETY: the view is live; the borrowed current URI remains valid
        // until the next operation on the WPE thread.
        unsafe {
            let current = (self.api.webkit_web_view_get_uri)(self.web.ptr());
            if current.is_null() || CStr::from_ptr(current) != uri.as_c_str() {
                (self.api.webkit_web_view_load_uri)(self.web.ptr(), uri.as_ptr());
            }
        }
    }

    fn command(&self, command: PageCommand) {
        browser::command(self.api, self.web.ptr(), command);
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "WPE takes whole logical pixels"
    )]
    fn resize(&self, size: PhysicalSize, scale: f64) {
        let to_logical = |px| (f64::from(px) / scale).round().max(1.0) as libc::c_int;
        let (width, height) = (to_logical(size.width), to_logical(size.height));
        // SAFETY: the page and its toplevel are tied to this WPE thread.
        unsafe {
            let toplevel = (self.api.wpe_view_get_toplevel)(self.view);
            if !toplevel.is_null() {
                (self.api.wpe_toplevel_scale_changed)(toplevel, scale);
                (self.api.wpe_toplevel_resized)(toplevel, width, height);
            }
            (self.api.wpe_view_resized)(self.view, width, height);
        }
    }

    fn visible(&self, visible: bool) {
        // SAFETY: the page is live on the current WPE thread.
        unsafe {
            (self.api.wpe_view_set_visible)(self.view, i32::from(visible));
            if visible {
                (self.api.wpe_view_map)(self.view);
            } else {
                (self.api.wpe_view_unmap)(self.view);
            }
        }
    }
}

impl Drop for WebKitPage {
    fn drop(&mut self) {
        // SAFETY: remove the borrow of Frames before releasing the WebKit view.
        unsafe {
            (self.api.g_object_set_data_full)(self.view, VIEW_DATA.as_ptr(), NULL, None);
            (self.api.g_object_set_data_full)(
                self.web.ptr(),
                c"byard-page-events".as_ptr(),
                NULL,
                None,
            );
        }
    }
}

struct PageEvents {
    emitter: PlatformEmitter,
    wake: Wake,
}

unsafe extern "C" fn drop_emitter(ptr: Ptr) {
    // SAFETY: this is the unique Box attached to the WebKit view.
    drop(unsafe { Box::from_raw(ptr.cast::<PageEvents>()) });
}

fn emit(web: Ptr, event: &str, value: impl FnOnce(&Api) -> Option<HostValue>) {
    let Ok(api) = api() else { return };
    if web.is_null() {
        return;
    }
    // SAFETY: the notification holds a live view, and its emitter is owned by it.
    let ptr = unsafe { (api.g_object_get_data)(web, c"byard-page-events".as_ptr()) };
    if let Some(events) = unsafe { ptr.cast::<PageEvents>().as_ref() }
        && let Some(value) = value(api)
    {
        events.emitter.emit(event, value);
        events.wake.frame();
    }
}

fn web_string(ptr: *const libc::c_char) -> Option<HostValue> {
    // SAFETY: the getters return a borrowed, nul-terminated string until the
    // next mutation of the view. The notification copies it before returning.
    (!ptr.is_null()).then(|| {
        HostValue::Str(
            unsafe { CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned(),
        )
    })
}

unsafe extern "C" fn title(web: Ptr, _spec: Ptr, _data: Ptr) {
    emit(web, "title", |api| {
        web_string(unsafe { (api.webkit_web_view_get_title)(web) })
    });
}

unsafe extern "C" fn progress(web: Ptr, _spec: Ptr, _data: Ptr) {
    emit(web, "progress", |api| {
        Some(HostValue::Float(unsafe {
            (api.webkit_web_view_get_estimated_load_progress)(web)
        }))
    });
}

unsafe extern "C" fn navigated(web: Ptr, _spec: Ptr, _data: Ptr) {
    emit(web, "navigated", |api| {
        web_string(unsafe { (api.webkit_web_view_get_uri)(web) })
    });
}
