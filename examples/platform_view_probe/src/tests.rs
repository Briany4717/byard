//! The example, built and driven headlessly (RFC-0069 §3).
//!
//! These read the program exactly as `byard check` and `byard run` do, mount
//! the real `Probe`, and make the same compositor calls `byard shot` makes, so
//! CI keeps the `.byd` checked, the Rust compiled, and every placement the
//! picture promises under test. No window is opened.

use std::path::Path;

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::ast::root_view;
use byard_core::frame::RenderFrame;
use byard_core::relay::{InputSender, PlatformChangeSender};
use byard_core::render::platform;
use byard_core::surface::Size;
use byard_core::surface::placement::arrange;
use byard_core::{
    EventKind, InputEvent, KeyModifiers, ScreenInfo, SurfaceChange, SurfaceId, SurfaceSpec,
};

use crate::probe::Probe;

/// The app as the runtime sees it: sources resolved, the real `Probe`
/// registered, and a compositor that places panels and hands out sizes.
struct Scene {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    /// Every surface the program asked the platform for.
    known: Vec<(SurfaceId, SurfaceSpec)>,
    /// The latest placement of each view, with the surface it was drawn on.
    placements: Vec<(SurfaceId, byard_core::render::Placement)>,
    /// The last frame each surface was drawn into.
    frames: Vec<(SurfaceId, RenderFrame)>,
    changes: PlatformChangeSender,
    t: u64,
}

impl Scene {
    fn new() -> Self {
        // Before `resolve_project`, which declares a stand-in for any view the
        // Rust has not registered: the first registration of a name wins.
        let _ = platform::register::<Probe>();

        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let manifest = byard_project::manifest::Manifest::discover(Some(dir))
            .expect("the example has a byard.toml");
        let (program, _) =
            byard_project::deps::resolve_project(&manifest).expect("the example's sources resolve");
        assert!(program.errors.is_empty(), "{:?}", program.errors);

        let mut interp = Interpreter::new();
        interp.enable_surfaces();
        interp.set_default_namespace("platform-view-probe");
        interp.set_screens(vec![ScreenInfo::new("screen-1", 1280.0, 800.0)]);
        let changes = PlatformChangeSender::new();
        let (input, _input_rx) = crossbeam_channel::unbounded();
        interp.set_platform_channels(changes.clone(), InputSender::new(input));
        interp.set_theme(manifest.theme);
        interp.load_views(&program.views);
        let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
        let root = root_view(&program.views).expect("the example has a root view");
        let tree = interp.lower_view(root, &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut scene = Self {
            interp,
            tree,
            known: Vec::new(),
            placements: Vec::new(),
            frames: Vec::new(),
            changes,
            t: 0,
        };
        scene.settle();
        scene
    }

    fn step(&mut self, events: &[InputEvent]) {
        self.t += 16;
        self.interp
            .set_now_ms(u32::try_from(self.t).expect("a short test"));
        self.interp.dispatch_events(events);
        self.interp.tick();
        let mut out = Vec::new();
        self.interp.render_surfaces(
            &self.tree,
            &mut || {
                let mut frame = RenderFrame::new();
                frame.request_full_redraw();
                frame
            },
            &mut out,
        );
        for (id, frame) in out {
            for placement in frame.placements() {
                self.record(id, placement.clone());
            }
            match self.frames.iter_mut().find(|(i, _)| *i == id) {
                Some(slot) => slot.1 = frame,
                None => self.frames.push((id, frame)),
            }
        }
        for change in self.interp.take_surface_changes() {
            match change {
                SurfaceChange::Create { id, spec } => self.known.push((id, spec)),
                SurfaceChange::Configure { id, spec } => {
                    if let Some(known) = self.known.iter_mut().find(|(i, _)| *i == id) {
                        known.1 = spec;
                    }
                }
                SurfaceChange::Destroy { id } => {
                    self.known.retain(|(i, _)| *i != id);
                    self.placements.retain(|(i, _)| *i != id);
                }
                SurfaceChange::InputRegion { .. } => {}
            }
        }
        // The change queue is for a host; a test only needs the interpreter's
        // side of it, and draining keeps a long run's queue from growing.
        let _ = self.changes.drain();
        self.compose();
    }

    /// What the compositor does: place every panel and tell the program how big
    /// each one was configured. The sizes are the example's own small ones, so
    /// the conversions cannot lose anything at test scale.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "the example's panel sizes are small: the conversions are exact"
    )]
    fn compose(&mut self) {
        let mut ids = Vec::new();
        let mut layers = Vec::new();
        for (id, spec) in &self.known {
            let Some(layer) = &spec.layer else {
                continue;
            };
            ids.push(*id);
            layers.push(layer.layer_surface(Size::new(spec.size.0 as i32, spec.size.1 as i32)));
        }
        if layers.is_empty() {
            return;
        }
        let placed = arrange(Size::new(1280, 800), &layers).expect("the panel is arranged");
        for (id, placed) in ids.iter().zip(&placed.surfaces) {
            self.interp.set_surface_size(
                *id,
                (
                    placed.configure.width as f32,
                    placed.configure.height as f32,
                ),
            );
        }
    }

    fn settle(&mut self) {
        for _ in 0..4 {
            self.step(&[]);
        }
    }

    fn record(&mut self, surface: SurfaceId, placement: byard_core::render::Placement) {
        if let Some(slot) = self
            .placements
            .iter_mut()
            .find(|(_, p)| p.view == placement.view)
        {
            slot.0 = surface;
            slot.1 = placement;
        } else {
            self.placements.push((surface, placement));
        }
    }

    fn surface(&self, kind: fn(&SurfaceSpec) -> bool) -> SurfaceId {
        self.known
            .iter()
            .find(|(_, spec)| kind(spec))
            .map(|(id, _)| *id)
            .expect("the program made that surface")
    }

    fn window(&self) -> SurfaceId {
        self.surface(|spec| spec.layer.is_none())
    }

    fn panel(&self) -> SurfaceId {
        self.surface(|spec| spec.layer.is_some())
    }

    fn on(&self, surface: SurfaceId) -> Vec<&byard_core::render::Placement> {
        self.placements
            .iter()
            .filter(|(id, p)| *id == surface && p.visible)
            .map(|(_, p)| p)
            .collect()
    }

    /// The most recent placement of the visible probe of `size` on `surface`.
    fn probe(
        &self,
        surface: SurfaceId,
        size: (f32, f32),
    ) -> Option<&byard_core::render::Placement> {
        self.placements
            .iter()
            .rev()
            .find(|(id, p)| *id == surface && p.visible && is(p, size))
            .map(|(_, p)| p)
    }

    /// The rectangle of the one box on `surface` sized `size`: a button whose
    /// centre a tap can reach.
    fn button(&self, surface: SurfaceId, size: (f32, f32)) -> [f32; 4] {
        self.frames
            .iter()
            .rev()
            .find(|(id, _)| *id == surface)
            .and_then(|(_, frame)| {
                frame
                    .instances()
                    .iter()
                    .map(|b| b.rect)
                    .find(|r| (r[2] - size.0).abs() < 0.5 && (r[3] - size.1).abs() < 0.5)
            })
            .unwrap_or_else(|| panic!("no {size:?} box on surface {surface:?}"))
    }

    /// The one box on `surface` this tall, whose width is the button's own.
    fn button_tall(&self, surface: SurfaceId, height: f32) -> [f32; 4] {
        self.frames
            .iter()
            .rev()
            .find(|(id, _)| *id == surface)
            .and_then(|(_, frame)| {
                frame
                    .instances()
                    .iter()
                    .map(|b| b.rect)
                    .find(|r| (r[3] - height).abs() < 0.5)
            })
            .unwrap_or_else(|| panic!("no {height} tall box on surface {surface:?}"))
    }

    fn tap(&mut self, surface: SurfaceId, rect: [f32; 4]) {
        self.t += 10;
        let pos = (rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0);
        let at = |kind, t| InputEvent {
            surface,
            kind,
            pos,
            delta: (0.0, 0.0),
            payload: None,
            time_ms: t,
            mods: KeyModifiers::default(),
            ..InputEvent::default()
        };
        let t = self.t;
        self.step(&[
            at(EventKind::PointerDown, t),
            at(EventKind::PointerUp, t + 8),
        ]);
        self.settle();
    }

    fn wheel(&mut self, surface: SurfaceId, pos: (f32, f32), delta: (f32, f32)) {
        self.t += 16;
        let event = InputEvent {
            surface,
            kind: EventKind::Wheel,
            pos,
            delta,
            payload: None,
            time_ms: self.t,
            mods: KeyModifiers::default(),
            ..InputEvent::default()
        };
        self.step(&[event]);
    }
}

fn is(placement: &byard_core::render::Placement, (w, h): (f32, f32)) -> bool {
    (placement.rect.width - w).abs() < 0.5 && (placement.rect.height - h).abs() < 0.5
}

#[test]
fn the_example_checks_and_places_the_four_window_probes_and_the_panel_one() {
    let scene = Scene::new();
    let window = scene.window();
    let visible = scene.on(window);
    for size in [
        (300.0, 160.0),
        (276.0, 140.0),
        (276.0, 150.0),
        (280.0, 130.0),
    ] {
        assert!(
            visible.iter().any(|p| is(p, size)),
            "the {size:?} probe is placed: {visible:?}"
        );
    }
    assert_eq!(visible.len(), 4, "four probes, one per case: {visible:?}");

    let panel = scene.panel();
    assert!(
        scene.probe(panel, (380.0, 54.0)).is_some(),
        "the layer surface hosts its probe: {:?}",
        scene.on(panel)
    );
}

#[test]
fn a_scrolled_probe_moves_up_with_its_content_and_is_clipped() {
    let mut scene = Scene::new();
    let window = scene.window();
    let before = scene
        .probe(window, (276.0, 140.0))
        .expect("the scrolled probe is placed")
        .clone();
    assert!(before.clip.is_some(), "a ScrollView clips what it shows");
    let at = (
        before.rect.x + before.rect.width / 2.0,
        before.rect.y + before.rect.height / 2.0,
    );
    scene.wheel(window, at, (0.0, -1.0));
    scene.settle();
    let after = scene
        .probe(window, (276.0, 140.0))
        .expect("the probe is still in view");
    assert!(
        after.rect.y < before.rect.y - 1.0,
        "one notch scrolls it up: {:?} then {:?}",
        before.rect,
        after.rect
    );
    assert_eq!(
        after.rect.x, before.rect.x,
        "a vertical scroll does not move it sideways"
    );
}

#[test]
fn pushing_a_route_hides_the_probe_of_the_screen_underneath() {
    let mut scene = Scene::new();
    let window = scene.window();
    assert!(
        scene.probe(window, (276.0, 150.0)).is_some(),
        "the root screen's probe is placed"
    );
    let push = scene.button(window, (296.0, 40.0));
    scene.tap(window, push);
    for _ in 0..60 {
        scene.step(&[]);
    }
    let nav: Vec<_> = scene
        .placements
        .iter()
        .filter(|(id, p)| *id == window && is(p, (276.0, 150.0)))
        .map(|(_, p)| p)
        .collect();
    let shown: Vec<_> = nav.iter().filter(|p| p.visible).collect();
    assert_eq!(
        shown.len(),
        1,
        "after the push only the detail screen's probe shows: {nav:?}"
    );
    assert!(
        nav.iter().any(|p| !p.visible),
        "the covered screen's view is hidden, not destroyed: {nav:?}"
    );
}

#[test]
fn the_probe_follows_every_frame_of_the_button_s_spring() {
    let mut scene = Scene::new();
    let window = scene.window();
    let before = scene
        .probe(window, (280.0, 130.0))
        .expect("the animated case's probe is placed")
        .rect
        .x;
    let widen = scene.button(window, (120.0, 52.0));
    scene.tap(window, widen);
    let mut xs = Vec::new();
    for _ in 0..24 {
        scene.step(&[]);
        if let Some(p) = scene.probe(window, (280.0, 130.0)) {
            xs.push(p.rect.x);
        }
    }
    assert!(
        xs.first().is_some_and(|x| *x > before + 1.0),
        "the widening button pushes the probe: {before} then {xs:?}"
    );
    assert!(
        xs.windows(2).any(|w| (w[0] - w[1]).abs() > 0.1),
        "it moves on more than one frame of the spring: {xs:?}"
    );
    let settled = *xs.last().expect("a placement every step");
    assert!(
        settled > before + 100.0,
        "the spring ends with the button wide: {before} then {settled}"
    );
}

#[test]
fn the_panel_s_probe_is_hidden_and_shown_by_its_toggle() {
    let mut scene = Scene::new();
    let panel = scene.panel();
    assert!(
        scene.probe(panel, (380.0, 54.0)).is_some(),
        "the panel starts with its probe"
    );
    let toggle = scene.button_tall(panel, 32.0);
    scene.tap(panel, toggle);
    assert!(
        scene.probe(panel, (380.0, 54.0)).is_none(),
        "nothing of it is on the layer surface: {:?}",
        scene.on(panel)
    );
    assert!(
        scene
            .placements
            .iter()
            .any(|(id, p)| *id == panel && !p.visible && is(p, (380.0, 54.0))),
        "the turned-off probe is hidden, not forgotten"
    );
    let toggle = scene.button_tall(panel, 32.0);
    scene.tap(panel, toggle);
    assert!(
        scene.probe(panel, (380.0, 54.0)).is_some(),
        "the toggle brings it back: {:?}",
        scene.on(panel)
    );
}
