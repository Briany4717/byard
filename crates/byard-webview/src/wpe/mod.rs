//! WPE's `GLib` main loop and all its objects live on a dedicated thread.

mod browser;
mod downloads;
mod ffi;
mod frames;
mod icons;
mod ime;
mod platform;
mod pressure;
mod session;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use byard::MemoryPressure;
use byard::render::{
    Host, PhysicalSize, PlatformEmitter, PlatformTexture, PlatformViewError, Wake,
};
use byard_core::bridge::HostValue;
use byard_core::render::external::DmaBufSupport;
use crossbeam_channel::{Receiver, Sender};

use crate::engine::{Engine, PageCommand, PageInit};
use crate::input::{PageInput, Pointer};
use ffi::{Api, GCallback, NULL, Object, Ptr, api};
use frames::{FrameEvent, Frames, VIEW_DATA};

const WEBKIT_CACHE_MODEL_DOCUMENT_VIEWER: libc::c_uint = 0;
const WEBKIT_CACHE_MODEL_WEB_BROWSER: libc::c_uint = 1;
const WEBKIT_LOAD_COMMITTED: libc::c_uint = 2;
const WEBKIT_LOAD_FINISHED: libc::c_uint = 3;

const PAGE_EVENTS_DATA: &std::ffi::CStr = c"byard-page-events";
const CLOSE_DATA: &std::ffi::CStr = c"byard-close-data";
const DESTROY_DATA: &std::ffi::CStr = c"byard-destroy-data";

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
        let mut gpu = gpu;
        let subsurface = host
            .subsurface()
            .filter(|surface| {
                surface.feedback().formats.iter().any(|&(code, _)| {
                    matches!(
                        code,
                        byard::render::drm_fourcc::ARGB8888 | byard::render::drm_fourcc::ABGR8888
                    )
                })
            })
            .cloned();
        if let Some(surface) = &subsurface {
            Arc::make_mut(&mut gpu)
                .formats
                .clone_from(&surface.feedback().formats);
            texture.set_subsurface_caps(true, surface.supports_alpha());
            host.wake().frame();
        }
        Worker::start(api)?.create(NewPage {
            subsurface,
            gpu,
            texture,
            emitter,
            wake: host.wake(),
            url: init.url.into(),
            session: (!init.session.is_empty()).then(|| init.session.into()),
            awake: init.awake,
            zoom: init.zoom,
            error_page: init.error_page,
            size: host.size(),
            scale: host.scale(),
        })
    }

    fn load(&mut self, page: &mut Page, url: &str) {
        page.worker.send(Request::Load(page.id, url.into()));
    }

    fn restore_session(&mut self, page: &mut Page, session: &str) {
        if !session.is_empty() {
            page.worker
                .send(Request::RestoreSession(page.id, session.into()));
        }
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

    fn session(&mut self, page: &Page) -> Option<String> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        page.worker.send(Request::Session(page.id, tx));
        rx.recv().ok().flatten()
    }

    fn pressure(&mut self, level: MemoryPressure) {
        if let Ok(api) = api()
            && let Ok(worker) = Worker::start(api)
        {
            worker.send(Request::Pressure(level));
        }
    }

    fn input(&mut self, page: &mut Page, event: &byard::render::InputEvent) {
        if let Some(composition) = ime::Composition::from_event(event) {
            page.worker.send(Request::Compose(page.id, composition));
        } else if let Some(input) = page.pointer.page_input(event) {
            page.worker.send(Request::Input(page.id, input));
        }
    }

    fn focus(&mut self, page: &mut Page, focused: bool) {
        page.worker.send(Request::Focus(page.id, focused));
    }
}

pub(crate) struct Page {
    id: u64,
    worker: Worker,
    /// The buttons held over the page, which its moves carry.
    pointer: Pointer,
}

impl Drop for Page {
    fn drop(&mut self) {
        self.worker.send(Request::Destroy(self.id));
    }
}

struct NewPage {
    subsurface: Option<byard_core::render::PlatformSubsurface>,
    gpu: Arc<DmaBufSupport>,
    texture: PlatformTexture,
    emitter: PlatformEmitter,
    wake: Wake,
    url: String,
    session: Option<String>,
    awake: bool,
    zoom: f64,
    error_page: bool,
    size: PhysicalSize,
    scale: f64,
}

enum Request {
    #[cfg(test)]
    Inspect(u64, Box<dyn FnOnce(&WebKitPage) + Send>),
    #[cfg(test)]
    PendingPopups(Sender<usize>),
    Create(u64, NewPage),
    Load(u64, String),
    RestoreSession(u64, String),
    Command(u64, PageCommand),
    Resize(u64, PhysicalSize, f64),
    Visible(u64, bool),
    Input(u64, PageInput),
    Compose(u64, ime::Composition),
    Focus(u64, bool),
    Frame(u64, u64, usize, FrameEvent),
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "Engine::session request exercised in tests")
    )]
    Session(u64, Sender<Option<String>>),
    LoadFinished(u64),
    SnapshotForHide(u64, Option<String>),
    DestroySnapshot(u64, Option<String>),
    DestroyTimeout(u64),
    Pressure(MemoryPressure),
    CloseReady(u64),
    CloseTimeout(u64),
    ProcessTerminated(u64),
    Destroy(u64),
    #[cfg(test)]
    EvalJs(u64, String, Sender<Result<String, String>>),
    #[cfg(test)]
    IsVisible(u64, Sender<Option<bool>>),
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
                // SAFETY: `fd` is a newly created eventfd owned by this Arc<File>.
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
            pointer: Pointer::default(),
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
    pages: HashMap<u64, PageState>,
    closing: HashMap<u64, ClosingView>,
    next_close_id: u64,
    destroying: HashMap<u64, DestroyingView>,
    next_destroy_id: u64,
    reported: HashSet<String>,
}

enum PageState {
    Live(Box<WebKitPage>),
    Sleeping(SleepingPage),
}

struct SleepingPage {
    subsurface: Option<byard_core::render::PlatformSubsurface>,
    gpu: Arc<DmaBufSupport>,
    texture: PlatformTexture,
    emitter: PlatformEmitter,
    wake: Wake,
    url: String,
    size: PhysicalSize,
    scale: f64,
    zoom: f64,
    error_page: bool,
    last_session: Option<String>,
}

struct ClosingView {
    api: &'static Api,
    web: Object,
    _context: Rc<Object>,
    close_signal: libc::c_ulong,
    timeout_id: libc::c_uint,
}

impl Drop for ClosingView {
    fn drop(&mut self) {
        // SAFETY: `self.web` is live on the WPE thread and `close_signal` /
        // `timeout_id` belong to it on this GLib context.
        unsafe {
            if self.close_signal != 0 {
                (self.api.g_signal_handler_disconnect)(self.web.ptr(), self.close_signal);
            }
            if self.timeout_id != 0 {
                (self.api.g_source_remove)(self.timeout_id);
            }
            (self.api.g_object_set_data_full)(self.web.ptr(), CLOSE_DATA.as_ptr(), NULL, None);
        }
    }
}

struct DestroyingView {
    api: &'static Api,
    web: Object,
    _context: Rc<Object>,
    emitter: PlatformEmitter,
    wake: Wake,
    last_snapshot: Option<String>,
    timeout_id: libc::c_uint,
}

impl Drop for DestroyingView {
    fn drop(&mut self) {
        // SAFETY: `self.web` is live on the WPE thread and `timeout_id`
        // belongs to this GLib context.
        unsafe {
            if self.timeout_id != 0 {
                (self.api.g_source_remove)(self.timeout_id);
            }
            (self.api.g_object_set_data_full)(self.web.ptr(), DESTROY_DATA.as_ptr(), NULL, None);
        }
    }
}

impl RunLoop {
    fn run(api: &'static Api, worker: Worker, receive: Receiver<Request>) {
        let mut run = Self {
            api,
            worker,
            receive,
            platform: None,
            pages: HashMap::new(),
            closing: HashMap::new(),
            next_close_id: 1,
            destroying: HashMap::new(),
            next_destroy_id: 1,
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

    #[allow(clippy::too_many_lines)]
    fn dispatch(&mut self, request: Request) {
        match request {
            #[cfg(test)]
            Request::Inspect(id, inspect) => {
                if let Some(PageState::Live(page)) = self.pages.get(&id) {
                    inspect(page);
                }
            }
            #[cfg(test)]
            Request::PendingPopups(reply) => {
                let _ = reply.send(browser::pending_count());
            }
            Request::Create(id, init) => match self.make_page(id, init) {
                Ok(page) => {
                    self.pages.insert(id, PageState::Live(Box::new(page)));
                }
                Err(error) => {
                    if self.reported.insert(error.to_string()) {
                        eprintln!("byard: {error}");
                    }
                }
            },
            Request::Destroy(id) => self.begin_destroy(id),
            Request::Load(id, url) => match self.pages.get_mut(&id) {
                Some(PageState::Live(existing)) => {
                    if !url.is_empty()
                        && let Some((child, context)) = browser::take_child(&url)
                        && let Some(platform) = &self.platform
                    {
                        match WebKitPage::adopt(self.api, platform, existing, child, context, &url)
                        {
                            Ok(adopted) => {
                                self.pages.insert(id, PageState::Live(Box::new(adopted)));
                            }
                            Err(error) => {
                                if self.reported.insert(error.to_string()) {
                                    eprintln!("byard: {error}");
                                }
                            }
                        }
                    } else {
                        existing.url.clone_from(&url);
                        existing.load(&url);
                    }
                }
                Some(PageState::Sleeping(sleeping)) => {
                    sleeping.url = url;
                }
                None => {}
            },
            Request::RestoreSession(id, blob) => match self.pages.get_mut(&id) {
                Some(PageState::Live(page)) => page.restore_session(&blob),
                Some(PageState::Sleeping(sleeping)) if !blob.is_empty() => {
                    sleeping.last_session = Some(blob);
                }
                _ => {}
            },
            Request::Command(id, command) => match self.pages.get_mut(&id) {
                Some(PageState::Live(page)) => {
                    if let PageCommand::Zoom(level) = command
                        && level.is_finite()
                        && level > 0.0
                    {
                        page.zoom = level;
                    }
                    page.command(command);
                }
                Some(PageState::Sleeping(sleeping)) => match command {
                    PageCommand::Zoom(level) if level.is_finite() && level > 0.0 => {
                        sleeping.zoom = level;
                    }
                    PageCommand::ErrorPage(webkit) => sleeping.error_page = webkit,
                    PageCommand::CancelDownload(dl_id) => {
                        downloads::cancel(self.api, dl_id);
                    }
                    _ => {}
                },
                None => {}
            },
            Request::Resize(id, size, scale) => match self.pages.get_mut(&id) {
                Some(PageState::Live(page)) => page.resize(size, scale),
                Some(PageState::Sleeping(sleeping)) => {
                    sleeping.size = size;
                    sleeping.scale = scale;
                }
                None => {}
            },
            Request::Visible(id, visible) => self.set_visible(id, visible),
            Request::Compose(id, composition) => {
                if let Some(PageState::Live(page)) = self.pages.get(&id) {
                    ime::compose(page, composition);
                }
            }
            Request::Input(id, input) => {
                if let Some(PageState::Live(page)) = self.pages.get(&id) {
                    page.input(input);
                }
            }
            Request::Focus(id, focused) => {
                if let Some(PageState::Live(page)) = self.pages.get(&id) {
                    page.focus(focused);
                }
            }
            Request::Frame(id, chain, slot, event) => {
                if let Some(PageState::Live(page)) = self.pages.get(&id) {
                    page.frames
                        .complete(self.api, page.view, chain, slot, event);
                }
            }
            Request::Session(id, reply) => {
                let value = match self.pages.get_mut(&id) {
                    Some(PageState::Live(page)) => page.capture_session(),
                    Some(PageState::Sleeping(sleeping)) => sleeping.last_session.clone(),
                    None => None,
                };
                let _ = reply.send(value);
            }
            Request::LoadFinished(id) => {
                if let Some(PageState::Live(page)) = self.pages.get_mut(&id) {
                    page.on_load_finished();
                }
            }
            Request::SnapshotForHide(id, snap) => {
                if let Some(PageState::Live(page)) = self.pages.get_mut(&id)
                    && !page.visible
                {
                    if let Some(snap) = snap {
                        page.last_snapshot = Some(snap);
                    }
                    page.emit_session();
                }
            }
            Request::DestroySnapshot(destroy_id, snap) => self.finish_destroy(destroy_id, snap),
            Request::DestroyTimeout(destroy_id) => {
                if let Some(entry) = self.destroying.get_mut(&destroy_id) {
                    entry.timeout_id = 0;
                }
                self.finish_destroy(destroy_id, None);
            }
            Request::Pressure(level) => self.handle_pressure(level),
            Request::CloseReady(close_id) => {
                self.closing.remove(&close_id);
            }
            Request::CloseTimeout(close_id) => {
                if let Some(mut closing) = self.closing.remove(&close_id) {
                    closing.timeout_id = 0;
                    // SAFETY: the page did not close cleanly within one second;
                    // terminate its web process before dropping the view.
                    unsafe { (self.api.webkit_web_view_terminate_web_process)(closing.web.ptr()) };
                }
            }
            Request::ProcessTerminated(id) => self.handle_process_terminated(id),
            #[cfg(test)]
            Request::EvalJs(id, script, reply) => {
                if let Some(PageState::Live(page)) = self.pages.get(&id) {
                    // SAFETY: `page.web` is live on the WPE thread.
                    unsafe {
                        session::eval_js(self.api, page.web.ptr(), &script, move |res| {
                            let _ = reply.send(res.ok_or_else(|| "JS evaluation failed".into()));
                        });
                    }
                } else {
                    let _ = reply.send(Err("page is asleep or missing".into()));
                }
            }
            #[cfg(test)]
            Request::IsVisible(id, reply) => {
                let test = ffi::test_api(self.api);
                let visible = match self.pages.get(&id) {
                    Some(PageState::Live(page)) => {
                        // SAFETY: `page.view` is live on the WPE thread.
                        Some(unsafe { (test.wpe_view_get_visible)(page.view) } != 0)
                    }
                    _ => None,
                };
                let _ = reply.send(visible);
            }
        }
    }

    fn begin_destroy(&mut self, id: u64) {
        let Some(PageState::Live(mut page)) = self.pages.remove(&id) else {
            return;
        };
        page.frames.drop_last_frame();
        if !page.visible {
            page.emit_session();
            return;
        }
        page.disconnect_signals();
        // SAFETY: clearing `VIEW_DATA` detaches `Frames` before `page` drops.
        unsafe { (self.api.g_object_set_data_full)(page.view, VIEW_DATA.as_ptr(), NULL, None) };
        let web_ptr = page.web.ptr();
        // SAFETY: retain `web` across async snapshot capture while `page` drops.
        let Some(web) = (unsafe { Object::retain(self.api, web_ptr) }) else {
            return;
        };
        let context = Rc::clone(&page.context);
        let emitter = page.emitter.clone();
        let wake = page.wake.clone();
        let last_snapshot = page.last_snapshot.take();
        drop(page);

        let destroy_id = self.next_destroy_id;
        self.next_destroy_id = self.next_destroy_id.wrapping_add(1);
        let data = Box::into_raw(Box::new(DestroyContext {
            worker: self.worker.clone(),
            destroy_id,
        }));
        // SAFETY: `web` is live on the WPE thread; `DESTROY_DATA` frees `data`
        // when `DestroyingView` drops.
        let timeout_id = unsafe {
            (self.api.g_object_set_data_full)(
                web.ptr(),
                DESTROY_DATA.as_ptr(),
                data.cast(),
                Some(drop_destroy_data),
            );
            (self.api.g_timeout_add)(150, on_destroy_timeout, data.cast())
        };
        self.destroying.insert(
            destroy_id,
            DestroyingView {
                api: self.api,
                web,
                _context: context,
                emitter,
                wake,
                last_snapshot,
                timeout_id,
            },
        );
        let worker = self.worker.clone();
        // SAFETY: `web_ptr` stays owned by `self.destroying` until `finish_destroy`.
        unsafe {
            session::eval_js(self.api, web_ptr, session::CAPTURE_JS, move |snap| {
                worker.send(Request::DestroySnapshot(destroy_id, snap));
            });
        }
    }

    fn finish_destroy(&mut self, destroy_id: u64, snap: Option<String>) {
        let Some(entry) = self.destroying.remove(&destroy_id) else {
            return;
        };
        let snapshot = snap.or_else(|| entry.last_snapshot.clone());
        // SAFETY: `entry.web` is live until `entry` drops at the end of this function.
        if let Some(blob) =
            unsafe { session::capture(self.api, entry.web.ptr(), snapshot.as_deref()) }
        {
            entry.emitter.emit("session", HostValue::Str(blob));
            entry.wake.frame();
        }
    }

    fn set_visible(&mut self, id: u64, visible: bool) {
        match self.pages.get_mut(&id) {
            Some(PageState::Live(page)) => page.visible(visible),
            Some(PageState::Sleeping(_)) if visible => {
                let Some(PageState::Sleeping(sleeping)) = self.pages.remove(&id) else {
                    return;
                };
                let init = NewPage {
                    subsurface: sleeping.subsurface.clone(),
                    gpu: Arc::clone(&sleeping.gpu),
                    texture: sleeping.texture.clone(),
                    emitter: sleeping.emitter.clone(),
                    wake: sleeping.wake.clone(),
                    url: sleeping.url.clone(),
                    session: sleeping.last_session.clone(),
                    awake: true,
                    zoom: sleeping.zoom,
                    error_page: sleeping.error_page,
                    size: sleeping.size,
                    scale: sleeping.scale,
                };
                match self.make_page(id, init) {
                    Ok(page) => {
                        self.pages.insert(id, PageState::Live(Box::new(page)));
                    }
                    Err(error) => {
                        self.pages.insert(id, PageState::Sleeping(sleeping));
                        if self.reported.insert(error.to_string()) {
                            eprintln!("byard: {error}");
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn handle_pressure(&mut self, level: MemoryPressure) {
        match level {
            MemoryPressure::Moderate => {
                let awake_contexts: HashSet<usize> = self
                    .pages
                    .values()
                    .filter_map(|state| match state {
                        PageState::Live(page) if page.visible => Some(page.context.ptr() as usize),
                        _ => None,
                    })
                    .collect();
                for state in self.pages.values_mut() {
                    let PageState::Live(page) = state else {
                        continue;
                    };
                    if page.visible {
                        continue;
                    }
                    page.frames.drop_last_frame();
                    let ctx_addr = page.context.ptr() as usize;
                    if !page.caches_trimmed && !awake_contexts.contains(&ctx_addr) {
                        // SAFETY: `page.context` is live on the WPE thread.
                        unsafe {
                            (self.api.webkit_web_context_set_cache_model)(
                                page.context.ptr(),
                                WEBKIT_CACHE_MODEL_DOCUMENT_VIEWER,
                            );
                        }
                        page.caches_trimmed = true;
                    }
                }
            }
            MemoryPressure::Critical => {
                let hidden_ids: Vec<u64> = self
                    .pages
                    .iter()
                    .filter_map(|(&id, state)| match state {
                        PageState::Live(page) if !page.visible => Some(id),
                        _ => None,
                    })
                    .collect();
                for id in hidden_ids {
                    self.sleep_page(id, false);
                }
            }
        }
    }

    fn handle_process_terminated(&mut self, id: u64) {
        if matches!(self.pages.get(&id), Some(PageState::Live(_))) {
            self.sleep_page(id, true);
        }
    }

    fn sleep_page(&mut self, id: u64, crashed: bool) {
        let Some(PageState::Live(mut page)) = self.pages.remove(&id) else {
            return;
        };
        let last_session = page.emit_session().or_else(|| page.last_session.take());
        page.frames.drop_last_frame();
        let emitter = page.emitter.clone();
        let wake = page.wake.clone();
        let sleeping = SleepingPage {
            subsurface: page.subsurface.clone(),
            gpu: Arc::clone(&page.gpu),
            texture: page.texture.clone(),
            emitter: emitter.clone(),
            wake: wake.clone(),
            url: page.url.clone(),
            size: page.size,
            scale: page.scale,
            zoom: page.zoom,
            error_page: page.webkit_error_page(),
            last_session,
        };
        self.pages.insert(id, PageState::Sleeping(sleeping));
        emitter.emit("slept", HostValue::Unit);
        wake.frame();

        if crashed {
            // The web process already exited; drop the dead view immediately.
            return;
        }

        // Only end the web process when no other view shares this context
        // (including adopted popups and pending unadopted popups).
        let context_shared = Rc::strong_count(&page.context) > 1;
        if context_shared {
            return;
        }

        // Disarm `WebKitPage` callbacks and transfer ownership of `web` and
        // `context` into `ClosingView` so `try_close` + 1 s fallback can run.
        page.disconnect_signals();
        // SAFETY: clearing `VIEW_DATA` detaches `Frames` before `page` drops.
        unsafe { (self.api.g_object_set_data_full)(page.view, VIEW_DATA.as_ptr(), NULL, None) };
        let web_ptr = page.web.ptr();
        // SAFETY: retain a reference to `web` and `context` for `ClosingView`
        // while `page` drops.
        let Some(web) = (unsafe { Object::retain(self.api, web_ptr) }) else {
            return;
        };
        let context = Rc::clone(&page.context);
        drop(page);

        let close_id = self.next_close_id;
        self.next_close_id = self.next_close_id.wrapping_add(1);
        let data = Box::into_raw(Box::new(CloseContext {
            worker: self.worker.clone(),
            close_id,
        }));
        // SAFETY: `web` is live on the WPE thread; `CLOSE_DATA` frees `data`
        // when `ClosingView` drops or `web` finalizes.
        unsafe {
            (self.api.g_object_set_data_full)(
                web.ptr(),
                CLOSE_DATA.as_ptr(),
                data.cast(),
                Some(drop_close_data),
            );
            let close_signal = (self.api.g_signal_connect_data)(
                web.ptr(),
                c"close".as_ptr(),
                on_close_ready as GCallback,
                data.cast(),
                None,
                0,
            );
            let timeout_id = (self.api.g_timeout_add)(1000, on_close_timeout, data.cast());
            self.closing.insert(
                close_id,
                ClosingView {
                    api: self.api,
                    web,
                    _context: context,
                    close_signal,
                    timeout_id,
                },
            );
            (self.api.webkit_web_view_try_close)(web_ptr);
        }
    }

    fn make_page(&mut self, id: u64, init: NewPage) -> Result<WebKitPage, PlatformViewError> {
        if self.platform.is_none() {
            self.platform = Some(WebKitPlatform::new(self.api, Arc::clone(&init.gpu))?);
        }
        let Some(platform) = &self.platform else {
            return Err(PlatformViewError::Failed("ByardDisplay unavailable".into()));
        };
        if platform.gpu.primary_node != init.gpu.primary_node
            || platform.gpu.render_node != init.gpu.render_node
        {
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
    session: Object,
}

impl WebKitPlatform {
    fn new(api: &'static Api, gpu: Arc<DmaBufSupport>) -> Result<Self, PlatformViewError> {
        let display = platform::make_display(api, &gpu)?;
        // Apply memory pressure settings before creating the shared network
        // session so its network process starts with them enabled and never
        // sets a kill threshold.
        if let Some(settings) = pressure::MemoryPressureSettings::new(api) {
            // SAFETY: `settings.ptr()` is valid for this call on the WPE thread.
            unsafe { (api.webkit_network_session_set_memory_pressure_settings)(settings.ptr()) };
        }
        // SAFETY: returns a full GObject reference on the WPE thread.
        let session =
            unsafe { Object::from_full(api, (api.webkit_network_session_new_ephemeral)()) }
                .ok_or_else(|| {
                    PlatformViewError::Failed(
                        "WPE WebKit could not create a network session".into(),
                    )
                })?;
        downloads::install(api, session.ptr());
        // SAFETY: `session` is a live ephemeral network session on the WPE thread.
        unsafe {
            let manager = (api.webkit_network_session_get_website_data_manager)(session.ptr());
            if !manager.is_null() {
                (api.webkit_website_data_manager_set_favicons_enabled)(manager, 1);
            }
        }
        Ok(Self {
            gpu,
            display,
            session,
        })
    }

    fn new_context(api: &'static Api) -> Result<Rc<Object>, PlatformViewError> {
        let settings = pressure::MemoryPressureSettings::new(api).ok_or_else(|| {
            PlatformViewError::Failed("WPE WebKit could not create pressure settings".into())
        })?;
        // SAFETY: `webkit_web_context_get_type` accepts the construct-only
        // `memory-pressure-settings` property and copies the boxed struct.
        let context = unsafe {
            Object::from_full(
                api,
                (api.g_object_new)(
                    (api.webkit_web_context_get_type)(),
                    c"memory-pressure-settings".as_ptr(),
                    settings.ptr(),
                    NULL,
                ),
            )
        }
        .ok_or_else(|| PlatformViewError::Failed("WPE WebKit could not create a context".into()))?;
        // SAFETY: `context` is a live WebKitWebContext on the WPE thread.
        unsafe {
            (api.webkit_web_context_set_cache_model)(context.ptr(), WEBKIT_CACHE_MODEL_WEB_BROWSER);
        }
        Ok(Rc::new(context))
    }
}

struct WebKitPage {
    api: &'static Api,
    id: u64,
    context: Rc<Object>,
    web: Object,
    view: Ptr,
    frames: Box<Frames>,
    visible: bool,
    has_loaded: bool,
    restored_uri: Option<String>,
    caches_trimmed: bool,
    last_snapshot: Option<String>,
    pending_snapshot: Option<String>,
    last_session: Option<String>,
    url: String,
    size: PhysicalSize,
    scale: f64,
    zoom: f64,
    emitter: PlatformEmitter,
    wake: Wake,
    subsurface: Option<byard_core::render::PlatformSubsurface>,
    gpu: Arc<DmaBufSupport>,
    texture: PlatformTexture,
    signals: Vec<libc::c_ulong>,
    find_signals: Vec<libc::c_ulong>,
}

struct PageAttach {
    id: u64,
    worker: Worker,
    subsurface: Option<byard_core::render::PlatformSubsurface>,
    gpu: Arc<DmaBufSupport>,
    texture: PlatformTexture,
    emitter: PlatformEmitter,
    wake: Wake,
    size: PhysicalSize,
    scale: f64,
    awake: bool,
    zoom: f64,
    error_page: bool,
}

// WPEEventType and WPEInputSource in WPEEvent.h.
const POINTER_DOWN: libc::c_uint = 1;
const POINTER_UP: libc::c_uint = 2;
const POINTER_MOVE: libc::c_uint = 3;
const KEY_DOWN: libc::c_uint = 7;
const KEY_UP: libc::c_uint = 8;
const MOUSE: libc::c_uint = 0;
const KEYBOARD: libc::c_uint = 2;
const TOUCHSCREEN: libc::c_uint = 3;

impl WebKitPage {
    fn webkit_error_page(&self) -> bool {
        browser::webkit_error_page(self.api, self.web.ptr())
    }

    fn new(
        api: &'static Api,
        platform: &WebKitPlatform,
        id: u64,
        worker: Worker,
        init: NewPage,
    ) -> Result<Self, PlatformViewError> {
        let child = if init.url.is_empty() || init.session.is_some() {
            None
        } else {
            browser::take_child(&init.url)
        };
        let (web, context, adopted) = if let Some((child, context)) = child {
            (child, context, true)
        } else {
            let context = WebKitPlatform::new_context(api)?;
            // SAFETY: constructs the WebKitWebView with our display, context, and session.
            let web = unsafe {
                Object::from_full(
                    api,
                    (api.g_object_new)(
                        (api.webkit_web_view_get_type)(),
                        c"display".as_ptr(),
                        platform.display.ptr(),
                        c"web-context".as_ptr(),
                        context.ptr(),
                        c"network-session".as_ptr(),
                        platform.session.ptr(),
                        NULL,
                    ),
                )
            }
            .ok_or_else(|| {
                PlatformViewError::Failed("WPE WebKit could not create a page".into())
            })?;
            (web, context, false)
        };
        Self::attach(
            api,
            platform,
            PageAttach {
                id,
                worker,
                subsurface: init.subsurface,
                gpu: init.gpu,
                texture: init.texture,
                emitter: init.emitter,
                wake: init.wake,
                size: init.size,
                scale: init.scale,
                awake: init.awake,
                zoom: init.zoom,
                error_page: init.error_page,
            },
            web,
            context,
            adopted,
            init.session.as_deref(),
            &init.url,
        )
    }

    fn adopt(
        api: &'static Api,
        platform: &WebKitPlatform,
        existing: &Self,
        web: Object,
        context: Rc<Object>,
        url: &str,
    ) -> Result<Self, PlatformViewError> {
        Self::attach(
            api,
            platform,
            PageAttach {
                id: existing.id,
                worker: existing.frames.worker(),
                subsurface: existing.subsurface.clone(),
                gpu: Arc::clone(&existing.gpu),
                texture: existing.texture.clone(),
                emitter: existing.emitter.clone(),
                wake: existing.wake.clone(),
                size: existing.size,
                scale: existing.scale,
                awake: existing.visible,
                zoom: existing.zoom,
                error_page: existing.webkit_error_page(),
            },
            web,
            context,
            true,
            None,
            url,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "constructs and attaches either a fresh or adopted WebKitWebView"
    )]
    fn attach(
        api: &'static Api,
        platform: &WebKitPlatform,
        config: PageAttach,
        web: Object,
        context: Rc<Object>,
        adopted: bool,
        session: Option<&str>,
        url: &str,
    ) -> Result<Self, PlatformViewError> {
        let mut frames = Box::new(Frames::new(
            config.id,
            config.worker.clone(),
            config.texture.clone(),
            config.wake.clone(),
            config.subsurface.clone(),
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
                PAGE_EVENTS_DATA.as_ptr(),
                Box::into_raw(Box::new(PageEvents {
                    page_id: config.id,
                    context: Rc::downgrade(&context),
                    worker: config.worker,
                    emitter: config.emitter.clone(),
                    wake: config.wake.clone(),
                }))
                .cast(),
                Some(drop_emitter),
            );
            let mut signals = connect_page_signals(api, web.ptr());
            let (browser_signals, find_signals) = browser::install(api, web.ptr());
            signals.extend(browser_signals);
            ensure_toplevel(api, platform.display.ptr(), view)?;
            let mut page = Self {
                api,
                id: config.id,
                context,
                web,
                view,
                frames,
                visible: false,
                has_loaded: adopted,
                restored_uri: None,
                caches_trimmed: false,
                last_snapshot: None,
                pending_snapshot: None,
                last_session: session.map(str::to_owned),
                url: url.to_owned(),
                size: config.size,
                scale: config.scale,
                zoom: config.zoom,
                emitter: config.emitter,
                wake: config.wake,
                subsurface: config.subsurface,
                gpu: config.gpu,
                texture: config.texture,
                signals,
                find_signals,
            };
            ime::connect(&page, page.emitter.clone(), page.wake.clone());
            page.resize(page.size, page.scale);
            page.apply_visible(config.awake);
            if page.zoom.is_finite() && page.zoom > 0.0 && (page.zoom - 1.0).abs() > f64::EPSILON {
                page.command(PageCommand::Zoom(page.zoom));
            }
            page.command(PageCommand::ErrorPage(config.error_page));
            if adopted {
                navigated(page.web.ptr(), NULL, NULL);
                title(page.web.ptr(), NULL, NULL);
                progress(page.web.ptr(), NULL, NULL);
                icons::changed(page.web.ptr(), NULL, NULL);
                browser::emit_security(page.web.ptr());
                if (api.webkit_web_view_get_estimated_load_progress)(page.web.ptr()) >= 1.0 {
                    page.emit_session();
                }
            } else {
                if let Some(blob) = session {
                    page.restore_session(blob);
                }
                page.load(url);
            }
            Ok(page)
        }
    }

    fn restore_session(&mut self, blob: &str) {
        if blob.is_empty() {
            return;
        }
        self.last_session = Some(blob.to_string());
        if self.has_loaded {
            return;
        }
        // SAFETY: `self.web` is live on the WPE thread before its first load.
        if let Some((uri, snapshot)) = unsafe { session::restore(self.api, self.web.ptr(), blob) } {
            self.restored_uri = Some(uri);
            self.pending_snapshot = snapshot;
            self.has_loaded = true;
        }
    }

    fn load(&mut self, url: &str) {
        if url.is_empty() {
            return;
        }
        if let Some(restored) = self.restored_uri.as_deref()
            && urls_match(restored, url)
        {
            return;
        }
        let Ok(uri) = CString::new(url) else { return };
        // SAFETY: the view is live; the borrowed current URI remains valid
        // until the next operation on the WPE thread.
        unsafe {
            let current = (self.api.webkit_web_view_get_uri)(self.web.ptr());
            if current.is_null() || CStr::from_ptr(current) != uri.as_c_str() {
                self.restored_uri = None;
                self.has_loaded = true;
                (self.api.webkit_web_view_load_uri)(self.web.ptr(), uri.as_ptr());
            }
        }
    }

    fn command(&self, command: PageCommand) {
        browser::command(self.api, self.web.ptr(), command);
    }

    fn resize(&mut self, size: PhysicalSize, scale: f64) {
        self.size = size;
        self.scale = scale;
        // SAFETY: the page and its toplevel are tied to this WPE thread.
        unsafe { resize_view(self.api, self.view, size, scale) };
    }

    fn on_load_finished(&mut self) {
        self.restored_uri = None;
        if let Some(snapshot) = self.pending_snapshot.take() {
            let script = session::restore_js(&snapshot);
            // SAFETY: `self.web` is live on the WPE thread.
            unsafe { session::eval_js(self.api, self.web.ptr(), &script, |_| {}) };
            self.last_snapshot = Some(snapshot);
        }
        self.emit_session();
    }

    fn visible(&mut self, visible: bool) {
        if self.visible == visible {
            return;
        }
        if self.visible && !visible {
            let id = self.id;
            let worker = self.frames.worker();
            // SAFETY: `self.web` is live on the WPE thread.
            unsafe {
                session::eval_js(self.api, self.web.ptr(), session::CAPTURE_JS, move |snap| {
                    worker.send(Request::SnapshotForHide(id, snap));
                });
            }
        } else if !self.visible && visible {
            self.frames.allow_frames();
            if self.caches_trimmed {
                // SAFETY: `self.context` is live on the WPE thread.
                unsafe {
                    (self.api.webkit_web_context_set_cache_model)(
                        self.context.ptr(),
                        WEBKIT_CACHE_MODEL_WEB_BROWSER,
                    );
                }
                self.caches_trimmed = false;
            }
        }
        self.apply_visible(visible);
    }

    /// Gives the page one event, made in WPE's terms (RFC-0075 §4).
    fn input(&self, input: PageInput) {
        let api = self.api;
        let view = self.view;
        // SAFETY: the view is live on this WPE thread; each constructor
        // returns a new event that `wpe_view_event` does not keep a
        // reference to beyond the call, so it is released here.
        unsafe {
            let event = self.make_event(input);
            if event.is_null() {
                return;
            }
            (api.wpe_view_event)(view, event);
            (api.wpe_event_unref)(event);
        }
    }

    fn make_event(&self, input: PageInput) -> Ptr {
        let api = self.api;
        let view = self.view;
        // SAFETY: all constructors borrow the page's live view.
        unsafe {
            match input {
                PageInput::Touch {
                    phase,
                    sequence,
                    x,
                    y,
                    modifiers,
                    time,
                } => (api.wpe_event_touch_new)(
                    phase,
                    view,
                    TOUCHSCREEN,
                    time,
                    modifiers,
                    sequence,
                    x,
                    y,
                ),
                PageInput::Button {
                    press,
                    x,
                    y,
                    button,
                    clicks,
                    modifiers,
                    time,
                } => (api.wpe_event_pointer_button_new)(
                    if press { POINTER_DOWN } else { POINTER_UP },
                    view,
                    MOUSE,
                    time,
                    modifiers,
                    button,
                    x,
                    y,
                    clicks,
                ),
                PageInput::Move {
                    x,
                    y,
                    modifiers,
                    time,
                } => (api.wpe_event_pointer_move_new)(
                    POINTER_MOVE,
                    view,
                    MOUSE,
                    time,
                    modifiers,
                    x,
                    y,
                    0.0,
                    0.0,
                ),
                PageInput::Scroll {
                    x,
                    y,
                    dx,
                    dy,
                    precise,
                    modifiers,
                    time,
                } => (api.wpe_event_scroll_new)(
                    view,
                    MOUSE,
                    time,
                    modifiers,
                    dx,
                    dy,
                    libc::c_int::from(precise),
                    0,
                    x,
                    y,
                ),
                PageInput::Key {
                    press,
                    keyval,
                    modifiers,
                    time,
                } => (api.wpe_event_keyboard_new)(
                    if press { KEY_DOWN } else { KEY_UP },
                    view,
                    KEYBOARD,
                    time,
                    modifiers,
                    0,
                    keyval,
                ),
            }
        }
    }

    fn focus(&self, focused: bool) {
        // SAFETY: the view is live on this WPE thread.
        unsafe {
            if focused {
                (self.api.wpe_view_focus_in)(self.view);
            } else {
                (self.api.wpe_view_focus_out)(self.view);
            }
        }
    }

    fn apply_visible(&mut self, visible: bool) {
        self.visible = visible;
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

    fn capture_session(&mut self) -> Option<String> {
        // SAFETY: `self.web` is live on the WPE thread.
        let captured =
            unsafe { session::capture(self.api, self.web.ptr(), self.last_snapshot.as_deref()) };
        if let Some(blob) = &captured {
            self.last_session = Some(blob.clone());
        }
        captured
    }

    fn emit_session(&mut self) -> Option<String> {
        let blob = self.capture_session()?;
        self.emitter.emit("session", HostValue::Str(blob.clone()));
        self.wake.frame();
        Some(blob)
    }

    fn disconnect_signals(&mut self) {
        for handler in self.signals.drain(..) {
            // SAFETY: each signal id was connected on `self.web` on this thread.
            unsafe { (self.api.g_signal_handler_disconnect)(self.web.ptr(), handler) };
        }
        // SAFETY: `self.web` is live on the WPE thread.
        let find = unsafe { (self.api.webkit_web_view_get_find_controller)(self.web.ptr()) };
        if !find.is_null() {
            for handler in self.find_signals.drain(..) {
                // SAFETY: each signal id was connected on `find` on this thread.
                unsafe { (self.api.g_signal_handler_disconnect)(find, handler) };
            }
        }
        // SAFETY: clears `PAGE_EVENTS_DATA` on this thread so late callbacks do nothing.
        unsafe {
            (self.api.g_object_set_data_full)(
                self.web.ptr(),
                PAGE_EVENTS_DATA.as_ptr(),
                NULL,
                None,
            );
        }
    }
}

impl Drop for WebKitPage {
    fn drop(&mut self) {
        self.disconnect_signals();
        ime::disconnect(self);
        // SAFETY: remove the borrow of Frames before releasing the WebKit view.
        unsafe { (self.api.g_object_set_data_full)(self.view, VIEW_DATA.as_ptr(), NULL, None) };
    }
}

unsafe fn connect_page_signals(api: &Api, web: Ptr) -> Vec<libc::c_ulong> {
    let mut signals = Vec::with_capacity(5);
    for (signal, callback) in [
        (c"notify::title", title as GCallback),
        (c"notify::estimated-load-progress", progress as GCallback),
        (c"notify::uri", navigated as GCallback),
        (c"load-changed", load_changed as GCallback),
        (
            c"web-process-terminated",
            web_process_terminated as GCallback,
        ),
    ] {
        // SAFETY: `web` is a live WebKitWebView on the WPE thread.
        let handler =
            unsafe { (api.g_signal_connect_data)(web, signal.as_ptr(), callback, NULL, None, 0) };
        if handler != 0 {
            signals.push(handler);
        }
    }
    signals
}

unsafe fn ensure_toplevel(
    api: &'static Api,
    display: Ptr,
    view: Ptr,
) -> Result<(), PlatformViewError> {
    // SAFETY: caller ensures `display` and `view` are live on the WPE thread.
    unsafe {
        if (api.wpe_view_get_toplevel)(view).is_null() {
            let toplevel = Object::from_full(api, (api.wpe_display_create_toplevel)(display, 1))
                .ok_or_else(|| {
                    PlatformViewError::Failed("WPE WebKit could not create a toplevel".into())
                })?;
            (api.wpe_view_set_toplevel)(view, toplevel.ptr());
            // Keep the toplevel active without creating an OS window.
            (api.wpe_toplevel_state_changed)(toplevel.ptr(), 1 << 2);
        }
    }
    Ok(())
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "WPE takes whole logical pixels"
)]
unsafe fn resize_view(api: &Api, view: Ptr, size: PhysicalSize, scale: f64) {
    let scale = scale.max(f64::EPSILON);
    let to_logical = |px| (f64::from(px) / scale).round().max(1.0) as libc::c_int;
    let (width, height) = (to_logical(size.width), to_logical(size.height));
    // SAFETY: caller ensures `view` and its toplevel are live on the WPE thread.
    unsafe {
        let toplevel = (api.wpe_view_get_toplevel)(view);
        if !toplevel.is_null() {
            (api.wpe_toplevel_scale_changed)(toplevel, scale);
            (api.wpe_toplevel_resized)(toplevel, width, height);
        }
        (api.wpe_view_resized)(view, width, height);
    }
}

fn urls_match(a: &str, b: &str) -> bool {
    a == b || a.trim_end_matches('/') == b.trim_end_matches('/')
}

struct PageEvents {
    page_id: u64,
    context: Weak<Object>,
    worker: Worker,
    emitter: PlatformEmitter,
    wake: Wake,
}

unsafe extern "C" fn drop_emitter(ptr: Ptr) {
    // SAFETY: this is the unique Box attached to the WebKit view.
    drop(unsafe { Box::from_raw(ptr.cast::<PageEvents>()) });
}

struct CloseContext {
    worker: Worker,
    close_id: u64,
}

unsafe extern "C" fn drop_close_data(ptr: Ptr) {
    // SAFETY: this is the unique Box attached to the closing WebKit view.
    drop(unsafe { Box::from_raw(ptr.cast::<CloseContext>()) });
}

unsafe extern "C" fn on_close_ready(_web: Ptr, data: Ptr) {
    // SAFETY: `data` stays valid while `CLOSE_DATA` is attached to `web`.
    if let Some(ctx) = unsafe { data.cast::<CloseContext>().as_ref() } {
        ctx.worker.send(Request::CloseReady(ctx.close_id));
    }
}

unsafe extern "C" fn on_close_timeout(data: Ptr) -> libc::c_int {
    // SAFETY: `data` stays valid until the timeout is removed when `ClosingView` drops.
    if let Some(ctx) = unsafe { data.cast::<CloseContext>().as_ref() } {
        ctx.worker.send(Request::CloseTimeout(ctx.close_id));
    }
    0
}

struct DestroyContext {
    worker: Worker,
    destroy_id: u64,
}

unsafe extern "C" fn drop_destroy_data(ptr: Ptr) {
    // SAFETY: this is the unique Box attached to the destroying WebKit view.
    drop(unsafe { Box::from_raw(ptr.cast::<DestroyContext>()) });
}

unsafe extern "C" fn on_destroy_timeout(data: Ptr) -> libc::c_int {
    // SAFETY: `data` stays valid until the timeout is removed when `DestroyingView` drops.
    if let Some(ctx) = unsafe { data.cast::<DestroyContext>().as_ref() } {
        ctx.worker.send(Request::DestroyTimeout(ctx.destroy_id));
    }
    0
}

fn page_events(api: &Api, web: Ptr) -> Option<&PageEvents> {
    // SAFETY: `web` is a live WebKitWebView on the WPE thread.
    let ptr = unsafe { (api.g_object_get_data)(web, PAGE_EVENTS_DATA.as_ptr()) };
    // SAFETY: `PAGE_EVENTS_DATA` holds a `PageEvents` boxed for `web`'s lifetime.
    unsafe { ptr.cast::<PageEvents>().as_ref() }
}

fn emit(web: Ptr, event: &str, value: impl FnOnce(&Api) -> Option<HostValue>) {
    let Ok(api) = api() else { return };
    if web.is_null() {
        return;
    }
    if let Some(events) = page_events(api, web)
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
        // SAFETY: `web` is a live WebKitWebView on the WPE thread.
        web_string(unsafe { (api.webkit_web_view_get_title)(web) })
    });
}

unsafe extern "C" fn progress(web: Ptr, _spec: Ptr, _data: Ptr) {
    emit(web, "progress", |api| {
        // SAFETY: `web` is a live WebKitWebView on the WPE thread.
        Some(HostValue::Float(unsafe {
            (api.webkit_web_view_get_estimated_load_progress)(web)
        }))
    });
}

unsafe extern "C" fn navigated(web: Ptr, _spec: Ptr, _data: Ptr) {
    emit(web, "navigated", |api| {
        // SAFETY: `web` is a live WebKitWebView on the WPE thread.
        web_string(unsafe { (api.webkit_web_view_get_uri)(web) })
    });
}

unsafe extern "C" fn load_changed(web: Ptr, load_event: libc::c_uint, _data: Ptr) {
    if load_event == WEBKIT_LOAD_COMMITTED {
        browser::emit_security(web);
    }
    if load_event != WEBKIT_LOAD_FINISHED {
        return;
    }
    let Ok(api) = api() else { return };
    let Some(events) = page_events(api, web) else {
        return;
    };
    events.worker.send(Request::LoadFinished(events.page_id));
}

unsafe extern "C" fn web_process_terminated(web: Ptr, _reason: libc::c_uint, _data: Ptr) {
    let Ok(api) = api() else { return };
    let Some(events) = page_events(api, web) else {
        return;
    };
    events
        .worker
        .send(Request::ProcessTerminated(events.page_id));
}
