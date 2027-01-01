//! A compiled program as an app: its window and what it is known by.
use super::{
    ControllerRegistry, Host, Launch, Shared, View, Window, WindowProgram, WindowRuntime,
    controllers,
};
use crate::WinitHost;
use byard_core::{ByardError, KeyModifiers};
use std::borrow::Cow;

/// The services of Byard's own, for the registry of a program that asks for them.
pub mod services {
    pub use byard_core::cap::{Http, Json, Store, System};
}

/// How a compiled program opens and what the system knows it by. The compiler writes
/// one as `APP`, from the project's `byard.toml`, and a program may run another made
/// from it: `App { size: (480, 360), ..APP }`.
#[derive(Clone, Copy, Debug)]
pub struct App {
    /// What the window says at its top.
    pub title: &'static str,
    /// `[bundle] id`, or empty for one with the name of the executable.
    pub id: &'static str,
    /// The room in the window at first, in logical pixels.
    pub size: (u32, u32),
    /// The picture in the window, the taskbar and the Dock: a PNG or a JPEG. Empty
    /// for none.
    pub icon: &'static [u8],
}

impl App {
    /// What the app keeps its data under: the same as when it is interpreted, so one
    /// build of a program finds what another saved.
    #[must_use]
    pub fn data_name(&self) -> Cow<'static, str> {
        if self.id.is_empty() {
            executable().into()
        } else {
            self.id.into()
        }
    }

    /// The id a desktop tells the window by.
    fn window_id(&self) -> Cow<'static, str> {
        if self.id.is_empty() {
            format!("dev.byard.{}", executable()).into()
        } else {
            self.id.into()
        }
    }

    /// Opens the window with `view` in it, on the main thread, until it is closed.
    ///
    /// # Errors
    /// A controller the view needs is not in `registry` or is another version, or the
    /// platform, the GPU or the event loop fails.
    pub fn run(self, view: impl View, registry: ControllerRegistry) -> Result<(), ByardError> {
        self.run_with_shared(view, registry, Shared::new())
    }

    /// Like [`Self::run`], with handles for native views at mount time.
    ///
    /// # Errors
    /// Returns controller contract and host startup or rendering errors.
    pub fn run_with_shared(
        self,
        view: impl View,
        registry: ControllerRegistry,
        shared: Shared,
    ) -> Result<(), ByardError> {
        controllers::check(view.contracts(), &registry)?;
        self.launch(Launch::Single(Some(view), shared), registry, false)
    }

    /// Run a native program that owns the set of open windows. The first
    /// surface is created only when the program declares one.
    ///
    /// # Errors
    /// Returns a platform, GPU or event loop error if startup or rendering fails.
    pub fn run_windows<P: WindowProgram + Send + 'static>(
        self,
        program: P,
        registry: ControllerRegistry,
    ) -> Result<(), ByardError> {
        self.run_windows_with_shared(program, registry, Shared::new())
    }

    /// Like [`Self::run_windows`], with app handles shared across windows.
    ///
    /// # Errors
    /// Returns controller contract and host startup or rendering errors.
    pub fn run_windows_with_shared<P: WindowProgram + Send + 'static>(
        self,
        program: P,
        registry: ControllerRegistry,
        shared: Shared,
    ) -> Result<(), ByardError> {
        controllers::check(program.contracts(), &registry)?;
        let launch = Launch::<P::Content>::Windows(Some(Box::new(
            move |defaults, dispatcher, channels, hub| {
                Box::new(WindowRuntime::desktop(
                    program, defaults, dispatcher, channels, hub, shared,
                ))
            },
        )));
        self.launch(launch, registry, P::HAS_PANELS)
    }

    fn launch<V: View>(
        self,
        launch: Launch<V>,
        registry: ControllerRegistry,
        panels: bool,
    ) -> Result<(), ByardError> {
        byard_core::telemetry::limit_heap_arenas();
        let (width, height) = self.size;
        let presenter = (crate::HOSTS_PLATFORM_VIEWS
            && !byard_core::render::platform::names().is_empty())
        .then(crate::PlatformViewsShared::new);
        let host = Host {
            presenter: presenter.clone(),
            vector_acks: None,
            engine: None,
            launch,
            registry,
            asked: Window::default(),
            mods: KeyModifiers::default(),
            pending_notification_clicks: notification_click_from_arguments().into_iter().collect(),
            pending_opens: opens_from_arguments(),
            started: std::time::Instant::now(),
        };
        // As `App::run` does: Byard's own backend in a Wayland session, which winit
        // is built without, and winit anywhere else.
        if let crate::Backend::Shell {
            connection,
            windows_only,
        } = crate::choose_backend(panels)
        {
            let mut shell =
                crate::ShellHost::new(self.title, self.window_id()).with_size(width, height);
            if windows_only {
                shell = shell.windows_only();
            }
            if let Some(connection) = connection {
                shell = shell.with_connection(connection);
            }
            if let Some(shared) = presenter {
                shell = shell.with_window_view(crate::PlatformViews::new(shared));
            }
            return shell.run(host);
        }
        if panels {
            return Err(ByardError::Platform(crate::panels_not_built()));
        }
        let mut window = WinitHost::new(self.title, width, height).with_app_id(self.window_id());
        if !self.icon.is_empty() {
            window = window.with_icon(self.icon);
        }
        if let Some(shared) = presenter {
            window = window.with_window_view(crate::PlatformViews::new(shared));
        }
        window.run(host)
    }
}

/// Prefix carried by a toast launch argument so a click that starts the app
/// is delivered as `on notification_click(id)`.
const NOTIFICATION_CLICK_PREFIX: &str = "byard-notification:";

fn notification_click_from_arguments() -> Option<String> {
    notification_click_from_args(std::env::args().skip(1))
}

fn notification_click_from_args(args: impl IntoIterator<Item = String>) -> Option<String> {
    args.into_iter()
        .filter(|arg| !arg.starts_with('-'))
        .find_map(|arg| {
            arg.strip_prefix(NOTIFICATION_CLICK_PREFIX)
                .map(str::to_string)
        })
}

fn opens_from_arguments() -> Vec<byard_core::OpenItem> {
    opens_from_args(std::env::args().skip(1))
}

fn opens_from_args(args: impl IntoIterator<Item = String>) -> Vec<byard_core::OpenItem> {
    byard_core::OpenItem::from_args(args)
        .into_iter()
        .filter(|item| {
            !item
                .url
                .as_deref()
                .is_some_and(|url| url.starts_with(NOTIFICATION_CLICK_PREFIX))
        })
        .collect()
}

/// The name of the program's own file.
fn executable() -> String {
    let exe = std::env::current_exe().ok();
    let name = exe.as_deref().and_then(std::path::Path::file_stem);
    name.map_or("app".into(), |name| name.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::App;

    #[test]
    fn an_app_is_known_by_its_id_or_by_its_own_file() {
        let app = App {
            title: "Counter",
            id: "org.example.counter",
            size: (480, 360),
            icon: b"",
        };
        assert_eq!(app.data_name(), "org.example.counter");
        assert_eq!(app.window_id(), "org.example.counter");
        let unnamed = App { id: "", ..app };
        let file = super::executable();
        assert!(file.starts_with("byard_platform"), "{file}");
        assert_eq!(unnamed.data_name(), file);
        assert_eq!(unnamed.window_id(), format!("dev.byard.{file}"));
    }

    #[test]
    fn a_toast_launch_argument_is_a_notification_click() {
        assert_eq!(
            super::notification_click_from_args([
                "byard-notification:dl-1".to_string(),
                "extra".to_string(),
            ]),
            Some("dl-1".to_string())
        );
        assert_eq!(
            super::notification_click_from_args(["myapp://doc/1".to_string()]),
            None
        );
        assert_eq!(
            super::notification_click_from_args(["--byard-notification:x".to_string()]),
            None
        );
    }

    #[test]
    fn opens_from_args_extracts_urls_and_skips_flags_and_notifications() {
        assert_eq!(
            super::opens_from_args([
                "--flag".to_string(),
                "byard-notification:dl-1".to_string(),
                "byard://detail/7".to_string(),
                "https://app.example/item/2?utm=x".to_string(),
                "plain-word".to_string(),
            ]),
            vec![
                byard_core::OpenItem::url("byard://detail/7"),
                byard_core::OpenItem::url("https://app.example/item/2?utm=x"),
            ]
        );
    }
}
