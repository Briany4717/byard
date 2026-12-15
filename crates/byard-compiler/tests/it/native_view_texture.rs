//! RFC-0069 §10a: a native view's persistent textures are scoped to the view,
//! released when it unmounts, and handed back when the engine evicts them.
//!
//! The GPU half (upload bytes, eviction, memory) is in `byard-core`'s
//! `persistent_texture.rs`; this is the byld/Rust bridge half: what the
//! interpreter puts into a frame and what it does with a notice.

use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_compiler::symbol::Symbol;
use byard_core::frame::RenderFrame;
use byard_core::render::{
    ImageFit, Layout, NativeProps, NativeView, NativeViewId, NativeViewInfo, NativeViewMeta,
    OwnedTextureSource, RenderCtx, TextureDesc, TextureFormat, TextureKey, TextureLost,
};

/// What `on_texture_lost` was told, the test's back channel into a view the
/// interpreter owns.
static LOST: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());

#[derive(Default)]
struct Snapshot;

impl NativeProps for Snapshot {}

impl NativeView for Snapshot {
    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        let texture = cx.texture(
            TextureKey::new(9),
            TextureDesc::new((4, 4), TextureFormat::Rgba8Srgb),
        );
        cx.write_texture(texture.key(), (0, 0, 4, 4), vec![7u8; 4 * 4 * 4]);
        cx.draw_texture(texture, layout, ImageFit::Fill);
    }

    fn on_texture_lost(&mut self, key: TextureKey) {
        LOST.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(key.raw());
    }
}

impl NativeViewMeta for Snapshot {
    const INFO: NativeViewInfo = NativeViewInfo {
        name: "TestSnapshot",
        props: &[],
        events: &[],
        commands: &[],
    };

    fn create() -> Box<dyn NativeView> {
        Box::new(Self)
    }
}

static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
static REGISTERED: std::sync::Once = std::sync::Once::new();

fn registered() {
    REGISTERED.call_once(|| {
        byard_core::render::registry::register::<Snapshot>();
    });
}

const SOURCE: &str = "View Main() { var show: Bool = true \
    Column { when show { TestSnapshot #[width: 40, height: 40] } } }";

struct Harness {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    frame: RenderFrame,
}

impl Harness {
    fn new() -> Self {
        registered();
        LOST.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        let parsed = parse(SOURCE);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut interp = Interpreter::new();
        interp.load_views(&parsed.views);
        let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
        let tree = interp.lower_view(&parsed.views[0], &known);
        interp.tick();
        let mut harness = Self {
            interp,
            tree,
            frame: RenderFrame::new(),
        };
        harness.render();
        harness
    }

    fn render(&mut self) {
        self.frame.clear();
        self.interp
            .render(&self.tree, &mut self.frame, 200.0, 200.0);
    }

    /// Lowers the program again, as a hot reload or a structural change does:
    /// the old tree's native views unmount and new ones mount.
    fn relower(&mut self) {
        let parsed = parse(SOURCE);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
        self.tree = self.interp.lower_view(&parsed.views[0], &known);
        self.interp.tick();
        self.render();
    }

    fn set_show(&mut self, show: bool) {
        let signal = self
            .interp
            .var_signal(&Symbol::intern("show"))
            .expect("the source declares `show`");
        self.interp.write_var(signal, Value::Bool(show));
        self.interp.tick();
        self.render();
    }

    /// The identity of the mounted view, as its drawn batch names it.
    fn view_id(&self) -> NativeViewId {
        self.frame
            .native_batches()
            .iter()
            .find_map(|batch| batch.texture.map(|texture| texture.view))
            .expect("the view drew a persistent texture")
    }
}

fn lost() -> Vec<u64> {
    LOST.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

#[test]
fn an_unmounted_views_textures_are_released_into_the_next_frame() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut harness = Harness::new();
    let view = harness.view_id();

    harness.set_show(false);
    harness.relower();
    let released: Vec<NativeViewId> = harness
        .frame
        .native_textures()
        .iter()
        .filter_map(|request| match request.source {
            OwnedTextureSource::ReleaseView { view } => Some(view),
            _ => None,
        })
        .collect();
    assert_eq!(
        released,
        vec![view],
        "the view that went away is what the encoder frees"
    );
}

#[test]
fn an_evicted_texture_is_handed_to_the_view_that_owned_it() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut harness = Harness::new();
    let view = harness.view_id();

    harness.interp.on_texture_lost(&[TextureLost {
        view,
        key: TextureKey::new(9),
    }]);
    assert_eq!(lost(), vec![9], "the view was told which key it lost");
}

#[test]
fn a_notice_for_a_view_that_unmounted_is_dropped() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut harness = Harness::new();
    let view = harness.view_id();
    harness.set_show(false);
    harness.relower();

    harness.interp.on_texture_lost(&[TextureLost {
        view,
        key: TextureKey::new(9),
    }]);
    assert!(
        lost().is_empty(),
        "a stale notice must not land in a view that inherited the slot"
    );
}
