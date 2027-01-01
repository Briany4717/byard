//! Headless startup, contract validation, shared-document editing, close, and
//! interaction checks for Iris built with `IRIS_AOT_CLI`.

#[cfg(iris_aot)]
mod aot {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use byard_core::access::{AccessFlags, AccessRole};
    use byard_core::bridge::contract::{AnswerRef, Descriptor, MethodRef, TypeRef};
    use byard_core::bridge::{BoxFuture, Controller, HostValue};
    use byard_core::code::{Pos, Selection};
    use byard_core::platform::{EventKind, ImeEvent, InputEvent, InputPayload, PointerButton};
    use byard_core::relay::Relay;
    use byard_core::{
        ByardError, KeyModifiers, LogicRuntime, RegistrationError, SurfaceChange, SurfaceId,
    };
    use byard_platform::aot::{SharedProgram, WindowRuntime};
    use iris::layout::{Layout, Shelf};
    use iris::running::DiscoverySource;
    use iris::{Designer, Finder, Iris, Start};

    const WAIT: Duration = Duration::from_secs(20);
    const MAIN_SRC: &str = "View Main() {\n    Text(\"hello\")\n}\n";

    fn scratch(name: &str) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("iris-aot-{name}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn run_dir(base: &Path) -> PathBuf {
        let dir = base.join("run");
        std::fs::create_dir_all(&dir).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        dir
    }

    fn temp_project(base: &Path) -> PathBuf {
        let root = base.join("proj");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("byard.toml"),
            "[project]\nname = \"aot-test\"\nentry = \"src/main.byd\"\n",
        )
        .unwrap();
        std::fs::write(root.join("src/main.byd"), MAIN_SRC).unwrap();
        root.canonicalize().unwrap()
    }

    fn save_code_layout(data: &Path, root: &Path) {
        Shelf::at(data)
            .save_layout(
                root,
                &Layout {
                    mode: "code".to_string(),
                    tabs: vec!["src/main.byd".to_string()],
                    active: "src/main.byd".to_string(),
                    expanded: vec![String::new(), "src".to_string()],
                    ..Layout::default()
                },
            )
            .unwrap();
    }

    fn make_runtime(
        data: &Path,
        run: &Path,
        start: Start,
        lang: iris::words::Language,
    ) -> (
        WindowRuntime<SharedProgram<iris::compiled::View>>,
        Relay,
        Arc<iris::buffers::Buffers>,
        Arc<byard::Words>,
    ) {
        let relay = Relay::new().unwrap();
        relay.set_access_active(true);
        let iris =
            Iris::with_source_and_link(data, Arc::new(DiscoverySource::at(run)), start, None)
                .with_system_language(lang);
        let buffers = iris.buffers();
        let words = iris.words();
        let designer =
            Designer::with_clipboard(Box::new(byard_core::clipboard::MemoryClipboard::new()));
        let finder = Finder::in_memory();
        let runtime = iris::with_parts(iris, designer, finder)
            .compiled_windows_runtime(
                iris::compiled::program(),
                iris::compiled::services(),
                &relay,
            )
            .unwrap();
        (runtime, relay, buffers, words)
    }

    fn drain_io(
        runtime: &mut WindowRuntime<SharedProgram<iris::compiled::View>>,
        relay: &Relay,
    ) -> bool {
        let mut results = Vec::new();
        while let Some(item) = relay.try_recv_io_result() {
            results.push(item);
        }
        if results.is_empty() {
            return false;
        }
        runtime.apply_io_results(results)
    }

    fn pump_until(
        runtime: &mut WindowRuntime<SharedProgram<iris::compiled::View>>,
        relay: &Relay,
        changes: &mut Vec<SurfaceChange>,
        what: &str,
        mut done: impl FnMut(&[SurfaceChange], &Relay) -> bool,
    ) {
        let deadline = Instant::now() + WAIT;
        loop {
            drain_io(runtime, relay);
            runtime.evaluate_surfaces(relay, &[]);
            changes.extend(relay.drain_surface_changes());
            if done(changes, relay) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}; changes={changes:?}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn send(
        runtime: &mut WindowRuntime<SharedProgram<iris::compiled::View>>,
        relay: &Relay,
        changes: &mut Vec<SurfaceChange>,
        events: &[InputEvent],
    ) {
        drain_io(runtime, relay);
        runtime.evaluate_surfaces(relay, events);
        changes.extend(relay.drain_surface_changes());
    }

    fn send_chord(
        runtime: &mut WindowRuntime<SharedProgram<iris::compiled::View>>,
        relay: &Relay,
        changes: &mut Vec<SurfaceChange>,
        surface: SurfaceId,
        chord: &str,
    ) {
        let (mods, name) = KeyModifiers::parse_chord(chord).unwrap();
        let down = InputEvent {
            surface,
            kind: EventKind::KeyDown,
            payload: Some(InputPayload::Key(name.to_owned())),
            mods,
            ..InputEvent::default()
        };
        let up = InputEvent {
            surface,
            kind: EventKind::KeyUp,
            payload: Some(InputPayload::Key(name.as_str().to_owned())),
            mods,
            ..InputEvent::default()
        };
        send(runtime, relay, changes, &[down, up]);
    }

    fn type_chars(
        runtime: &mut WindowRuntime<SharedProgram<iris::compiled::View>>,
        relay: &Relay,
        changes: &mut Vec<SurfaceChange>,
        surface: SurfaceId,
        text: &str,
    ) {
        for ch in text.chars() {
            if ch == '\n' {
                send_chord(runtime, relay, changes, surface, "enter");
            } else {
                let ev = InputEvent {
                    surface,
                    kind: EventKind::TextInput,
                    payload: Some(InputPayload::Key(ch.to_string())),
                    ..InputEvent::default()
                };
                send(runtime, relay, changes, &[ev]);
            }
        }
    }

    // Match a painted code row to the editor's hit bounds. Other views can
    // paint the same text while the workspace is still being laid out.
    fn editor_point(frame: &byard_core::frame::RenderFrame, needle: &str) -> Option<(f32, f32)> {
        let tree = frame.access()?;
        frame.texts().iter().rev().find_map(|line| {
            let point = (line.x + 4.0, line.y + line.font_size * 0.5);
            (line.text.contains(needle)
                && tree.nodes.iter().any(|node| {
                    node.role == AccessRole::TextInput
                        && node.bounds.height > line.font_size * 3.0
                        && node.bounds.contains(point.0, point.1)
                }))
            .then_some(point)
        })
    }

    fn find_text_center(relay: &Relay, surface: SurfaceId, needle: &str) -> Option<(f32, f32)> {
        let frame = relay.current_for(surface)?;
        editor_point(&frame, needle)
    }

    fn editor_focused(frame: &byard_core::frame::RenderFrame, point: (f32, f32)) -> bool {
        frame.access().is_some_and(|tree| {
            tree.nodes.iter().any(|node| {
                node.role == AccessRole::TextInput
                    && node.bounds.contains(point.0, point.1)
                    && node.flags.contains(AccessFlags::FOCUSED)
            })
        })
    }

    fn editor_selection(buffers: &iris::buffers::Buffers, file: &Path) -> Option<Selection> {
        let file = file.canonicalize().ok()?;
        let key = iris::buffers::Buffers::key_of(&file);
        let documents = buffers.documents();
        let doc = documents.get(&key)?;
        Some(doc.read(byard_core::code::Buffer::selection))
    }

    fn doc_text(buffers: &iris::buffers::Buffers, file: &Path) -> Option<String> {
        let file = file.canonicalize().ok()?;
        let key = iris::buffers::Buffers::key_of(&file);
        buffers.documents().get(&key).map(|doc| doc.snapshot().text)
    }

    struct WrongIris;

    impl Controller for WrongIris {
        fn type_name(&self) -> &'static str {
            "Iris"
        }

        fn descriptor(&self) -> Option<&'static Descriptor> {
            static DESC: Descriptor = Descriptor {
                name: "Iris",
                version: 1,
                needs: &[],
                methods: &[MethodRef {
                    name: "launch",
                    doc: "",
                    params: &[],
                    secret: &[],
                    answer: AnswerRef::Once(TypeRef::Int {
                        min: i64::MIN,
                        max: i64::MAX,
                    }),
                    err: None,
                    mode: None,
                }],
            };
            Some(&DESC)
        }

        fn invoke(
            &self,
            _method: &str,
            _args: Vec<HostValue>,
        ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
            Box::pin(async { Ok(HostValue::Int(0)) })
        }
    }

    #[test]
    fn aot_rejects_missing_and_incompatible_contracts_before_launching_ui() {
        let relay = Relay::new().unwrap();
        relay.set_access_active(true);
        let designer =
            Designer::with_clipboard(Box::new(byard_core::clipboard::MemoryClipboard::new()));
        let finder = Finder::in_memory();

        // Missing Iris controller fails before any runtime/surface exists.
        let missing = byard::App::new(env!("CARGO_MANIFEST_DIR"))
            .provide(designer)
            .provide(finder)
            .compiled_windows_runtime(
                iris::compiled::program(),
                iris::compiled::services(),
                &relay,
            );
        match missing {
            Err(ByardError::Platform(msg)) => assert!(msg.contains("Iris"), "{msg}"),
            Ok(_) => panic!("expected missing Iris contract failure"),
            Err(other) => panic!("unexpected error: {other:?}"),
        }

        // Incompatible Iris descriptor fails with RegistrationError::Mismatch.
        let designer =
            Designer::with_clipboard(Box::new(byard_core::clipboard::MemoryClipboard::new()));
        let finder = Finder::in_memory();
        let mismatched = byard::App::new(env!("CARGO_MANIFEST_DIR"))
            .provide(WrongIris)
            .provide(designer)
            .provide(finder)
            .compiled_windows_runtime(
                iris::compiled::program(),
                iris::compiled::services(),
                &relay,
            );
        match mismatched {
            Err(ByardError::Registration(RegistrationError::Mismatch(list))) => {
                assert!(
                    list.iter().any(|m| m.controller == "Iris"),
                    "expected Iris mismatch: {list:?}"
                );
            }
            Ok(_) => panic!("expected incompatible Iris contract failure"),
            Err(other) => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn aot_startup_mounts_welcome_and_workspace_windows_after_initial_replies() {
        // Welcome window flow (no project).
        let base = scratch("welcome");
        let (mut runtime, relay, _buffers, _words) = make_runtime(
            &base.join("data"),
            &run_dir(&base),
            Start::default(),
            iris::words::Language::En,
        );
        // Before controller replies arrive, no window is painted and app stays alive.
        let first = runtime.evaluate_surfaces(&relay, &[]);
        assert_eq!(first.painted, 0);
        assert!(!runtime.quit_requested());

        let mut changes = relay.drain_surface_changes().collect::<Vec<_>>();
        pump_until(
            &mut runtime,
            &relay,
            &mut changes,
            "welcome window",
            |cs, r| {
                cs.iter().any(|c| matches!(c, SurfaceChange::Create { .. }))
                    && r.current_for(SurfaceId::MAIN).is_some()
            },
        );
        let created = changes
            .iter()
            .find_map(|c| match c {
                SurfaceChange::Create { id, spec } => Some((*id, spec)),
                _ => None,
            })
            .unwrap();
        assert_eq!(created.0, SurfaceId::MAIN);
        assert_eq!(created.1.title, "Iris");
        assert_eq!(created.1.size, (800.0, 450.0));
        let frame = relay.current_for(created.0).unwrap();
        assert!(!frame.texts().is_empty(), "welcome frame should paint text");

        // Workspace window flow (temp project opened in Code mode).
        let ws_base = scratch("workspace");
        let data = ws_base.join("data");
        let proj = temp_project(&ws_base);
        let file = proj.join("src/main.byd");
        save_code_layout(&data, &proj);
        let (mut runtime, relay, buffers, _words) = make_runtime(
            &data,
            &run_dir(&ws_base),
            Start {
                project: Some(proj),
                attach: None,
            },
            iris::words::Language::En,
        );
        let mut changes = Vec::new();
        pump_until(
            &mut runtime,
            &relay,
            &mut changes,
            "workspace window and open document",
            |cs, r| {
                cs.iter().any(|c| matches!(c, SurfaceChange::Create { .. }))
                    && doc_text(&buffers, &file).is_some()
                    && r.current_for(SurfaceId::MAIN)
                        .is_some_and(|f| f.texts().iter().any(|t| t.text.contains("main.byd")))
            },
        );
        let spec = changes
            .iter()
            .find_map(|c| match c {
                SurfaceChange::Create { spec, .. } => Some(spec),
                _ => None,
            })
            .unwrap();
        assert_eq!(spec.size, (1280.0, 720.0));
        assert!(spec.handles_close);
        assert_eq!(doc_text(&buffers, &file).as_deref(), Some(MAIN_SRC));
    }

    fn run_interpreted_edit(proj: &Path, data: &Path, run: &Path) -> String {
        let relay = Relay::new().unwrap();
        relay.set_access_active(true);
        let iris = Iris::with_source_and_link(
            data,
            Arc::new(DiscoverySource::at(run)),
            Start {
                project: Some(proj.to_path_buf()),
                attach: None,
            },
            None,
        )
        .with_system_language(iris::words::Language::En);
        let buffers = iris.buffers();
        let designer =
            Designer::with_clipboard(Box::new(byard_core::clipboard::MemoryClipboard::new()));
        designer.edit_buffers_of(Arc::clone(&buffers));
        let finder = Finder::in_memory();
        finder.go_by(iris.settings_held(), iris.plugins_held());
        let mut registry = byard_core::cap::default_registry(iris::APP_ID);
        registry.insert(Arc::new(iris));
        registry.insert(Arc::new(finder));
        registry.insert(Arc::new(designer));
        byard_core::render::registry::register::<iris::canvas::view::PreviewCanvas>();
        byard_core::render::registry::register::<iris::plugins::view::PluginPanel>();
        byard_core::render::registry::register::<iris::aurora::Aurora>();
        let mut shared = byard_core::render::Shared::new();
        shared.insert(buffers.documents());
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let manifest = byard_project::manifest::Manifest::discover(Some(dir)).unwrap();
        let (program, _) = byard_project::deps::resolve_project(&manifest).unwrap();
        let mut interp = byard_compiler::interp::eval::Interpreter::new();
        interp.keep_instance_state(true);
        interp.set_native_shared(shared);
        interp.set_asset_root(&manifest.project_root);
        interp.set_theme(manifest.theme);
        interp.set_system_dark(true);
        interp.set_dispatcher(byard_core::bridge::Dispatcher::new(
            registry,
            relay.io_handle(),
            relay.io_result_sender(),
        ));
        interp.enable_surfaces();
        interp.load_views(&program.views);
        let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
        let root = byard_compiler::parser::ast::root_view(&program.views).unwrap();
        let tree = interp.lower_view(root, &known);
        let file = proj.join("src/main.byd");
        let mut frame = byard_core::frame::RenderFrame::new();
        let draw_once = |interp: &mut byard_compiler::interp::eval::Interpreter,
                         frame: &mut byard_core::frame::RenderFrame| {
            let id = interp
                .surface_ids()
                .last()
                .copied()
                .unwrap_or(SurfaceId::MAIN);
            interp.set_surface_size(id, (1280.0, 720.0));
            interp.request_surface_paint(id);
            let mut drawn = Vec::new();
            let mut spare = std::mem::take(frame);
            spare.clear();
            interp.render_surfaces(&tree, &mut || std::mem::take(&mut spare), &mut drawn);
            drop(interp.take_surface_changes());
            for (surface, rendered) in drawn {
                if surface == id {
                    *frame = rendered;
                }
            }
        };
        let deadline = Instant::now() + WAIT;
        loop {
            let mut results = Vec::new();
            while let Some(item) = relay.try_recv_io_result() {
                results.push(item);
            }
            if !results.is_empty() {
                let _ = interp.apply_io_results(results);
            }
            interp.tick();
            draw_once(&mut interp, &mut frame);
            if doc_text(&buffers, &file).as_deref() == Some(MAIN_SRC)
                && editor_point(&frame, "hello").is_some()
            {
                break;
            }
            assert!(Instant::now() < deadline, "interpreter did not open file");
            std::thread::sleep(Duration::from_millis(2));
        }
        let pos = editor_point(&frame, "hello").unwrap();
        let surface = interp
            .surface_ids()
            .last()
            .copied()
            .unwrap_or(SurfaceId::MAIN);
        let mut now = 0u32;
        let mut step = |interp: &mut byard_compiler::interp::eval::Interpreter,
                        frame: &mut byard_core::frame::RenderFrame,
                        events: &[InputEvent]| {
            interp.set_now_ms(now);
            interp.dispatch_events(events);
            let mut results = Vec::new();
            while let Some(item) = relay.try_recv_io_result() {
                results.push(item);
            }
            if !results.is_empty() {
                let _ = interp.apply_io_results(results);
            }
            interp.tick();
            draw_once(interp, frame);
            now += 16;
        };
        let send_key = |interp: &mut byard_compiler::interp::eval::Interpreter,
                        frame: &mut byard_core::frame::RenderFrame,
                        step: &mut dyn FnMut(
            &mut byard_compiler::interp::eval::Interpreter,
            &mut byard_core::frame::RenderFrame,
            &[InputEvent],
        ),
                        chord: &str| {
            let (mods, name) = KeyModifiers::parse_chord(chord).unwrap();
            let down = InputEvent {
                surface,
                kind: EventKind::KeyDown,
                payload: Some(InputPayload::Key(name.as_str().to_owned())),
                mods,
                ..InputEvent::default()
            };
            let up = InputEvent {
                surface,
                kind: EventKind::KeyUp,
                payload: Some(InputPayload::Key(name)),
                mods,
                ..InputEvent::default()
            };
            step(interp, frame, &[down, up]);
        };
        step(
            &mut interp,
            &mut frame,
            &[
                InputEvent {
                    surface,
                    kind: EventKind::PointerDown,
                    pos,
                    button: Some(PointerButton::Left),
                    ..InputEvent::default()
                },
                InputEvent {
                    surface,
                    kind: EventKind::PointerUp,
                    pos,
                    button: Some(PointerButton::Left),
                    ..InputEvent::default()
                },
            ],
        );
        assert!(
            editor_focused(&frame, pos),
            "interpreter did not focus the editor"
        );
        let selected = editor_selection(&buffers, &file).unwrap();
        assert!(
            selected.is_empty() && selected.head.line == 1,
            "{selected:?}"
        );
        send_key(&mut interp, &mut frame, &mut step, "end");
        assert_eq!(
            editor_selection(&buffers, &file),
            Some(Selection::caret(Pos::new(1, "    Text(\"hello\")".len())))
        );
        send_key(&mut interp, &mut frame, &mut step, "enter");
        for ch in "Text(\"bye\")".chars() {
            step(
                &mut interp,
                &mut frame,
                &[InputEvent {
                    surface,
                    kind: EventKind::TextInput,
                    payload: Some(InputPayload::Key(ch.to_string())),
                    ..InputEvent::default()
                }],
            );
        }
        let interp_edited = doc_text(&buffers, &file).unwrap();
        assert!(
            interp_edited.contains("Text(\"bye\")"),
            "surface={surface:?} hit={:?} pos={pos:?} edited={interp_edited:?}",
            frame
                .texts()
                .iter()
                .rev()
                .find(|t| t.text.contains("hello"))
                .map(|t| (t.x, t.y, t.font_size, t.text.as_str()))
        );
        send_key(&mut interp, &mut frame, &mut step, "mod+s");
        let deadline = Instant::now() + WAIT;
        loop {
            let mut results = Vec::new();
            while let Some(item) = relay.try_recv_io_result() {
                results.push(item);
            }
            if !results.is_empty() {
                let _ = interp.apply_io_results(results);
            }
            interp.set_now_ms(now);
            interp.tick();
            draw_once(&mut interp, &mut frame);
            now += 16;
            let saved = std::fs::read_to_string(&file).unwrap();
            if saved != MAIN_SRC {
                return saved;
            }
            assert!(Instant::now() < deadline, "interpreter did not save file");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn aot_code_editor_edits_shared_documents_and_matches_interpreter() {
        let base = scratch("editor");
        let data = base.join("data");
        let proj = temp_project(&base);
        let file = proj.join("src/main.byd");
        save_code_layout(&data, &proj);
        let (mut runtime, relay, buffers, _words) = make_runtime(
            &data,
            &run_dir(&base),
            Start {
                project: Some(proj),
                attach: None,
            },
            iris::words::Language::En,
        );
        let mut changes = Vec::new();
        pump_until(&mut runtime, &relay, &mut changes, "editor text", |_, r| {
            doc_text(&buffers, &file).as_deref() == Some(MAIN_SRC)
                && find_text_center(r, SurfaceId::MAIN, "hello").is_some()
        });
        let pos = find_text_center(&relay, SurfaceId::MAIN, "hello").unwrap();
        let click = [
            InputEvent {
                surface: SurfaceId::MAIN,
                kind: EventKind::PointerDown,
                pos,
                button: Some(PointerButton::Left),
                ..InputEvent::default()
            },
            InputEvent {
                surface: SurfaceId::MAIN,
                kind: EventKind::PointerUp,
                pos,
                button: Some(PointerButton::Left),
                ..InputEvent::default()
            },
        ];
        send(&mut runtime, &relay, &mut changes, &click);
        let frame = relay.current_for(SurfaceId::MAIN).unwrap();
        assert!(
            editor_focused(&frame, pos),
            "native editor did not receive focus"
        );
        let selected = editor_selection(&buffers, &file).unwrap();
        assert!(
            selected.is_empty() && selected.head.line == 1,
            "{selected:?}"
        );
        send_chord(&mut runtime, &relay, &mut changes, SurfaceId::MAIN, "end");
        assert_eq!(
            editor_selection(&buffers, &file),
            Some(Selection::caret(Pos::new(1, "    Text(\"hello\")".len())))
        );
        type_chars(
            &mut runtime,
            &relay,
            &mut changes,
            SurfaceId::MAIN,
            "\nText(\"bye\")",
        );

        let edited = doc_text(&buffers, &file).unwrap();
        assert!(edited.contains("Text(\"bye\")"), "{edited:?}");

        // View observes the modified buffer before saving.
        pump_until(
            &mut runtime,
            &relay,
            &mut changes,
            "modified marker",
            |_, r| {
                r.current_for(SurfaceId::MAIN).is_some_and(|f| {
                    f.access().is_some_and(|tree| {
                        tree.nodes
                            .iter()
                            .any(|n| n.name.as_deref() == Some("main.byd, modified"))
                    })
                })
            },
        );

        // Disk is untouched until mod+s runs.
        assert_eq!(std::fs::read_to_string(&file).unwrap(), MAIN_SRC);
        send_chord(&mut runtime, &relay, &mut changes, SurfaceId::MAIN, "mod+s");
        pump_until(&mut runtime, &relay, &mut changes, "saved file", |_, _| {
            std::fs::read_to_string(&file).unwrap() == edited
        });

        // Contrast against the interpreted route on an identical project.
        let interp_base = scratch("editor-interp");
        let interp_data = interp_base.join("data");
        let interp_proj = temp_project(&interp_base);
        save_code_layout(&interp_data, &interp_proj);
        let interp_saved = run_interpreted_edit(&interp_proj, &interp_data, &run_dir(&interp_base));
        assert_eq!(edited, interp_saved);
    }

    #[test]
    fn aot_closing_window_discards_late_events_and_deferred_close_finishes() {
        let base = scratch("close");
        let data = base.join("data");
        let proj = temp_project(&base);
        let file = proj.join("src/main.byd");
        save_code_layout(&data, &proj);
        let (mut runtime, relay, buffers, _words) = make_runtime(
            &data,
            &run_dir(&base),
            Start {
                project: Some(proj),
                attach: None,
            },
            iris::words::Language::En,
        );
        let mut changes = Vec::new();
        pump_until(
            &mut runtime,
            &relay,
            &mut changes,
            "workspace ready",
            |cs, r| {
                cs.iter().any(|c| matches!(c, SurfaceChange::Create { .. }))
                    && doc_text(&buffers, &file).is_some()
                    && r.current_for(SurfaceId::MAIN).is_some()
            },
        );
        changes.clear();
        let close = InputEvent {
            surface: SurfaceId::MAIN,
            kind: EventKind::CloseRequest,
            ..InputEvent::default()
        };
        send(&mut runtime, &relay, &mut changes, &[close]);
        pump_until(
            &mut runtime,
            &relay,
            &mut changes,
            "deferred close",
            |cs, _| {
                cs.iter()
                    .any(|c| matches!(c, SurfaceChange::Destroy { id } if *id == SurfaceId::MAIN))
            },
        );
        assert!(runtime.quit_requested());
        assert!(relay.current_for(SurfaceId::MAIN).is_none());

        // Late events aimed at the closed window do not panic or recreate it.
        let late = [
            InputEvent {
                surface: SurfaceId::MAIN,
                kind: EventKind::TextInput,
                payload: Some(InputPayload::Key("x".to_string())),
                ..InputEvent::default()
            },
            InputEvent {
                surface: SurfaceId::MAIN,
                kind: EventKind::CloseRequest,
                ..InputEvent::default()
            },
        ];
        send(&mut runtime, &relay, &mut changes, &late);
        assert!(runtime.quit_requested());
        assert!(relay.current_for(SurfaceId::MAIN).is_none());
    }

    #[test]
    fn aot_checks_focus_ime_shortcuts_menus_and_translations() {
        let base = scratch("interact");
        let data = base.join("data");
        let proj = temp_project(&base);
        let file = proj.join("src/main.byd");
        save_code_layout(&data, &proj);
        let (mut runtime, relay, buffers, words) = make_runtime(
            &data,
            &run_dir(&base),
            Start {
                project: Some(proj),
                attach: None,
            },
            iris::words::Language::Es,
        );
        let mut changes = Vec::new();
        pump_until(
            &mut runtime,
            &relay,
            &mut changes,
            "editor ready",
            |_, r| {
                doc_text(&buffers, &file).is_some()
                    && find_text_center(r, SurfaceId::MAIN, "hello").is_some()
            },
        );

        // IME preedit does not mutate the buffer until committed.
        let pos = find_text_center(&relay, SurfaceId::MAIN, "hello").unwrap();
        let click = [
            InputEvent {
                surface: SurfaceId::MAIN,
                kind: EventKind::PointerDown,
                pos,
                button: Some(PointerButton::Left),
                ..InputEvent::default()
            },
            InputEvent {
                surface: SurfaceId::MAIN,
                kind: EventKind::PointerUp,
                pos,
                button: Some(PointerButton::Left),
                ..InputEvent::default()
            },
        ];
        send(&mut runtime, &relay, &mut changes, &click);
        send_chord(&mut runtime, &relay, &mut changes, SurfaceId::MAIN, "end");
        let preedit = ImeEvent::Preedit {
            text: "あ".to_string(),
            cursor: Some((3, 3)),
        }
        .into_input(10)
        .unwrap();
        send(&mut runtime, &relay, &mut changes, &[preedit]);
        assert_eq!(doc_text(&buffers, &file).as_deref(), Some(MAIN_SRC));
        let commit = ImeEvent::Commit(" // ok".to_string())
            .into_input(20)
            .unwrap();
        send(&mut runtime, &relay, &mut changes, &[commit]);
        let after_ime = doc_text(&buffers, &file).unwrap();
        assert!(after_ime.contains(" // ok"), "{after_ime:?}");

        // Global shortcut mod+s saves the IME edit.
        send_chord(&mut runtime, &relay, &mut changes, SurfaceId::MAIN, "mod+s");
        pump_until(
            &mut runtime,
            &relay,
            &mut changes,
            "saved ime edit",
            |_, _| std::fs::read_to_string(&file).unwrap() == after_ime,
        );

        // Global shortcut mod+k opens Search Everywhere and moves focus away
        // from the editor; typing while it is open does not mutate the buffer.
        let has_search_dialog = |r: &Relay| {
            r.current_for(SurfaceId::MAIN).is_some_and(|f| {
                f.access().is_some_and(|tree| {
                    tree.nodes.iter().any(|n| {
                        n.name.as_deref() == Some("Buscar en todo")
                            && n.role == byard_core::access::AccessRole::Dialog
                    })
                })
            })
        };
        send_chord(&mut runtime, &relay, &mut changes, SurfaceId::MAIN, "mod+k");
        pump_until(
            &mut runtime,
            &relay,
            &mut changes,
            "search everywhere dialog",
            |_, r| has_search_dialog(r),
        );
        type_chars(&mut runtime, &relay, &mut changes, SurfaceId::MAIN, "q");
        assert_eq!(
            doc_text(&buffers, &file).as_deref(),
            Some(after_ime.as_str())
        );
        send_chord(
            &mut runtime,
            &relay,
            &mut changes,
            SurfaceId::MAIN,
            "escape",
        );
        pump_until(
            &mut runtime,
            &relay,
            &mut changes,
            "search everywhere closed",
            |_, r| !has_search_dialog(r),
        );

        // Switch modes/panels (Design -> Code) and verify the buffer survives.
        send_chord(&mut runtime, &relay, &mut changes, SurfaceId::MAIN, "alt+1");
        pump_until(&mut runtime, &relay, &mut changes, "design mode", |_, r| {
            r.current_for(SurfaceId::MAIN).is_some()
        });
        send_chord(&mut runtime, &relay, &mut changes, SurfaceId::MAIN, "alt+3");
        pump_until(&mut runtime, &relay, &mut changes, "code mode", |_, r| {
            find_text_center(r, SurfaceId::MAIN, "hello").is_some()
        });
        assert_eq!(
            doc_text(&buffers, &file).as_deref(),
            Some(after_ime.as_str())
        );

        // Menu changes API is safe to poll in AOT mode.
        let _menus = runtime.take_menu_changes();

        // Verify Spanish translations rendered in the compiled view.
        let es_texts: Vec<String> = relay
            .current_for(SurfaceId::MAIN)
            .unwrap()
            .texts()
            .iter()
            .map(|t| t.text.as_str().to_owned())
            .collect();
        assert!(
            es_texts
                .iter()
                .any(|t| t == "Buscar una vista, un archivo o una acción"),
            "expected Spanish search placeholder in {es_texts:?}"
        );
        assert!(
            es_texts.iter().any(|t| t == "Ejecutar"),
            "expected Spanish Run label in {es_texts:?}"
        );
        assert!(
            es_texts.iter().any(|t| t == "Proyecto"),
            "expected Spanish Project label in {es_texts:?}"
        );

        // Live language switch back to English updates view text and keeps state.
        words.speak(None);
        pump_until(
            &mut runtime,
            &relay,
            &mut changes,
            "english labels after live switch",
            |_, r| {
                r.current_for(SurfaceId::MAIN).is_some_and(|f| {
                    let texts = f.texts();
                    texts.iter().any(|t| t.text == "Project")
                        && texts.iter().any(|t| t.text == "Run")
                })
            },
        );
        assert_eq!(
            doc_text(&buffers, &file).as_deref(),
            Some(after_ime.as_str())
        );
    }
}

#[test]
fn iris_app_id_is_stable() {
    assert_eq!(iris::APP_ID, "dev.byard.iris");
}
