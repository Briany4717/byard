//! Web Shell, a browser whose chrome is Byard and whose page is a platform
//! view.
//!
//! The manifest declares the page element for the tools. The app registers
//! its WPE `WebKit` implementation from `byard-webview`.

/// The app, as `cargo run -p web-shell` starts it.
#[must_use]
pub fn app() -> byard::App {
    byard::App::new(env!("CARGO_MANIFEST_DIR"))
        .title("Web Shell")
        .size(1100, 760)
        .platform_view::<byard_webview::WebView>()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use byard_compiler::interp::eval::{Interpreter, RenderNode};
    use byard_core::bridge::{ControllerRegistry, Dispatcher, HostValue};
    use byard_core::cap::Store;
    use byard_core::frame::RenderFrame;
    use byard_core::relay::{InputSender, PlatformChangeSender, Relay};
    use byard_core::render::PlatformViewChange;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("temp dir");
            Self(dir)
        }

        fn file(&self) -> PathBuf {
            self.0.join("store.json")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn settle(interp: &mut Interpreter, tree: &[RenderNode], relay: &Relay) {
        let mut frame = RenderFrame::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let mut results = Vec::new();
            while let Some(result) = relay.try_recv_io_result() {
                results.push(result);
            }
            if !results.is_empty() {
                let _ = interp.apply_io_results(results);
                interp.tick();
                frame.clear();
                interp.render(tree, &mut frame, 1100.0, 760.0);
            } else if interp.outstanding_continuations() == 0 {
                return;
            } else {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        panic!("web_shell IO calls did not settle within 5s");
    }

    fn start_persisted_shell(
        store_dir: &Path,
    ) -> (Interpreter, Vec<RenderNode>, PlatformChangeSender, Relay) {
        let _ = byard_core::render::platform::register::<byard_webview::WebView>();
        let manifest = byard_project::manifest::Manifest::discover(Some(Path::new(env!(
            "CARGO_MANIFEST_DIR"
        ))))
        .expect("web_shell manifest");
        let (program, _) =
            byard_project::deps::resolve_project(&manifest).expect("web_shell resolves");
        assert!(program.errors.is_empty(), "{:?}", program.errors);

        let relay = Relay::new().expect("relay");
        let mut registry = ControllerRegistry::new();
        registry.insert(Arc::new(Store::at(store_dir)));
        let dispatcher = Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());

        let changes = PlatformChangeSender::new();
        let (input, _input_rx) = crossbeam_channel::unbounded();
        let mut interp = Interpreter::new();
        interp.set_theme(manifest.theme);
        interp.set_dispatcher(dispatcher);
        interp.set_platform_channels(changes.clone(), InputSender::new(input));
        interp.load_views(&program.views);

        let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
        let root = byard_compiler::parser::ast::root_view(&program.views).expect("Main");
        let tree = interp.lower_view(root, &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        interp.tick();
        let mut frame = RenderFrame::new();
        interp.render(&tree, &mut frame, 1100.0, 760.0);
        settle(&mut interp, &tree, &relay);
        (interp, tree, changes, relay)
    }

    fn wait_for_store_text(file: &Path, needle: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if std::fs::read_to_string(file).is_ok_and(|text| text.contains(needle)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("persisted store {file:?} never contained {needle:?}");
    }

    #[test]
    fn the_shell_registers_web_navigation() {
        let _app = super::app();
        let info = byard_core::render::platform::info("WebView").expect("WebView is registered");
        let props: Vec<_> = info
            .props
            .iter()
            .map(|prop| (prop.name, prop.layout))
            .collect();
        assert_eq!(
            props,
            [
                ("session", false),
                ("url", false),
                ("awake", false),
                ("zoom", false),
                ("error_page", false),
            ]
        );
        assert_eq!(
            info.events,
            [
                "session",
                "title",
                "progress",
                "navigated",
                "slept",
                "open_tab",
                "context",
                "found",
                "favicon",
                "download_started",
                "download_progress",
                "download_finished",
                "download_failed",
                "load_failed",
                "security",
            ]
        );
        let commands: Vec<_> = info.commands.iter().map(|command| command.name).collect();
        assert_eq!(
            commands,
            [
                "back",
                "forward",
                "reload",
                "stop",
                "copy",
                "paste",
                "select_all",
                "find",
                "find_clear",
                "download",
                "cancel_download",
            ]
        );
    }

    #[test]
    fn persisted_tabs_and_sessions_survive_a_restart() {
        let store_dir = TempDir::new("web-shell-persist");
        let saved_session = "QlktU0VTRTE=";
        let saved_url = "https://byard.dev/docs";

        {
            let (mut interp, tree, _changes, relay) = start_persisted_shell(&store_dir.file());
            interp
                .emit_platform_event("page", "navigated", HostValue::Str(saved_url.to_string()))
                .expect("emit navigated");
            interp
                .emit_platform_event("page", "session", HostValue::Str(saved_session.to_string()))
                .expect("emit session");
            interp.tick();
            let mut frame = RenderFrame::new();
            interp.render(&tree, &mut frame, 1100.0, 760.0);
            settle(&mut interp, &tree, &relay);
            wait_for_store_text(&store_dir.file(), saved_session);
            wait_for_store_text(&store_dir.file(), saved_url);
        }

        let (_interp, _tree, changes, _relay) = start_persisted_shell(&store_dir.file());
        let sent = changes.drain();
        assert!(
            sent.iter().any(|change| matches!(
                change,
                PlatformViewChange::Props { name, value, .. }
                    if name == "session" && *value == HostValue::Str(saved_session.to_string())
            )),
            "restarted shell should restore persisted session prop: {sent:?}"
        );
        assert!(
            sent.iter().any(|change| matches!(
                change,
                PlatformViewChange::Props { name, value, .. }
                    if name == "url" && *value == HostValue::Str(saved_url.to_string())
            )),
            "restarted shell should restore persisted url prop: {sent:?}"
        );
    }
}
