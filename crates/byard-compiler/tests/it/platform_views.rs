//! RFC-0069 §2 and §4 on a program of windows: an OS view is asked for on the
//! surface it is drawn in, and a navigation transition keeps that surface
//! drawing until it settles, so the screen underneath is hidden rather than
//! left showing through.

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_core::frame::RenderFrame;
use byard_core::relay::{InputSender, PlatformChangeSender};
use byard_core::render::{
    Host, NativeProps, Placement, PlatformView, PlatformViewChange, PlatformViewError,
    PlatformViewId, PlatformViewInfo, PlatformViewMeta,
};
use byard_core::{EventKind, InputEvent, KeyModifiers, SurfaceId};

struct WinProbe;

impl NativeProps for WinProbe {}

impl PlatformView for WinProbe {
    fn create(&mut self, _host: &mut Host<'_>) -> Result<(), PlatformViewError> {
        Ok(())
    }
}

impl PlatformViewMeta for WinProbe {
    const INFO: PlatformViewInfo = PlatformViewInfo {
        name: "WinProbe",
        props: &[],
        events: &[],
    };

    fn create() -> Box<dyn PlatformView> {
        Box::new(Self)
    }
}

/// A program of windows run headlessly from one interpreter, with the platform
/// views it asks the main thread for recorded in order.
struct App {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    changes: PlatformChangeSender,
    /// Every placement each view was given, with the surface it was drawn in
    /// and whether it was shown.
    placements: Vec<(SurfaceId, Placement)>,
    t: u64,
}

impl App {
    fn new(src: &str) -> Self {
        let _ = byard_core::render::platform::register::<WinProbe>();
        let parsed = parse(src);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut interp = Interpreter::new();
        interp.enable_surfaces();
        let changes = PlatformChangeSender::new();
        let (input, _input_rx) = crossbeam_channel::unbounded();
        interp.set_platform_channels(changes.clone(), InputSender::new(input));
        interp.load_views(&parsed.views);
        let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
        let main = parsed
            .views
            .iter()
            .find(|v| v.name.as_str() == "Main")
            .expect("the source has a Main view");
        let tree = interp.lower_view(main, &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut app = Self {
            interp,
            tree,
            changes,
            placements: Vec::new(),
            t: 0,
        };
        app.step();
        app
    }

    fn step(&mut self) {
        self.t += 16;
        self.interp
            .set_now_ms(u32::try_from(self.t).expect("a short test"));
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
                self.placements.push((id, placement.clone()));
            }
        }
    }

    fn tap(&mut self, surface: SurfaceId, pos: (f32, f32)) {
        self.t += 10;
        let at = |kind, t| InputEvent {
            surface,
            kind,
            pos,
            delta: (0.0, 0.0),
            payload: None,
            time_ms: t,
            mods: KeyModifiers::default(),
        };
        let t = self.t;
        self.interp.dispatch_events(&[
            at(EventKind::PointerDown, t),
            at(EventKind::PointerUp, t + 8),
        ]);
    }

    fn window(&self, title: &str) -> SurfaceId {
        self.interp
            .surface_ids()
            .into_iter()
            .find(|id| {
                self.interp
                    .surface_spec(*id)
                    .is_some_and(|spec| spec.title == title)
            })
            .unwrap_or_else(|| panic!("no window titled {title:?}"))
    }

    /// Every `Create` the program queued, with the surface it names.
    fn creates(&self) -> Vec<(PlatformViewId, SurfaceId)> {
        self.changes
            .drain()
            .into_iter()
            .filter_map(|c| match c {
                PlatformViewChange::Create { view, surface, .. } => Some((view, surface)),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn a_view_is_created_on_the_window_it_is_drawn_in() {
    let mut app = App::new(
        r#"
View Main() {
    Window #[title: "A", width: 300, height: 200] {
        WinProbe #[width: 100, height: 50]
    }
    Window #[title: "B", width: 300, height: 200] {
        WinProbe #[width: 80, height: 40]
    }
}
"#,
    );
    app.step();
    let a = app.window("A");
    let b = app.window("B");
    let creates = app.creates();
    assert_eq!(creates.len(), 2, "each element asks once: {creates:?}");
    let mut surfaces: Vec<SurfaceId> = creates.iter().map(|(_, s)| *s).collect();
    surfaces.sort();
    let mut expected = vec![a, b];
    expected.sort();
    assert_eq!(
        surfaces, expected,
        "the create names the window the element is drawn in, not the main surface"
    );
}
