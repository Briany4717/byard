//! `on memory_pressure(level) => action`: OS memory pressure notifications
//! (RFC-0072 §4).

use byard_compiler::diagnostics::CompileError;
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::resolve::{PackageProvider, SourceFile, resolve_program};
use byard_core::frame::RenderFrame;
use byard_core::render::{
    Layout, NativeProps, NativeView, NativeViewInfo, NativeViewMeta, RenderCtx,
};
use byard_core::{EventKind, InputEvent, InputPayload, MemoryPressure};
use std::sync::{Arc, Mutex};

struct NoPackages;

impl PackageProvider for NoPackages {
    fn package_files(&mut self, _: &str, _: &str) -> Result<Vec<SourceFile>, String> {
        Err("no packages in this test".to_string())
    }
}

fn resolve_and_check(source: &str) -> byard_compiler::resolve::ResolvedProgram {
    resolve_program(
        vec![SourceFile {
            name: "main.byd".to_string(),
            source: source.to_string(),
        }],
        &mut NoPackages,
    )
}

struct TestApp {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    frame: RenderFrame,
    now: u32,
}

impl TestApp {
    fn start(source: &str, hook: impl FnMut(MemoryPressure) + 'static) -> Self {
        let program = resolve_and_check(source);
        assert!(
            program.errors.is_empty(),
            "check errors: {:?}",
            program.errors
        );

        let mut interp = Interpreter::new();
        interp.set_memory_pressure_hook(Box::new(hook));
        interp.load_views(&program.views);
        let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
        let root = byard_compiler::parser::ast::root_view(&program.views).unwrap();
        let tree = interp.lower_view(root, &known);
        assert!(
            interp.errors().is_empty(),
            "lower errors: {:?}",
            interp.errors()
        );

        let mut app = Self {
            interp,
            tree,
            frame: RenderFrame::new(),
            now: 0,
        };
        app.step(&[]);
        app
    }

    fn step(&mut self, events: &[InputEvent]) {
        self.interp.set_now_ms(self.now);
        self.interp.dispatch_events(events);
        self.interp.tick();
        self.frame.clear();
        self.interp
            .render(&self.tree, &mut self.frame, 400.0, 300.0);
        self.now += 16;
    }

    fn inject_pressure(&mut self, level: MemoryPressure) {
        let event = InputEvent {
            surface: byard_core::SurfaceId::MAIN,
            kind: EventKind::MemoryPressure,
            pos: (0.0, 0.0),
            delta: (0.0, 0.0),
            payload: Some(InputPayload::MemoryPressure(level)),
            time_ms: u64::from(self.now),
            mods: byard_core::KeyModifiers::default(),
            ..InputEvent::default()
        };
        self.step(&[event]);
    }

    fn tap(&mut self, label: &str) {
        let line = self
            .frame
            .texts()
            .iter()
            .find(|t| t.text == label)
            .unwrap_or_else(|| panic!("missing text {label}: {:?}", self.texts()));
        let pos = (line.x + 2.0, line.y + line.font_size * 0.5);
        let at = |kind, t| InputEvent {
            surface: byard_core::SurfaceId::MAIN,
            kind,
            pos,
            delta: (0.0, 0.0),
            payload: None,
            time_ms: t,
            mods: byard_core::KeyModifiers::default(),
            ..InputEvent::default()
        };
        let t = u64::from(self.now);
        self.step(&[
            at(EventKind::PointerDown, t),
            at(EventKind::PointerUp, t + 8),
        ]);
    }

    fn texts(&self) -> Vec<String> {
        self.frame.texts().iter().map(|t| t.text.clone()).collect()
    }
}

#[derive(Default)]
struct PressureRecorderView;

static NATIVE_LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());

impl NativeProps for PressureRecorderView {
    fn set_prop(&mut self, _name: &str, _value: &byard_core::bridge::HostValue) {}
}

impl NativeView for PressureRecorderView {
    fn render(&mut self, _layout: Layout, _cx: &mut RenderCtx<'_>) {}

    fn on_memory_pressure(&mut self, level: MemoryPressure) {
        NATIVE_LOG
            .lock()
            .unwrap()
            .push(format!("native:{}", level.as_str()));
    }
}

impl NativeViewMeta for PressureRecorderView {
    const INFO: NativeViewInfo = NativeViewInfo {
        name: "PressureRecorder",
        props: &[],
        events: &[],
        commands: &[],
    };

    fn create() -> Box<dyn NativeView> {
        Box::new(Self)
    }
}

#[test]
fn memory_pressure_type_checks_and_rejects_bad_usage() {
    let valid = r#"
        View Main() {
            var last = "none"
            on memory_pressure(level) => match level {
                .moderate => last = "moderate",
                .critical => last = "critical",
            }
            Text(last)
        }
    "#;
    let ok = resolve_and_check(valid);
    assert!(ok.errors.is_empty(), "{:?}", ok.errors);

    let bad_case = r#"
        View Main() {
            on memory_pressure(level) => match level {
                .moderate => {},
                .severe => {},
                _ => {},
            }
            Text("hi")
        }
    "#;
    assert!(
        !resolve_and_check(bad_case).errors.is_empty(),
        "expected error for .severe"
    );

    let type_mismatch = r#"
        fn takes_int(x: Int) -> Int => x
        View Main() {
            on memory_pressure(level) => {
                let _n = takes_int(level)
            }
            Text("hi")
        }
    "#;
    assert!(
        !resolve_and_check(type_mismatch).errors.is_empty(),
        "expected type error passing MemoryPressure to Int"
    );
}

#[test]
fn reserved_type_name_memory_pressure_is_rejected() {
    for decl in [
        "enum MemoryPressure { moderate, critical }",
        "type MemoryPressure = { value: Int }",
        "store MemoryPressure { count: Int }",
        "context MemoryPressure { count: Int }",
    ] {
        let src = format!("{decl}\nView Main() {{ Text(\"hi\") }}");
        let program = resolve_program(
            vec![SourceFile {
                name: "main.byd".to_string(),
                source: src,
            }],
            &mut NoPackages,
        );
        assert!(
            program.errors.iter().any(|e| matches!(
                e,
                CompileError::ReservedTypeName { name, .. } if name == "MemoryPressure"
            )),
            "expected ReservedTypeName for `{decl}`, got {:?}",
            program.errors
        );
    }
}

#[test]
fn mount_order_app_hook_and_native_view_run_in_spec_order() {
    static SERIAL: Mutex<()> = Mutex::new(());
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    let _guard = SERIAL.lock().unwrap();
    REGISTERED.call_once(|| {
        byard_core::render::registry::register::<PressureRecorderView>();
    });

    NATIVE_LOG.lock().unwrap().clear();

    let src = r#"
        View Child(name: Str, report: Fn(Str)) {
            on memory_pressure(level) => report("{name}:{level}")
            Text(name)
        }
        View Main() {
            var show_optional = false
            var log = ""
            on memory_pressure(level) => log = "{log},root:{level}"
            Column {
                Text("log:{log}")
                Child("first", report: |s| log = "{log},{s}")
                when show_optional {
                    Child("hidden", report: |s| log = "{log},{s}")
                }
                Column {
                    on memory_pressure(level) => log = "{log},nested:{level}"
                    PressureRecorder()
                }
                Button("toggle") => show_optional = !show_optional
                Button("clear") => log = ""
            }
        }
    "#;

    let mut app = TestApp::start(src, |level| {
        NATIVE_LOG
            .lock()
            .unwrap()
            .push(format!("app:{}", level.as_str()));
    });

    // Initially `show_optional` is false, so `hidden` must not run.
    app.inject_pressure(MemoryPressure::Moderate);
    assert!(
        app.texts()
            .iter()
            .any(|t| t == "log:,root:moderate,first:moderate,nested:moderate"),
        "texts were: {:?}",
        app.texts()
    );
    assert_eq!(
        std::mem::take(&mut *NATIVE_LOG.lock().unwrap()),
        vec!["app:moderate", "native:moderate"]
    );

    // Clear log, mount `hidden`, and inject critical pressure.
    app.tap("clear");
    app.tap("toggle");
    NATIVE_LOG.lock().unwrap().clear();
    app.inject_pressure(MemoryPressure::Critical);
    assert!(
        app.texts()
            .iter()
            .any(|t| t == "log:,root:critical,first:critical,nested:critical,hidden:critical"),
        "texts were: {:?}",
        app.texts()
    );
    assert_eq!(
        std::mem::take(&mut *NATIVE_LOG.lock().unwrap()),
        vec!["app:critical", "native:critical"]
    );

    // Unmount `hidden` again, clear log, confirm `hidden` stops running.
    app.tap("clear");
    app.tap("toggle");
    NATIVE_LOG.lock().unwrap().clear();
    app.inject_pressure(MemoryPressure::Moderate);
    assert!(
        app.texts()
            .iter()
            .any(|t| t == "log:,root:moderate,first:moderate,nested:moderate"),
        "texts were: {:?}",
        app.texts()
    );
    assert_eq!(
        std::mem::take(&mut *NATIVE_LOG.lock().unwrap()),
        vec!["app:moderate", "native:moderate"]
    );
}

#[test]
fn pressure_updates_view_state_and_formats_idempotently() {
    let src = "\
View Main() {
    var status = \"ok\"
    on memory_pressure(level) => match level {
        .moderate => status = \"trim\",
        .critical => status = \"empty\",
    }
    Text(status)
}
";
    let formatted_once = byard_compiler::fmt::format(src).expect("format ok");
    let formatted_twice = byard_compiler::fmt::format(&formatted_once).expect("format idempotent");
    assert_eq!(formatted_once, formatted_twice);

    let hook_levels = Arc::new(Mutex::new(Vec::new()));
    let hook_ref = Arc::clone(&hook_levels);
    let mut app = TestApp::start(src, move |lvl| hook_ref.lock().unwrap().push(lvl));
    assert!(app.texts().iter().any(|t| t == "ok"));

    app.inject_pressure(MemoryPressure::Moderate);
    assert!(app.texts().iter().any(|t| t == "trim"));

    app.inject_pressure(MemoryPressure::Critical);
    assert!(app.texts().iter().any(|t| t == "empty"));
    assert_eq!(
        *hook_levels.lock().unwrap(),
        vec![MemoryPressure::Moderate, MemoryPressure::Critical]
    );
}
