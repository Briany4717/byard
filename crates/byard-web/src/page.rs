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

use byard_core::relay::{LogicLoop, Pace};
use byard_core::{Engine, EventKind, InputEvent, InputPayload};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::{Closure, JsError, JsValue, wasm_bindgen};
use web_sys::{
    Event, EventTarget, FocusEvent, HtmlCanvasElement, KeyboardEvent, PointerEvent, ResizeObserver,
    ResizeObserverEntry, ResizeObserverSize, WheelEvent, Window,
};

use crate::bundle::Bundle;
use crate::input::{self, Input};
use crate::listen::Listener;
use crate::program::{Program, Size};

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
        let gone = PAGES.with(|pages| pages.borrow_mut().remove(&self.id));
        if let Some(page) = gone {
            page.end();
        }
    }
}

/// Runs the program in `bundle` on `canvas`. `assets` is the address its
/// other files are served under.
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
) -> Result<App, JsError> {
    report_panics();
    let program = Bundle::from_bytes(&bundle)?;
    drop(bundle);
    let window = web_sys::window().ok_or_else(|| JsError::new("there is no window"))?;
    byard_core::text::set_page_fonts(program.faces().map(|face| Arc::new(Arc::clone(face)) as _));

    let id = NEXT.with(|next| next.replace(next.get() + 1));
    let scale = window.device_pixel_ratio();
    let (width, height) = physical_size(&canvas, scale);
    canvas.set_width(width);
    canvas.set_height(height);

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::BROWSER_WEBGPU | wgpu::Backends::GL,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let surface = instance.create_surface(wgpu::SurfaceTarget::Canvas(
        HtmlCanvasElement::clone(&canvas),
    ))?;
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
    let program = Program::new(
        program,
        engine.dispatcher(registry),
        drawn_fields,
        &assets,
        Rc::clone(&size),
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

    let page = Rc::new(Page {
        on_frame: Closure::new(move || {
            if let Some(page) = page(id) {
                page.frame.set(None);
                page.turn();
            }
        }),
        window,
        canvas,
        size,
        running: RefCell::new(Some(Running { logic, engine })),
        input: RefCell::default(),
        frame: Cell::new(None),
        step_due: Cell::new(true),
        draw_due: Cell::new(true),
        turning: Cell::new(false),
        heard: RefCell::default(),
        resized: RefCell::default(),
    });
    page.listen(id);
    PAGES.with(|pages| pages.borrow_mut().insert(id, Rc::clone(&page)));
    page.turn();
    Ok(App { id })
}

/// Says what a panic said in the browser's console. In a page a panic ends
/// the module, and without this all there is to read is `unreachable`.
fn report_panics() {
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
    window: Window,
    canvas: HtmlCanvasElement,
    size: Size,
    /// Nothing once the program ended.
    running: RefCell<Option<Running>>,
    input: RefCell<Input>,
    /// What the browser calls for an animation frame, and the number of the
    /// one asked for, if any.
    on_frame: Closure<dyn FnMut()>,
    frame: Cell<Option<i32>>,
    /// Whether the logic has something to do.
    step_due: Cell<bool>,
    /// Whether a frame was published that is not on the canvas yet.
    draw_due: Cell<bool>,
    /// Whether a turn is being taken, which does what is due by itself.
    turning: Cell<bool>,
    heard: RefCell<Vec<Listener>>,
    resized: RefCell<Option<Resized>>,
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
    /// Asks the browser for an animation frame, unless one is coming already.
    fn ask(&self) {
        if self.turning.get() || self.frame.get().is_some() {
            return;
        }
        let asked = self
            .window
            .request_animation_frame(self.on_frame.as_ref().unchecked_ref());
        self.frame.set(asked.ok());
    }

    /// Steps the logic if it has something to do, draws if there is something
    /// new, and asks for another turn if the program still moves.
    fn turn(&self) {
        let Ok(mut running) = self.running.try_borrow_mut() else {
            return;
        };
        let Some(Running { logic, engine }) = running.as_mut() else {
            return;
        };
        self.turning.set(true);
        let mut moves = false;
        if self.step_due.replace(false) {
            let pace = logic.step();
            // A step that applied something says so, and may have left
            // nothing more to do, which is what is asked here: a second step
            // that finds nothing would be a frame laid out for no one.
            moves = pace == Pace::Frame || logic.at_rest().is_none();
        }
        if self.draw_due.replace(false)
            && let Err(e) = engine.render_latest()
        {
            byard_core::tell!("byard: {e}");
        }
        self.turning.set(false);
        if moves {
            self.step_due.set(true);
        }
        if self.step_due.get() || self.draw_due.get() {
            self.ask();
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
        self.step_due.set(true);
        self.draw_due.set(true);
        self.turn();
    }

    /// Starts listening to the canvas.
    fn listen(&self, id: u32) {
        let canvas = &self.canvas;
        // The keys go to what has the focus, which a canvas can only have if
        // it says so; and a finger on it is the program's, not a scroll of the
        // page.
        if !canvas.has_attribute("tabindex") {
            canvas.set_tab_index(0);
        }
        let style = canvas.style();
        let _ = style.set_property("touch-action", "none");
        let _ = style.set_property("outline", "none");

        let mut heard = self.heard.borrow_mut();
        let target: &EventTarget = canvas;
        for name in ["pointerdown", "pointerup", "pointermove"] {
            heard.push(Listener::new(target, name, move |dom: &PointerEvent| {
                let Some(page) = page(id) else { return };
                if dom.type_() == "pointerdown" {
                    // A drag that leaves the canvas still ends in it.
                    let _ = page.canvas.set_pointer_capture(dom.pointer_id());
                    let _ = page.canvas.focus();
                }
                let event = page.input.borrow_mut().pointer(dom);
                page.send([event]);
            }));
        }
        heard.push(Listener::new(
            target,
            "pointerleave",
            move |dom: &PointerEvent| {
                if let Some(page) = page(id) {
                    page.send([input::left(dom)]);
                }
            },
        ));
        heard.push(Listener::new(
            target,
            "pointercancel",
            move |dom: &PointerEvent| {
                let Some(page) = page(id) else { return };
                let events = page.input.borrow_mut().cancelled(dom);
                page.send(events);
            },
        ));
        heard.push(Listener::new(target, "wheel", move |dom: &WheelEvent| {
            let Some(page) = page(id) else { return };
            dom.prevent_default();
            let events = page.input.borrow_mut().wheel(dom);
            page.send(events.into_iter().flatten());
        }));
        // The program has a menu of its own for it, or none.
        heard.push(Listener::new(target, "contextmenu", |dom: &Event| {
            dom.prevent_default();
        }));
        for (name, pressed) in [("keydown", true), ("keyup", false)] {
            heard.push(Listener::new(target, name, move |dom: &KeyboardEvent| {
                if let Some(page) = page(id) {
                    page.key(dom, pressed);
                }
            }));
        }
        for (name, focused) in [("focus", true), ("blur", false)] {
            heard.push(Listener::new(target, name, move |_: &FocusEvent| {
                let Some(page) = page(id) else { return };
                page.send([input::event(
                    EventKind::WindowFocus,
                    (0.0, 0.0),
                    (0.0, 0.0),
                    Some(InputPayload::Bool(focused)),
                    byard_core::KeyModifiers::default(),
                )]);
            }));
        }
        drop(heard);
        self.watch_size(id);
    }

    fn key(&self, dom: &KeyboardEvent, pressed: bool) {
        let Some(key) = input::key_name(dom) else {
            return;
        };
        let mods = input::key_modifiers(dom);
        let typed = pressed && key.chars().count() == 1 && !mods.ctrl && !mods.meta;
        if typed || matches!(key.as_str(), "Tab" | "Backspace") {
            dom.prevent_default();
        }
        let named = |kind, text: &str| {
            input::event(
                kind,
                (0.0, 0.0),
                (0.0, 0.0),
                Some(InputPayload::Key(text.to_string())),
                mods,
            )
        };
        let kind = if pressed {
            EventKind::KeyDown
        } else {
            EventKind::KeyUp
        };
        let mut event = named(kind, &key);
        event.repeat = dom.repeat();
        self.send([event]);
        if typed {
            self.send([named(EventKind::TextInput, &key)]);
        }
    }

    fn watch_size(&self, id: u32) {
        let call =
            Closure::<dyn FnMut(js_sys::Array)>::new(move |entries: js_sys::Array| {
                let Some(page) = page(id) else { return };
                let entry = entries.get(entries.length().saturating_sub(1));
                let entry: ResizeObserverEntry = entry.unchecked_into();
                page.resize(exact_size(&entry).unwrap_or_else(|| {
                    physical_size(&page.canvas, page.window.device_pixel_ratio())
                }));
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
        self.heard.borrow_mut().clear();
        self.resized.replace(None);
        if let Some(frame) = self.frame.take() {
            let _ = self.window.cancel_animation_frame(frame);
        }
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
