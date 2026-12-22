//! A native view takes what its app shares with it when it mounts
//! (`Interpreter::set_native_shared`, RFC-0077 §7), and an app that shares
//! nothing gives it nothing.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::parse;
use byard_core::render::{
    AttachCtx, Layout, NativeProps, NativeView, NativeViewInfo, NativeViewMeta, RenderCtx, Shared,
};

/// What the app shares: a count of the views that found it.
#[derive(Default)]
struct Counter(AtomicUsize);

#[derive(Default)]
struct SharedProbe;

impl NativeProps for SharedProbe {}

impl NativeView for SharedProbe {
    fn attach(&mut self, cx: &AttachCtx<'_>) {
        if let Some(counter) = cx.shared::<Counter>() {
            counter.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn render(&mut self, _layout: Layout, _cx: &mut RenderCtx<'_>) {}
}

impl NativeViewMeta for SharedProbe {
    const INFO: NativeViewInfo = NativeViewInfo {
        name: "SharedProbe",
        props: &[],
        events: &[],
        commands: &[],
    };

    fn create() -> Box<dyn NativeView> {
        Box::new(Self)
    }
}

fn mount(shared: Option<Shared>) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        byard_core::render::registry::register::<SharedProbe>();
    });
    let parsed = parse("View Main() { Row { SharedProbe SharedProbe } }");
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    if let Some(shared) = shared {
        interp.set_native_shared(shared);
    }
    interp.load_views(&parsed.views);
    let _ = interp.lower_view(&parsed.views[0], &["Main"]);
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
}

#[test]
fn every_view_finds_what_its_app_shares() {
    let counter = Arc::new(Counter::default());
    let mut shared = Shared::new();
    shared.insert(Arc::clone(&counter));
    mount(Some(shared));
    assert_eq!(counter.0.load(Ordering::SeqCst), 2);

    // Another app in the same process shares its own.
    let other = Arc::new(Counter::default());
    let mut shared = Shared::new();
    shared.insert(Arc::clone(&other));
    mount(Some(shared));
    assert_eq!(other.0.load(Ordering::SeqCst), 2);
    assert_eq!(
        counter.0.load(Ordering::SeqCst),
        2,
        "the first app's is its own"
    );
}

#[test]
fn a_view_of_an_app_that_shares_nothing_finds_nothing() {
    // Mounting must not panic or find another test's value.
    mount(None);
}

#[derive(Default)]
struct LateProbe;

impl NativeProps for LateProbe {}

impl NativeView for LateProbe {
    fn attach(&mut self, cx: &AttachCtx<'_>) {
        if let Some(counter) = cx.shared::<Counter>() {
            counter.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn render(&mut self, _layout: Layout, _cx: &mut RenderCtx<'_>) {}
}

impl NativeViewMeta for LateProbe {
    const INFO: NativeViewInfo = NativeViewInfo {
        name: "LateProbe",
        props: &[],
        events: &[],
        commands: &[],
    };

    fn create() -> Box<dyn NativeView> {
        Box::new(Self)
    }
}

/// A project is read before its Rust registers the view it declares: what is
/// mounted is the view, not the stand-in of the declaration.
#[test]
fn a_view_registered_after_its_project_was_read_is_mounted() {
    let declared = [Arc::new(byard_compiler::resolve::NativeViewDecl {
        platform: false,
        name: "LateProbe".to_string(),
        props: Vec::new(),
        events: Vec::new(),
        commands: Vec::new(),
    })];
    let parsed = byard_compiler::parser::parse_with_views(
        "View Main() { Row { LateProbe } }",
        byard_compiler::edition::Edition::default(),
        &declared,
    );
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    byard_core::render::registry::register::<LateProbe>();

    let counter = Arc::new(Counter::default());
    let mut shared = Shared::new();
    shared.insert(Arc::clone(&counter));
    let mut interp = Interpreter::new();
    interp.set_native_shared(shared);
    interp.load_views(&parsed.views);
    let _ = interp.lower_view(&parsed.views[0], &["Main"]);
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    assert_eq!(counter.0.load(Ordering::SeqCst), 1);
}
