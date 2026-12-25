//! A program on a canvas: the engine, the logic loop, and the one animation
//! frame that turns both (RFC-0082 §1).
//!
//! Nothing here runs unless something asked for it. An event, a timer or an
//! answer from the network queues work in the relay, the relay calls the
//! page's waker, and the waker asks the browser for one animation frame. That
//! frame steps the logic, draws what it published, and asks for another only
//! while the program moves.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use byard_core::raw_window_handle::{DisplayHandle, HandleError, HasDisplayHandle};
use byard_core::relay::{LogicLoop, Pace};
use byard_core::time::{Duration, Instant};
use byard_core::{
    CursorIcon, Engine, EventKind, InputEvent, InputPayload, KeyModifiers, SurfaceId,
    SurfaceVisibility,
};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::{Closure, JsError, JsValue, wasm_bindgen};
use web_sys::{
    Document, HtmlCanvasElement, HtmlElement, ResizeObserver, ResizeObserverEntry,
    ResizeObserverSize, WebGl2RenderingContext, Window,
};

use crate::bundle::Bundle;
use crate::cursor;
use crate::field::{Field, Held};
use crate::input::{self, Input};
use crate::listen::Listener;
use crate::mirror::Mirror;
use crate::program::{Program, Size};

mod hear;

/// What this module draws through. The page loads the one that fits its
/// browser (`byard.js`).
const BACKEND: wgpu::Backends = if cfg!(feature = "webgl") {
    wgpu::Backends::GL
} else {
    wgpu::Backends::BROWSER_WEBGPU
};

/// The display every canvas is on, which WebGL2 is asked for by name.
#[derive(Debug)]
struct Browser;

impl HasDisplayHandle for Browser {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::web())
    }
}

/// How often, at most, the mirror follows a program that keeps moving.
const MIRROR_PACE: Duration = Duration::from_millis(250);

thread_local! {
    /// The programs of this page, by number. A waker has to be `Send`, and a
    /// number is.
    static PAGES: RefCell<BTreeMap<u32, Rc<Page>>> = const { RefCell::new(BTreeMap::new()) };
    /// The number of the next program.
    static NEXT: Cell<u32> = const { Cell::new(0) };
}

/// The page program `id` runs in, if it still does.
fn page(id: u32) -> Option<Rc<Page>> {
    PAGES.with(|pages| pages.try_borrow().ok()?.get(&id).map(Rc::clone))
}

/// A running program, as the page's JavaScript holds it.
#[wasm_bindgen]
#[derive(Debug)]
pub struct App {
    id: u32,
}

#[wasm_bindgen]
impl App {
    /// Ends the program and gives back what it held: its listeners, its
    /// timers and its memory on the GPU. The canvas is left as it is.
    pub fn stop(self) {
        if let Some(page) = page(self.id) {
            page.end();
        }
    }

    /// Goes on with the program in `bundle`, as `byard dev` does when a file
    /// is saved: what the views keep stays where their variables did. The
    /// theme and the fonts stay those it started with.
    ///
    /// # Errors
    ///
    /// When the bundle is not one this module can run.
    #[cfg(feature = "playground")]
    pub fn replace(&self, bundle: &[u8]) -> Result<(), JsError> {
        let bundle = Bundle::from_bytes(bundle)?;
        let Some(page) = page(self.id) else {
            return Ok(());
        };
        if let Ok(mut running) = page.running.try_borrow_mut()
            && let Some(running) = running.as_mut()
        {
            running.logic.runtime_mut().replace(bundle);
        }
        page.step_due.set(true);
        page.ask();
        Ok(())
    }

    /// Draws the program light or dark, for a page with a switch of its own,
    /// or as the system is again when `dark` says nothing.
    pub fn scheme(&self, dark: Option<bool>) {
        if let Some(page) = page(self.id) {
            page.asked.set(dark);
            page.scheme(page.system_is_dark());
        }
    }
}

/// Runs the program in `bundle` on `canvas`. `assets` is the address its
/// other files are served under. `lost` is called if the browser takes the
/// graphics device back, after which the program is over.
///
/// # Errors
///
/// When the bundle is not one this module can run, or the browser can draw
/// with neither WebGPU nor, in a module built with it, WebGL2.
#[wasm_bindgen]
pub async fn start(
    canvas: HtmlCanvasElement,
    bundle: Vec<u8>,
    assets: String,
    lost: js_sys::Function,
) -> Result<App, JsError> {
    report_panics();
    let program = Bundle::from_bytes(&bundle)?;
    drop(bundle);
    let window = web_sys::window().ok_or_else(|| JsError::new("there is no window"))?;
    let document = window
        .document()
        .ok_or_else(|| JsError::new("there is no document"))?;
    byard_core::keyboard::set_mac(input::is_mac(&window));
    byard_core::text::set_page_fonts(program.faces().map(|face| Arc::new(Arc::clone(face)) as _));

    let id = NEXT.with(|next| next.replace(next.get() + 1));
    let scale = window.device_pixel_ratio();
    let (width, height) = physical_size(&canvas, scale);
    canvas.set_width(width);
    canvas.set_height(height);

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: BACKEND,
        ..wgpu::InstanceDescriptor::new_with_display_handle(Box::new(Browser))
    });
    let surface = instance
        .create_surface(wgpu::SurfaceTarget::Canvas(HtmlCanvasElement::clone(
            &canvas,
        )))
        .map_err(|e| {
            byard_core::tell!("byard: {e}");
            JsError::new("This browser cannot draw this page: it has neither WebGPU nor WebGL2.")
        })?;
    let mut engine = Engine::init(&instance, surface, width, height, scale).await?;
    let (drawn, drawn_fields) = crossbeam_channel::unbounded();
    engine.set_vector_ack_sender(drawn);
    engine.set_frame_waker(Arc::new(move || {
        if let Some(page) = page(id) {
            page.draw_due.set(true);
            page.ask();
        }
    }));

    let mut registry = byard_core::cap::default_registry(&program.id);
    byard_core::cap::configure_http(
        &mut registry,
        program.http.base_url.as_deref(),
        &program.http.hosts,
    );
    byard_core::cap::configure_system(&mut registry, &program.open_schemes);
    let size = Size::default();
    size.set(logical_size((width, height), scale));
    let clipboard = Held::default();
    let program = Program::new(
        program,
        engine.dispatcher(registry),
        drawn_fields,
        &assets,
        Rc::clone(&size),
        clipboard.clone(),
    );
    let logic = engine.logic_loop(
        Box::new(program),
        Arc::new(move || {
            if let Some(page) = page(id) {
                page.step_due.set(true);
                page.ask();
            }
        }),
    );

    // Nobody can say whether a screen reader is there.
    engine.set_access_active(true);

    let page = Rc::new(Page {
        id,
        context: webgl2(&canvas),
        on_turn: Closure::new(move || {
            if let Some(page) = page(id) {
                page.coming.set(None);
                page.turn();
            }
        }),
        field: Field::beside(&canvas, &document),
        mirror: RefCell::new(Mirror::over(&canvas, &document, id)),
        mirrored: Cell::new(None),
        window,
        document,
        canvas,
        lost,
        size,
        clipboard,
        running: RefCell::new(Some(Running { logic, engine })),
        input: RefCell::default(),
        cursor: Cell::new(CursorIcon::Default),
        asked: Cell::new(None),
        focus: Cell::default(),
        coming: Cell::new(None),
        step_due: Cell::new(true),
        draw_due: Cell::new(true),
        turning: Cell::new(false),
        heard: RefCell::default(),
        resized: RefCell::default(),
    });
    page.listen();
    PAGES.with(|pages| pages.borrow_mut().insert(id, Rc::clone(&page)));
    page.turn();
    Ok(App { id })
}

/// What the engine draws on `canvas` through, in a module that draws with
/// WebGL2.
fn webgl2(canvas: &HtmlCanvasElement) -> Option<WebGl2RenderingContext> {
    if !cfg!(feature = "webgl") {
        return None;
    }
    let context = canvas.get_context("webgl2").ok().flatten()?;
    context.dyn_into().ok()
}

/// Says what a panic said in the browser's console. In a page a panic ends
/// the module, and without this all there is to read is `unreachable`.
pub(crate) fn report_panics() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        std::panic::set_hook(Box::new(|info| {
            web_sys::console::error_1(&info.to_string().into());
        }));
    });
}

/// What runs. The loop first, so it is dropped before the engine it draws
/// through.
struct Running {
    logic: LogicLoop<Program>,
    engine: Engine,
}

struct Page {
    id: u32,
    window: Window,
    document: Document,
    canvas: HtmlCanvasElement,
    /// What it is drawn on through, in a module that draws with WebGL2.
    context: Option<WebGl2RenderingContext>,
    /// What is edited while a text field of the program is.
    field: Option<Field>,
    /// What a screen reader finds, and when it last changed.
    mirror: RefCell<Option<Mirror>>,
    mirrored: Cell<Option<Instant>>,
    lost: js_sys::Function,
    size: Size,
    clipboard: Held,
    /// Nothing once the program ended.
    running: RefCell<Option<Running>>,
    input: RefCell<Input>,
    cursor: Cell<CursorIcon>,
    /// The scheme the page asked for, over the system's.
    asked: Cell<Option<bool>>,
    focus: Cell<Focus>,
    /// What the browser calls for a turn, and the one asked for, if any.
    on_turn: Closure<dyn FnMut()>,
    coming: Cell<Option<Turn>>,
    /// Whether the logic has something to do.
    step_due: Cell<bool>,
    /// Whether a frame was published that is not on the canvas yet.
    draw_due: Cell<bool>,
    /// Whether a turn is being taken, which does what is due by itself.
    turning: Cell<bool>,
    heard: RefCell<Vec<Listener>>,
    resized: RefCell<Option<Resized>>,
}

/// A turn the browser was asked for, by the number it gave it.
#[derive(Clone, Copy)]
enum Turn {
    /// Before the next picture.
    Frame(i32),
    /// As soon as it lets a page nobody sees do anything: such a page draws
    /// no pictures, so it is given no frames.
    Unseen(i32),
}

/// Where the page's focus is, as far as the program goes.
#[derive(Clone, Copy, Default)]
struct Focus {
    place: Place,
    /// Whether it is being moved from here, so the events it makes say
    /// nothing new.
    moving: bool,
    /// Whether a finger is down. A phone shows its keyboard when the finger
    /// is lifted, or not at all.
    finger: bool,
    /// Whether it has been on the program since the page opened.
    been: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Place {
    /// On something else in the page.
    #[default]
    Elsewhere,
    /// Gone with the whole window, and back to where it was with it.
    Away,
    /// On the canvas or something that stands in for it.
    Here,
}

/// Watches the canvas's size, for as long as this is kept.
struct Resized {
    observer: ResizeObserver,
    _call: Closure<dyn FnMut(js_sys::Array)>,
}

impl Drop for Resized {
    fn drop(&mut self) {
        self.observer.disconnect();
    }
}

impl Page {
    /// Asks the browser for a turn, unless one is coming already.
    fn ask(&self) {
        if self.turning.get() || self.coming.get().is_some() {
            return;
        }
        let turn = self.on_turn.as_ref().unchecked_ref();
        let asked = if self.document.hidden() {
            self.window
                .set_timeout_with_callback(turn)
                .map(Turn::Unseen)
        } else {
            self.window.request_animation_frame(turn).map(Turn::Frame)
        };
        self.coming.set(asked.ok());
    }

    /// Takes back the turn that was asked for.
    fn unask(&self) {
        match self.coming.take() {
            Some(Turn::Frame(number)) => {
                let _ = self.window.cancel_animation_frame(number);
            }
            Some(Turn::Unseen(number)) => self.window.clear_timeout_with_handle(number),
            None => {}
        }
    }

    /// Steps the logic if it has something to do, draws if there is something
    /// new, and asks for another turn if the program still moves.
    fn turn(&self) {
        // The browser says that it took WebGL2 back a moment after it did, and
        // that is what ends the program (`hear_context`). Until then there is
        // nothing to draw on.
        if self.is_context_gone() {
            return;
        }
        self.turning.set(true);
        self.step(false);
        let lost = self.draw();
        self.turning.set(false);
        if lost {
            // Gone while it was drawn on: the same.
            if self.is_context_gone() {
                return;
            }
            self.end();
            let _ = self.lost.call0(&JsValue::NULL);
        } else if self.step_due.get() || self.draw_due.get() {
            self.ask();
        }
    }

    /// Whether the browser took WebGL2 back. It gives it back only after it
    /// said so.
    fn is_context_gone(&self) -> bool {
        self.context
            .as_ref()
            .is_some_and(WebGl2RenderingContext::is_context_lost)
    }

    /// Draws the last frame if it is not on the canvas yet. Returns whether
    /// there is no device to draw with any more.
    fn draw(&self) -> bool {
        let Ok(mut running) = self.running.try_borrow_mut() else {
            return false;
        };
        let Some(Running { engine, .. }) = running.as_mut() else {
            return false;
        };
        if !engine.is_device_lost()
            && self.draw_due.replace(false)
            && let Err(e) = engine.render_latest()
        {
            byard_core::tell!("byard: {e}");
        }
        // It may be lost by drawing, too.
        engine.is_device_lost()
    }

    /// Steps the logic if it has something to do. An event whose answer the
    /// browser waits for, whether a key was used, where the focus is now, is
    /// stepped at once; its picture waits for the frame, like any other.
    /// `pressed` says the user is pointing at the program, which gives it the
    /// page's focus.
    fn step(&self, pressed: bool) {
        let Ok(mut running) = self.running.try_borrow_mut() else {
            return;
        };
        let Some(Running { logic, engine }) = running.as_mut() else {
            return;
        };
        if self.step_due.replace(false) {
            let turning = self.turning.replace(true);
            let pace = logic.step();
            // A step that applied something says so, and may have left
            // nothing more to do, which is what is asked here: a second step
            // that finds nothing would be a frame laid out for no one.
            let moves = pace == Pace::Frame || logic.at_rest().is_none();
            self.turning.set(turning);
            if moves {
                self.step_due.set(true);
            }
            self.reflect(engine, moves);
        }
        self.settle_focus(engine, pressed);
        drop(running);
        if self.step_due.get() || self.draw_due.get() {
            self.ask();
        }
    }

    /// Shows in the page what the last step changed besides the picture.
    fn reflect(&self, engine: &Engine, moves: bool) {
        let cursor = engine.cursor();
        if self.cursor.replace(cursor) != cursor {
            let _ = self
                .canvas
                .style()
                .set_property("cursor", cursor::css(cursor));
        }
        if let (Some(field), Some(input)) = (&self.field, engine.text_input()) {
            field.follow(&self.canvas, input.caret);
        }
        let due = !moves
            || self
                .mirrored
                .get()
                .is_none_or(|last| last.elapsed() >= MIRROR_PACE);
        if due
            && let Some(mirror) = self.mirror.borrow_mut().as_mut()
            && let Some(frame) = engine.latest_frame()
            && let Some(tree) = frame.access()
            && mirror.update(tree)
        {
            mirror.fit(&self.canvas);
            self.mirrored.set(Some(Instant::now()));
        }
    }

    /// Puts the page's focus on what stands for the program's: the element
    /// that takes text, the one a screen reader knows it by, or the canvas.
    /// It never takes it from the rest of the page, unless the user `pressed`.
    fn settle_focus(&self, engine: &Engine, pressed: bool) {
        let focus = self.focus.get();
        if focus.finger || !(focus.place == Place::Here || pressed) {
            return;
        }
        let field = self
            .field
            .as_ref()
            .filter(|_| engine.text_input().is_some());
        let mirror = self.mirror.borrow();
        let stands: &HtmlElement = if let Some(field) = field {
            field.element()
        } else {
            let focused = engine
                .latest_frame()
                .and_then(|frame| frame.access().and_then(|tree| tree.focus));
            focused
                .and_then(|id| mirror.as_ref()?.element(id))
                .unwrap_or(&self.canvas)
        };
        let there = self
            .document
            .active_element()
            .is_some_and(|active| active.is_same_node(Some(stands)));
        if !there {
            self.move_focus(stands);
        }
    }

    /// Moves the page's focus to `element` without the program hearing that
    /// it went and came.
    fn move_focus(&self, element: &HtmlElement) {
        let focus = self.focus.get();
        self.focus.set(Focus {
            moving: true,
            ..focus
        });
        let options = web_sys::FocusOptions::new();
        options.set_prevent_scroll(true);
        let _ = element.focus_with_options(&options);
        self.focus.set(focus);
        self.focused(Place::Here);
    }

    /// Tells the program whether the page's focus is on it.
    fn focused(&self, place: Place) {
        let focus = self.focus.get();
        let here = place == Place::Here;
        self.focus.set(Focus {
            place,
            been: focus.been || here,
            ..focus
        });
        if (focus.place == Place::Here) != here {
            self.send([input::plain(
                EventKind::WindowFocus,
                Some(InputPayload::Bool(here)),
                KeyModifiers::default(),
            )]);
        }
    }

    /// Hands events to the program.
    fn send(&self, events: impl IntoIterator<Item = InputEvent>) {
        if let Ok(running) = self.running.try_borrow()
            && let Some(running) = running.as_ref()
        {
            for event in events {
                running.engine.push_input(event);
            }
        }
    }

    /// Fits the drawing to the canvas's new size, and draws it in the same
    /// frame: the browser has laid the page out and not painted it yet, so
    /// the old picture is never seen stretched.
    fn resize(&self, (width, height): (u32, u32)) {
        if width == 0 || height == 0 {
            return;
        }
        let scale = self.window.device_pixel_ratio();
        let logical = logical_size((width, height), scale);
        #[allow(clippy::float_cmp, reason = "the same number, not a close one")]
        let same = self.size.replace(logical) == logical
            && (self.canvas.width(), self.canvas.height()) == (width, height);
        if same {
            return;
        }
        if let Ok(mut running) = self.running.try_borrow_mut()
            && let Some(running) = running.as_mut()
        {
            running.engine.on_resize(width, height, scale);
        }
        if let Some(mirror) = self.mirror.borrow().as_ref() {
            mirror.fit(&self.canvas);
        }
        self.step_due.set(true);
        self.draw_due.set(true);
        self.turn();
    }

    /// Follows whether anyone can see the page (RFC-0072 §3).
    fn seen(&self) {
        let hidden = self.document.hidden();
        let Ok(mut running) = self.running.try_borrow_mut() else {
            return;
        };
        let Some(Running { engine, .. }) = running.as_mut() else {
            return;
        };
        // A tab out of sight shows nothing at all, not even small in a list
        // of windows, which is what a minimised window is.
        engine.set_surface_visibility(
            SurfaceId::MAIN,
            if hidden {
                SurfaceVisibility::Minimised
            } else {
                SurfaceVisibility::Visible
            },
        );
        let release = engine.next_visibility_deadline();
        drop(running);
        // The turn that was coming may be of the kind that does not come any
        // more.
        self.unask();
        self.step_due.set(true);
        self.draw_due.set(!hidden);
        self.ask();
        if let Some(at) = release {
            let id = self.id;
            wasm_bindgen_futures::spawn_local(async move {
                byard_core::task::sleep(at.saturating_duration_since(Instant::now())).await;
                if let Some(page) = page(id)
                    && let Ok(mut running) = page.running.try_borrow_mut()
                    && let Some(running) = running.as_mut()
                {
                    running.engine.release_hidden_surfaces(Instant::now());
                }
            });
        }
    }

    fn watch_size(&self, id: u32) {
        let call = Closure::<dyn FnMut(js_sys::Array)>::new(move |entries: js_sys::Array| {
            let Some(page) = page(id) else { return };
            let entry = entries.get(entries.length().saturating_sub(1));
            let entry: ResizeObserverEntry = entry.unchecked_into();
            let about = physical_size(&page.canvas, page.window.device_pixel_ratio());
            page.resize(
                exact_size(&entry)
                    .filter(|exact| is_near(*exact, about))
                    .unwrap_or(about),
            );
        });
        let Ok(observer) = ResizeObserver::new(call.as_ref().unchecked_ref()) else {
            return;
        };
        let options = web_sys::ResizeObserverOptions::new();
        options.set_box(web_sys::ResizeObserverBoxOptions::DevicePixelContentBox);
        // Safari has no such box, and answers by throwing.
        let watched = js_sys::Reflect::get(&observer, &JsValue::from_str("observe"))
            .ok()
            .and_then(|observe| observe.dyn_into::<js_sys::Function>().ok())
            .is_some_and(|observe| observe.call2(&observer, &self.canvas, &options).is_ok());
        if !watched {
            observer.observe(&self.canvas);
        }
        self.resized.replace(Some(Resized {
            observer,
            _call: call,
        }));
    }

    /// Stops everything that could still call the program, then drops it.
    fn end(&self) {
        // First: an engine that is dropped wakes its host once more, which
        // has to find nobody.
        PAGES.with(|pages| {
            if let Ok(mut pages) = pages.try_borrow_mut() {
                pages.remove(&self.id);
            }
        });
        self.unask();
        self.heard.borrow_mut().clear();
        self.resized.replace(None);
        self.mirror.replace(None);
        self.running.replace(None);
    }
}

/// The size of the canvas in the screen's own pixels, as the browser rounded
/// it: a canvas a pixel off is drawn blurred.
fn exact_size(entry: &ResizeObserverEntry) -> Option<(u32, u32)> {
    let sizes =
        js_sys::Reflect::get(entry, &JsValue::from_str("devicePixelContentBoxSize")).ok()?;
    let sizes: js_sys::Array = sizes.dyn_into().ok()?;
    let size: ResizeObserverSize = sizes.get(0).dyn_into().ok()?;
    Some((whole(size.inline_size()), whole(size.block_size())))
}

/// Whether two sizes differ by no more than rounding. Where the browser's
/// tools pretend to be another screen, the exact size is still the real one's.
const fn is_near(exact: (u32, u32), about: (u32, u32)) -> bool {
    exact.0.abs_diff(about.0) <= 1 && exact.1.abs_diff(about.1) <= 1
}

/// [`exact_size`] where the browser does not say: worked out from the CSS
/// size.
fn physical_size(canvas: &HtmlCanvasElement, scale: f64) -> (u32, u32) {
    let area = canvas.get_bounding_client_rect();
    let side = |css: f64| whole(css * scale).max(1);
    (side(area.width()), side(area.height()))
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a size in pixels, which the cast saturates at zero"
)]
fn whole(n: f64) -> u32 {
    n.round() as u32
}

#[allow(clippy::cast_possible_truncation, reason = "the engine's precision")]
fn logical_size((width, height): (u32, u32), scale: f64) -> (f32, f32) {
    (
        (f64::from(width) / scale) as f32,
        (f64::from(height) / scale) as f32,
    )
}
