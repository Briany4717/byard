//! [`App::shot`]: the app, rendered to a PNG without a window.
//!
//! The same program [`App::run`] opens, with the same controllers, native
//! views and shaders, driven for a stretch of real time and drawn into an
//! offscreen texture. Controller calls are really made and their answers
//! really applied, so a screen that loads data shows the data.
//!
//! It exists because looking at the picture is the only check that catches a
//! wrong picture, and an app with a Rust half cannot be drawn by `byard shot`,
//! which knows nothing of that half.

use std::path::Path;
use std::sync::Arc;

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_core::ByardError;
use byard_core::bridge::Dispatcher;
use byard_core::encoder::EncoderSubsystem;
use byard_core::frame::{RenderFrame, Viewport};
use byard_core::platform::{EventKind, InputEvent};
use byard_core::relay::Relay;

use crate::app::{App, Program, announced, declares_no_view, load_program_and_previews};
use crate::report::{CompileReport, FaultLog};

/// One frame's worth of real time between steps.
const STEP: std::time::Duration = std::time::Duration::from_millis(16);

/// What [`App::shot`] does before it takes the picture.
#[derive(Clone, Debug, Default)]
pub struct Shot {
    run_ms: u32,
    /// The gestures, in order: each step is one frame's input.
    gestures: Vec<Vec<InputEvent>>,
    system_dark: Option<bool>,
    reduced_motion: bool,
    trace: Option<std::path::PathBuf>,
    access: Option<std::path::PathBuf>,
    wall_clock: Option<String>,
    every_frame: bool,
    preview: Option<String>,
    /// Device pixels per logical pixel; `None` is [`DEFAULT_SCALE`].
    scale: Option<f32>,
}

/// The device pixels per logical pixel of a shot that does not say, a dense
/// display's.
const DEFAULT_SCALE: f32 = 2.0;

impl Shot {
    /// Runs the app for `run_ms` milliseconds, then takes the picture.
    #[must_use]
    pub const fn after(run_ms: u32) -> Self {
        Self {
            run_ms,
            gestures: Vec::new(),
            system_dark: None,
            reduced_motion: false,
            trace: None,
            access: None,
            wall_clock: None,
            every_frame: false,
            preview: None,
            scale: None,
        }
    }

    /// Draws the preview at `address` (`View/name`, RFC-0077 §7) instead of
    /// the app's root view: at the preview's own size and, when it says one,
    /// in its scheme. Its `answer` clauses stand in for the controllers, and
    /// none of the app's controllers runs. A call it does not answer waits,
    /// as RFC-0077 says. An address no preview has makes [`App::shot`] fail
    /// with a [`ByardError::Project`] holding a
    /// [`PreviewNotFound`](crate::PreviewNotFound), which names the closest
    /// ones, before anything is drawn.
    #[must_use]
    pub fn preview(mut self, address: impl Into<String>) -> Self {
        self.preview = Some(address.into());
        self
    }

    /// Draws `scale` device pixels per logical pixel instead of two, so the
    /// picture is the app's size times `scale`. `1.0` is a plain display's
    /// picture, to set beside a screenshot taken on one. A scale that is not
    /// a positive finite number makes [`App::shot`] fail before anything is
    /// drawn.
    #[must_use]
    pub const fn scale(mut self, scale: f32) -> Self {
        self.scale = Some(scale);
        self
    }

    /// Draws every 16 ms frame up to the end, even once the app is at rest.
    ///
    /// By default a run that has nothing animating, no timer and no call in
    /// flight for two frames goes straight to its last frame, which is the
    /// same picture without the wait. This is for a test that checks that.
    #[must_use]
    pub const fn every_frame(mut self) -> Self {
        self.every_frame = true;
        self
    }

    /// Fixes the wall clock `now()` and `nowUtc()` read at `iso`, an ISO date
    /// or date-time such as `2026-11-05T09:00:00` (RFC-0049), so the picture
    /// is the same whenever it is taken. App time still advances it, so a
    /// shot that runs for 3000 ms reads three seconds past `iso`. Without
    /// this the shot reads the system's clock. A text that is not a date makes
    /// [`App::shot`] fail before anything is drawn.
    #[must_use]
    pub fn now(mut self, iso: impl Into<String>) -> Self {
        self.wall_clock = Some(iso.into());
        self
    }

    /// Writes the accessibility tree of the last frame to `path` as indented
    /// text (RFC-0042 §6), built the way it is for an assistive technology:
    /// role, name, value, state and bounds, one node a line, with a control a
    /// screen reader could not name marked `(unnamed)`. No screen reader, no
    /// D-Bus and no window are involved, so a test can check the tree.
    #[must_use]
    pub fn access(mut self, path: impl Into<std::path::PathBuf>) -> Self {
        self.access = Some(path.into());
        self
    }

    /// Writes a trace of every frame of the run to `path`, as
    /// [`App::trace`] does for a window, GPU passes included where the GPU
    /// can time them.
    #[must_use]
    pub fn trace(mut self, path: impl Into<std::path::PathBuf>) -> Self {
        self.trace = Some(path.into());
        self
    }

    /// Lets `ms` milliseconds of the app run before the next gesture, so one
    /// can wait for what an earlier one started: a screen's data, a map's
    /// tiles.
    #[must_use]
    pub fn wait(mut self, ms: u32) -> Self {
        let frames = ms.div_ceil(16);
        self.gestures.extend((0..frames).map(|_| Vec::new()));
        self
    }

    /// Drags from `from` to `to` over `frames` frames, after any gesture
    /// before it: a press, one move per frame, a release. A shot can pan or
    /// scroll to the state it wants, and a trace of it measures the frames
    /// a drag costs.
    #[must_use]
    pub fn drag(mut self, from: (f32, f32), to: (f32, f32), frames: u32) -> Self {
        let event = |kind, pos: (f32, f32), delta| InputEvent {
            surface: byard_core::SurfaceId::MAIN,
            kind,
            pos,
            delta,
            payload: None,
            time_ms: 0,
            mods: byard_core::KeyModifiers::default(),
            ..byard_core::InputEvent::default()
        };
        let steps = frames.max(1);
        #[allow(clippy::cast_precision_loss)]
        let step = (
            (to.0 - from.0) / steps as f32,
            (to.1 - from.1) / steps as f32,
        );
        self.gestures
            .push(vec![event(EventKind::PointerDown, from, (0.0, 0.0))]);
        for i in 1..=steps {
            #[allow(clippy::cast_precision_loss)]
            let at = (from.0 + step.0 * i as f32, from.1 + step.1 * i as f32);
            self.gestures
                .push(vec![event(EventKind::PointerMove, at, step)]);
        }
        self.gestures
            .push(vec![event(EventKind::PointerUp, to, (0.0, 0.0))]);
        self
    }

    /// Reports the system's appearance as dark (`true`) or light, as a
    /// window would when it opens, for an app whose theme follows it
    /// (`scheme = "system"`). Without it a shot reports nothing, as a
    /// platform that cannot say would.
    #[must_use]
    pub const fn system_dark(mut self, dark: bool) -> Self {
        self.system_dark = Some(dark);
        self
    }

    /// Takes the picture as for a person who asked the system for less motion
    /// (`window.reduced_motion`): what would travel is already there.
    #[must_use]
    pub const fn reduced_motion(mut self) -> Self {
        self.reduced_motion = true;
        self
    }

    /// Presses a key, by the name the platform reports it (`"ArrowLeft"`,
    /// `"Backspace"`, `"a"`), with no modifier held, after any gesture before
    /// it (RFC-0041 §7). A person writes `Left`; [`KeyModifiers::parse_chord`](byard_core::KeyModifiers::parse_chord)
    /// turns that, and `shift+Left`, into what this takes.
    #[must_use]
    pub fn key(self, name: &str) -> Self {
        self.key_with(name, byard_core::KeyModifiers::default())
    }

    /// Presses a key with `mods` held: one frame of input, a press then a
    /// release, as a keyboard sends them.
    #[must_use]
    pub fn key_with(mut self, name: &str, mods: byard_core::KeyModifiers) -> Self {
        let at = |kind| InputEvent {
            surface: byard_core::SurfaceId::MAIN,
            kind,
            pos: (0.0, 0.0),
            delta: (0.0, 0.0),
            payload: Some(byard_core::platform::InputPayload::Key(name.to_string())),
            time_ms: 0,
            mods,
            ..byard_core::InputEvent::default()
        };
        self.gestures
            .push(vec![at(EventKind::KeyDown), at(EventKind::KeyUp)]);
        self
    }

    /// Types `text`, one character after another, as a keyboard does: all in
    /// one frame, so a run of letters is one run of typing to undo.
    #[must_use]
    pub fn type_text(mut self, text: &str) -> Self {
        let events = text
            .chars()
            .map(|c| InputEvent {
                surface: byard_core::SurfaceId::MAIN,
                kind: EventKind::TextInput,
                pos: (0.0, 0.0),
                delta: (0.0, 0.0),
                payload: Some(byard_core::platform::InputPayload::Key(c.to_string())),
                time_ms: 0,
                mods: byard_core::KeyModifiers::default(),
                ..byard_core::InputEvent::default()
            })
            .collect();
        self.gestures.push(events);
        self
    }

    /// Taps a logical point first. Taps happen in order, one per frame, at
    /// the start of the run, so a shot can open the screen it wants. Keys and
    /// typed text join them in the order they were added.
    #[must_use]
    pub fn tap(mut self, x: f32, y: f32) -> Self {
        let at = |kind| InputEvent {
            surface: byard_core::SurfaceId::MAIN,
            kind,
            pos: (x, y),
            delta: (0.0, 0.0),
            payload: None,
            time_ms: 0,
            mods: byard_core::KeyModifiers::default(),
            ..byard_core::InputEvent::default()
        };
        self.gestures
            .push(vec![at(EventKind::PointerDown), at(EventKind::PointerUp)]);
        self
    }
}

impl Shot {
    /// The scale to draw at, or an error when it is not a positive number.
    fn checked_scale(&self) -> Result<f32, ByardError> {
        let scale = self.scale.unwrap_or(DEFAULT_SCALE);
        if scale.is_finite() && scale > 0.0 {
            return Ok(scale);
        }
        Err(ByardError::Platform(format!(
            "Shot::scale: {scale} is not a positive number"
        )))
    }

    /// Writes the accessibility tree of `frame`, when the plan asks for it.
    fn write_access(&self, frame: &RenderFrame) -> Result<(), ByardError> {
        if let (Some(path), Some(tree)) = (self.access.as_deref(), frame.access()) {
            std::fs::write(path, tree.to_text())
                .map_err(|e| gpu(&path.display().to_string(), e))?;
        }
        Ok(())
    }
}

fn gpu(what: &str, detail: impl std::fmt::Display) -> ByardError {
    ByardError::Platform(format!("{what}: {detail}"))
}

impl App {
    /// Renders the app to a PNG at `out` after the taps and the stretch of
    /// running `plan` describes, at the size given to [`size`](App::size) (a
    /// preview's own size when [`Shot::preview`] names one) and two device
    /// pixels per logical pixel, or the scale [`Shot::scale`] gives.
    ///
    /// # Errors
    ///
    /// Whatever [`run`](App::run) would report before opening its window (a
    /// [`ByardError::Project`], or a [`ByardError::Compile`] with its
    /// diagnostics printed), a [`ByardError::Compile`] for a view that only
    /// fails once it is lowered, and [`ByardError::Platform`] if the scale is
    /// not a positive finite number, there is no GPU to draw with or the file
    /// cannot be written.
    pub fn shot(self, out: impl AsRef<Path>, plan: &Shot) -> Result<(), ByardError> {
        self.check_registrations()?;
        if crate::controllers::maybe_describe(&self.provided)? {
            return Ok(());
        }
        let scale = plan.checked_scale()?;
        let Mounted {
            mut interp,
            tree,
            relay,
            mut faults,
            size,
        } = self.mounted(plan)?;

        let (width, height) = size;
        #[allow(clippy::cast_precision_loss)]
        let (w, h) = (width as f32, height as f32);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (pw, ph) = ((w * scale).round() as u32, (h * scale).round() as u32);
        let mut target = Target::new(pw, ph, scale, (w, h), &relay)?;
        let mut lost = Vec::new();

        if let Some(dark) = plan.system_dark {
            interp.set_system_dark(dark);
        }
        interp.set_reduced_motion(plan.reduced_motion);
        let mut trace = plan
            .trace
            .as_deref()
            .map(crate::app::trace_to)
            .transpose()?;
        let mut now = 0_u32;
        // Every frame is asked for, by the plan or by a trace of them.
        let whole = plan.every_frame || trace.is_some();
        // The frames in a row after which only something from outside could
        // change the next.
        let mut settled = 0_u32;
        let mut gestures = plan.gestures.iter();
        loop {
            let started = std::time::Instant::now();
            lost.clear();
            relay.drain_texture_lost(&mut lost);
            if !lost.is_empty() {
                interp.on_texture_lost(&lost);
            }
            let (fw, vw) = relay.take_wakes();
            if fw || vw {
                interp.on_wake(fw, vw);
            }
            let replies: Vec<_> = std::iter::from_fn(|| relay.try_recv_io_result()).collect();
            // The first frame draws the app as it opens; each one after it
            // delivers the next step of a gesture, to whatever that frame put
            // there.
            let step = if now > 0 { gestures.next() } else { None };
            let ends = now >= plan.run_ms && gestures.len() == 0;
            let news = fw
                || vw
                || !lost.is_empty()
                || !replies.is_empty()
                || step.is_some_and(|s| !s.is_empty())
                || interp
                    .next_virtual_timer_ms()
                    .is_some_and(|due| due <= u64::from(now));
            // Nothing came since a frame that would only be repeated, as a
            // window sleeps through until something does. A call or a stream
            // may still answer, in real time, so the clock keeps its pace.
            if settled >= 2 && !news && !ends && !whole {
                std::thread::sleep(STEP.saturating_sub(started.elapsed()));
                now += 16;
                continue;
            }
            if !replies.is_empty() {
                let _ = interp.apply_io_results(replies);
            }
            // A field the last frame asked for lands on this one, on any
            // machine.
            interp.wait_for_background_work(std::time::Duration::from_secs(30));
            interp.set_now_ms(now);
            if let Some(step) = step {
                interp.dispatch_events(&stamped(step, now));
            }
            interp.tick();
            let mut frame = relay.acquire_recycled();
            // The picture is one whole drawing. The frames before it draw what
            // changed, as a window does, and nothing when nothing did.
            if ends || plan.every_frame {
                frame.request_full_redraw();
            }
            frame.set_access_wanted(plan.access.is_some());
            interp.render(&tree, &mut frame, w, h);
            // A platform view's picture comes from its Rust type, not a file:
            // upload it before the frame that names it is encoded (RFC-0069
            // §11).
            for (src, image) in interp.take_snapshots() {
                target.upload_snapshot(src, image);
            }
            faults.tell(interp.take_faults());
            // Every frame is drawn, not only the last: a layer a view wrote on
            // an earlier frame has to reach the texture it lives in.
            target.draw(&frame)?;
            if let Some(trace) = trace.as_mut() {
                // One thread does the logic and the drawing here, so its
                // scopes are one lane.
                trace.write_frame(None, &byard_core::telemetry::drain_samples());
            }
            if ends {
                plan.write_access(&frame)?;
                break;
            }
            settled = u32::from(rests(&interp) && !news) * (settled + 1);
            now += 16;
            if settled >= 2 && !whole && !is_busy(&interp) {
                // Nothing outside is awaited either.
                now = next_change(&mut gestures, plan.run_ms, now);
            } else {
                std::thread::sleep(STEP.saturating_sub(started.elapsed()));
            }
        }

        target.save(out.as_ref())
    }

    /// The app as [`run`](App::run) would start it, without a window.
    fn mounted(mut self, plan: &Shot) -> Result<Mounted, ByardError> {
        self.check_registrations()?;
        let provided = if plan.preview.is_some() {
            None
        } else {
            Some(self.provided.as_slice())
        };
        let (
            Program {
                views,
                theme,
                http,
                system,
                desktop,
                assets,
                source_map,
                ..
            },
            previews,
        ) = load_program_and_previews(&self.entry, provided, None).map_err(announced)?;
        let preview = plan
            .preview
            .as_deref()
            .map(|address| byard_compiler::preview::find(&previews, address))
            .transpose()
            .map_err(|e| ByardError::Project(Box::new(e)))?;
        let relay = Relay::new()?;
        let mut interp = Interpreter::new();
        // A preview runs none of the app's controllers: its answers stand in
        // for them, so it gets no dispatcher.
        if preview.is_none() {
            self.extend(&assets, desktop.as_deref())?;
            let mut registry = self.registry();
            byard_core::cap::configure_http(&mut registry, http.base_url.as_deref(), &http.hosts);
            byard_core::cap::configure_system(&mut registry, &system.open_schemes);
            let dispatcher = Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());
            interp.set_dispatcher(dispatcher);
            if let Some(one) = self.stands_in.take() {
                interp.use_stand_in(one.who);
            }
        }
        interp.set_native_shared(self.shared);
        interp.set_asset_root(assets);
        // `after` and `every` count the shot's own frames, not the real time
        // they take to draw.
        interp.use_virtual_timers();
        interp.set_theme(theme);
        if let Some(iso) = plan.wall_clock.as_deref() {
            interp
                .set_wall_clock(iso)
                .map_err(|e| ByardError::Platform(format!("Shot::now: {e}")))?;
        }
        // A picture shows the caret, whichever half of a blink it was taken in.
        interp.set_caret_blink(false);
        interp.load_views(&views);
        let known: Vec<&str> = views.iter().map(|v| v.name.as_str()).collect();
        let root = match preview {
            Some(preview) => {
                interp.use_preview(preview);
                if let Some(scheme) = preview.scheme {
                    interp.set_theme_dark(scheme.is_dark());
                }
                &preview.root
            }
            None => byard_compiler::parser::ast::root_view(&views).ok_or_else(|| {
                announced(ByardError::compile(declares_no_view(source_map.clone())))
            })?,
        };
        let tree = interp.lower_view(root, &known);
        if !interp.errors().is_empty() {
            let report = CompileReport::new(interp.take_errors(), source_map);
            return Err(announced(ByardError::compile(report)));
        }
        let faults = FaultLog {
            source_map,
            hook: self.on_fault,
        };
        Ok(Mounted {
            interp,
            tree,
            relay,
            faults,
            size: preview.map_or(self.size, |p| p.size),
        })
    }
}

/// An app loaded and lowered, ready for its first frame.
struct Mounted {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    relay: Relay,
    faults: FaultLog,
    /// The size to draw at: the app's, or the preview's.
    size: (u32, u32),
}

/// The events of a gesture's step, given at `now`.
fn stamped(step: &[InputEvent], now: u32) -> Vec<InputEvent> {
    step.iter()
        .map(|e| InputEvent {
            surface: byard_core::SurfaceId::MAIN,
            time_ms: u64::from(now),
            ..e.clone()
        })
        .collect()
}

/// Whether the next frame would repeat this one unless something came from
/// outside: an answer, an item of a stream, a timer that falls due.
fn rests(interp: &Interpreter) -> bool {
    interp.is_at_rest() && interp.outstanding_native_requests() == 0
}

/// Whether another frame could draw something this one did not: something
/// animating, a measure to settle, a field being generated, a timer or a call
/// that will answer, from Byld or from a native view.
fn is_busy(interp: &Interpreter) -> bool {
    interp.needs_another_frame()
        || interp.has_background_work()
        || interp.outstanding_continuations() > 0
        || interp.outstanding_native_requests() > 0
        || interp.has_pending_virtual_timers()
}

/// When the next frame that can differ from the last is, for a program at rest: at the
/// next step of `gestures` with something in it, or else at the end.
fn next_change(
    gestures: &mut std::slice::Iter<'_, Vec<InputEvent>>,
    run_ms: u32,
    mut now: u32,
) -> u32 {
    while gestures.as_slice().first().is_some_and(Vec::is_empty) {
        gestures.next();
        now += 16;
    }
    if gestures.len() == 0 {
        now += run_ms.saturating_sub(now).div_ceil(16) * 16;
    }
    now
}

/// The offscreen texture a shot is drawn into, and the encoder that draws it.
struct Target {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    encoder: EncoderSubsystem,
    texture: wgpu::Texture,
    size: (u32, u32),
    /// In this crate's tests, the right to use the process's shared device,
    /// held until the shot is done. Last, so it is released after everything
    /// above has dropped.
    #[cfg(test)]
    _turn: byard_test_gpu::Turn,
}

/// What the shot device's adapter says it can import (RFC-0069 §10b),
/// probed while the adapter is at hand; nothing without external textures.
#[cfg(all(not(test), feature = "external-textures"))]
type Probe = byard_core::render::ExternalSupport;
#[cfg(all(not(test), not(feature = "external-textures")))]
type Probe = ();

/// A device of the shot's own, dropped with it.
#[cfg(not(test))]
fn shot_device() -> Result<(Arc<wgpu::Device>, Arc<wgpu::Queue>, Probe), ByardError> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .map_err(|e| gpu("no GPU adapter", e))?;
    let desc = wgpu::DeviceDescriptor {
        label: Some("byard shot"),
        // Asked for where the GPU has it, so a traced shot times its
        // passes; nothing else depends on it.
        required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
        required_limits: byard_core::engine::device_limits(&adapter),
        memory_hints: wgpu::MemoryHints::Performance,
        ..Default::default()
    };
    let (device, queue) = pollster::block_on(
        byard_core::engine::request_device_with_external_textures(&adapter, &desc),
    )
    .map_err(|e| gpu("no GPU device", e))?;
    #[cfg(feature = "external-textures")]
    let probe = byard_core::render::ExternalSupport::from_adapter_and_device(&adapter, &device);
    #[cfg(not(feature = "external-textures"))]
    let probe = ();
    Ok((Arc::new(device), Arc::new(queue), probe))
}

impl Target {
    fn new(
        pw: u32,
        ph: u32,
        scale: f32,
        logical: (f32, f32),
        relay: &Relay,
    ) -> Result<Self, ByardError> {
        #[cfg(not(test))]
        let (device, queue, probe) = shot_device()?;
        #[cfg(all(not(test), not(feature = "external-textures")))]
        let () = probe;
        // Tests share one device and take turns on it: a device made and
        // destroyed by each test, while others submit on theirs, deadlocks
        // in some Vulkan drivers.
        #[cfg(test)]
        let (device, queue, turn) = byard_test_gpu::device(byard_core::engine::device_limits)
            .ok_or_else(|| gpu("no GPU adapter", "none found"))?;
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut encoder = pollster::block_on(EncoderSubsystem::init(
            Arc::clone(&device),
            Arc::clone(&queue),
            format,
            scale,
            pw,
            ph,
        ))?;
        encoder.set_texture_lost_sender(relay.texture_lost_sender());
        #[cfg(feature = "external-textures")]
        {
            // The shared test device has no adapter at hand; what it can
            // import is read from the device alone.
            #[cfg(not(test))]
            let support = probe;
            #[cfg(test)]
            let support = byard_core::render::ExternalSupport::from_device(&device);
            encoder.set_external_support(support.clone());
            relay.set_external_support(support);
        }
        encoder.update_viewport(
            Viewport {
                width: logical.0,
                height: logical.1,
            },
            pw,
            ph,
            scale,
        );
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("byard shot target"),
            size: wgpu::Extent3d {
                width: pw,
                height: ph,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        Ok(Self {
            device,
            queue,
            encoder,
            texture,
            size: (pw, ph),
            #[cfg(test)]
            _turn: turn,
        })
    }

    fn draw(&mut self, frame: &RenderFrame) -> Result<(), ByardError> {
        let commands = self.encoder.encode_frame_from_relay(&self.texture, frame)?;
        // Through the encoder, which also asks for the frame's GPU timings.
        self.encoder.submit(commands);
        Ok(())
    }

    /// Uploads one platform view snapshot under the source its frame names it
    /// by, so the encoder draws it instead of decoding a file.
    fn upload_snapshot(&mut self, src: String, image: byard_core::render::Image) {
        let decoded = byard_core::encoder::DecodedImage {
            src,
            result: Ok(byard_core::encoder::texture_sampler::DecodedRgba {
                width: image.width(),
                height: image.height(),
                // The snapshot's own buffer, handed over without a copy.
                bytes: image.into_rgba().into(),
            }),
        };
        self.encoder.apply_decoded(decoded);
    }

    /// Writes the picture to `out`, as a PNG.
    fn save(&self, out: &Path) -> Result<(), ByardError> {
        let (pw, ph) = self.size;
        image::save_buffer(out, &self.read(), pw, ph, image::ColorType::Rgba8)
            .map_err(|e| gpu(&out.display().to_string(), e))
    }

    /// The picture, as tightly packed opaque RGBA8 rows.
    fn read(&self) -> Vec<u8> {
        let (pw, ph) = self.size;
        let bpr = 256 * (pw * 4).div_ceil(256);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("byard shot readback"),
            size: u64::from(bpr) * u64::from(ph),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut copy = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        copy.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bpr),
                    rows_per_image: Some(ph),
                },
            },
            wgpu::Extent3d {
                width: pw,
                height: ph,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(std::iter::once(copy.finish()));
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        let data = slice.get_mapped_range();
        let row = (pw * 4) as usize;
        let mut out = vec![0u8; row * ph as usize];
        for y in 0..ph as usize {
            let src = y * bpr as usize;
            out[y * row..(y + 1) * row].copy_from_slice(&data[src..src + row]);
        }
        // A window's surface is opaque: where the app drew nothing it shows
        // black. The colour is premultiplied, so only the alpha changes.
        for alpha in out.iter_mut().skip(3).step_by(4) {
            *alpha = 255;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ByardErrorExt;

    /// Serializes tests that create a `wgpu::Instance` and `Device` in this
    /// process so concurrent device creation and teardown cannot contend or
    /// stall in the driver.
    static GPU_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// A drag is a press, one move a frame, a release, ending where it was
    /// told to; a wait is that many frames of nothing.
    #[test]
    fn a_drag_and_a_wait_are_frames_of_input() {
        let plan = Shot::after(0).wait(40).drag((0.0, 0.0), (30.0, -12.0), 3);
        let kinds: Vec<Vec<EventKind>> = plan
            .gestures
            .iter()
            .map(|step| step.iter().map(|e| e.kind).collect())
            .collect();
        assert_eq!(
            kinds,
            [
                vec![],
                vec![],
                vec![],
                vec![EventKind::PointerDown],
                vec![EventKind::PointerMove],
                vec![EventKind::PointerMove],
                vec![EventKind::PointerMove],
                vec![EventKind::PointerUp],
            ]
        );
        let moves: Vec<((f32, f32), (f32, f32))> = plan.gestures[4..7]
            .iter()
            .map(|step| (step[0].pos, step[0].delta))
            .collect();
        assert_eq!(
            moves,
            [
                ((10.0, -4.0), (10.0, -4.0)),
                ((20.0, -8.0), (10.0, -4.0)),
                ((30.0, -12.0), (10.0, -4.0)),
            ]
        );
        assert_eq!(plan.gestures[7][0].pos, (30.0, -12.0));
    }

    /// A traced shot writes a frame's scopes for every frame it draws. Skipped
    /// where there is no GPU to draw with.
    /// A key is a press and a release carrying its modifiers, and typing is
    /// one text event per character, all in one frame (RFC-0041 §7).
    #[test]
    fn a_key_and_typed_text_are_frames_of_input_in_the_order_added() {
        let (shift, name) = byard_core::KeyModifiers::parse_chord("shift+Left").unwrap();
        let plan = Shot::after(0)
            .tap(10.0, 20.0)
            .type_text("hé")
            .key_with(&name, shift)
            .key("Home");
        let steps: Vec<Vec<(EventKind, Option<String>, bool)>> = plan
            .gestures
            .iter()
            .map(|step| {
                step.iter()
                    .map(|e| {
                        let text = match &e.payload {
                            Some(byard_core::platform::InputPayload::Key(k)) => Some(k.clone()),
                            _ => None,
                        };
                        (e.kind, text, e.mods.shift)
                    })
                    .collect()
            })
            .collect();
        assert_eq!(
            steps,
            [
                vec![
                    (EventKind::PointerDown, None, false),
                    (EventKind::PointerUp, None, false)
                ],
                vec![
                    (EventKind::TextInput, Some("h".into()), false),
                    (EventKind::TextInput, Some("é".into()), false),
                ],
                vec![
                    (EventKind::KeyDown, Some("ArrowLeft".into()), true),
                    (EventKind::KeyUp, Some("ArrowLeft".into()), true),
                ],
                vec![
                    (EventKind::KeyDown, Some("Home".into()), false),
                    (EventKind::KeyUp, Some("Home".into()), false),
                ],
            ]
        );
    }

    /// `Shot::now` fixes what `now()` reads: the app writes it to a `Text`,
    /// and the accessibility tree shows the fixed time advanced by the run.
    /// A bad time is refused before a GPU is asked for. The picture needs a
    /// GPU, so that half is skipped where there is none.
    #[test]
    fn a_shot_can_fix_the_wall_clock() {
        let _gpu = GPU_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!("byard-shot-clock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("main.byd"),
            "View Main() {\n    var t: Str = \"\"\n    on mount => t = now()\n    Text(t)\n}\n",
        )
        .unwrap();
        let (png, tree) = (dir.join("shot.png"), dir.join("tree.txt"));
        let app = || App::new(dir.join("main.byd")).size(300, 80);

        let bad = app().shot(&png, &Shot::after(0).now("teatime"));
        match bad {
            Err(ByardError::Platform(m)) => assert!(m.starts_with("Shot::now"), "{m}"),
            other => panic!("a bad time is refused, got {other:?}"),
        }

        let result = app().shot(
            &png,
            &Shot::after(0).now("2026-11-05T09:00:00").access(&tree),
        );
        if let Err(ByardError::Platform(message)) = &result {
            if message.starts_with("no GPU") {
                return;
            }
        }
        result.unwrap();
        let text = std::fs::read_to_string(&tree).unwrap();
        assert!(text.contains("2026-11-05T09:00:00"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `Shot::preview` draws a preview of the app, with its answers and at
    /// its own size, in place of `Main`; an address that names no preview is
    /// refused before a GPU is asked for, with the closest one. The picture
    /// needs a GPU, so that half is skipped where there is none.
    #[test]
    fn a_shot_can_draw_a_preview() {
        let _gpu = GPU_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!("byard-shot-preview-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("main.byd"),
            "View Main() {\n    inject Http as http\n    var said = \"waiting\"\n    \
             on mount => { http.get(\"https://example.com\") ok r => { said = \"app\" } }\n    \
             Text(said)\n}\n\
             preview \"answered\" #[size: (120, 40)] {\n    \
             answer Http.get(_) => ok(\"x\")\n    Main()\n}\n",
        )
        .unwrap();
        let (png, tree) = (dir.join("shot.png"), dir.join("tree.txt"));
        let app = || App::new(dir.join("main.byd")).size(300, 80);

        let bad = app().shot(&png, &Shot::after(0).preview("Main/answerd"));
        let missing = bad
            .as_ref()
            .err()
            .and_then(ByardErrorExt::as_preview_not_found);
        let Some(missing) = missing else {
            panic!("an unknown preview is refused, got {bad:?}");
        };
        assert_eq!(missing.address, "Main/answerd");
        assert_eq!(missing.closest, ["Main/answered"]);

        let result = app().shot(
            &png,
            &Shot::after(50).preview("Main/answered").access(&tree),
        );
        if let Err(ByardError::Platform(message)) = &result {
            if message.starts_with("no GPU") {
                return;
            }
        }
        result.unwrap();
        // The preview's answer, not the network, and drawn at its own size.
        let text = std::fs::read_to_string(&tree).unwrap();
        assert!(text.contains("app"), "{text}");
        let (w, h) = image::image_dimensions(&png).unwrap();
        assert_eq!(w * 40, h * 120, "{w}x{h} is not the preview's 120x40");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A shot of an app at rest goes to its last frame; with a spring in
    /// flight, or an `every` timer ticking, it plays the frames out. Either
    /// way the picture is the one `every_frame` draws.
    #[test]
    fn skipping_idle_frames_draws_the_same_picture() {
        let _gpu = GPU_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!("byard-shot-idle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let apps = [
            "View Main() { Text(\"still\") }\n",
            "View Main() {\n    var on = false\n    on mount => on = true\n    \
             Box #[bg: 0x336699, width: 160, height: 30, radius: (on ? 15 : 0) with anim.spring()] {}\n}\n",
            "View Main() {\n    var n = 0\n    every 100ms => n++\n    Text(\"{n}\")\n}\n",
        ];
        for (i, source) in apps.iter().enumerate() {
            std::fs::write(dir.join("main.byd"), source).unwrap();
            let app = || App::new(dir.join("main.byd")).size(200, 60);
            let (fast, slow) = (
                dir.join(format!("fast{i}.png")),
                dir.join(format!("slow{i}.png")),
            );
            let result = app().shot(&fast, &Shot::after(480));
            if let Err(ByardError::Platform(message)) = &result {
                if message.starts_with("no GPU") {
                    return;
                }
            }
            result.unwrap();
            app().shot(&slow, &Shot::after(480).every_frame()).unwrap();
            if i < 2 {
                assert_eq!(
                    std::fs::read(&fast).unwrap(),
                    std::fs::read(&slow).unwrap(),
                    "app {i} differs"
                );
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What changes between the gestures of a shot, a spring, a timer, a
    /// press, is drawn though the frames where nothing does are not: the
    /// picture and the tree are what `every_frame` gives.
    #[test]
    fn skipping_the_waits_between_gestures_draws_the_same_picture() {
        let _gpu = GPU_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!("byard-shot-waits-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("main.byd"),
            "View Main() {\n    var n = 0\n    var late = 0\n    after 900ms => late = n\n    \
             Column {\n        Box #[bg: 0x336699, height: 40, width: 160, \
             radius: (n == 1 ? 20 : 0) with anim.spring()] {}\n        \
             Button(\"More\") #[height: 30, width: 80] => n++\n        Text(\"{n} {late}\")\n    }\n}\n",
        )
        .unwrap();
        let shot = |name: &str, plan: Shot| {
            let (png, tree) = (
                dir.join(format!("{name}.png")),
                dir.join(format!("{name}.txt")),
            );
            let plan = plan
                .wait(320)
                .tap(20.0, 55.0)
                .wait(1600)
                .tap(20.0, 55.0)
                .wait(1600)
                .access(&tree);
            let result = App::new(dir.join("main.byd"))
                .size(200, 120)
                .shot(&png, &plan);
            if let Err(ByardError::Platform(message)) = &result {
                if message.starts_with("no GPU") {
                    return None;
                }
            }
            result.unwrap();
            Some((
                image::open(&png).unwrap().into_rgba8(),
                std::fs::read_to_string(&tree).unwrap(),
            ))
        };
        let (Some(fast), Some(slow)) = (
            shot("fast", Shot::after(0)),
            shot("slow", Shot::after(0).every_frame()),
        ) else {
            return;
        };
        assert!(slow.1.contains("2 1"), "{}", slow.1);
        assert_eq!(fast.1, slow.1);
        // A spring has come to rest a hair from where it goes, and stays
        // there while nothing is evaluated: one level of a colour at most.
        assert_eq!(fast.0.dimensions(), slow.0.dimensions());
        let apart = fast
            .0
            .iter()
            .zip(slow.0.iter())
            .map(|(a, b)| a.abs_diff(*b));
        assert!(apart.max() <= Some(1), "the pictures differ");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_traced_shot_writes_every_frame() {
        let _gpu = GPU_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!("byard-shot-trace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.byd"), "View Main() { Text(\"traced\") }\n").unwrap();
        let (png, json) = (dir.join("shot.png"), dir.join("trace.json"));

        let result = App::new(dir.join("main.byd"))
            .size(120, 80)
            .shot(&png, &Shot::after(64).trace(&json));
        if let Err(ByardError::Platform(message)) = &result {
            if message.starts_with("no GPU") {
                return;
            }
        }
        result.unwrap();
        let text = std::fs::read_to_string(&json).unwrap();
        assert!(
            text.starts_with('[') && text.trim_end().ends_with(']'),
            "{text}"
        );
        // Frames at 0, 16, 32, 48 and 64 ms.
        assert_eq!(text.matches("\"encode.frame\"").count(), 5, "{text}");
        assert_eq!(text.matches("\"interp.render\"").count(), 5, "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A platform view's `snapshot` is drawn in its place: the headless shot
    /// has no OS view, so the picture is what the Rust type returns (RFC-0069
    /// §11). Skipped where there is no GPU.
    #[test]
    fn a_shot_draws_a_platform_views_snapshot() {
        use byard_core::render::{
            Host, Image, NativeProps, PlatformView, PlatformViewError, PlatformViewInfo,
            PlatformViewMeta,
        };

        #[derive(Default)]
        struct Solid;

        impl NativeProps for Solid {}

        impl PlatformView for Solid {
            fn create(&mut self, _host: &mut Host<'_>) -> Result<(), PlatformViewError> {
                Ok(())
            }

            fn snapshot(&self) -> Option<Image> {
                Some(Image::solid(2, 2, [255, 0, 0, 255]))
            }
        }

        impl PlatformViewMeta for Solid {
            const INFO: PlatformViewInfo = PlatformViewInfo {
                name: "ShotSolidProbe",
                props: &[],
                events: &[],
                commands: &[],
            };

            fn create() -> Box<dyn PlatformView> {
                Box::new(Self)
            }
        }
        let _gpu = GPU_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!("byard-shot-snapshot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("main.byd"),
            "View Main() { ShotSolidProbe #[width: 40, height: 20] }\n",
        )
        .unwrap();
        let png = dir.join("shot.png");
        let result = App::new(dir.join("main.byd"))
            .size(100, 50)
            .platform_view::<Solid>()
            .shot(&png, &Shot::after(0));
        if let Err(ByardError::Platform(message)) = &result {
            if message.starts_with("no GPU") {
                return;
            }
        }
        result.unwrap();
        let image = image::open(&png).unwrap().to_rgba8();
        // The element is 40x20 at the top left, the shot is 2 device pixels
        // per logical pixel: its middle is red, the picture's corner outside
        // it is not.
        assert_eq!(image.get_pixel(40, 20).0, [255, 0, 0, 255]);
        assert_ne!(image.get_pixel(180, 80).0, [255, 0, 0, 255]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A shot asked for the accessibility tree writes it, as text, from the
    /// last frame. Skipped where there is no GPU to draw the picture with.
    #[test]
    fn a_shot_can_write_the_accessibility_tree() {
        let _gpu = GPU_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!("byard-shot-access-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("main.byd"),
            "View Main() { Column { Button(\"Save\") #[width: 60, height: 30] => 0 \
             Image(\"none.png\") #[width: 10, height: 10] } }\n",
        )
        .unwrap();
        let (png, tree) = (dir.join("shot.png"), dir.join("tree.txt"));

        let result = App::new(dir.join("main.byd"))
            .size(120, 80)
            .shot(&png, &Shot::after(16).access(&tree));
        if let Err(ByardError::Platform(message)) = &result {
            if message.starts_with("no GPU") {
                return;
            }
        }
        result.unwrap();
        let text = std::fs::read_to_string(&tree).unwrap();
        assert!(text.starts_with("Button \"Save\""), "{text}");
        assert!(text.contains("\nImage (unnamed)"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
